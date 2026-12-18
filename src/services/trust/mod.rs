pub mod checksums;
pub mod signatures;

pub use checksums::ChecksumVerifier;
pub use signatures::{
    CosignPublicKey, MinisignPublicKey, SignatureScheme, SignatureVerificationStatus,
    SignatureVerifier, TrustedSignatureKeys,
};

use crate::{
    models::{
        common::enums::{Provider, TrustMode},
        provider::{Asset, Release},
    },
    providers::provider_manager::ProviderManager,
    services::packaging::{PackagePhase, PackageProgressEvent},
};
use anyhow::{Context, Result, anyhow};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

use self::checksums::ChecksumVerificationResult;

#[derive(Debug)]
pub enum ChecksumVerificationStatus {
    NotChecked,
    Verified,
    Missing,
}

pub enum TrustVerificationStatus {
    Skipped,
    Verified {
        checksum: ChecksumVerificationStatus,
        signature: SignatureVerificationStatus,
    },
}

pub struct TrustVerifier<'a> {
    provider_manager: &'a ProviderManager,
    checksum_verifier: ChecksumVerifier<'a>,
    signature_verifier: SignatureVerifier<'a>,
    trust_mode: TrustMode,
    trusted_keys: &'a TrustedSignatureKeys,
}

impl<'a> TrustVerifier<'a> {
    pub fn new(
        provider_manager: &'a ProviderManager,
        download_cache: &'a Path,
        trust_mode: TrustMode,
        trusted_keys: &'a TrustedSignatureKeys,
    ) -> Self {
        Self {
            provider_manager,
            checksum_verifier: ChecksumVerifier::new(provider_manager, download_cache),
            signature_verifier: SignatureVerifier::new(provider_manager, download_cache),
            trust_mode,
            trusted_keys,
        }
    }

    pub(crate) async fn download_verified_asset(
        &self,
        asset: &Asset,
        release: &Release,
        provider: &Provider,
        cache: &Path,
    ) -> Result<PathBuf> {
        let mut no_download_progress = None::<fn(u64, u64)>;
        let path = self
            .provider_manager
            .download_asset(asset, provider, cache, &mut no_download_progress)
            .await?;

        self.verify_file(
            &path,
            release,
            provider,
            &mut no_download_progress,
            &mut None::<fn(&str)>,
            &mut None::<fn(PackageProgressEvent)>,
        )
        .await
        .with_context(|| format!("Failed trust verification for '{}'", asset.name))?;
        Ok(path)
    }

    #[tracing::instrument(level = "debug", skip_all, fields(asset = %asset_path.display(), ?provider, trust_mode = ?self.trust_mode))]
    pub async fn verify_file<F, H, P>(
        &self,
        asset_path: &Path,
        release: &Release,
        provider: &Provider,
        dl_progress: &mut Option<F>,
        message_callback: &mut Option<H>,
        progress_callback: &mut Option<P>,
    ) -> Result<TrustVerificationStatus>
    where
        F: FnMut(u64, u64),
        H: FnMut(&str),
        P: FnMut(PackageProgressEvent),
    {
        let started = Instant::now();
        if self.trust_mode == TrustMode::None {
            tracing::debug!("Trust verification skipped by policy");
            return Ok(TrustVerificationStatus::Skipped);
        }

        tracing::debug!("Trust verification started");
        let checksum_status = if self.should_verify_checksum() {
            let asset_filename = asset_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("downloaded asset");

            let _ = asset_filename;
            if let Some(cb) = progress_callback.as_mut() {
                cb(PackageProgressEvent::Phase(
                    PackagePhase::ChecksummingPackage,
                ));
                let total = std::fs::metadata(asset_path)
                    .map(|metadata| metadata.len())
                    .unwrap_or(0);

                cb(PackageProgressEvent::Checksum { checked: 0, total });
            }

            let mut checksum_progress = Some(|checked: u64, total: u64| {
                if let Some(cb) = progress_callback.as_mut() {
                    cb(PackageProgressEvent::Checksum { checked, total });
                }
            });

            let checksum_result = self
                .checksum_verifier
                .try_verify_file(
                    asset_path,
                    release,
                    provider,
                    dl_progress,
                    &mut checksum_progress,
                )
                .await?;

            match checksum_result {
                ChecksumVerificationResult::Verified(info) => {
                    let _ = info;
                    ChecksumVerificationStatus::Verified
                }
                ChecksumVerificationResult::Missing => ChecksumVerificationStatus::Missing,
            }
        } else {
            ChecksumVerificationStatus::NotChecked
        };

        let signature_status = if self.should_verify_signature()
            || (self.trust_mode == TrustMode::BestEffort
                && SignatureVerifier::has_gpg_candidate(release, asset_path))
        {
            self.signature_verifier
                .try_verify_file(
                    asset_path,
                    release,
                    provider,
                    self.trusted_keys,
                    dl_progress,
                    message_callback,
                    progress_callback,
                )
                .await?
        } else {
            SignatureVerificationStatus::NotChecked
        };

        tracing::debug!(
            ?checksum_status,
            ?signature_status,
            "Trust verification results"
        );

        self.enforce_policy(&checksum_status, &signature_status)?;
        tracing::debug!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            "Trust verification completed"
        );

