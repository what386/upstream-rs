//! Discover executable files and rank fallback commands in extracted artifacts.
#[cfg(unix)]
use std::io::Read;
use std::{
    cmp::Reverse,
    fs,
    path::{Path, PathBuf},
};

/// Find executable files in an extracted artifact. A `bin` directory with
/// payload entries takes precedence over the artifact root.
pub fn find_executables(directory_path: &Path, preferred_name: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let bin_directory = directory_path.join("bin");
    let directory = if fs::read_dir(&bin_directory).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| !super::is_appledouble_sidecar(&entry.file_name()))
    }) {
        bin_directory
    } else {
        directory_path.to_path_buf()
    };

    let Ok(entries) = fs::read_dir(directory) else {
        return paths;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };

        if kind.is_file()
            && is_executable_file(&path)
            && is_command_candidate(&path, preferred_name)
        {
            paths.push(path);
        }
    }

    paths.sort();
    rank_executables(&mut paths, preferred_name);
    paths
}

/// Rank name matches while preserving the caller's order for equally good names.
pub(crate) fn rank_executables(paths: &mut [PathBuf], preferred_name: &str) {
    paths.sort_by_cached_key(|path| Reverse(command_name_score(path, preferred_name)));
}

fn command_name_score(path: &Path, preferred_name: &str) -> u8 {
    let Some(filename) = path.file_name().and_then(|name| name.to_str()) else {
        return 0;
    };

    if preferred_name.is_empty() {
        return 0;
    }

    let filename = filename.to_ascii_lowercase();
    let preferred = preferred_name.to_ascii_lowercase();
    let filename = filename.strip_suffix(".exe").unwrap_or(&filename);
    let preferred = preferred.strip_suffix(".exe").unwrap_or(&preferred);
    if filename == preferred {
        return 10;
    }

    let filename = filename.replace('_', "-");
    let preferred = preferred.replace('_', "-");
    if filename == preferred {
        return 6;
    }

    let filename = filename.strip_suffix("-cli").unwrap_or(&filename);
    let preferred = preferred.strip_suffix("-cli").unwrap_or(&preferred);
    if !preferred.is_empty() && filename == preferred {
        return 3;
    }

    0
}

/// Match the previous executable by its relative path, or by its filename
/// when a release moves the only command with that name.
pub(crate) fn prefer_previous_executable(
    paths: &mut [PathBuf],
    root: &Path,
    previous: Option<&Path>,
) {
    let Some(previous) = previous else {
        return;
    };

    let original = root.join(previous);
    let index = paths.iter().position(|path| *path == original).or_else(|| {
        let mut matches = paths
            .iter()
            .enumerate()
            .filter(|(_, path)| path.file_name() == previous.file_name())
            .map(|(index, _)| index);

        let index = matches.next()?;
        matches.next().is_none().then_some(index)
    });

    if let Some(index) = index {
        paths[..=index].rotate_right(1);
    }
}

pub(crate) fn reuse_archive_executables(
    root: &Path,
    preferred_name: &str,
    previous_executables: &[PathBuf],
) -> Vec<PathBuf> {
    let paths: Vec<_> = previous_executables
        .iter()
        .map(|path| root.join(path))
        .filter(|path| !is_archive_metadata(path))
        .filter(|path| !is_installation_script(path, preferred_name))
        .collect();

    if paths.iter().all(|path| path.is_file()) {
        paths
    } else {
        Vec::new()
    }
}

fn is_command_candidate(path: &Path, preferred_name: &str) -> bool {
    !is_archive_metadata(path)
        && !is_shared_library(path)
        && !is_installation_script(path, preferred_name)
}

fn is_archive_metadata(path: &Path) -> bool {
    path.file_name().is_some_and(super::is_appledouble_sidecar)
}

fn is_installation_script(path: &Path, preferred_name: &str) -> bool {
    let Some(filename) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };

    let stem = path.file_stem().and_then(|name| name.to_str());
    if filename.eq_ignore_ascii_case(preferred_name)
        || stem.is_some_and(|name| name.eq_ignore_ascii_case(preferred_name))
    {
        return false;
    }

    let first_word = filename.split(['-', '_', '.']).next().unwrap_or_default();
    if !first_word.eq_ignore_ascii_case("install") && !first_word.eq_ignore_ascii_case("uninstall")
    {
        return false;
    }

    let has_script_extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "sh" | "bash" | "zsh" | "fish" | "bat" | "cmd" | "ps1"
            )
        });

    has_script_extension || (path.is_file() && executable_header_score(path) == Some(SCRIPT_SCORE))
}

