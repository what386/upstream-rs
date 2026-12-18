use crate::{
    models::{
        common::enums::Provider,
        provider::{Asset, Release},
    },
    providers::provider_manager::ProviderManager,
    services::packaging::{PackagePhase, PackageProgressEvent},
    utils::filesystem::read_utf8_or_utf16,
};
use anyhow::{Result, anyhow};
use std::path::Path;

use super::{
    super::checksums::{is_checksum_asset_name, verify_signed_manifest},
    SignatureVerificationStatus, TrustedSignatureKeys,
    asset_selector::{find_signature_assets, signature_target_name},
    cosign::verify_cosign_signature,
    gpg::{is_gpg_candidate, is_gpg_signature, verify_gpg_signature},
    minisign::verify_minisign_signature,
    read_asset_bytes,
};

enum SignatureTarget<'r> {
    InstallAsset,
    ReleaseAsset(&'r Asset),
}

pub struct SignatureVerifier<'a> {
    provider_manager: &'a ProviderManager,
    download_cache: &'a Path,
}

impl<'a> SignatureVerifier<'a> {
    pub fn new(provider_manager: &'a ProviderManager, download_cache: &'a Path) -> Self {
        Self {
            provider_manager,
            download_cache,
        }
    }

    pub(crate) fn has_gpg_candidate(release: &Release, asset_path: &Path) -> bool {
        let Some(filename) = asset_path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };

        release.assets.iter().any(|asset| {
            is_gpg_candidate(&asset.name.to_ascii_lowercase())
                && signature_target_name(&asset.name)
                    .is_some_and(|name| name.eq_ignore_ascii_case(filename))
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn try_verify_file<F, H, P>(
        &self,
        asset_path: &Path,
        release: &Release,
        provider: &Provider,
        trusted_keys: &TrustedSignatureKeys,
        dl_progress: &mut Option<F>,
        _message_callback: &mut Option<H>,
        progress_callback: &mut Option<P>,
    ) -> Result<SignatureVerificationStatus>
    where
        F: FnMut(u64, u64),
        H: FnMut(&str),
        P: FnMut(PackageProgressEvent),
    {
        let asset_filename = asset_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| anyhow!("Invalid asset filename"))?;

        let mut saw_targeted_signature = false;
        let mut saw_invalid_signature = false;

        for signature_asset in find_signature_assets(release, asset_filename) {
            let Some(target) = signature_target_name(&signature_asset.name).and_then(|name| {
                Self::resolve_signature_target_asset(release, name, asset_filename)
            }) else {
                continue;
            };

            let name = signature_asset.name.to_ascii_lowercase();
            if name.ends_with(".asc") && matches!(target, SignatureTarget::ReleaseAsset(_)) {
                continue;
            }

            let has_legacy_keys = !trusted_keys.minisign_public_keys.is_empty()
                || !trusted_keys.cosign_public_keys.is_empty();

            if !is_gpg_candidate(&name) && !has_legacy_keys {
                saw_targeted_signature = true;
                continue;
            }

            if let Some(cb) = progress_callback.as_mut() {
                cb(PackageProgressEvent::Phase(
                    PackagePhase::VerifyingSignature,
                ));
            }

            let signature_path = self
                .provider_manager
                .download_asset(signature_asset, provider, self.download_cache, dl_progress)
                .await?;

            let mut manifest = None;
            let status = if is_gpg_signature(&signature_path, &name)? {
                if matches!(target, SignatureTarget::ReleaseAsset(_)) {
                    continue;
                }

                saw_targeted_signature = true;
                let payload = asset_path.to_path_buf();
                tokio::task::spawn_blocking(move || verify_gpg_signature(&payload, &signature_path))
                    .await??
            } else {
                saw_targeted_signature = true;
                if !has_legacy_keys {
                    continue;
                }

                let contents = read_utf8_or_utf16(&signature_path)?;
                let minisign = name.ends_with(".minisig")
                    || (!name.ends_with(".cosign.sig")
                        && (contents.starts_with("untrusted comment:")
                            || minisign_verify::Signature::decode(&contents).is_ok()));

                if (minisign && trusted_keys.minisign_public_keys.is_empty())
                    || (!minisign && trusted_keys.cosign_public_keys.is_empty())
                {
                    continue;
                }

                let bytes = match target {
                    SignatureTarget::InstallAsset => read_asset_bytes(asset_path)?,
                    SignatureTarget::ReleaseAsset(manifest) => {
                        let path = self
                            .provider_manager
                            .download_asset(manifest, provider, self.download_cache, dl_progress)
                            .await?;

                        read_asset_bytes(&path)?
                    }
                };

                let status = if minisign {
                    verify_minisign_signature(&bytes, &contents, &trusted_keys.minisign_public_keys)
                } else {
                    verify_cosign_signature(&bytes, &contents, &trusted_keys.cosign_public_keys)
                };

                if matches!(target, SignatureTarget::ReleaseAsset(_)) {
                    manifest = Some(bytes);
                }

                status
            };

            match status {
                SignatureVerificationStatus::Verified { scheme, key_id, .. } => {
                    if let Some(manifest) = manifest {
                        verify_signed_manifest(asset_path, manifest).await?;
                    }

                    return Ok(SignatureVerificationStatus::Verified {
                        scheme,
                        key_id,
                        signature_asset: signature_asset.name.clone(),
                    });
                }
                SignatureVerificationStatus::InvalidSignature => saw_invalid_signature = true,
                _ => {}
            }
        }

        if !saw_targeted_signature {
            return Ok(SignatureVerificationStatus::MissingSignature);
        }

        if saw_invalid_signature {
            return Ok(SignatureVerificationStatus::InvalidSignature);
        }

        Ok(SignatureVerificationStatus::NoTrustedKeyMatched)
    }

    fn resolve_signature_target_asset<'r>(
        release: &'r Release,
        target_name: &str,
        install_asset_name: &str,
    ) -> Option<SignatureTarget<'r>> {
        if target_name.eq_ignore_ascii_case(install_asset_name) {
            return Some(SignatureTarget::InstallAsset);
        }

