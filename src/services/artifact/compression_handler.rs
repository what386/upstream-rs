use crate::application::cancellation;
use anyhow::{Result, anyhow, ensure};
use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use liblzma::read::XzDecoder;
use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;
use tar::Archive;
use zip::ZipArchive;
use zstd::Decoder as ZstdDecoder;

#[derive(Clone, Copy)]
struct ExtractionLimits {
    entries: usize,
    bytes: u64,
}

const EXTRACTION_LIMITS: ExtractionLimits = ExtractionLimits {
    entries: 250_000,
    bytes: 16 * 1024 * 1024 * 1024,
};

impl ExtractionLimits {
    fn entry_limit_error(self) -> anyhow::Error {
        anyhow!(
            "Archive exceeds the extraction entry limit ({} entries)",
            self.entries
        )
    }

    fn size_limit_error(self) -> anyhow::Error {
        anyhow!(
            "Archive exceeds the extracted size limit ({} bytes)",
            self.bytes
        )
    }

    fn check_entries(self, count: usize) -> Result<()> {
        ensure!(count <= self.entries, self.entry_limit_error());
        Ok(())
    }

    fn reserve_bytes(self, remaining: &mut u64, bytes: u64) -> Result<()> {
        *remaining = remaining
            .checked_sub(bytes)
            .ok_or_else(|| self.size_limit_error())?;
        Ok(())
    }

    fn copy_payload(
        self,
        input: &mut impl Read,
        output: &mut File,
        remaining: &mut u64,
    ) -> Result<()> {
        let copied = io::copy(&mut input.by_ref().take(*remaining), output)?;
        self.reserve_bytes(remaining, copied)?;
        if *remaining == 0 {
            // Distinguish a file that ends exactly at the limit from excess data.
            self.reserve_bytes(remaining, input.read(&mut [0])? as u64)?;
        }

        Ok(())
    }
}

/// Decompress a file into the output folder and return the root path extracted.
///
/// - Single files return the file path
/// - Archives return a directory named after the archive file
/// - Single-directory archives are automatically flattened
pub fn decompress(input: &Path, output: &Path) -> Result<PathBuf> {
    decompress_with_progress(input, output, &mut |_, _| {})
}

/// Decompress an archive while reporting compressed input bytes consumed.
#[tracing::instrument(level = "debug", skip_all, fields(archive = %input.display(), destination = %output.display()))]
pub fn decompress_with_progress(
    input: &Path,
    output: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf> {
    decompress_with_limits(input, output, progress, EXTRACTION_LIMITS)
}

fn decompress_with_limits(
    input: &Path,
    output: &Path,
    progress: &mut dyn FnMut(u64, u64),
    limits: ExtractionLimits,
) -> Result<PathBuf> {
    let started = Instant::now();
    tracing::debug!("Archive extraction started");
    std::fs::create_dir_all(output)?;

    // Create a subdirectory named after the input file (removing extensions)
    // First remove the extension (.gz, .bz2, .zip, etc.)
    let without_ext = input
        .file_stem()
        .ok_or_else(|| anyhow!("Cannot derive archive name"))?;

    // If it ends with .tar, remove that too
    let archive_name = Path::new(without_ext)
        .file_stem()
        .filter(|_| without_ext.to_string_lossy().ends_with(".tar"))
        .unwrap_or(without_ext);

    let extract_dir = output.join(archive_name);

    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    let file_name = input
        .file_name()
        .ok_or_else(|| anyhow!("Invalid archive path: no filename"))?
        .to_string_lossy();

    let name = file_name.to_lowercase();

    // Own a fresh extraction directory so a failed extraction can be removed safely.
    std::fs::create_dir(&extract_dir)?;

    let result = if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        decompress_tar_with(input, &extract_dir, progress, limits, |r| {
            Ok(GzDecoder::new(r))
        })
    } else if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") || name.ends_with(".tbz") {
        decompress_tar_with(input, &extract_dir, progress, limits, |r| {
            Ok(BzDecoder::new(r))
        })
    } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
        decompress_tar_with(input, &extract_dir, progress, limits, |r| {
            Ok(XzDecoder::new(r))
        })
    } else if name.ends_with(".tar.zst") || name.ends_with(".tzst") {
        decompress_tar_with(input, &extract_dir, progress, limits, |r| {
            ZstdDecoder::new(r).map_err(Into::into)
        })
    } else {
        match ext.as_str() {
            "zip" => decompress_zip(input, &extract_dir, progress, limits),
            "gz" => decompress_single(input, &extract_dir, progress, limits, |r| {
                Ok(GzDecoder::new(r))
            }),
            "bz2" => decompress_single(input, &extract_dir, progress, limits, |r| {
                Ok(BzDecoder::new(r))
            }),
            "xz" => decompress_single(input, &extract_dir, progress, limits, |r| {
                Ok(XzDecoder::new(r))
            }),
            "zst" => decompress_single(input, &extract_dir, progress, limits, |r| {
                ZstdDecoder::new(r).map_err(Into::into)
            }),
            "tar" => unpack_tar(input, &extract_dir, progress, limits),
            "7z" => decompress_7z(input, &extract_dir, progress, limits),
            _ => Err(anyhow!("Unsupported format: {}", input.display())),
        }
    };

    if result.is_err()
        && let Err(error) = std::fs::remove_dir_all(&extract_dir)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(path = %extract_dir.display(), %error, "Could not remove incomplete extraction");
    }

    let root = result?;
    tracing::debug!(root = %root.display(), elapsed_ms = started.elapsed().as_millis() as u64, "Archive extracted");
    Ok(root)
}

