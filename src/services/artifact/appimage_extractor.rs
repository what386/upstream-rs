use super::compression_handler::{reject_symlink_components, safe_join_extract_path};
use crate::models::artifact::AppImageNode;
use crate::providers::assets::filenames::filesystem_name;
use crate::{application::cancellation, models::artifact::AppImage};
use anyhow::{Context, Result};
use backhand::InnerNode;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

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

    /// Return the extracted root and report uncompressed bytes written, if requested.
    pub fn extract<H>(
        &self,
        appimage_path: &Path,
        message_callback: &mut Option<H>,
        progress: Option<&mut dyn FnMut(u64, u64)>,
    ) -> Result<PathBuf>
    where
        H: FnMut(&str),
    {
        Self::extract_to(
            appimage_path,
            &self.extract_cache.join("squashfs-root"),
            |image| {
                Ok(image
                    .files()
                    .map(|node| (node.fullpath.clone(), node))
                    .collect())
            },
            message_callback,
            progress,
        )
    }

    pub(crate) fn integration_root(&self) -> PathBuf {
        self.extract_cache.join("integration")
    }

    pub(crate) fn extract_to<H>(
        appimage_path: &Path,
        destination: &Path,
        select: impl for<'a> FnOnce(&'a AppImage) -> Result<Vec<(PathBuf, &'a AppImageNode)>>,
        message_callback: &mut Option<H>,
        progress: Option<&mut dyn FnMut(u64, u64)>,
    ) -> Result<PathBuf>
    where
        H: FnMut(&str),
    {
        if destination.is_dir() {
            message!(message_callback, "Using cached AppImage extraction");
            return Ok(destination.to_path_buf());
        }

        message!(message_callback, "Extracting AppImage ...");
        let pending = destination.with_extension("extracting");
        fs::create_dir(&pending)?;
        let result = extract_squashfs(appimage_path, &pending, select, progress)
            .and_then(|()| fs::rename(&pending, destination).map_err(Into::into));

        if let Err(error) = result {
            let _ = fs::remove_dir_all(&pending);
            return Err(error)
                .with_context(|| format!("Could not extract '{}'", appimage_path.display()));
        }

        message!(message_callback, "AppImage extracted");
        Ok(destination.to_path_buf())
    }
}

fn extract_squashfs(
    appimage_path: &Path,
    root: &Path,
    select: impl for<'a> FnOnce(&'a AppImage) -> Result<Vec<(PathBuf, &'a AppImageNode)>>,
    mut progress: Option<&mut dyn FnMut(u64, u64)>,
) -> Result<()> {
    cancellation::check()?;
    let image = AppImage::open(appimage_path)?;

    let entries = select(&image)?;
    let total = entries
        .iter()
        .filter_map(|(_, node)| match &node.inner {
            InnerNode::File(file) => Some(file.file_len() as u64),
            _ => None,
        })
        .try_fold(0_u64, u64::checked_add)
        .context("AppImage uncompressed size overflows")?;

    if let Some(callback) = progress.as_mut() {
        callback(0, total);
    }

    let mut written = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    let mut links = Vec::new();
    for (path, node) in entries {
        cancellation::check()?;
        let path = safe_join_extract_path(root, path.strip_prefix("/")?)?;
        match &node.inner {
            InnerNode::Dir(_) => fs::create_dir_all(&path)?,
            InnerNode::File(file) => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }

                let mut output = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600 | (u32::from(node.header.permissions) & 0o777))
                    .open(&path)
                    .with_context(|| format!("Could not create '{}'", path.display()))?;

                let mut input = image.read_file(file)?;
                let size = file.file_len() as u64;
                let start = written;
                while written - start < size {
                    cancellation::check()?;
                    let count = (size - (written - start)).min(buffer.len() as u64) as usize;
                    input.read_exact(&mut buffer[..count])?;
                    output.write_all(&buffer[..count])?;
                    written += count as u64;
                    if let Some(callback) = progress.as_mut() {
                        callback(written, total);
                    }
                }
            }
            InnerNode::Symlink(link) if !link.link.is_absolute() => links.push((path, &link.link)),
            _ => {}
        }
    }

    // Restore links after writing files so no output file can traverse an archive link.
    let canonical_root = root.canonicalize()?;
    for (path, target) in &links {
        cancellation::check()?;
        reject_symlink_components(root, path)?;
        symlink(target, path)?;
    }

    for (path, _) in links {
        if !path
            .canonicalize()
            .is_ok_and(|target| target.starts_with(&canonical_root))
        {
            fs::remove_file(path)?;
        }
    }

    Ok(())
}

