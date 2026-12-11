use super::compression_handler::{reject_symlink_components, safe_join_extract_path};
use crate::application::cancellation;
use crate::providers::assets::filenames::filesystem_name;
use anyhow::{Context, Result, bail, ensure};
use backhand::{FilesystemReader, InnerNode};
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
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
        let squashfs_root = self.extract_cache.join("squashfs-root");
        if squashfs_root.is_dir() {
            message!(message_callback, "Using cached AppImage extraction");
            return Ok(squashfs_root);
        }

        message!(message_callback, "Extracting AppImage ...");
        let pending = self.extract_cache.join("extracting");
        fs::create_dir(&pending)?;
        let result = extract_squashfs(appimage_path, &pending, progress)
            .and_then(|()| fs::rename(&pending, &squashfs_root).map_err(Into::into));
        if let Err(error) = result {
            let _ = fs::remove_dir_all(&pending);
            return Err(error)
                .with_context(|| format!("Could not extract '{}'", appimage_path.display()));
        }

        message!(message_callback, "AppImage extracted");
        Ok(squashfs_root)
    }
}

fn extract_squashfs(
    appimage_path: &Path,
    root: &Path,
    mut progress: Option<&mut dyn FnMut(u64, u64)>,
) -> Result<()> {
    cancellation::check()?;
    let mut input = BufReader::new(File::open(appimage_path)?);
    let offset = squashfs_offset(&mut input)?;
    let filesystem = FilesystemReader::from_reader_with_offset(input, offset)
        .context("Could not read the embedded SquashFS filesystem")?;

    let total = filesystem
        .files()
        .filter_map(|node| match &node.inner {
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
    for node in filesystem.files() {
        cancellation::check()?;
        let path = safe_join_extract_path(root, node.fullpath.strip_prefix("/")?)?;
        match &node.inner {
            InnerNode::Dir(_) => fs::create_dir_all(&path)?,
            InnerNode::File(file) => {
                let mut output = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600 | (u32::from(node.header.permissions) & 0o777))
                    .open(&path)
                    .with_context(|| format!("Could not create '{}'", path.display()))?;
                let mut input = filesystem.file(file).reader_checked()?;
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

fn squashfs_offset(input: &mut (impl Read + Seek)) -> Result<u64> {
    let file_size = input.seek(SeekFrom::End(0))?;
    input.rewind()?;

    let mut header = [0_u8; 64];
    input
        .read_exact(&mut header[..16])
        .context("Truncated ELF header")?;
    ensure!(
        &header[..4] == b"\x7fELF",
        "AppImage does not start with an ELF header"
    );
    if &header[8..11] == b"AI\x01" {
        bail!("Type 1 AppImages use ISO 9660 and cannot be extracted by the SquashFS reader");
    }
    ensure!(
        &header[8..11] == b"AI\x02",
        "Missing Type 2 AppImage signature"
    );
    let big_endian = match header[5] {
        1 => false,
        2 => true,
        _ => bail!("Invalid AppImage ELF byte order"),
    };

    let (header_size, section_table, entry_size, count, section_size, file_offset, file_length) =
        match header[4] {
            1 => (52, 32..36, 46..48, 48..50, 40, 16..20, 20..24),
            2 => (64, 40..48, 58..60, 60..62, 64, 24..32, 32..40),
            _ => bail!("Invalid AppImage ELF class"),
        };
    input.read_exact(&mut header[16..header_size])?;
    let read_int = |bytes: &[u8]| {
        if big_endian {
            bytes
                .iter()
                .fold(0_u64, |value, &byte| value << 8 | u64::from(byte))
        } else {
            bytes
                .iter()
                .rev()
                .fold(0_u64, |value, &byte| value << 8 | u64::from(byte))
        }
    };
    let table_start = read_int(&header[section_table]);
    let entry_size = read_int(&header[entry_size]);
    ensure!(
        table_start >= header_size as u64 && entry_size == section_size,
        "Invalid ELF section table"
    );
    let mut count = read_int(&header[count]);
    let mut section = [0_u8; 64];
    if count == 0 {
        // ELF extended numbering stores the section count in section zero.
        input.seek(SeekFrom::Start(table_start))?;
        input.read_exact(&mut section[..entry_size as usize])?;
        count = read_int(&section[file_length.clone()]);
    }
    // The Type 2 runtime appends SquashFS after the section table and file-backed sections.
    let mut end = entry_size
        .checked_mul(count)
        .and_then(|size| table_start.checked_add(size))
        .filter(|&end| count > 0 && end < file_size)
        .context("ELF section table lies outside the AppImage")?;

    input.seek(SeekFrom::Start(table_start))?;
    for _ in 0..count {
        cancellation::check()?;
        input.read_exact(&mut section[..entry_size as usize])?;
        // SHT_NULL and SHT_NOBITS do not occupy bytes in the ELF file.
        if matches!(read_int(&section[4..8]), 0 | 8) {
            continue;
        }
        let section_end = read_int(&section[file_offset.clone()])
            .checked_add(read_int(&section[file_length.clone()]))
            .filter(|&end| end < file_size)
            .context("ELF section lies outside the AppImage")?;
        end = end.max(section_end);
    }

    input.seek(SeekFrom::Start(end))?;
    let mut magic = [0_u8; 4];
    input
        .read_exact(&mut magic)
        .context("Truncated AppImage payload")?;
    ensure!(
        &magic == b"hsqs",
        "AppImage has no SquashFS payload at the end of its ELF runtime"
    );
    Ok(end)
}

impl Drop for AppImageExtractor {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.extract_cache);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert!(!second.extract_cache.join("extracting").exists());

        let mut elf = [0_u8; 128];
        elf[..11].copy_from_slice(b"\x7fELF\x02\x01\x01\x00AI\x02");
        elf[40..48].copy_from_slice(&64_u64.to_le_bytes());
        elf[58..60].copy_from_slice(&64_u16.to_le_bytes());
        elf[60..62].copy_from_slice(&1_u16.to_le_bytes());
        // The minimal ELF prefix cannot be executed. Only its section table and payload are needed.
        fs::write(&appimage, elf).unwrap();

        let executable = NodeHeader::new(0o755, 0, 0, 0);
        let bytes = vec![42; 150_000];
        let mut filesystem = FilesystemWriter::default();
        filesystem.push_dir("/usr", executable).unwrap();
        filesystem
            .push_file(bytes.as_slice(), "/usr/app", executable)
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
        assert_eq!(progress.first(), Some(&(0, bytes.len() as u64)));
        assert_eq!(
            progress.last(),
            Some(&(bytes.len() as u64, bytes.len() as u64))
        );
        assert!(progress.len() > 2);
        assert!(
            progress
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0 && pair[0].1 == pair[1].1)
        );
        fs::remove_file(&appimage).unwrap();
        assert_eq!(
            second.extract(&appimage, &mut on_message, None).unwrap(),
            extracted
        );

        drop(second);
        assert!(!extracted.exists());
    }

    #[test]
    fn elf32_payload_can_follow_a_section_after_the_section_table() {
        let mut image = [0_u8; 180];
        image[..11].copy_from_slice(b"\x7fELF\x01\x02\x01\x00AI\x02");
        image[32..36].copy_from_slice(&52_u32.to_be_bytes());
        image[46..48].copy_from_slice(&40_u16.to_be_bytes());
        image[48..50].copy_from_slice(&2_u16.to_be_bytes());
        image[96..100].copy_from_slice(&1_u32.to_be_bytes());
        image[108..112].copy_from_slice(&132_u32.to_be_bytes());
        image[112..116].copy_from_slice(&44_u32.to_be_bytes());
        image[176..].copy_from_slice(b"hsqs");
        assert_eq!(
            squashfs_offset(&mut std::io::Cursor::new(image)).unwrap(),
            176
        );
    }

    #[test]
    fn overlapping_extractions_for_the_same_package_own_separate_directories() {
        let first = AppImageExtractor::new("github:owner/repeated").unwrap();
        let second = AppImageExtractor::new("github:owner/repeated").unwrap();

        drop(first);
        assert!(second.extract_cache.is_dir());
    }
}