pub(super) fn safe_join_extract_path(extract_dir: &Path, entry_path: &Path) -> Result<PathBuf> {
    if entry_path.is_absolute() {
        return Err(anyhow!(
            "Archive entry has absolute path '{}'",
            entry_path.display()
        ));
    }

    let mut out = PathBuf::from(extract_dir);
    for component in entry_path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(anyhow!(
                    "Archive entry escapes extraction root: '{}'",
                    entry_path.display()
                ));
            }
        }
    }

    Ok(out)
}

pub(super) fn reject_symlink_components(root: &Path, path: &Path) -> Result<()> {
    let relative = path.strip_prefix(root)?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.is_symlink() => {
                return Err(anyhow!(
                    "Archive path traverses a symbolic link: '{}'",
                    path.display()
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        }
    }

    Ok(())
}

#[cfg(not(windows))]
fn validate_tar_symlinks(root: &Path) -> Result<()> {
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let entry = entry?;
        if !entry.file_type().is_symlink() {
            continue;
        }

        let path = entry.path();
        let target = std::fs::read_link(path)?;
        let mut current = path
            .parent()
            .ok_or_else(|| anyhow!("Archive link has no parent"))?
            .to_path_buf();

        let mut components = target.components().peekable();
        while let Some(component) = components.next() {
            match component {
                Component::CurDir => {}
                Component::Normal(part) => {
                    current.push(part);
                    if components.peek().is_some() {
                        reject_symlink_components(root, &current)?;
                    }
                }
                Component::ParentDir if current != root => {
                    current.pop();
                }
                Component::ParentDir => {
                    return Err(anyhow!(
                        "Archive symlink target escapes extraction root: '{}'",
                        target.display()
                    ));
                }
                Component::RootDir | Component::Prefix(_) => {
                    return Err(anyhow!(
                        "Archive symlink target has absolute path '{}'",
                        target.display()
                    ));
                }
            }
        }
    }

    Ok(())
}

