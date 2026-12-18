use crate::storage::database::PackageDatabase;
#[cfg(unix)]
use crate::utils::filesystem::atomic_ops::write_atomic;
#[cfg(unix)]
use anyhow::Context;
use anyhow::Result;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::{Mutex, OnceLock};

/// Process-global lock used to serialize reads/writes to the shared PATH file.
#[cfg(unix)]
fn paths_file_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub struct ShellManager {
    #[cfg(unix)]
    paths_file: PathBuf,
    #[cfg(unix)]
    paths_nu_file: PathBuf,
}

impl ShellManager {
    pub fn new(_paths_file: &Path) -> Self {
        Self {
            #[cfg(unix)]
            paths_file: _paths_file.to_path_buf(),
            #[cfg(unix)]
            paths_nu_file: _paths_file.with_extension("nu"),
        }
    }

    #[cfg(unix)]
    pub fn regenerate_paths(
        &self,
        package_database: &mut PackageDatabase,
        paths: &crate::utils::static_paths::UpstreamPaths,
    ) -> Result<()> {
        let _guard = paths_file_lock()
            .lock()
            .ok()
            .ok_or_else(|| anyhow::anyhow!("Failed to lock PATH file for writing"))?;

        package_database.replace_all_path_entries(&[])?;

        let rendered_paths = [paths.state.symlinks_dir.clone()];
        let posix_content = render_posix_paths_file(&rendered_paths);
        write_atomic(&self.paths_file, posix_content.as_bytes())
            .context("Failed to write paths file")?;

        let nushell_paths = rendered_paths
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect::<Vec<_>>();

        let nushell_content = render_nushell_paths_file(&nushell_paths);
        write_atomic(&self.paths_nu_file, nushell_content.as_bytes())
            .context("Failed to write Nushell paths file")?;
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn regenerate_paths(
        &self,
        _package_database: &mut PackageDatabase,
        _paths: &crate::utils::static_paths::UpstreamPaths,
    ) -> Result<()> {
        Ok(())
    }
}

#[cfg(unix)]
fn escape_nushell_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(unix)]
fn escape_posix_path(value: &str) -> String {
    value.replace('$', "\\$").replace('"', "\\\"")
}

#[cfg(unix)]
fn render_posix_paths_file(paths: &[PathBuf]) -> String {
    let mut content = String::from("#!/bin/bash\n# Upstream managed PATH additions\n");
    for path in paths.iter().rev() {
        let escaped = escape_posix_path(&path.to_string_lossy());
        content.push_str(&format!("export PATH=\"{escaped}:$PATH\"\n"));
    }

    content
}

#[cfg(unix)]
fn render_nushell_paths_file(paths: &[String]) -> String {
    let mut content = String::from("# Upstream managed PATH additions\n\nlet upstream_paths = [\n");
    for path in paths {
        content.push_str(&format!("    \"{}\"\n", escape_nushell_string(path)));
    }

    content.push_str("]\n\n$env.PATH = ($upstream_paths ++ $env.PATH)\n");
    content
}

#[cfg(unix)]
pub fn nushell_paths_file_contains_path(content: &str, path: &str) -> bool {
    parse_nushell_paths_file(content)
        .iter()
        .any(|entry| entry == path)
}

#[cfg(unix)]
fn parse_nushell_paths_file(content: &str) -> Vec<String> {
    let mut list_entries = Vec::new();
    let mut prepend_entries = Vec::new();
    let mut in_list = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == "let upstream_paths = [" {
            in_list = true;
            continue;
        }

        if in_list && trimmed == "]" {
            in_list = false;
            continue;
        }

        if in_list {
            if let Some((path, _)) = parse_nushell_string_literal(trimmed) {
                list_entries.push(path);
            }

            continue;
        }

        if let Some(prepend_index) = trimmed.find("| prepend ") {
            let rest = trimmed[prepend_index + "| prepend ".len()..].trim_start();
            if let Some((path, _)) = parse_nushell_string_literal(rest) {
                prepend_entries.push(path);
            }
        }
    }

    if list_entries.is_empty() {
        prepend_entries.reverse();
        dedupe_preserving_order(prepend_entries)
    } else {
        prepend_entries.reverse();
        list_entries.extend(prepend_entries);
        dedupe_preserving_order(list_entries)
    }
}

#[cfg(unix)]
fn parse_nushell_string_literal(input: &str) -> Option<(String, usize)> {
    let mut chars = input.char_indices();
    let (_, first) = chars.next()?;
    if first != '"' {
        return None;
    }

    let mut output = String::new();
    let mut escaped = false;
    for (index, ch) in chars {
        if escaped {
            match ch {
                '"' | '\\' => output.push(ch),
                other => {
                    output.push('\\');
                    output.push(other);
                }
            }

            escaped = false;
            continue;
        }

        match ch {
            '\\' => escaped = true,
            '"' => return Some((output, index + ch.len_utf8())),
            other => output.push(other),
        }
    }

    None
}

#[cfg(unix)]
fn dedupe_preserving_order(paths: Vec<String>) -> Vec<String> {
    let mut unique = Vec::new();
    for path in paths {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }

    unique
}

#[cfg(all(test, unix))]
mod tests {
    use super::{ShellManager, parse_nushell_paths_file};
    use crate::models::common::enums::{Channel, Filetype, Provider};
    use crate::models::upstream::Package;
    use crate::storage::database::PackageDatabase;
    use crate::utils::test_support;
    use std::fs;

    #[test]
    fn regenerate_paths_replaces_legacy_package_entries_with_symlinks_dir() {
        let root = test_support::temp_root("upstream-shell-test", "regenerate");
        let mut paths = test_support::upstream_paths(&root);
        paths.state.symlinks_dir = paths.state.symlinks_dir.with_file_name("links\"$");
        fs::create_dir_all(paths.generated.paths_file.parent().expect("paths parent"))
            .expect("create paths parent");

        let mut package_database =
            PackageDatabase::open(&paths.metadata.packages_database_file).expect("open db");

        let package = Package::with_defaults(
            "tool".to_string(),
            "owner/tool".to_string(),
            Filetype::Archive,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        );

        package_database
            .upsert_package(&package)
            .expect("seed package");
        package_database
            .add_path_entry(&package.id, &paths.install.archives_dir.join("tool/bin"))
            .expect("seed legacy path entry");

        ShellManager::new(&paths.generated.paths_file)
            .regenerate_paths(&mut package_database, &paths)
            .expect("regenerate paths");

        assert!(package_database.list_path_entries().unwrap().is_empty());
        let posix_content = fs::read_to_string(&paths.generated.paths_file).expect("read paths.sh");
        assert_eq!(posix_content.matches("export PATH=").count(), 1);
        assert!(posix_content.contains(r#"links\"\$:$PATH"#));

        let nushell_content =
            fs::read_to_string(&paths.generated.paths_nu_file).expect("read paths.nu");

        assert_eq!(
            parse_nushell_paths_file(&nushell_content),
            vec![paths.state.symlinks_dir.display().to_string()]
        );

        fs::remove_dir_all(root).expect("cleanup");
    }
}