        release
            .get_asset_by_name_invariant(target_name)
            .filter(|asset| is_checksum_asset_name(&asset.name))
            .map(SignatureTarget::ReleaseAsset)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SignatureTarget, SignatureVerificationStatus, SignatureVerifier, find_signature_assets,
        signature_target_name, verify_minisign_signature,
    };
    use crate::models::common::{enums::Provider, version::Version};
    use crate::models::provider::{Asset, Release};
    use crate::services::packaging::PackageProgressEvent;
    use crate::services::trust::{MinisignPublicKey, TrustedSignatureKeys};
    use jiff::Timestamp;
    use serde::Deserialize;
    use std::{fs, path::PathBuf, time::SystemTime};

    #[derive(Deserialize)]
    struct MinisignKeyFixture {
        id: Option<String>,
        key: String,
    }

    fn release_with_assets(assets: Vec<Asset>) -> Release {
        Release {
            id: 1,
            tag: "v1.0.0".to_string(),
            name: "v1.0.0".to_string(),
            body: String::new(),
            is_draft: false,
            is_prerelease: false,
            assets,
            version: Version::new(1, 0, 0, false),
            published_at: Timestamp::now(),
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);

        std::env::temp_dir().join(format!("upstream-signature-test-{name}-{nanos}"))
    }

    fn fixture_path(relative: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(relative)
    }

    fn fixture_string(relative: &str) -> String {
        fs::read_to_string(fixture_path(relative)).expect("read fixture")
    }

    fn trusted_key_fixtures(relative: &str) -> Vec<MinisignPublicKey> {
        serde_json::from_str::<Vec<MinisignKeyFixture>>(&fixture_string(relative))
            .expect("parse minisign key fixture")
            .into_iter()
            .map(|key| MinisignPublicKey {
                id: key.id,
                key: key.key,
            })
            .collect()
    }

    #[test]
    fn find_signature_assets_prefers_asset_specific_names() {
        let assets = vec![
            Asset::new(
                "https://example.invalid/signature.minisig".to_string(),
                1,
                "signature.minisig".to_string(),
                10,
                Timestamp::now(),
            ),
            Asset::new(
                "https://example.invalid/tool.tar.gz.minisig".to_string(),
                2,
                "tool.tar.gz.minisig".to_string(),
                10,
                Timestamp::now(),
            ),
        ];

        let release = release_with_assets(assets);

        let selected = find_signature_assets(&release, "tool.tar.gz");
        assert_eq!(selected[0].name, "tool.tar.gz.minisig");
    }

    #[test]
    fn resolve_signature_target_asset_uses_signature_filename_target() {
        let release = release_with_assets(vec![
            Asset::new(
                "https://example.invalid/chezmoi_2.70.3_linux_amd64.tar.gz".to_string(),
                1,
                "chezmoi_2.70.3_linux_amd64.tar.gz".to_string(),
                10,
                Timestamp::now(),
            ),
            Asset::new(
                "https://example.invalid/chezmoi_2.70.3_checksums.txt".to_string(),
                2,
                "chezmoi_2.70.3_checksums.txt".to_string(),
                10,
                Timestamp::now(),
            ),
        ]);

        let target_name =
            signature_target_name("chezmoi_2.70.3_checksums.txt.sig").expect("target name");

        let selected = SignatureVerifier::resolve_signature_target_asset(
            &release,
            target_name,
            "chezmoi_2.70.3_linux_amd64.tar.gz",
        );

        assert!(matches!(
            selected,
            Some(SignatureTarget::ReleaseAsset(asset))
                if asset.name == "chezmoi_2.70.3_checksums.txt"
        ));
    }

    #[test]
    fn resolve_signature_target_asset_uses_install_asset_for_binary_signature() {
        let release = release_with_assets(vec![]);
        let target_name = signature_target_name("tool.tar.gz.sig").expect("target name");
        let selected =
            SignatureVerifier::resolve_signature_target_asset(&release, target_name, "tool.tar.gz");

        assert!(matches!(selected, Some(SignatureTarget::InstallAsset)));
    }

    #[test]
    fn resolve_signature_target_asset_ignores_unrelated_signature_assets() {
        let release = release_with_assets(vec![]);
        let target_name = signature_target_name("other-tool.tar.gz.sig").expect("target name");
        let selected =
            SignatureVerifier::resolve_signature_target_asset(&release, target_name, "tool.tar.gz");

        assert!(selected.is_none());
    }

    #[test]
    fn resolve_signature_target_asset_ignores_other_binary_assets() {
        let release = release_with_assets(vec![Asset::new(
            "https://example.invalid/Nuclear-1.37.4-1.x86_64.rpm".to_string(),
            1,
            "Nuclear-1.37.4-1.x86_64.rpm".to_string(),
            10,
            Timestamp::now(),
        )]);

        let target_name =
            signature_target_name("Nuclear-1.37.4-1.x86_64.rpm.sig").expect("target name");

        let selected = SignatureVerifier::resolve_signature_target_asset(
            &release,
            target_name,
            "Nuclear_1.37.4_amd64.AppImage",
        );

        assert!(selected.is_none());
    }

    #[test]
    fn resolve_signature_target_asset_allows_checksum_assets_only_as_fallback_targets() {
        let release = release_with_assets(vec![Asset::new(
            "https://example.invalid/checksum.txt".to_string(),
            1,
            "checksum.txt".to_string(),
            10,
            Timestamp::now(),
        )]);

        let target_name = signature_target_name("checksum.txt.sig").expect("target name");
        let selected =
            SignatureVerifier::resolve_signature_target_asset(&release, target_name, "tool.tar.gz");

        assert!(matches!(
            selected,
            Some(SignatureTarget::ReleaseAsset(asset)) if asset.name == "checksum.txt"
        ));
    }

    #[test]
    fn verify_minisign_signature_returns_invalid_for_malformed_signature() {
        let keys = vec![MinisignPublicKey {
            id: Some("k1".to_string()),
            key: "RWQx2345invalidbase64".to_string(),
        }];

        let signature = fixture_string("trust/signatures/malformed.minisig");
        let status = verify_minisign_signature(b"payload", &signature, &keys);

        assert!(matches!(
            status,
            SignatureVerificationStatus::InvalidSignature
        ));
    }

    #[test]
    fn verify_minisign_signature_returns_verified_with_matching_key() {
        let bytes = fs::read(fixture_path("trust/signatures/valid-asset.bin")).expect("read asset");

        let signature = fixture_string("trust/signatures/valid-asset.bin.minisig");
        let keys = trusted_key_fixtures("trust/signatures/valid-keys.json");
        let status = verify_minisign_signature(&bytes, &signature, &keys);
        assert!(matches!(
            status,
            SignatureVerificationStatus::Verified {
                key_id: Some(ref id),
                ..
            } if id == "k-good"
        ));

        assert!(matches!(
            verify_minisign_signature(b"modified payload", &signature, &keys),
            SignatureVerificationStatus::InvalidSignature
        ));
    }

    #[tokio::test]
    async fn try_verify_file_returns_missing_signature_when_release_has_no_signature_asset() {
        let root = temp_root("missing-signature");
        fs::create_dir_all(&root).expect("create root");
        let asset_path = root.join("tool.tar.gz");
        fs::write(&asset_path, b"payload").expect("write asset");

        let manager = crate::providers::provider_manager::ProviderManager::new(
            None,
            None,
            None,
            Default::default(),
        )
        .expect("pm");

        let verifier = SignatureVerifier::new(&manager, &root);
        let mut progress: Option<fn(u64, u64)> = None;
        let mut messages = Some(|_: &str| {});
        let mut package_progress: Option<fn(PackageProgressEvent)> = None;

        let status = verifier
            .try_verify_file(
                &asset_path,
                &release_with_assets(vec![]),
                &Provider::Github,
                &TrustedSignatureKeys {
                    minisign_public_keys: vec![MinisignPublicKey {
                        id: Some("k1".to_string()),
                        key: "RWQx2345invalidbase64".to_string(),
                    }],
                    ..Default::default()
                },
                &mut progress,
                &mut messages,
                &mut package_progress,
            )
            .await
            .expect("status");

        assert!(matches!(
            status,
            SignatureVerificationStatus::MissingSignature
        ));

        let _ = fs::remove_dir_all(root);
    }
}
