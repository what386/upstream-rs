use anyhow::{Context, Result, anyhow};
use console::style;
use jiff::Timestamp;
use std::path::Path;

use crate::{
    models::{
        common::enums::Filetype,
        upstream::{Package, PackageExecutable},
    },
    providers::assets::filenames::simplify::executable_alias,
    services::{
        artifact::{
            archive_layout, compression_handler, executable_candidates,
            executable_format::{self, ExecutableFormat},
            permission_handler,
        },
        integration::{CompletionManager, UnitManager},
        packaging::staging::InstallWorkspace,
    },
    utils::filesystem::safe_move,
};

macro_rules! message {
    ($cb:expr, $($arg:tt)*) => {{
        if let Some(cb) = $cb.as_mut() {
            cb(&format!($($arg)*));
        }
    }};
}

fn set_executable_aliases(
    package: &mut Package,
    paths: Vec<std::path::PathBuf>,
    primary_alias: Option<String>,
) {
    package.executable_order_is_legacy = false;
    package.executables = paths
        .into_iter()
        .enumerate()
        .filter_map(|(index, path)| {
            let filename = path.file_name()?.to_string_lossy();
            let name = if index == 0 {
                primary_alias.clone().unwrap_or_else(|| {
                    executable_alias(&filename, package.match_pattern.as_slice()).to_lowercase()
                })
            } else {
                executable_alias(&filename, package.match_pattern.as_slice()).to_lowercase()
            };

            Some(PackageExecutable { path, name })
        })
        .collect();
}

/// Stage enabled integrations from a package root. Discovery failures are
/// reported without failing an otherwise-successful package installation.
pub(super) fn stage_integrations_from_root<H>(
    workspace: &InstallWorkspace,
    executable_name: &str,
    root: &Path,
    message_callback: &mut Option<H>,
) where
    H: FnMut(&str),
{
    if workspace.integration.systemd_units
        && let Err(err) = UnitManager::stage_from_root(root, &workspace.units_dir)
    {
        message!(message_callback, "User unit discovery skipped: {err:#}");
    }

    if workspace.integration.shell_completions
        && let Err(err) = CompletionManager::with_paths(workspace.completions.clone())
            .install_from_root(executable_name, root, message_callback)
    {
        message!(
            message_callback,
            "{}",
            style(format!("Completion install skipped: {err}")).yellow()
        );
    }
}

pub(super) fn handle_archive<H>(
    workspace: &InstallWorkspace,
    asset_path: &Path,
    extract_cache: &Path,
    mut package: Package,
    message_callback: &mut Option<H>,
    extraction_progress: &mut dyn FnMut(u64, u64),
) -> Result<Package>
where
    H: FnMut(&str),
{
    let filename = asset_path
        .file_name()
        .ok_or_else(|| anyhow!("Invalid archive path: no filename"))?
        .to_string_lossy()
        .to_string();

    message!(message_callback, "Extracting directory '{filename}' ...");

    let extracted_path = compression_handler::decompress_with_progress(
        asset_path,
        extract_cache,
        extraction_progress,
    )
    .context(format!("Failed to extract archive '{}'", filename))?;

    if extracted_path.is_file() {
        return handle_file(workspace, &extracted_path, package, message_callback);
    }

    if workspace.integration.systemd_units
        && let Err(err) = UnitManager::stage_from_root(&extracted_path, &workspace.units_dir)
    {
        message!(message_callback, "User unit discovery skipped: {err:#}");
    }

    let dirname = extracted_path
        .file_name()
        .ok_or_else(|| anyhow!("Invalid path: no filename"))?;

    let out_path = workspace.archives_dir.join(dirname);
    let install_root = archive_layout::select_nested_archive_root(
        &extracted_path,
        &package,
        &workspace.previous_executables,
    )
    .unwrap_or_else(|| extracted_path.clone());

    message!(
        message_callback,
        "Moving directory to '{}' ...",
        out_path.display()
    );

    safe_move::move_file_or_dir(&install_root, &out_path).context(format!(
        "Failed to move extracted directory from '{}' to '{}'",
        install_root.display(),
        out_path.display()
    ))?;

    message!(message_callback, "Searching for executable ...");

    let preferred_name = package.repo_slug.rsplit('/').next().unwrap_or_default();
    let mut executable_paths = discover_archive_executables(
        &out_path,
        preferred_name,
        &workspace.previous_executables,
        workspace.executable_selector,
    )?;

    executable_candidates::prefer_previous_executable(
        &mut executable_paths,
        &out_path,
        workspace.previous_primary.as_deref(),
    );

    if executable_paths.is_empty() {
        anyhow::bail!(
            "Archive '{}' contains no executable file in its root or bin directory",
            out_path.display()
        );
    }

    for exec_path in &executable_paths {
        permission_handler::make_executable(exec_path).context(format!(
            "Failed to make '{}' executable",
            exec_path.display()
        ))?;
    }

    message!(
        message_callback,
        "Added executable permission for '{}'",
        executable_paths[0]
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| executable_paths[0].display().to_string())
    );

    set_executable_aliases(&mut package, executable_paths, None);
    stage_integrations_from_root(
        workspace,
        package.primary_executable_name(),
        &out_path,
        message_callback,
    );
    package.install_path = Some(out_path);
    package.last_upgraded = Timestamp::now();
    Ok(package)
}