fn is_shared_library(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "so" | "dll" | "dylib"
            )
        })
        || path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().contains(".so."))
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(windows)]
fn is_executable_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "exe" | "cmd" | "bat"
            )
        })
}

/// Recovery candidates when permission-based discovery finds nothing. Inspect
/// both supported locations, without following symlinks or executing payloads.
#[derive(Debug, PartialEq, Eq)]
pub struct ExecutableCandidate {
    pub path: PathBuf,
    pub score: u8,
}

/// Scores rank evidence, rather than representing a probability: executable
/// permissions 90, a native binary header 80, or a script shebang 25. An exact
/// match with the preferred command name adds 10 points, with smaller
/// bonuses for naming variations.
pub fn find_executable_candidates(
    directory: &Path,
    preferred_name: &str,
) -> Vec<ExecutableCandidate> {
    let mut paths = Vec::new();
    for directory in [directory.join("bin"), directory.to_path_buf()] {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_file())
                && is_command_candidate(&path, preferred_name)
            {
                let score = if is_executable_file(&path) {
                    Some(90)
                } else {
                    executable_header_score(&path)
                };

                if let Some(score) = score {
                    let score = score + command_name_score(&path, preferred_name);
                    paths.push(ExecutableCandidate { path, score });
                }
            }
        }
    }

    paths.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.path.cmp(&right.path))
    });
    paths
}

const SCRIPT_SCORE: u8 = 25;

#[cfg(windows)]
fn executable_header_score(_path: &Path) -> Option<u8> {
    None
}

#[cfg(unix)]
fn executable_header_score(path: &Path) -> Option<u8> {
    let Ok(mut file) = fs::File::open(path) else {
        return None;
    };

    let mut header = [0_u8; 64];
    // A short file is valid input (for example, a small shell script).
    let mut read = 0;
    while read < header.len() {
        match file.read(&mut header[read..]) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(_) => return None,
        }
    }

    let header = &header[..read];

    if header.starts_with(b"#!/") || header.starts_with(b"#! /") {
        return Some(SCRIPT_SCORE);
    }

    #[cfg(target_os = "linux")]
    if header.len() >= 52 && header.starts_with(b"\x7fELF") {
        let kind = match header[5] {
            1 => u16::from_le_bytes([header[16], header[17]]),
            2 => u16::from_be_bytes([header[16], header[17]]),
            _ => return None,
        };

        let entry = match header[4] {
            1 => &header[24..28],
            2 if header.len() >= 64 => &header[24..32],
            _ => return None,
        };

        // ET_EXEC, or a PIE (ET_DYN with an entry point). Shared libraries
        // normally have no entry point and must not become commands.
        return (kind == 2 || (kind == 3 && entry.iter().any(|byte| *byte != 0))).then_some(80);
    }

    #[cfg(target_os = "macos")]
    if header.len() >= 28 {
        let kind = match &header[..4] {
            [0xce, 0xfa, 0xed, 0xfe] | [0xcf, 0xfa, 0xed, 0xfe] => {
                u32::from_le_bytes(header[12..16].try_into().unwrap())
            }
            [0xfe, 0xed, 0xfa, 0xce] | [0xfe, 0xed, 0xfa, 0xcf] => {
                u32::from_be_bytes(header[12..16].try_into().unwrap())
            }
            _ => return None,
        };

        return (kind == 2).then_some(80); // MH_EXECUTE
    }

    None
}

#[cfg(test)]
mod tests {
    use super::find_executables;
    #[cfg(unix)]
    use super::{ExecutableCandidate, find_executable_candidates};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    fn temp_root(name: &str) -> PathBuf {
        crate::utils::test_support::temp_root("upstream-executable-candidates", name)
    }

    fn cleanup(path: &Path) -> std::io::Result<()> {
        fs::remove_dir_all(path)
    }

