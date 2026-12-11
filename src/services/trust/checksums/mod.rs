mod assets;
mod hashing;
mod manifest;
mod matrix;
#[cfg(test)]
mod tests;

pub use assets::is_checksum_asset_name;
pub(crate) use hashing::verify_downloaded_asset;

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
    Blake3,
}

#[derive(Clone)]
struct ChecksumEntry {
    algo: HashAlgo,
    filename: String,
    digest: String,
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

        for (checksum, is_sidecar) in assets::checksum_assets(release, asset_filename) {
            let path = self
                .provider_manager
                .download_asset(checksum, provider, self.download_cache, dl_progress)
                .await?;

            let contents = read_utf8_or_utf16(&path)?;
            let mut entries = manifest::parse_checksums(&contents);
            if entries.is_empty() && matrix::looks_like_matrix_manifest(&contents) {
                let order_path = self.try_download_checksum_order(release, provider, dl_progress)
                    .await?
                    .ok_or_else(|| anyhow!(
                        "Checksum file '{}' uses a matrix format but release does not expose 'checksums_hashes_order'",
                        checksum.name
                    ))?;

                let order_contents = read_utf8_or_utf16(&order_path)?;
                entries = matrix::parse_matrix_checksums(&contents, &order_contents)?;
            }

            let Some(entry) = matching_entry(&entries, asset_filename, is_sidecar) else {
                if is_sidecar {
                    return Err(anyhow!(
                        "No checksum found for asset '{}' in '{}'",
                        asset_filename,
                        checksum.name
                    ));
                }

                continue;
            };

            verify_entry(asset_path, asset_filename, entry, checksum_progress).await?;
            tracing::debug!(asset = %asset_path.display(), checksum_file = %checksum.name, "Checksum verified");
            return Ok(ChecksumVerificationResult::Verified(
                VerifiedChecksumAsset {
                    name: checksum.name.clone(),
                    path,
                },
            ));
        }

        Ok(ChecksumVerificationResult::Missing)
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

pub(super) async fn verify_signed_manifest(
    asset_path: &Path,
    verified_bytes: Vec<u8>,
) -> Result<()> {
    let contents = crate::utils::filesystem::decode_utf8_or_utf16(verified_bytes)?;
    let entries = manifest::parse_checksums(&contents);
    // Only the manifest contents are signed. A bare digest authenticates no filename.
    let filename = asset_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("Invalid asset filename"))?;

    anyhow::ensure!(!entries.is_empty(), "Checksum file is empty or invalid");
    let entry = matching_entry(&entries, filename, false).ok_or_else(|| {
        anyhow!(
            "No checksum found for asset '{}' in checksum file",
            filename
        )
    })?;

    verify_entry(asset_path, filename, entry, &mut None::<fn(u64, u64)>).await
}

fn matching_entry<'a>(
    entries: &'a [ChecksumEntry],
    asset_filename: &str,
    allow_bare_hash: bool,
) -> Option<&'a ChecksumEntry> {
    if allow_bare_hash
        && let [entry] = entries
        && entry.filename.is_empty()
    {
        return Some(entry);
    }

    entries
        .iter()
        .find(|entry| entry.filename == asset_filename)
        .or_else(|| {
            entries.iter().find(|entry| {
                Path::new(&entry.filename)
                    .file_name()
                    .and_then(|name| name.to_str())
                    == Some(asset_filename)
            })
        })
}

async fn verify_entry<C>(
    asset_path: &Path,
    asset_filename: &str,
    entry: &ChecksumEntry,
    checksum_progress: &mut Option<C>,
) -> Result<()>
where
    C: FnMut(u64, u64),
{
    let started = Instant::now();
    if hashing::verify_checksum_async(asset_path, entry, checksum_progress).await? {
        tracing::debug!(asset = %asset_path.display(), elapsed_ms = started.elapsed().as_millis() as u64, "Asset digest matched");
        return Ok(());
    }

    Err(anyhow!("Checksum mismatch for asset '{}'", asset_filename))
}