fn discover_archive_executables(
    root: &Path,
    preferred_name: &str,
    previous_executables: &[std::path::PathBuf],
    selector: Option<super::ExecutableSelector>,
) -> Result<Vec<std::path::PathBuf>> {
    discover_archive_executables_with(root, preferred_name, previous_executables, |candidates| {
        let select = selector.ok_or_else(|| anyhow!(
            "Executable selection required in '{}'; configure an executable selector to choose from: {}",
            root.display(),
            candidates.iter().map(|candidate| candidate.path.display().to_string()).collect::<Vec<_>>().join(", ")
        ))?;

        select(root, candidates)
    })
}

fn discover_archive_executables_with(
    root: &Path,
    preferred_name: &str,
    previous_executables: &[std::path::PathBuf],
    choose: impl FnOnce(&[executable_candidates::ExecutableCandidate]) -> Result<std::path::PathBuf>,
) -> Result<Vec<std::path::PathBuf>> {
    let executables = executable_candidates::find_executables(root, preferred_name);
    if !executables.is_empty() {
        return Ok(executables);
    }

    let mut reused = executable_candidates::reuse_archive_executables(
        root,
        preferred_name,
        previous_executables,
    );

    if !reused.is_empty() {
        executable_candidates::rank_executables(&mut reused, preferred_name);
        return Ok(reused);
    }

    let candidates = executable_candidates::find_executable_candidates(root, preferred_name);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    Ok(vec![choose(&candidates)?])
}

pub(super) fn handle_compressed<H>(
    workspace: &InstallWorkspace,
    asset_path: &Path,
    extract_cache: &Path,
    package: Package,
    message_callback: &mut Option<H>,
) -> Result<Package>
where
    H: FnMut(&str),
{
    let filename = asset_path
        .file_name()
        .ok_or_else(|| anyhow!("Invalid compressed path: no filename"))?
        .to_string_lossy()
        .to_string();

    message!(message_callback, "Extracting file '{}' ...", filename);

    let extracted_path = compression_handler::decompress(asset_path, extract_cache)
        .context(format!("Failed to decompress '{}'", filename))?;

    handle_file(workspace, &extracted_path, package, message_callback)
}