    #[cfg(unix)]
    #[test]
    fn fallback_finds_scripts_without_execute_bits_in_root_and_bin() {
        let root = temp_root("fallback-scripts");
        fs::create_dir_all(root.join("bin")).unwrap();
        let command = root.join("tool");
        let helper = root.join("bin/helper");
        let installer = root.join("bin/install-tool.sh");
        for path in [&command, &helper, &installer] {
            fs::write(path, b"#!/bin/sh\necho hello\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }

        fs::write(root.join("README"), b"Use tool to run this program").unwrap();
        fs::write(root.join("libtool.so.1"), b"#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink(&command, root.join("tool-link")).unwrap();
        assert!(find_executables(&root, "tool").is_empty());
        assert_eq!(
            find_executable_candidates(&root, "tool"),
            vec![
                ExecutableCandidate {
                    path: command,
                    score: 35
                },
                ExecutableCandidate {
                    path: helper,
                    score: 25
                }
            ]
        );

        assert!(
            find_executable_candidates(&root, "install-tool")
                .iter()
                .any(|candidate| candidate.path == installer)
        );

        cleanup(&root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fallback_recognizes_elf_commands_but_rejects_objects_and_libraries() {
        let root = temp_root("fallback-elf");
        fs::create_dir_all(&root).unwrap();
        let mut header = [0_u8; 64];
        header[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        for (name, kind, entry) in [
            ("bw", 2, 1),
            ("pie", 3, 1),
            ("library", 3, 0),
            ("object", 1, 0),
        ] {
            header[16] = kind;
            header[24] = entry;
            let path = root.join(name);
            fs::write(&path, header).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        }

        fs::write(root.join("truncated"), b"\x7fELF").unwrap();
        assert!(find_executables(&root, "cli").is_empty());
        assert_eq!(
            find_executable_candidates(&root, "cli"),
            vec![
                ExecutableCandidate {
                    path: root.join("bw"),
                    score: 80
                },
                ExecutableCandidate {
                    path: root.join("pie"),
                    score: 80
                }
            ]
        );

        // A preferred name breaks ties without depending on directory order.
        let preferred = find_executable_candidates(&root, "pie");
        assert_eq!(preferred[0].path, root.join("pie"));
        assert_eq!(preferred[0].score, 90);
        cleanup(&root).unwrap();
    }

    fn executable_name(base: &str) -> String {
        #[cfg(windows)]
        {
            format!("{base}.exe")
        }

        #[cfg(not(windows))]
        {
            base.to_string()
        }
    }

    #[test]
    fn ranks_exact_and_simple_name_variants_without_promoting_helpers() {
        let mut paths = [
            "a-helper",
            "tool-cli-helper",
            "tool",
            "tool_cli",
            "Tool-Cli.EXE",
        ]
        .map(PathBuf::from);

        super::rank_executables(&mut paths, "tool-cli");
        assert_eq!(
            paths,
            [
                "Tool-Cli.EXE",
                "tool_cli",
                "tool",
                "a-helper",
                "tool-cli-helper"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn scans_only_non_empty_bin_directory() {
        let root = temp_root("direct");
        fs::create_dir_all(&root).expect("create root");
        let root_executable = root.join(executable_name("tool"));
        let bin_executable = root.join("bin").join(executable_name("helper"));
        let nested_executable = root.join("nested").join(executable_name("ignored"));
        fs::create_dir_all(bin_executable.parent().expect("bin parent")).expect("create bin");
        fs::create_dir_all(nested_executable.parent().expect("nested parent"))
            .expect("create nested");
        for path in [&root_executable, &bin_executable, &nested_executable] {
            fs::write(path, b"#!/bin/sh\n").expect("write executable");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o755))
                    .expect("make executable");
            }
        }

        let found = find_executables(&root, "tool");
        assert_eq!(found, vec![bin_executable]);

        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn falls_back_to_root_when_bin_directory_is_empty() {
        let root = temp_root("empty-bin");
        fs::create_dir_all(root.join("bin")).expect("create bin");
        let root_executable = root.join(executable_name("tool"));
        fs::write(&root_executable, b"#!/bin/sh\n").expect("write executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&root_executable, fs::Permissions::from_mode(0o755))
                .expect("make executable");
        }

        assert_eq!(find_executables(&root, "tool"), vec![root_executable]);

        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn ignores_executable_shared_libraries() {
        let root = temp_root("libraries");
        fs::create_dir_all(&root).expect("create root");
        let command = root.join(executable_name("tool"));
        let shared_objects = [root.join("libtool.so"), root.join("helper.dll")];

        for path in std::iter::once(&command).chain(shared_objects.iter()) {
            fs::write(path, b"not a real executable").expect("write file");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o755))
                    .expect("make executable");
            }
        }

        assert_eq!(find_executables(&root, "tool"), vec![command]);

        cleanup(&root).expect("cleanup");
    }
}
