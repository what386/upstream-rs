use crate::providers::assets::filenames::filesystem_name;
use crate::services::artifact::permission_handler;
use anyhow::{Context, Result, anyhow};
use std::fs::{self, File};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::process::Command;

macro_rules! message {
    ($cb:expr, $($arg:tt)*) => {{
        if let Some(cb) = $cb.as_mut() {
            cb(&format!($($arg)*));
        }
    }};
}

pub struct AppImageExtractor {
    extract_cache: PathBuf,
}

impl AppImageExtractor {
    pub fn new(package_id: &str) -> Result<Self> {
        let temp_dir = std::env::temp_dir();
        let pid = std::process::id();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);

        let mut package_name = filesystem_name(package_id);
        // Leave room in the filename for the process ID and timestamp.
        package_name.truncate(100);
        let extract_cache =
            temp_dir.join(format!("upstream-appimage-{pid}-{package_name}-{nonce}"));

        fs::DirBuilder::new()
            .mode(0o700)
            .create(&extract_cache)
            .with_context(|| {
                format!(
                    "Failed to create AppImage extraction directory '{}'",
                    extract_cache.display()
                )
            })?;
        Ok(Self { extract_cache })
    }

    /// Return the extracted root, which desktop icon and entry preparation share.
    pub async fn extract<H>(
        &self,
        appimage_path: &Path,
        message_callback: &mut Option<H>,
    ) -> Result<PathBuf>
    where
        H: FnMut(&str),
    {
        let extract_path = &self.extract_cache;
        let squashfs_root = extract_path.join("squashfs-root");
        if squashfs_root.is_dir() {
            message!(message_callback, "Using cached AppImage extraction");
            return Ok(squashfs_root);
        }

        let temp_appimage = extract_path.join("appimage");
        fs::copy(appimage_path, &temp_appimage)?;
        permission_handler::make_executable(&temp_appimage)?;

        message!(message_callback, "Extracting AppImage ...");

        let status = Command::new(&temp_appimage)
            .arg("--appimage-extract")
            .current_dir(extract_path)
            .stdout(File::open("/dev/null")?)
            .stderr(File::open("/dev/null")?)
            .status()
            .await?;

        // Clean up the copied appimage — we only needed it to run the extract.
        let _ = fs::remove_file(&temp_appimage);

        if !status.success() {
            let _ = fs::remove_dir_all(&squashfs_root);
            return Err(anyhow!("AppImage extraction failed with status {}", status));
        }

        if !squashfs_root.exists() {
            return Err(anyhow!("Extraction completed but squashfs-root not found"));
        }

        message!(message_callback, "AppImage extracted");
        Ok(squashfs_root)
    }
}

impl Drop for AppImageExtractor {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.extract_cache);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropping_another_extractor_does_not_interrupt_extraction() {
        let first = AppImageExtractor::new("github:owner/tool").unwrap();
        let first_cache = first.extract_cache.clone();
        let second = AppImageExtractor::new("github:other-owner/tool").unwrap();
        let appimage = second.extract_cache.join("test.AppImage");
        fs::write(&appimage, "#!/bin/sh\nmkdir squashfs-root\n").unwrap();

        // Drop the first extractor after the second copies the AppImage, just
        // before it launches the extraction subprocess.
        let mut first = Some(first);
        let mut on_message = Some(|_: &str| drop(first.take()));
        let extracted = second.extract(&appimage, &mut on_message).await.unwrap();

        assert!(!first_cache.exists());
        assert!(extracted.is_dir());
        fs::remove_file(&appimage).unwrap();
        assert_eq!(
            second.extract(&appimage, &mut on_message).await.unwrap(),
            extracted
        );

        drop(second);
        assert!(!extracted.exists());
    }

    #[test]
    fn overlapping_extractions_for_the_same_package_own_separate_directories() {
        let first = AppImageExtractor::new("github:owner/repeated").unwrap();
        let second = AppImageExtractor::new("github:owner/repeated").unwrap();

        drop(first);
        assert!(second.extract_cache.is_dir());
    }
}
