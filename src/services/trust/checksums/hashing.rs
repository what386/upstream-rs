use super::{ChecksumEntry, HashAlgo};
use crate::application::cancellation;
use crate::models::{artifact::dotslash::DotSlashHash, provider::Asset};
use anyhow::{Context, Result, anyhow};
use std::{fs, path::Path};

/// Verify an expected registry digest using the normal streaming checksum implementation.
fn verify_expected_sha256(path: &Path, digest: &str) -> Result<()> {
    anyhow::ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid expected SHA-256 checksum"
    );

    let entry = ChecksumEntry {
        algo: HashAlgo::Sha256,
        filename: String::new(),
        digest: digest.to_owned(),
    };

    anyhow::ensure!(
        verify_checksum_with_progress(path, &entry, |_, _| {})?,
        "SHA-256 checksum mismatch for '{}'",
        path.display()
    );

    Ok(())
}

pub(crate) async fn verify_downloaded_asset(asset: &Asset, path: &Path) -> Result<()> {
    if let Some(expected) = &asset.expected_sha256 {
        verify_expected_sha256(path, expected)?;
    }

    if let Some(expected) = &asset.dotslash_checksum {
        let actual_size = fs::metadata(path)?.len();
        anyhow::ensure!(
            actual_size == asset.size,
            "DotSlash size mismatch for '{}': expected {} bytes, got {actual_size}",
            asset.name,
            asset.size
        );

        let entry = ChecksumEntry {
            algo: match expected.hash {
                DotSlashHash::Sha256 => HashAlgo::Sha256,
                DotSlashHash::Blake3 => HashAlgo::Blake3,
            },
            filename: asset.name.clone(),
            digest: expected.digest.clone(),
        };

        anyhow::ensure!(
            verify_checksum_async(path, &entry, &mut None::<fn(u64, u64)>).await?,
            "DotSlash digest mismatch for '{}'",
            asset.name
        );
    }

    Ok(())
}

pub(super) async fn verify_checksum_async<C>(
    asset_path: &Path,
    checksum: &ChecksumEntry,
    progress: &mut Option<C>,
) -> Result<bool>
where
    C: FnMut(u64, u64),
{
    let asset_path = asset_path.to_path_buf();
    let checksum = checksum.clone();
    let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut task = tokio::task::spawn_blocking(move || {
        verify_checksum_with_progress(&asset_path, &checksum, |checked, total| {
            let _ = progress_tx.send((checked, total));
        })
    });

    loop {
        tokio::select! {
            result = &mut task => {
                let result = result.context("Checksum worker failed to join")?;
                while let Ok((checked, total)) = progress_rx.try_recv() {
                    if let Some(callback) = progress.as_mut() {
                        callback(checked, total);
                    }
                }
                return result;
            }
            _ = cancellation::cancelled() => {
                // Do not abort spawn_blocking: it cannot stop an already
                // running closure. The worker checks between read buffers
                // and will exit cooperatively; await it before returning.
                let _ = (&mut task).await;
                return Err(cancellation::Cancelled.into());
            }
            update = progress_rx.recv() => {
                let Some((checked, total)) = update else {
                    continue;
                };
                if let Some(callback) = progress.as_mut() {
                    callback(checked, total);
                }
            }
        }
    }
}

fn bytes_to_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }

    out
}

/// Stream-hash an asset and compare it with the expected digest.
pub(super) fn verify_checksum_with_progress<C>(
    asset_path: &Path,
    checksum: &ChecksumEntry,
    mut progress: C,
) -> Result<bool>
where
    C: FnMut(u64, u64),
{
    use std::io::{BufReader, Read};

    if !asset_path.exists() {
        return Err(anyhow!(
            "Asset file does not exist: {}",
            asset_path.display()
        ));
    }

    let file = fs::File::open(asset_path)?;
    let total = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    let mut reader = BufReader::new(file);
    let mut buffer = [0u8; 8192]; // 8KB buffer
    let mut checked = 0;

    let mut stream = |update: &mut dyn FnMut(&[u8])| -> Result<()> {
        loop {
            cancellation::check()?;
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }

            checked += n as u64;
            progress(checked, total);
            update(&buffer[..n]);
        }

        Ok(())
    };

    use sha2::Digest;
    let computed_digest = match checksum.algo {
        HashAlgo::Sha256 => {
            let mut hasher = sha2::Sha256::new();
            stream(&mut |bytes| hasher.update(bytes))?;
            let digest = hasher.finalize();
            bytes_to_lower_hex(digest.as_ref())
        }
        HashAlgo::Sha512 => {
            let mut hasher = sha2::Sha512::new();
            stream(&mut |bytes| hasher.update(bytes))?;
            let digest = hasher.finalize();
            bytes_to_lower_hex(digest.as_ref())
        }
        HashAlgo::Blake3 => {
            let mut hasher = blake3::Hasher::new();
            stream(&mut |bytes| {
                hasher.update(bytes);
            })?;
            hasher.finalize().to_hex().to_string()
        }
    };

    Ok(computed_digest.eq_ignore_ascii_case(&checksum.digest))
}
