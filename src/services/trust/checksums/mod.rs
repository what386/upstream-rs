mod assets;
mod hashing;
mod manifest;
mod matrix;
#[cfg(test)]
mod tests;

pub use assets::is_checksum_asset_name;
pub(crate) use hashing::verify_expected_sha256;

use crate::{
    models::{common::enums::Provider, provider::Release},
    providers::provider_manager::ProviderManager,
    utils::filesystem::read_utf8_or_utf16,
};
use anyhow::{Result, anyhow};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum HashAlgo {
    Sha256,
    Sha512,
}

#[derive(Clone)]
struct ChecksumEntry {
    algo: HashAlgo,
    filename: String,
    digest: String,
}

struct DownloadedChecksumAsset {
    name: String,
    path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct VerifiedChecksumAsset {
    pub name: String,
    pub path: PathBuf,
}

pub enum ChecksumVerificationResult {
    Verified(VerifiedChecksumAsset),
    Missing,
}

pub struct ChecksumVerifier<'a> {
    provider_manager: &'a ProviderManager,
    download_cache: &'a Path,
}

impl<'a> ChecksumVerifier<'a> {
    pub fn new(provider_manager: &'a ProviderManager, download_cache: &'a Path) -> Self {
        Self {
            provider_manager,
            download_cache,
        }
    }

    pub async fn try_verify_file<F, C>(
        &self,
        asset_path: &Path,
        release: &Release,
        provider: &Provider,
        dl_progress: &mut Option<F>,
        checksum_progress: &mut Option<C>,
    ) -> Result<ChecksumVerificationResult>
    where
        F: FnMut(u64, u64),
        C: FnMut(u64, u64),
    {
        let asset_filename = asset_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| anyhow!("Invalid asset filename"))?;

        // Try to download the checksum file
        let Some(checksum_path) = self
            .try_download_checksum(release, asset_filename, provider, dl_progress)
            .await?
        else {
            return Ok(ChecksumVerificationResult::Missing);
        };

        // Read and parse the checksum file
        let contents = read_utf8_or_utf16(&checksum_path.path)?;
        let mut entries = manifest::parse_checksums(&contents);

        if entries.is_empty() && matrix::looks_like_matrix_manifest(&contents) {
            let order_path = self
                .try_download_checksum_order(release, provider, dl_progress)
                .await?
                .ok_or_else(|| {
                    anyhow!(
                        "Checksum file '{}' uses a matrix format but release does not expose 'checksums_hashes_order'",
                        checksum_path.name
                    )
                })?;

            let order_contents = read_utf8_or_utf16(&order_path)?;
            entries = matrix::parse_matrix_checksums(&contents, &order_contents)?;
        }

        if entries.is_empty() {
            return Err(anyhow!("Checksum file is empty or invalid"));
        }

        let checksum_entry = if entries.len() == 1 && entries[0].filename.is_empty() {
            // Bare hash file - assume it's for the asset we're verifying
            &entries[0]
        } else {
            // Standard multi-entry checksum file
            entries
                .iter()
                .find(|entry| entry.filename == asset_filename)
                .or_else(|| {
                    // If exact match not found, try matching just the basename
                    entries.iter().find(|entry| {
                        Path::new(&entry.filename)
                            .file_name()
                            .and_then(|n| n.to_str())
                            == Some(asset_filename)
                    })
                })
                .ok_or_else(|| {
                    anyhow!(
                        "No checksum found for asset '{}' in checksum file",
                        asset_filename
                    )
                })?
        };

        let started = Instant::now();
        if hashing::verify_checksum_async(asset_path, checksum_entry, checksum_progress).await? {
            let algorithm = match checksum_entry.algo {
                HashAlgo::Sha256 => "sha256",
                HashAlgo::Sha512 => "sha512",
            };

            tracing::debug!(asset = %asset_path.display(), checksum_file = %checksum_path.name, algorithm, elapsed_ms = started.elapsed().as_millis() as u64, "Checksum verified");
            return Ok(ChecksumVerificationResult::Verified(
                VerifiedChecksumAsset {
                    name: checksum_path.name,
                    path: checksum_path.path,
                },
            ));
        }

        Err(anyhow!("Checksum mismatch for asset '{}'", asset_filename))
    }

    /// Locate and download a checksum asset, if the release exposes one.
    async fn try_download_checksum<F>(
        &self,
        release: &Release,
        asset_name: &str,
        provider: &Provider,
        dl_progress: &mut Option<F>,
    ) -> Result<Option<DownloadedChecksumAsset>>
    where
        F: FnMut(u64, u64),
    {
        let checksum_asset = assets::find_checksum_asset(release, asset_name);

        let Some(asset) = checksum_asset else {
            return Ok(None); // no checksum advertised
        };

        // If this fails, it's a real error
        let path = self
            .provider_manager
            .download_asset(asset, provider, self.download_cache, dl_progress)
            .await?;

        Ok(Some(DownloadedChecksumAsset {
            name: asset.name.clone(),
            path,
        }))
    }

    async fn try_download_checksum_order<F>(
        &self,
        release: &Release,
        provider: &Provider,
        dl_progress: &mut Option<F>,
    ) -> Result<Option<PathBuf>>
    where
        F: FnMut(u64, u64),
    {
        let Some(asset) = assets::find_checksum_order_asset(release) else {
            return Ok(None);
        };

        let path = self
            .provider_manager
            .download_asset(asset, provider, self.download_cache, dl_progress)
            .await?;

        Ok(Some(path))
    }
}