#[cfg(target_os = "linux")]
pub(super) fn prepare_appimage(
    asset_path: &Path,
    extract_cache: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<std::path::PathBuf> {
    use crate::providers::assets::filenames::parser::wrapped_appimage_name;

    let filename = asset_path.file_name().unwrap_or_default().to_string_lossy();
    if wrapped_appimage_name(&filename).is_none() {
        return Ok(asset_path.to_path_buf());
    }

    extract_wrapped_executable(asset_path, extract_cache, "AppImage", false, progress)
}

pub(super) fn prepare_winexe(
    asset_path: &Path,
    extract_cache: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<std::path::PathBuf> {
    let filename = asset_path.file_name().unwrap_or_default().to_string_lossy();
    if crate::providers::assets::filenames::parser::wrapped_winexe_name(&filename).is_none() {
        return Ok(asset_path.to_path_buf());
    }

    extract_wrapped_executable(asset_path, extract_cache, "exe", true, progress)
}

fn extract_wrapped_executable(
    asset_path: &Path,
    extract_cache: &Path,
    extension: &str,
    single_file: bool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<std::path::PathBuf> {
    let filename = asset_path.file_name().unwrap_or_default().to_string_lossy();
    let extracted =
        compression_handler::decompress_with_progress(asset_path, extract_cache, progress)
            .with_context(|| format!("Failed to extract wrapped {extension}"))?;

    let mut payloads = Vec::new();
    for entry in walkdir::WalkDir::new(&extracted).follow_links(false) {
        let entry = entry.context("Failed to inspect extracted executable archive")?;
        if single_file
            && !entry.file_type().is_dir()
            && (!entry.file_type().is_file()
                || !entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(extension)))
        {
            anyhow::bail!(
                "Wrapped EXE '{}' contains supporting files; use a regular archive distribution to preserve them",
                filename
            );
        }

        if entry.file_type().is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
        {
            payloads.push(entry.into_path());
        }
    }

    if payloads.len() != 1 {
        anyhow::bail!(
            "Expected exactly one {extension} in '{}', found {}",
            filename,
            payloads.len()
        );
    }

    Ok(payloads.remove(0))
}

#[cfg(target_os = "linux")]
pub(super) fn handle_appimage<H>(
    workspace: &InstallWorkspace,
    asset_path: &Path,
    mut package: Package,
    add_entry: bool,
    message_callback: &mut Option<H>,
    extraction_progress: &mut dyn FnMut(u64, u64),
) -> Result<Package>
where
    H: FnMut(&str),
{
    validate_executable(asset_path, Filetype::AppImage)?;
    let filename = asset_path
        .file_name()
        .ok_or_else(|| anyhow!("Invalid path: no filename"))?;

    let out_path = workspace.appimages_dir.join(filename);

    message!(
        message_callback,
        "Moving file to '{}' ...",
        out_path.display()
    );

    safe_move::move_file_or_dir(asset_path, &out_path).context(format!(
        "Failed to move AppImage to '{}'",
        out_path.display()
    ))?;

    permission_handler::make_executable(&out_path).context(format!(
        "Failed to make AppImage '{}' executable",
        filename.to_string_lossy()
    ))?;

    message!(message_callback, "Made '{}' executable", filename.display());

    let integration_root = if workspace.integration.systemd_units
        || workspace.integration.shell_completions
        || add_entry
    {
        let executable_name = executable_alias(
            &filename.to_string_lossy(),
            package.match_pattern.as_slice(),
        )
        .to_lowercase();

        let resources = crate::services::integration::AppImageResources {
            executable_name: &executable_name,
            icon: add_entry,
            completions: workspace.integration.shell_completions,
            units: workspace.integration.systemd_units,
        };

        match crate::services::artifact::AppImageExtractor::extract_to(
            &out_path,
            &workspace.appimage_resources_dir(),
            |image| resources.select(image),
            message_callback,
            Some(extraction_progress),
        ) {
            Ok(root) => Some(root),
            Err(err) => {
                crate::application::cancellation::check()?;
                message!(
                    message_callback,
                    "{}",
                    style(format!("AppImage integration scan skipped: {err}")).yellow()
                );

                None
            }
        }
    } else {
        None
    };

    // Reuse metadata from an extraction already needed for integrations,
    // including when the launcher is selected automatically.
    let primary_alias = integration_root
        .as_deref()
        .and_then(|root| appimage_try_exec(root, &package.id));

    package.install_path = Some(out_path.clone());
    set_executable_aliases(&mut package, vec![out_path], primary_alias);
    if let Some(root) = integration_root {
        stage_integrations_from_root(
            workspace,
            package.primary_executable_name(),
            &root,
            message_callback,
        );
    }

    package.last_upgraded = Timestamp::now();
    Ok(package)
}

pub(super) fn local_executable_name(path: &Path) -> Result<String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("Local executable has no valid filename"))?
        .to_lowercase();

    Ok(name.strip_suffix(".exe").unwrap_or(&name).to_owned())
}

/// Stage explicit executable files without extraction or executable discovery.
pub(super) fn handle_local_files(
    workspace: &InstallWorkspace,
    files: &[std::path::PathBuf],
    mut package: Package,
) -> Result<Package> {
    let root = workspace
        .binaries_dir
        .join(crate::providers::assets::filenames::filesystem_name(
            &package.id,
        ));

    std::fs::create_dir_all(&root).context("Failed to create package directory")?;
    let mut paths = Vec::new();
    for binary in files {
        crate::application::cancellation::check()?;
        let destination = root.join(
            binary
                .file_name()
                .ok_or_else(|| anyhow!("Local file has no filename"))?,
        );

        std::fs::copy(binary, &destination)
            .with_context(|| format!("Failed to stage '{}'", binary.display()))?;
        permission_handler::make_executable(&destination)?;
        paths.push(destination);
    }

    let preferred_name = package.repo_slug.rsplit('/').next().unwrap_or_default();
    executable_candidates::rank_executables(&mut paths, preferred_name);
    executable_candidates::prefer_previous_executable(
        &mut paths,
        &root,
        workspace.previous_primary.as_deref(),
    );
    package.executables = paths
        .into_iter()
        .map(|path| {
            Ok(PackageExecutable {
                name: local_executable_name(&path)?,
                path,
            })
        })
        .collect::<Result<_>>()?;
    package.executable_order_is_legacy = false;
    package.install_path = Some(root);
    package.last_upgraded = Timestamp::now();
    Ok(package)
}