fn unpack_tar_entries<R: Read>(
    archive: &mut Archive<R>,
    extract_dir: &Path,
    limits: ExtractionLimits,
) -> Result<PathBuf> {
    let mut paths = Vec::new();
    let mut remaining = limits.bytes;
    for (index, entry) in archive.entries()?.enumerate() {
        cancellation::check()?;
        limits.check_entries(index + 1)?;
        let mut entry = entry?;
        // The tar reader enforces the entry's length, including the logical size of sparse files.
        limits.reserve_bytes(&mut remaining, entry.size())?;
        let entry_path = entry.path()?;
        let path = safe_join_extract_path(extract_dir, &entry_path)?;
        let entry_type = entry.header().entry_type();
        reject_symlink_components(extract_dir, &path)?;

        if entry_type.is_hard_link() {
            let raw_target = entry.link_name()?.ok_or_else(|| {
                anyhow!("Archive hardlink '{}' has no target", entry_path.display())
            })?;

            let target_path = safe_join_extract_path(extract_dir, &raw_target)?;
            reject_symlink_components(extract_dir, &target_path)?;
            let metadata = std::fs::metadata(&target_path).map_err(|err| {
                anyhow!(
                    "Archive hardlink '{}' target is not available '{}': {}",
                    entry_path.display(),
                    raw_target.display(),
                    err
                )
            })?;

            if !metadata.is_file() {
                return Err(anyhow!(
                    "Archive hardlink '{}' target is not a regular file '{}'",
                    entry_path.display(),
                    raw_target.display()
                ));
            }

            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }

            std::fs::hard_link(&target_path, &path)?;
            paths.push(path);
            continue;
        }

        if entry_type.is_symlink() {
            #[cfg(windows)]
            {
                return Err(anyhow!(
                    "Archive contains unsupported symlink entry '{}'",
                    entry_path.display()
                ));
            }

            #[cfg(not(windows))]
            {
                let raw_target = entry.link_name()?.ok_or_else(|| {
                    anyhow!("Archive symlink '{}' has no target", entry_path.display())
                })?;

                if let Some(parent) = path.parent().filter(|_| path != extract_dir) {
                    std::fs::create_dir_all(parent)?;
                }

                std::os::unix::fs::symlink(&raw_target, &path)?;
                paths.push(path);
                continue;
            }
        }

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        entry.unpack(&path)?;
        paths.push(path);
    }

    #[cfg(not(windows))]
    validate_tar_symlinks(extract_dir)?;
    let root = common_root(&paths, extract_dir)?;
    #[cfg(not(windows))]
    validate_tar_symlinks(&root)?;
    Ok(root)
}

// ---------------- ZIP ----------------

fn decompress_zip(
    input: &Path,
    extract_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
    limits: ExtractionLimits,
) -> Result<PathBuf> {
    let file = progress_reader(input, progress)?;
    let mut archive = ZipArchive::new(file)?;
    limits.check_entries(archive.len())?;
    let mut paths = Vec::new();
    let mut remaining = limits.bytes;
    for i in 0..archive.len() {
        cancellation::check()?;
        let mut file = archive.by_index(i)?;
        let name = file.name()?;
        let out_path = safe_join_extract_path(extract_dir, Path::new(name.as_ref()))?;
        if file.is_dir() {
            std::fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }

            let mut out = File::create(&out_path)?;
            limits.copy_payload(&mut file, &mut out, &mut remaining)?;
            restore_zip_permissions(&file, &out_path)?;
            paths.push(out_path);
        }
    }

    common_root(&paths, extract_dir)
}

#[cfg(unix)]
fn restore_zip_permissions<R: Read + ?Sized>(
    file: &zip::read::ZipFile<'_, R>,
    path: &Path,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if let Some(mode) = file.unix_mode() {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o7777))?;
    }

    Ok(())
}

#[cfg(not(unix))]
fn restore_zip_permissions<R: Read + ?Sized>(
    _file: &zip::read::ZipFile<'_, R>,
    _path: &Path,
) -> Result<()> {
    Ok(())
}

// ---------------- 7Z ----------------

fn decompress_7z(
    input: &Path,
    extract_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
    limits: ExtractionLimits,
) -> Result<PathBuf> {
    let total = input.metadata()?.len();
    progress(0, total);
    let mut paths = Vec::new();
    let seven_zip_limits = sevenz_rust2::ExtractLimits::new()
        .max_total_size(limits.bytes)
        .max_entries(limits.entries);

    sevenz_rust2::decompress_with_extract_fn_and_limits(
        File::open(input)?,
        extract_dir,
        seven_zip_limits,
        |entry, reader, _dest| {
            cancellation::check()
                .map_err(|err| sevenz_rust2::Error::Other(Cow::Owned(err.to_string())))?;
            let out_path = safe_join_extract_path(extract_dir, Path::new(entry.name()))
                .map_err(|err| sevenz_rust2::Error::Other(Cow::Owned(err.to_string())))?;

            let extracted = sevenz_rust2::default_entry_extract_fn(entry, reader, &out_path)?;
            if extracted && !entry.is_directory() {
                paths.push(out_path);
            }

            Ok(extracted)
        },
    )
    .map_err(|error| match error {
        sevenz_rust2::Error::EntryLimitExceeded { .. } => limits.entry_limit_error(),
        sevenz_rust2::Error::TotalSizeLimitExceeded { .. } => limits.size_limit_error(),
        error => error.into(),
    })?;
    progress(total, total);
    common_root(&paths, extract_dir)
}

