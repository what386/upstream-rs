use anyhow::{Context, Result, bail, ensure};
use std::{fs, path::Path};

use crate::{
    models::{
        provider::{
            Asset, Release,
            asset::{DotSlashChecksum, DotSlashHash},
        },
        upstream::Package,
    },
    providers::provider_manager::ProviderManager,
    services::{artifact::dotslash_parser, packaging::installer::package_cache_key},
};

/// Resolves which asset from a release should be installed for a package,
/// including DotSlash descriptor resolution before falling back to the
/// provider's normal "best match" heuristic.
pub struct AssetSelector<'a> {
    provider_manager: &'a ProviderManager,
    download_cache: &'a Path,
}

impl<'a> AssetSelector<'a> {
    pub fn new(provider_manager: &'a ProviderManager, download_cache: &'a Path) -> Self {
        Self {
            provider_manager,
            download_cache,
        }
    }

    pub async fn select_asset<H>(
        &self,
        package: &Package,
        release: &Release,
        message_callback: Option<&mut H>,
    ) -> Result<Asset>
    where
        H: FnMut(&str),
    {
        if let Some(descriptor) = dotslash_parser::find_asset(release, package)
            && let Some(asset) = self
                .resolve_descriptor(package, descriptor, message_callback)
                .await?
        {
            return Ok(asset);
        }

        self.find_recommended_asset(release, package)
            .context(format!(
                "Could not find a compatible asset for '{}' (filetype: {:?}, arch: detected automatically)",
                package.id, package.filetype
            ))
    }

    fn find_recommended_asset(&self, release: &Release, package: &Package) -> Result<Asset> {
        let mut filtered_release = release.clone();
        filtered_release
            .assets
            .retain(|asset| !dotslash_parser::is_asset(&asset.name, package));

        self.provider_manager
            .find_recommended_asset(&filtered_release, package)
    }

    pub async fn resolve_selected_asset<H>(
        &self,
        package: &Package,
        asset: &Asset,
        message_callback: Option<&mut H>,
    ) -> Result<Asset>
    where
        H: FnMut(&str),
    {
        if dotslash_parser::is_asset(&asset.name, package)
            && let Some(payload) = self
                .resolve_descriptor(package, asset, message_callback)
                .await?
        {
            return Ok(payload);
        }
        Ok(asset.clone())
    }

    async fn resolve_descriptor<H>(
        &self,
        package: &Package,
        descriptor: &Asset,
        mut message_callback: Option<&mut H>,
    ) -> Result<Option<Asset>>
    where
        H: FnMut(&str),
    {
        if package.exclude_pattern.match_ratio(&descriptor.name) > 0.0 {
            return Ok(None);
        }
        if let Some(cb) = message_callback.as_mut() {
            cb(&format!(
                "Inspecting DotSlash descriptor '{}'",
                descriptor.name
            ));
        }

        let cache_key = format!("{}-dotslash", package_cache_key(&package.id));
        let descriptor_cache = self.download_cache.join(cache_key);
        let mut no_progress: Option<fn(u64, u64)> = None;
        let descriptor_path = self
            .provider_manager
            .download_asset(
                descriptor,
                &package.provider,
                &descriptor_cache,
                &mut no_progress,
            )
            .await
            .context(format!(
                "Failed to download DotSlash descriptor '{}'",
                descriptor.name
            ))?;

        let Ok(contents) = fs::read_to_string(&descriptor_path) else {
            return Ok(None);
        };

        let Ok(selected) = dotslash_parser::select_asset(&contents) else {
            return Ok(None);
        };
        if package.exclude_pattern.match_ratio(&selected.filename) > 0.0 {
            return Ok(None);
        }

        if let Some(cb) = message_callback.as_mut() {
            cb(&format!(
                "Resolved DotSlash asset '{}' for '{}'",
                selected.filename, selected.platform.key
            ));
        }

        // Leave the download URL credential-free even if it points back to the forge.
        let hash = match selected.hash.as_str() {
            "sha256" => DotSlashHash::Sha256,
            "blake3" => DotSlashHash::Blake3,
            hash => bail!("Unsupported DotSlash hash algorithm '{hash}'"),
        };
        ensure!(
            selected.digest.len() == 64
                && selected.digest.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid DotSlash digest for '{}'",
            selected.filename
        );
        let mut asset = Asset::with_filetype(
            selected.url,
            descriptor.id,
            selected.filename,
            selected.size,
            descriptor.created_at,
            selected.filetype,
        );
        asset.dotslash_checksum = Some(DotSlashChecksum {
            hash,
            digest: selected.digest,
        });
        Ok(Some(asset))
    }
}