impl Drop for AppImageExtractor {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.extract_cache);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::integration::AppImageResources;
    use backhand::{FilesystemWriter, NodeHeader};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn extracts_without_execution_and_reports_uncompressed_bytes() {
        let first = AppImageExtractor::new("github:owner/tool").unwrap();
        let first_cache = first.extract_cache.clone();
        let second = AppImageExtractor::new("github:other-owner/tool").unwrap();
        let appimage = second.extract_cache.join("test.AppImage");
        fs::write(&appimage, b"Not an AppImage").unwrap();
        let error = second
            .extract(&appimage, &mut None::<fn(&str)>, None)
            .unwrap_err();

        assert!(format!("{error:#}").contains("Truncated ELF header"));
        assert!(
            !second
                .extract_cache
                .join("squashfs-root.extracting")
                .exists()
        );

        let mut elf = [0_u8; 128];
        elf[..11].copy_from_slice(b"\x7fELF\x02\x01\x01\x00AI\x02");
        elf[40..48].copy_from_slice(&64_u64.to_le_bytes());
        elf[58..60].copy_from_slice(&64_u16.to_le_bytes());
        elf[60..62].copy_from_slice(&1_u16.to_le_bytes());
        // The minimal ELF prefix cannot be executed. Only its section table and payload are needed.
        fs::write(&appimage, elf).unwrap();

        let executable = NodeHeader::new(0o755, 0, 0, 0);
        let bytes = vec![42; 150_000];
        let desktop = b"[Desktop Entry]\nName=Tool\nTryExec=tool\n";
        let icon = b"fixture icon";
        let unit = b"[Service]\nExecStart=tool\n";
        let completion = b"complete -W option tool\n";
        let mut filesystem = FilesystemWriter::default();
        filesystem.push_dir("/usr", executable).unwrap();
        filesystem
            .push_file(bytes.as_slice(), "/usr/app", executable)
            .unwrap();
        filesystem
            .push_file(bytes.as_slice(), "/usr/screenshot.png", executable)
            .unwrap();
        for (path, data) in [
            ("/tool.desktop", desktop.as_slice()),
            ("/usr/tool.png", icon.as_slice()),
            ("/tool.service", unit.as_slice()),
            ("/tool.bash", completion.as_slice()),
        ] {
            filesystem.push_file(data, path, executable).unwrap();
        }

        filesystem
            .push_symlink("usr/tool.png", "/.DirIcon", executable)
            .unwrap();
        filesystem
            .push_symlink("usr/app", "/AppRun", executable)
            .unwrap();
        filesystem
            .push_symlink("../outside", "/escape", executable)
            .unwrap();
        let outside = second.extract_cache.join("outside");
        fs::write(&outside, b"outside the extraction root").unwrap();
        let mut output = fs::OpenOptions::new().write(true).open(&appimage).unwrap();
        filesystem
            .write_with_offset(&mut output, elf.len() as u64)
            .unwrap();
        drop(output);

        let mut first = Some(first);
        let mut on_message = Some(|_: &str| drop(first.take()));
        let mut progress = Vec::new();
        let extracted = second
            .extract(
                &appimage,
                &mut on_message,
                Some(&mut |done, total| progress.push((done, total))),
            )
            .unwrap();

        assert!(!first_cache.exists());
        assert_eq!(fs::read(extracted.join("AppRun")).unwrap(), bytes);
        let permissions = fs::metadata(extracted.join("AppRun"))
            .unwrap()
            .permissions();

        assert_ne!(permissions.mode() & 0o100, 0);
        assert!(fs::symlink_metadata(extracted.join("escape")).is_err());
        assert_eq!(fs::read(outside).unwrap(), b"outside the extraction root");
        let full_size =
            (bytes.len() * 2 + desktop.len() + icon.len() + unit.len() + completion.len()) as u64;

        assert_eq!(progress.first(), Some(&(0, full_size)));
        assert_eq!(progress.last(), Some(&(full_size, full_size)));
        assert!(progress.len() > 2);
        assert!(
            progress
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0 && pair[0].1 == pair[1].1)
        );

        let resources = AppImageResources {
            executable_name: "tool",
            icon: true,
            completions: false,
            units: true,
        };

        let mut progress = Vec::new();
        let staged = AppImageExtractor::extract_to(
            &appimage,
            &second.integration_root(),
            |image| resources.select(image),
            &mut on_message,
            Some(&mut |done, total| progress.push((done, total))),
        )
        .unwrap();

        assert_eq!(fs::read(staged.join("tool.desktop")).unwrap(), desktop);
        assert_eq!(fs::read(staged.join("appimage-icon.png")).unwrap(), icon);
        assert_eq!(fs::read(staged.join("tool.service")).unwrap(), unit);
        assert!(!staged.join("tool.bash").exists());
        assert!(!staged.join("usr").exists());
        let selected_size = (desktop.len() + icon.len() + unit.len()) as u64;
        assert_eq!(progress.first(), Some(&(0, selected_size)));
        assert_eq!(progress.last(), Some(&(selected_size, selected_size)));

        fs::remove_file(&appimage).unwrap();
        assert_eq!(
            second.extract(&appimage, &mut on_message, None).unwrap(),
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