// ---------------- TAR ----------------

fn unpack_tar(
    input: &Path,
    extract_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
    limits: ExtractionLimits,
) -> Result<PathBuf> {
    let file = progress_reader(input, progress)?;
    let mut archive = Archive::new(file);
    unpack_tar_entries(&mut archive, extract_dir, limits)
}

/// Wraps a progress-tracked file reader in a decoder and unpacks it as a tar
/// archive. Shared by all `tar.*` variants (gz/bz2/xz/zst) — only the decoder
/// construction differs between them.
fn decompress_tar_with<'p, D: Read>(
    input: &Path,
    extract_dir: &Path,
    progress: &'p mut dyn FnMut(u64, u64),
    limits: ExtractionLimits,
    make_decoder: impl FnOnce(ProgressReader<'p, File>) -> Result<D>,
) -> Result<PathBuf> {
    let file = progress_reader(input, progress)?;
    let tar = make_decoder(file)?;
    let mut archive = Archive::new(tar);
    unpack_tar_entries(&mut archive, extract_dir, limits)
}

/// Wraps a progress-tracked file reader in a decoder and streams it out to a
/// single output file named after the input's stem. Shared by all single-file
/// variants (gz/bz2/xz/zst) — only the decoder construction differs.
fn decompress_single<'p, D: Read>(
    input: &Path,
    extract_dir: &Path,
    progress: &'p mut dyn FnMut(u64, u64),
    limits: ExtractionLimits,
    make_decoder: impl FnOnce(ProgressReader<'p, File>) -> Result<D>,
) -> Result<PathBuf> {
    limits.check_entries(1)?;
    let file = progress_reader(input, progress)?;
    let mut decoder = make_decoder(file)?;
    let out_name = input
        .file_stem()
        .ok_or_else(|| anyhow!("Cannot derive output name"))?;

    let out_path = extract_dir.join(out_name);
    let mut out = File::create(&out_path)?;
    let mut remaining = limits.bytes;
    limits.copy_payload(&mut decoder, &mut out, &mut remaining)?;
    Ok(out_path)
}

struct ProgressReader<'a, R> {
    reader: R,
    read: u64,
    total: u64,
    progress: &'a mut dyn FnMut(u64, u64),
}

impl<'a, R> ProgressReader<'a, R> {
    fn new(reader: R, total: u64, progress: &'a mut dyn FnMut(u64, u64)) -> Self {
        Self {
            reader,
            read: 0,
            total,
            progress,
        }
    }
}

fn progress_reader<'a>(
    input: &Path,
    progress: &'a mut dyn FnMut(u64, u64),
) -> Result<ProgressReader<'a, File>> {
    let total = input.metadata()?.len();
    Ok(ProgressReader::new(File::open(input)?, total, progress))
}

impl<R: Read> Read for ProgressReader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if cancellation::is_requested() {
            return Err(io::Error::other(cancellation::Cancelled));
        }

        let count = self.reader.read(buffer)?;
        self.read = self.read.saturating_add(count as u64);
        (self.progress)(self.read, self.total);
        Ok(count)
    }
}

impl<R: Seek> Seek for ProgressReader<'_, R> {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        let offset = self.reader.seek(position)?;
        self.read = offset;
        (self.progress)(self.read, self.total);
        Ok(offset)
    }
}