pub(super) fn handle_file<H>(
    workspace: &InstallWorkspace,
    asset_path: &Path,
    mut package: Package,
    message_callback: &mut Option<H>,
) -> Result<Package>
where
    H: FnMut(&str),
{
    validate_executable(asset_path, package.filetype)?;
    let filename = asset_path
        .file_name()
        .ok_or_else(|| anyhow!("Invalid path: no filename"))?;

    let out_path = workspace.binaries_dir.join(filename);

    message!(
        message_callback,
        "Moving file to '{}' ...",
        out_path.display()
    );

    safe_move::move_file_or_dir(asset_path, &out_path)
        .context(format!("Failed to move binary to '{}'", out_path.display()))?;

    permission_handler::make_executable(&out_path).context(format!(
        "Failed to make binary '{}' executable",
        filename.to_string_lossy()
    ))?;

    message!(message_callback, "Made '{}' executable", filename.display());

    package.install_path = Some(out_path.clone());
    set_executable_aliases(&mut package, vec![out_path], None);
    package.last_upgraded = Timestamp::now();
    Ok(package)
}

fn validate_executable(path: &Path, filetype: Filetype) -> Result<()> {
    let format = executable_format::detect(path)
        .with_context(|| format!("Failed to inspect executable '{}'", path.display()))?;

    let recognized = match filetype {
        Filetype::AppImage => matches!(format, Some(ExecutableFormat::Elf)),
        Filetype::WinExe => matches!(format, Some(ExecutableFormat::Pe { .. })),
        _ => format.is_some(),
    };

    anyhow::ensure!(
        recognized,
        "Payload '{}' is not a recognized executable for {filetype}",
        path.display()
    );

    Ok(())
}