        Ok(TrustVerificationStatus::Verified {
            checksum: checksum_status,
            signature: signature_status,
        })
    }

    fn should_verify_checksum(&self) -> bool {
        matches!(
            self.trust_mode,
            TrustMode::BestEffort | TrustMode::Checksum | TrustMode::All
        )
    }

    fn should_verify_signature(&self) -> bool {
        match self.trust_mode {
            TrustMode::BestEffort => {
                !self.trusted_keys.minisign_public_keys.is_empty()
                    || !self.trusted_keys.cosign_public_keys.is_empty()
            }
            TrustMode::Signature | TrustMode::All => true,
            _ => false,
        }
    }

    fn enforce_policy(
        &self,
        checksum: &ChecksumVerificationStatus,
        signature: &SignatureVerificationStatus,
    ) -> Result<()> {
        match self.trust_mode {
            TrustMode::None => Ok(()),
            TrustMode::BestEffort => self.enforce_signature_attempt_result(signature),
            TrustMode::Checksum => {
                if !matches!(checksum, ChecksumVerificationStatus::Verified) {
                    return Err(anyhow!(
                        "Checksum is required but no checksum asset was found"
                    ));
                }

                Ok(())
            }
            TrustMode::Signature => {
                if matches!(
                    signature,
                    SignatureVerificationStatus::MissingSignature
                        | SignatureVerificationStatus::NotChecked
                ) {
                    return Err(anyhow!(
                        "Signature is required but no signature asset was found"
                    ));
                }

                self.enforce_signature_attempt_result(signature)?;
                Ok(())
            }
            TrustMode::All => {
                if !matches!(checksum, ChecksumVerificationStatus::Verified) {
                    return Err(anyhow!(
                        "Checksum is required but no checksum asset was found"
                    ));
                }

                if matches!(
                    signature,
                    SignatureVerificationStatus::MissingSignature
                        | SignatureVerificationStatus::NotChecked
                ) {
                    return Err(anyhow!(
                        "Signature is required but no signature asset was found"
                    ));
                }

                self.enforce_signature_attempt_result(signature)?;
                Ok(())
            }
        }
    }

    fn enforce_signature_attempt_result(
        &self,
        signature: &SignatureVerificationStatus,
    ) -> Result<()> {
        match signature {
            SignatureVerificationStatus::Verified { .. }
            | SignatureVerificationStatus::NotChecked
            | SignatureVerificationStatus::MissingSignature => Ok(()),
            SignatureVerificationStatus::InvalidSignature => Err(anyhow!(
                "Signature verification failed: signature is invalid"
            )),
            SignatureVerificationStatus::NoTrustedKeyMatched
                if self.trust_mode == TrustMode::BestEffort =>
            {
                Ok(())
            }
            SignatureVerificationStatus::NoTrustedKeyMatched => Err(anyhow!(
                "Signature verification failed: no configured trusted key matched"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ChecksumVerificationStatus, SignatureVerificationStatus, TrustVerifier};
    use crate::{
        models::common::enums::TrustMode, providers::provider_manager::ProviderManager,
        services::trust::TrustedSignatureKeys,
    };
    use std::path::Path;

    fn with_verifier(mode: TrustMode, assert: impl FnOnce(TrustVerifier<'_>)) {
        let provider_manager =
            ProviderManager::new(None, None, None, Default::default()).expect("provider manager");

        let trusted_keys = TrustedSignatureKeys::default();
        assert(TrustVerifier::new(
            &provider_manager,
            Path::new("/tmp"),
            mode,
            &trusted_keys,
        ));
    }

    #[test]
    fn checksum_mode_only_attempts_checksum_verification() {
        with_verifier(TrustMode::Checksum, |verifier| {
            assert!(verifier.should_verify_checksum());
            assert!(!verifier.should_verify_signature());
        });
    }

    #[test]
    fn signature_mode_only_attempts_signature_verification() {
        with_verifier(TrustMode::Signature, |verifier| {
            assert!(!verifier.should_verify_checksum());
            assert!(verifier.should_verify_signature());
        });
    }

    #[test]
    fn all_requires_both_verifiers_and_best_effort_skips_signatures_without_keys() {
        with_verifier(TrustMode::All, |verifier| {
            assert!(verifier.should_verify_checksum());
            assert!(verifier.should_verify_signature());
        });
        with_verifier(TrustMode::BestEffort, |verifier| {
            assert!(verifier.should_verify_checksum());
            assert!(!verifier.should_verify_signature());
        });
    }

    #[test]
    fn best_effort_tolerates_missing_signers_and_rejects_invalid_signatures() {
        let checksum = ChecksumVerificationStatus::Verified;
        let missing_key = SignatureVerificationStatus::NoTrustedKeyMatched;
        let invalid = SignatureVerificationStatus::InvalidSignature;
        with_verifier(TrustMode::BestEffort, |verifier| {
            assert!(verifier.enforce_policy(&checksum, &missing_key).is_ok());
            assert!(verifier.enforce_policy(&checksum, &invalid).is_err());
        });
        for mode in [TrustMode::Signature, TrustMode::All] {
            with_verifier(mode, |verifier| {
                assert!(verifier.enforce_policy(&checksum, &missing_key).is_err());
                assert!(verifier.enforce_policy(&checksum, &invalid).is_err());
            });
        }
    }
}