/// Determine the root directory of extracted paths and flatten if needed
/// If archive contains a single top-level directory, move its contents up and return extract_dir
/// Otherwise, return extract_dir as-is
fn common_root(paths: &[PathBuf], extract_dir: &Path) -> Result<PathBuf> {
    if paths.is_empty() {
        return Ok(extract_dir.to_path_buf());
    }

    // Collect all top-level entries (immediate children of extract_dir)
    let mut top_level_entries: std::collections::HashSet<PathBuf> =
        std::collections::HashSet::new();

    for path in paths {
        if let Ok(relative) = path.strip_prefix(extract_dir)
            && let Some(first_component) = relative.components().next()
            && !super::is_appledouble_sidecar(first_component.as_os_str())
        {
            top_level_entries.insert(extract_dir.join(first_component.as_os_str()));
        }
    }

    // If there's exactly one top-level entry and it's a directory, flatten it
    if top_level_entries.len() == 1 {
        let Some(single_dir) = top_level_entries.into_iter().next() else {
            return Ok(extract_dir.to_path_buf());
        };

        if std::fs::symlink_metadata(&single_dir)?.is_dir() {
            let entries = std::fs::read_dir(&single_dir)?.collect::<std::io::Result<Vec<_>>>()?;
            // Preserve the layout when flattening would overwrite an existing path,
            // including the parent itself for an archive laid out as name/name.
            for entry in &entries {
                cancellation::check()?;
                if crate::utils::filesystem::path_exists_no_follow(
                    &extract_dir.join(entry.file_name()),
                )? {
                    return Ok(extract_dir.to_path_buf());
                }
            }

            for entry in entries {
                cancellation::check()?;
                let dest = extract_dir.join(entry.file_name());
                std::fs::rename(entry.path(), dest)?;
            }

            // Remove the now-empty single directory
            std::fs::remove_dir(&single_dir)?;
        }
    }

    Ok(extract_dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::{ExtractionLimits, decompress, decompress_with_limits};
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};
    use std::{fs, io};

    #[cfg(not(windows))]
    use flate2::{Compression, write::GzEncoder};
    #[cfg(not(windows))]
    use tar::{Builder, Header};
    #[cfg(unix)]
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn temp_root(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);

        std::env::temp_dir().join(format!("upstream-compress-test-{name}-{nanos}"))
    }

    fn cleanup(path: &Path) -> io::Result<()> {
        fs::remove_dir_all(path)
    }

    fn fixture_path(relative: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(relative)
    }

    fn assert_path_safety_error(err: &anyhow::Error) {
        let message = err.to_string();
        assert!(
            message.contains("absolute path") || message.contains("escapes extraction root"),
            "unexpected path safety error: {message}"
        );
    }

    #[test]
    fn archive_limits_bound_total_output_and_entry_count() {
        use std::io::Write;
        use tar::{Builder, Header};
        use zip::{ZipWriter, write::SimpleFileOptions};

        let root = tempfile::tempdir().unwrap();
        let zip = root.path().join("bundle.zip");
        let tar = root.path().join("bundle.tar");
        let seven_zip = root.path().join("bundle.7z");
        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        let mut zip_writer = ZipWriter::new(fs::File::create(&zip).unwrap());
        let mut tar_writer = Builder::new(fs::File::create(&tar).unwrap());

        for name in ["first", "second"] {
            zip_writer
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            zip_writer.write_all(b"data").unwrap();
            let mut header = Header::new_gnu();
            header.set_size(4);
            header.set_mode(0o644);
            header.set_cksum();
            tar_writer
                .append_data(&mut header, name, &b"data"[..])
                .unwrap();
            fs::write(source.join(name), b"data").unwrap();
        }

        zip_writer.finish().unwrap();
        drop(tar_writer.into_inner().unwrap());
        sevenz_rust2::compress_to_path(&source, &seven_zip).unwrap();

        for archive in [zip, tar, seven_zip] {
            let output = root.path().join(archive.extension().unwrap());
            for (limits, expected) in [
                (
                    ExtractionLimits {
                        entries: 3,
                        bytes: 7,
                    },
                    "size limit",
                ),
                (
                    ExtractionLimits {
                        entries: 1,
                        bytes: 8,
                    },
                    "entry limit",
                ),
            ] {
                let error = decompress_with_limits(&archive, &output, &mut |_, _| {}, limits)
                    .expect_err("reject over-budget archive");

                assert!(error.to_string().contains(expected), "{archive:?}: {error}");
                assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
            }

            let extracted = decompress_with_limits(
                &archive,
                &output,
                &mut |_, _| {},
                ExtractionLimits {
                    entries: 3,
                    bytes: 8,
                },
            )
            .expect("allow an archive that meets the exact byte limit");

            assert_eq!(fs::read(extracted.join("first")).unwrap(), b"data");
            assert_eq!(fs::read(extracted.join("second")).unwrap(), b"data");
        }
    }

    #[test]
    fn single_file_extraction_cleans_up_when_output_exceeds_the_limit() {
        let root = tempfile::tempdir().unwrap();
        let input = fixture_path("compression/archives/hello.gz");
        let output = root.path().join("out");
        let error = decompress_with_limits(
            &input,
            &output,
            &mut |_, _| {},
            ExtractionLimits {
                entries: 1,
                bytes: 7,
            },
        )
        .expect_err("reject over-budget output");

        assert!(error.to_string().contains("size limit"), "{error}");
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0);

        let extracted = decompress_with_limits(
            &input,
            &output,
            &mut |_, _| {},
            ExtractionLimits {
                entries: 1,
                bytes: 8,
            },
        )
        .expect("allow output that meets the exact byte limit");

        assert_eq!(fs::read(extracted).unwrap(), b"hello-gz");
    }

    #[test]
    fn decompress_single_returns_decompressed_file() {
        for extension in ["gz", "xz", "zst"] {
            let root = temp_root(&format!("single-{extension}"));
            let input = fixture_path(&format!("compression/archives/hello.{extension}"));
            let output = root.join("out");
            fs::create_dir_all(&root).expect("create root");
            let extracted = decompress(&input, &output)
                .unwrap_or_else(|error| panic!("decompress .{extension}: {error}"));

            assert_eq!(
                fs::read(extracted).expect("read output"),
                format!("hello-{extension}").as_bytes()
            );

            cleanup(&root).expect("cleanup");
        }
    }

    #[test]
    fn decompress_tar_gz_extracts_archive_contents() {
        let root = temp_root("tar-gz");
        let input = fixture_path("compression/archives/tar/tar-gz-single-file.tar.gz");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let extracted_root = decompress(&input, &output).expect("decompress .tar.gz");
        let extracted_file = extracted_root.join("tool.bin");
        assert!(extracted_file.exists());
        assert_eq!(
            fs::read(extracted_file).expect("read extracted file"),
            b"tar-gz-content"
        );

        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn decompress_tar_zst_extracts_archive_contents() {
        let root = temp_root("tar-zst");
        let input = fixture_path("compression/archives/tar/tar-zst-single-file.tar.zst");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let extracted_root = decompress(&input, &output).expect("decompress .tar.zst");
        let extracted_file = extracted_root.join("tool.bin");
        assert!(extracted_file.exists());
        assert_eq!(
            fs::read(extracted_file).expect("read extracted file"),
            b"tar-zst-content"
        );

        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn decompress_zip_flattens_single_top_level_directory() {
        let root = temp_root("zip-flatten");
        let input = fixture_path("compression/archives/zip/zip-single-root.zip");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let extracted_root = decompress(&input, &output).expect("decompress zip");
        let flattened_file = extracted_root.join("tool");
        assert!(flattened_file.exists());
        assert_eq!(
            fs::read(flattened_file).expect("read flattened file"),
            b"zip-content"
        );

        assert!(!extracted_root.join("pkg").exists());
        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn decompress_keeps_a_directory_with_a_same_named_child_intact() {
        use std::io::Write;
        use zip::{ZipWriter, write::SimpleFileOptions};

        let root = temp_root("zip-same-name");
        fs::create_dir_all(&root).unwrap();
        let input = root.join("tool.zip");
        let mut archive = ZipWriter::new(fs::File::create(&input).unwrap());
        for (name, contents) in [
            ("tool/LICENSE", b"license".as_slice()),
            ("tool/tool", b"binary"),
        ] {
            archive
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            archive.write_all(contents).unwrap();
        }

        archive.finish().unwrap();

        let extracted = decompress(&input, &root.join("out")).unwrap();
        assert_eq!(fs::read(extracted.join("tool/tool")).unwrap(), b"binary");
        assert_eq!(
            fs::read(extracted.join("tool/LICENSE")).unwrap(),
            b"license"
        );

        assert!(!extracted.join("LICENSE").exists());
        cleanup(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn decompress_zip_restores_unix_executable_permissions() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;

        let root = temp_root("zip-permissions");
        let input = root.join("yazi-x86_64-unknown-linux-musl.zip");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");

        let file = fs::File::create(&input).expect("create archive");
        let mut archive = ZipWriter::new(file);
        let options = SimpleFileOptions::default().unix_permissions(0o755);
        archive
            .start_file("yazi-x86_64-unknown-linux-musl/yazi", options)
            .expect("start binary");
        archive.write_all(b"binary").expect("write binary");
        archive.finish().expect("finish archive");

        let extracted_root = decompress(&input, &output).expect("decompress zip");
        let binary = extracted_root.join("yazi");
        assert_eq!(
            fs::metadata(binary)
                .expect("stat binary")
                .permissions()
                .mode()
                & 0o777,
            0o755
        );

        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn decompress_7z_flattens_single_top_level_directory() {
        let root = temp_root("7z-flatten");
        let source = root.join("pkg");
        let archive = root.join("pkg.7z");
        let output = root.join("out");
        fs::create_dir_all(&source).expect("create source");
        fs::write(source.join("tool"), b"7z-content").expect("write source file");
        sevenz_rust2::compress_to_path(&source, &archive).expect("create .7z archive");
        let extracted_root = decompress(&archive, &output).expect("decompress .7z");
        let flattened_file = extracted_root.join("tool");
        assert!(flattened_file.exists());
        assert_eq!(
            fs::read(flattened_file).expect("read flattened file"),
            b"7z-content"
        );

        assert!(!extracted_root.join("pkg").exists());
        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn unsupported_format_returns_error() {
        let root = temp_root("unsupported");
        let input = fixture_path("compression/archives/input.unknown");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let err = decompress(&input, &output).expect_err("must reject unsupported extension");
        assert!(err.to_string().contains("Unsupported format"));
        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn decompress_rejects_zip_path_traversal_entries() {
        let root = temp_root("zip-traversal");
        let input = fixture_path("compression/archives/zip/zip-path-traversal.zip");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let err = decompress(&input, &output).expect_err("must reject traversal path");
        assert!(err.to_string().contains("escapes extraction root"));
        cleanup(&root).expect("cleanup");
    }

    #[cfg(not(windows))]
    #[test]
    fn decompress_rejects_zip_absolute_path_entries() {
        let root = temp_root("zip-absolute");
        let input = fixture_path("compression/archives/zip/zip-absolute-path.zip");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let err = decompress(&input, &output).expect_err("must reject absolute path");
        assert!(err.to_string().contains("absolute path"));
        cleanup(&root).expect("cleanup");
    }

    #[cfg(windows)]
    #[test]
    fn decompress_rejects_zip_windows_absolute_path_entries() {
        let root = temp_root("zip-windows-absolute");
        let input = fixture_path("compression/archives/zip/zip-windows-absolute-path.zip");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let err = decompress(&input, &output).expect_err("must reject windows absolute path");
        assert!(err.to_string().contains("absolute path"));
        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn decompress_allows_safe_tar_hardlink_entries() {
        let root = temp_root("tar-hardlink");
        let input = fixture_path("compression/archives/tar/tar-hardlink-safe.tar.gz");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let extracted_root = decompress(&input, &output).expect("decompress with hardlink");
        let link_path = extracted_root.join("link.txt");
        let target_path = extracted_root.join("target.txt");
        assert!(link_path.exists());
        assert!(target_path.exists());
        assert_eq!(
            fs::read(link_path).expect("read through hardlink"),
            b"target-content"
        );

        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn decompress_rejects_tar_hardlink_with_missing_target() {
        let root = temp_root("tar-hardlink-missing");
        let input = fixture_path("compression/archives/tar/tar-hardlink-missing-target.tar.gz");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let err = decompress(&input, &output).expect_err("must reject missing hardlink target");
        assert!(err.to_string().contains("target is not available"));
        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn decompress_rejects_tar_hardlink_with_absolute_target() {
        let root = temp_root("tar-hardlink-abs");
        let input = fixture_path("compression/archives/tar/tar-hardlink-absolute-target.tar.gz");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let err = decompress(&input, &output).expect_err("must reject absolute hardlink target");
        assert_path_safety_error(&err);
        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn decompress_rejects_tar_hardlink_with_traversal_target() {
        let root = temp_root("tar-hardlink-traversal");
        let input = fixture_path("compression/archives/tar/tar-hardlink-traversal-target.tar.gz");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let err = decompress(&input, &output).expect_err("must reject traversal hardlink target");
        assert!(err.to_string().contains("escapes extraction root"));
        cleanup(&root).expect("cleanup");
    }

    #[cfg(windows)]
    #[test]
    fn decompress_rejects_tar_symlink_entries_on_windows() {
        let root = temp_root("tar-symlink-windows");
        let input = fixture_path("compression/archives/tar/tar-symlink-safe.tar.gz");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let err = decompress(&input, &output).expect_err("must reject symlink entries on windows");
        assert!(err.to_string().contains("unsupported symlink entry"));
        cleanup(&root).expect("cleanup");
    }

    #[cfg(not(windows))]
    #[test]
    fn decompress_allows_safe_tar_symlink_entries() {
        let root = temp_root("tar-symlink");
        let input = fixture_path("compression/archives/tar/tar-symlink-safe.tar.gz");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let extracted_root = decompress(&input, &output).expect("decompress with symlink");
        let link_path = extracted_root.join("link.txt");
        let target_path = extracted_root.join("target.txt");
        assert!(link_path.exists());
        assert!(target_path.exists());
        assert_eq!(
            fs::read(link_path).expect("read through symlink"),
            b"target-content"
        );

        cleanup(&root).expect("cleanup");
    }

    #[cfg(not(windows))]
    #[test]
    fn decompress_rejects_tar_symlink_with_absolute_target() {
        let root = temp_root("tar-symlink-abs");
        let input = fixture_path("compression/archives/tar/tar-symlink-absolute-target.tar.gz");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let err = decompress(&input, &output).expect_err("must reject absolute symlink target");
        assert!(err.to_string().contains("absolute path"));
        cleanup(&root).expect("cleanup");
    }

    #[cfg(not(windows))]
    #[test]
    fn decompress_rejects_tar_symlink_with_traversal_target() {
        let root = temp_root("tar-symlink-traversal");
        let input = fixture_path("compression/archives/tar/tar-symlink-traversal-target.tar.gz");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        let err = decompress(&input, &output).expect_err("must reject traversal symlink target");
        assert!(err.to_string().contains("escapes extraction root"));
        cleanup(&root).expect("cleanup");
    }

    #[cfg(not(windows))]
    #[test]
    fn decompress_allows_tar_symlink_parent_relative_target_within_root() {
        let root = temp_root("tar-symlink-parent-rel-safe");
        let archive_path = root.join("nested-symlink.tar.gz");
        let output = root.join("out");
        fs::create_dir_all(&root).expect("create root");
        {
            let file = fs::File::create(&archive_path).expect("create archive file");
            let encoder = GzEncoder::new(file, Compression::default());
            let mut builder = Builder::new(encoder);

            let mut target_header = Header::new_gnu();
            let target_content = b"nested-target-content";
            target_header.set_size(target_content.len() as u64);
            target_header.set_mode(0o644);
            target_header.set_cksum();
            builder
                .append_data(&mut target_header, "dir/target.txt", &target_content[..])
                .expect("append target");

            let mut link_header = Header::new_gnu();
            link_header.set_entry_type(tar::EntryType::Symlink);
            link_header.set_size(0);
            link_header.set_mode(0o777);
            link_header
                .set_link_name("../target.txt")
                .expect("set symlink target");
            link_header.set_cksum();
            builder
                .append_data(&mut link_header, "dir/sub/link.txt", io::empty())
                .expect("append symlink");

            builder.finish().expect("finish archive");
        }

        let extracted_root = decompress(&archive_path, &output).expect("decompress with symlink");
        let link_path = extracted_root.join("sub/link.txt");
        assert!(link_path.exists());
        assert_eq!(
            fs::read(link_path).expect("read through symlink"),
            b"nested-target-content"
        );

        cleanup(&root).expect("cleanup");
    }

    #[cfg(unix)]
    #[test]
    fn decompress_does_not_write_through_a_tar_directory_symlink() {
        let root = temp_root("tar-link-write");
        fs::create_dir_all(&root).expect("create root");
        let archive_path = root.join("package.tar");
        let output = root.join("out");
        let mut archive = Builder::new(fs::File::create(&archive_path).expect("create archive"));

        let mut link = Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        archive
            .append_link(&mut link, "nested/alias", "../data")
            .expect("append directory symlink");

        for path in ["data/original.txt", "nested/alias/extra.txt"] {
            let mut file = Header::new_gnu();
            file.set_mode(0o644);
            file.set_size(4);
            archive
                .append_data(&mut file, path, &b"test"[..])
                .expect("append file");
        }

        archive.finish().expect("finish archive");

        let error = decompress(&archive_path, &output).expect_err("reject write through link");
        assert!(error.to_string().contains("traverses a symbolic link"));
        assert!(!output.join("package").exists());
        cleanup(&root).expect("cleanup");
    }
}