#[cfg(target_os = "linux")]
fn appimage_try_exec(root: &Path, name: &str) -> Option<String> {
    let mut candidates = vec![
        root.join(format!("{name}.desktop")),
        root.join(format!("usr/share/applications/{name}.desktop")),
    ];

    if let Ok(entries) = glob::glob(&format!("{}/**/*.desktop", root.display())) {
        candidates.extend(entries.flatten());
    }

    candidates.sort_by_key(|path| {
        let stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("");

        (!stem.eq_ignore_ascii_case(name), path.clone())
    });

    for path in candidates {
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };

        let mut in_entry = false;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_entry = trimmed.eq_ignore_ascii_case("[Desktop Entry]");
                continue;
            }

            if in_entry && let Some(value) = trimmed.strip_prefix("TryExec=") {
                let value = value.trim();
                if !value.is_empty() && !value.contains('/') {
                    return Some(value.to_string());
                }
            }
        }
    }

    None
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use super::{appimage_try_exec, set_executable_aliases};
    use crate::models::{
        common::enums::{Channel, Filetype, Provider},
        upstream::Package,
    };
    use std::{fs, path::PathBuf};

    fn package() -> Package {
        Package::with_defaults(
            "github:owner/WezTerm".to_string(),
            "owner/WezTerm".to_string(),
            Filetype::AppImage,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        )
    }

    #[test]
    fn single_file_compression_preserves_appimage_payload() {
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;

        let root = crate::utils::test_support::temp_root("upstream-appimage", "gzip");
        fs::create_dir_all(&root).unwrap();
        let archive = root.join("tool.AppImage.gz");
        let mut gzip = GzEncoder::new(fs::File::create(&archive).unwrap(), Compression::default());
        gzip.write_all(b"AppImage payload").unwrap();
        gzip.finish().unwrap();
        let extracted =
            super::prepare_appimage(&archive, &root.join("extracted"), &mut |_, _| {}).unwrap();

        assert_eq!(extracted.file_name().unwrap(), "tool.AppImage");
        assert_eq!(fs::read(extracted).unwrap(), b"AppImage payload");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wrapped_appimages_reject_missing_or_ambiguous_payloads() {
        use std::io::Write;
        use zip::{ZipWriter, write::SimpleFileOptions};

        let root = crate::utils::test_support::temp_root("upstream-appimage", "invalid-wrapper");
        fs::create_dir_all(&root).unwrap();
        for (case, entries) in [
            ("missing", vec!["README.txt"]),
            ("multiple", vec!["one.AppImage", "nested/two.AppImage"]),
        ] {
            let archive = root.join(format!("{case}.AppImage.zip"));
            let mut zip = ZipWriter::new(fs::File::create(&archive).unwrap());
            for name in entries {
                zip.start_file(name, SimpleFileOptions::default()).unwrap();
                zip.write_all(b"payload").unwrap();
            }

            zip.finish().unwrap();
            let error =
                super::prepare_appimage(&archive, &root.join(case), &mut |_, _| {}).unwrap_err();

            assert!(
                error.to_string().contains("Expected exactly one AppImage"),
                "{error:#}"
            );
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn executable_aliases_are_lowercase_by_default() {
        let mut package = package();
        set_executable_aliases(&mut package, vec![PathBuf::from("/tmp/WezTerm")], None);

        assert_eq!(package.primary_executable_name(), "wezterm");
    }

    #[test]
    fn embedded_try_exec_remains_the_primary_alias() {
        let mut package = package();
        set_executable_aliases(
            &mut package,
            vec![PathBuf::from("/tmp/WezTerm")],
            Some("wezterm".to_string()),
        );

        assert_eq!(package.primary_executable_name(), "wezterm");
    }

    #[test]
    fn archive_selects_host_command_with_appledouble_sidecars() {
        use crate::{services::packaging::staging::InstallWorkspace, utils::test_support};
        use flate2::{Compression, write::GzEncoder};

        let host = std::env::consts::ARCH;
        let other = match host {
            "x86_64" => "aarch64",
            "aarch64" => "x86_64",
            _ => return,
        };

        let root = test_support::temp_root("upstream-archive-commands", "appledouble");
        fs::create_dir_all(&root).unwrap();
        let mut package = package();
        package.filetype = Filetype::Archive;
        package.repo_slug = "owner/tool".to_string();
        let paths = test_support::upstream_paths(&root);
        let workspace = InstallWorkspace::new(&paths, &package.id).unwrap();
        let path = root.join("tool-2.0.0-linux.tar.gz");
        let compressed = GzEncoder::new(fs::File::create(&path).unwrap(), Compression::default());
        let mut archive = tar::Builder::new(compressed);
        for (name, data) in [
            ("._tool-linux".to_string(), b"metadata".as_slice()),
            (format!("tool-linux/{host}/._tool"), b"metadata"),
            (format!("tool-linux/{host}/tool"), b"host binary"),
            (format!("tool-linux/{other}/tool"), b"other binary"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            archive.append_data(&mut header, name, data).unwrap();
        }

        archive.into_inner().unwrap().finish().unwrap();

        let installed = super::handle_archive(
            &workspace,
            &path,
            &root.join("extract"),
            package,
            &mut None::<fn(&str)>,
            &mut |_, _| {},
        )
        .unwrap();

        assert_eq!(installed.executables.len(), 1);
        let executable = &installed.executables[0];
        assert_eq!(executable.name, "tool");
        assert_eq!(fs::read(&executable.path).unwrap(), b"host binary");
        drop(workspace);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archive_registers_commands_and_keeps_installation_scripts_in_the_payload() {
        use crate::{services::packaging::staging::InstallWorkspace, utils::test_support};
        use std::io::Write;
        use zip::{ZipWriter, write::SimpleFileOptions};

        let root = test_support::temp_root("upstream-archive-commands", "installer-script");
        fs::create_dir_all(&root).unwrap();
        let mut package = package();
        package.filetype = Filetype::Archive;
        package.repo_slug = "owner/tool".to_string();
        let paths = test_support::upstream_paths(&root);
        let workspace = InstallWorkspace::new(&paths, &package.id).unwrap();
        let archive = root.join("tool.zip");
        let mut zip = ZipWriter::new(fs::File::create(&archive).unwrap());
        let options = SimpleFileOptions::default().unix_permissions(0o755);
        for (name, contents) in [
            ("tool_linux_amd64", b"\x7fELF".as_slice()),
            ("tool-report", b"#!/bin/sh\n"),
            ("install-man-page.sh", b"#!/bin/sh\n"),
            ("uninstall_man_page", b"#!/bin/sh\n"),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(contents).unwrap();
        }

        zip.finish().unwrap();

        let installed = super::handle_archive(
            &workspace,
            &archive,
            &root.join("extract"),
            package,
            &mut None::<fn(&str)>,
            &mut |_, _| {},
        )
        .unwrap();

        let mut names: Vec<_> = installed
            .executables
            .iter()
            .map(|cmd| cmd.name.as_str())
            .collect();

        names.sort_unstable();
        assert_eq!(names, ["tool", "tool-report"]);
        let payload = installed.install_path.unwrap();
        assert!(payload.join("install-man-page.sh").is_file());
        assert!(payload.join("uninstall_man_page").is_file());

        drop(workspace);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn archive_recovery_requires_acceptance_before_permissions_change() {
        use crate::{
            services::artifact::{compression_handler, executable_candidates, permission_handler},
            utils::test_support,
        };
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        use zip::{ZipWriter, write::SimpleFileOptions};

        let root = test_support::temp_root("upstream-archive-recovery", "confirmation");
        fs::create_dir_all(&root).unwrap();
        let archive = root.join("tool.zip");
        let mut zip = ZipWriter::new(fs::File::create(&archive).unwrap());
        zip.start_file("tool", SimpleFileOptions::default().unix_permissions(0o644))
            .unwrap();
        zip.write_all(b"#!/bin/sh\necho hello\n").unwrap();
        zip.finish().unwrap();
        let extracted = compression_handler::decompress(&archive, &root.join("extracted")).unwrap();
        let command = extracted.join("tool");
        let declined =
            super::discover_archive_executables_with(&extracted, "tool", &[], |candidates| {
                assert_eq!(candidates.len(), 1);
                assert_eq!(candidates[0].path, command);
                assert_eq!(candidates[0].score, 35);
                Err(anyhow::anyhow!("Cancelled"))
            });

        assert!(declined.is_err());
        assert_eq!(
            fs::metadata(&command).unwrap().permissions().mode() & 0o111,
            0
        );

        let accepted =
            super::discover_archive_executables_with(&extracted, "tool", &[], |candidates| {
                Ok(candidates[0].path.clone())
            })
            .unwrap();

        assert_eq!(accepted, vec![command.clone()]);
        for path in &accepted {
            permission_handler::make_executable(path).unwrap();
        }

        assert_eq!(
            executable_candidates::find_executables(&extracted, "tool"),
            accepted
        );

        // Normal discovery must not ask again once executable permissions exist.
        assert_eq!(
            super::discover_archive_executables_with(&extracted, "tool", &[], |_| {
                panic!("normal discovery must not prompt")
            })
            .unwrap(),
            vec![command]
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archives_without_plausible_commands_do_not_prompt() {
        let root = crate::utils::test_support::temp_root("upstream-archive-recovery", "no-command");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("README.md"), b"Documentation only").unwrap();
        assert!(
            super::discover_archive_executables_with(&root, "tool", &[], |_| {
                panic!("documentation must not be proposed as a command")
            })
            .unwrap()
            .is_empty()
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archive_upgrade_keeps_the_saved_primary_when_normal_discovery_prefers_another_command() {
        use crate::{
            models::{artifact::DesktopEntry, upstream::PackageExecutable},
            services::packaging::staging::InstallWorkspace,
            utils::test_support,
        };
        use std::io::Write;
        use zip::{ZipWriter, write::SimpleFileOptions};

        let root = test_support::temp_root("upstream-archive-reuse", "primary");
        let paths = test_support::upstream_paths(&root);
        fs::create_dir_all(&root).unwrap();
        let archive = root.join("version.zip");
        let mut zip = ZipWriter::new(fs::File::create(&archive).unwrap());
        for filename in ["bin/wezterm", "bin/driver", "bin/helper"] {
            zip.start_file(
                filename,
                SimpleFileOptions::default().unix_permissions(0o755),
            )
            .unwrap();
            zip.write_all(b"#!/bin/sh\n").unwrap();
        }

        zip.finish().unwrap();

        let mut previous = package();
        previous.filetype = Filetype::Archive;
        let old_install = root.join("old-version");
        previous.install_path = Some(old_install.clone());
        previous.executables = vec![PackageExecutable {
            path: old_install.join("bin/driver"),
            name: "driver".into(),
        }];

        let prepare = |previous: &Package| {
            let workspace = InstallWorkspace::new(&paths, &previous.id)
                .unwrap()
                .reuse_executables_from(previous);

            let mut replacement = previous.clone();
            replacement.install_path = None;
            replacement.executables.clear();
            super::handle_archive(
                &workspace,
                &archive,
                &workspace.root().join("extract"),
                replacement,
                &mut None::<fn(&str)>,
                &mut |_, _| {},
            )
            .unwrap()
        };

        let upgraded = prepare(&previous);
        assert_eq!(upgraded.primary_executable_name(), "driver");
        assert_eq!(upgraded.executables.len(), 3);
        let driver = upgraded
            .executables
            .iter()
            .find(|executable| executable.name == "driver")
            .unwrap();

        assert_eq!(driver.path.file_name().unwrap(), "driver");
        assert_eq!(
            DesktopEntry::from_package(&upgraded).exec,
            Some(DesktopEntry::quote_exec_path(&driver.path))
        );

        previous.executable_order_is_legacy = true;
        let upgraded = prepare(&previous);
        assert_eq!(upgraded.primary_executable_name(), "wezterm");
        assert!(!upgraded.executable_order_is_legacy);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archive_upgrade_reuses_persisted_relative_path_without_checking_contents() {
        use crate::{
            models::upstream::PackageExecutable, services::packaging::staging::InstallWorkspace,
            utils::test_support,
        };
        use std::{io::Write, os::unix::fs::PermissionsExt};
        use zip::{ZipWriter, write::SimpleFileOptions};

        let root = test_support::temp_root("upstream-archive-reuse", "persisted");
        fs::create_dir_all(&root).unwrap();
        let mut previous = package();
        previous.filetype = Filetype::Archive;
        let old_install = root.join("packages/archives/old-version");
        previous.install_path = Some(old_install.clone());
        previous.executables = vec![
            PackageExecutable {
                path: old_install.join("bin/bw"),
                name: "bw".to_string(),
            },
            PackageExecutable {
                path: old_install.join("bin/install-man-page.sh"),
                name: "install-man-page.sh".to_string(),
            },
        ];
        let saved = serde_json::to_string(&previous).unwrap();
        let previous: Package = serde_json::from_str(&saved).unwrap();
        let paths = test_support::upstream_paths(&root);
        let workspace = InstallWorkspace::new(&paths, &previous.id)
            .unwrap()
            .reuse_executables_from(&previous);

        assert_eq!(
            workspace.previous_executables,
            vec![
                PathBuf::from("bin/bw"),
                PathBuf::from("bin/install-man-page.sh"),
            ]
        );

        let mut replacement = previous;
        // Match the upgrader's fresh replacement metadata.
        replacement.install_path = None;
        replacement.executables.clear();

        let archive = root.join("new-version.zip");
        let mut zip = ZipWriter::new(fs::File::create(&archive).unwrap());
        let options = SimpleFileOptions::default().unix_permissions(0o644);
        zip.start_file("bin/bw", options).unwrap();
        // Deliberately unrecognizable: reuse must check existence only.
        zip.write_all(b"completely changed binary contents")
            .unwrap();
        zip.start_file("bin/install-man-page.sh", options).unwrap();
        zip.write_all(b"#!/bin/sh\n").unwrap();
        zip.start_file("README", options).unwrap();
        zip.write_all(b"Keep the bin directory inside the archive root")
            .unwrap();
        zip.finish().unwrap();

        let installed = super::handle_archive(
            &workspace,
            &archive,
            &root.join("extract"),
            replacement,
            &mut None::<fn(&str)>,
            &mut |_, _| {},
        )
        .unwrap();

        let command = workspace.archives_dir.join("new-version/bin/bw");
        assert_eq!(installed.executables.len(), 1);
        assert_eq!(installed.executables[0].path, command);
        assert_eq!(
            fs::read(&command).unwrap(),
            b"completely changed binary contents"
        );

        assert_ne!(
            fs::metadata(&command).unwrap().permissions().mode() & 0o111,
            0
        );

        drop(workspace);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fallback_requires_an_application_selector() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::utils::test_support::temp_root("upstream-selector", "injected");
        fs::create_dir_all(&root).unwrap();
        let command = root.join("tool");
        fs::write(&command, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&command, fs::Permissions::from_mode(0o644)).unwrap();

        let error = super::discover_archive_executables(&root, "tool", &[], None).unwrap_err();
        assert!(error.to_string().contains("Executable selection required"));
        let selected = super::discover_archive_executables(
            &root,
            "tool",
            &[],
            Some(|_, candidates| Ok(candidates[0].path.clone())),
        )
        .unwrap();

        assert_eq!(selected, vec![command]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_recorded_command_returns_to_candidate_selection() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::utils::test_support::temp_root("upstream-archive-reuse", "missing");
        fs::create_dir_all(&root).unwrap();
        let command = root.join("new-command");
        fs::write(&command, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&command, fs::Permissions::from_mode(0o644)).unwrap();
        let mut prompted = false;
        let found = super::discover_archive_executables_with(
            &root,
            "tool",
            &[PathBuf::from("old-command")],
            |candidates| {
                prompted = true;
                assert_eq!(candidates.len(), 1);
                Ok(candidates[0].path.clone())
            },
        )
        .unwrap();

        assert!(prompted);
        assert_eq!(found, vec![command]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn normal_discovery_takes_precedence_over_recorded_command() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::utils::test_support::temp_root("upstream-archive-reuse", "normal-first");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("old-command"), b"old choice still exists").unwrap();
        fs::set_permissions(root.join("old-command"), fs::Permissions::from_mode(0o644)).unwrap();
        let command = root.join("new-command");
        fs::write(&command, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&command, fs::Permissions::from_mode(0o755)).unwrap();
        let found = super::discover_archive_executables_with(
            &root,
            "tool",
            &[PathBuf::from("old-command")],
            |_| panic!("normal discovery should not prompt"),
        )
        .unwrap();

        assert_eq!(found, vec![command]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn appimage_try_exec_is_used_as_primary_alias() {
        let root = std::env::temp_dir().join(format!(
            "upstream-appimage-desktop-test-{}",
            std::process::id()
        ));

        fs::create_dir_all(root.join("usr/share/applications")).expect("create root");
        fs::write(
            root.join("usr/share/applications/WezTerm.desktop"),
            "[Desktop Entry]\nName=WezTerm\nTryExec=wezterm\n",
        )
        .expect("write desktop entry");

        assert_eq!(
            appimage_try_exec(&root, "WezTerm"),
            Some("wezterm".to_string())
        );

        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn integration_discovery_respects_each_setting_independently() {
        use crate::{
            services::{
                integration::{CompletionManager, CompletionShell},
                packaging::staging::InstallWorkspace,
            },
            utils::test_support,
        };
        for (units, completions) in [(false, false), (true, false), (false, true), (true, true)] {
            let root = test_support::temp_root(
                "upstream-integration-settings",
                &format!("{units}-{completions}"),
            );

            let paths = test_support::upstream_paths(&root);
            fs::create_dir_all(paths.config.config_file.parent().unwrap()).unwrap();
            fs::write(
                &paths.config.config_file,
                format!(
                    "[integration]\nsystemd_units = {units}\nshell_completions = {completions}\n"
                ),
            )
            .unwrap();
            let source = root.join("source");
            fs::create_dir_all(source.join("lib/systemd/user")).unwrap();
            fs::create_dir_all(source.join("completions")).unwrap();
            fs::write(
                source.join("lib/systemd/user/tool.service"),
                "[Service]\nExecStart=/usr/bin/tool\n",
            )
            .unwrap();
            fs::write(
                source.join("completions/tool.bash"),
                "complete -W hello tool\n",
            )
            .unwrap();
            let workspace = InstallWorkspace::new(&paths, "tool").unwrap();
            super::stage_integrations_from_root(&workspace, "tool", &source, &mut None::<fn(&str)>);
            assert_eq!(workspace.units_dir.join("tool.service").exists(), units);
            let has_bash = CompletionManager::installed_shells().contains(&CompletionShell::Bash);
            assert_eq!(
                workspace.completions.bash_dir.join("tool").exists(),
                completions && has_bash
            );

            drop(workspace);
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[cfg(test)]
mod wrapped_winexe_tests {
    use super::{handle_file, prepare_winexe};
    use crate::{
        models::{
            common::enums::{Channel, Filetype, Provider},
            upstream::Package,
        },
        services::packaging::staging::InstallWorkspace,
        utils::test_support,
    };
    use std::{fs, io::Write, path::Path};
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn write_zip(path: &Path, names: &[&str]) {
        let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
        for name in names {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(&test_support::pe_executable_header())
                .unwrap();
        }

        zip.finish().unwrap();
    }

    #[test]
    fn nested_wrapped_winexe_installs_the_payload_as_a_binary() {
        let root = test_support::temp_root("upstream-winexe", "zip");
        fs::create_dir_all(&root).unwrap();
        let archive = root.join("tool.EXE.zip");
        write_zip(&archive, &["release/bin/tool.EXE"]);
        let extracted = prepare_winexe(&archive, &root.join("extracted"), &mut |_, _| {}).unwrap();
        let paths = test_support::upstream_paths(&root);
        let workspace = InstallWorkspace::new(&paths, "tool").unwrap();
        let package = Package::with_defaults(
            "tool".into(),
            "owner/tool".into(),
            Filetype::WinExe,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        );

        let installed =
            handle_file(&workspace, &extracted, package, &mut None::<fn(&str)>).unwrap();

        let destination = workspace.binaries_dir.join("tool.EXE");
        assert_eq!(installed.filetype, Filetype::WinExe);
        assert_eq!(
            installed.install_path.as_deref(),
            Some(destination.as_path())
        );

        assert_eq!(installed.executables[0].path, destination);
        assert_eq!(
            fs::read(destination).unwrap(),
            test_support::pe_executable_header()
        );

        assert!(archive.exists());
        drop(workspace);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gzip_wrapped_winexe_extracts_and_plain_exe_bypasses_extraction() {
        use flate2::{Compression, write::GzEncoder};
        let root = test_support::temp_root("upstream-winexe", "gzip");
        fs::create_dir_all(&root).unwrap();
        let archive = root.join("tool.exe.gz");
        let mut gzip = GzEncoder::new(fs::File::create(&archive).unwrap(), Compression::default());
        gzip.write_all(b"executable payload").unwrap();
        gzip.finish().unwrap();
        let extracted = prepare_winexe(&archive, &root.join("extracted"), &mut |_, _| {}).unwrap();
        assert_eq!(extracted.file_name().unwrap(), "tool.exe");
        assert_eq!(fs::read(&extracted).unwrap(), b"executable payload");
        let unused = root.join("unused");
        assert_eq!(
            prepare_winexe(&extracted, &unused, &mut |_, _| panic!(
                "plain EXE must not extract"
            ))
            .unwrap(),
            extracted
        );

        assert!(!unused.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wrapped_winexe_rejects_missing_multiple_and_supporting_payloads() {
        let root = test_support::temp_root("upstream-winexe", "invalid");
        fs::create_dir_all(&root).unwrap();
        for (case, entries, expected) in [
            ("missing", vec![], "Expected exactly one exe"),
            (
                "multiple",
                vec!["one.exe", "nested/two.exe"],
                "Expected exactly one exe",
            ),
            (
                "dll",
                vec!["tool.exe", "runtime.dll"],
                "contains supporting files",
            ),
            (
                "resources",
                vec!["tool.exe", "data/config.json"],
                "contains supporting files",
            ),
        ] {
            let archive = root.join(format!("{case}.exe.zip"));
            write_zip(&archive, &entries);
            let error = prepare_winexe(&archive, &root.join(case), &mut |_, _| {}).unwrap_err();
            assert!(error.to_string().contains(expected), "{case}: {error:#}");
        }

        fs::remove_dir_all(root).unwrap();
    }
}
