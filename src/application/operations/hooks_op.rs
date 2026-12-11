#[cfg(unix)]
use crate::services::integration::{ShellManager, nushell_paths_file_contains_path};
#[cfg(unix)]
use crate::utils::platform::shells::installed_shell_commands;
use crate::utils::static_paths::UpstreamPaths;
use crate::{output, output::Status};
use crate::{
    services::integration::CompletionManager,
    storage::{
        database::PackageDatabase,
        manifest::ManifestStorage,
        system::{config::ConfigStorage, trust::TrustStorage},
    },
};
use anyhow::Result;
#[cfg(unix)]
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::path::Path;

// Unix shell source lines
#[cfg(unix)]
const SOURCE_LINE_BASH: &str =
    "[ -f $HOME/.upstream/generated/paths.sh ] && source $HOME/.upstream/generated/paths.sh";

#[cfg(unix)]
const ZSH_FPATH_MARKER: &str = "# Upstream managed zsh completions";

#[cfg(unix)]
fn zsh_fpath_line(paths: &UpstreamPaths) -> String {
    let dir = paths
        .integration
        .zsh_completions_dir
        .to_string_lossy()
        .replace('\'', "'\\''");

    format!(
        "typeset -U fpath; fpath=('{}' \"${{fpath[@]}}\") {}",
        dir, ZSH_FPATH_MARKER
    )
}

#[cfg(unix)]
const SOURCE_LINE_FISH: &str =
    "test -f $HOME/.upstream/generated/paths.sh; and source $HOME/.upstream/generated/paths.sh";

#[cfg(unix)]
const SOURCE_LINE_NUSHELL: &str = r#"const upstream_paths_nu = if ("~/.upstream/generated/paths.nu" | path expand | path exists) { ("~/.upstream/generated/paths.nu" | path expand) } else { null }; source-env $upstream_paths_nu"#;

pub struct InitCheckReport {
    pub ok: bool,
    pub messages: Vec<String>,
}

fn check_ok(report: &mut InitCheckReport, detail: impl fmt::Display) {
    report
        .messages
        .push(format!("{} {}", output::status_cell(Status::Ok), detail));
}

fn check_fail(report: &mut InitCheckReport, detail: impl fmt::Display) {
    report.ok = false;
    report
        .messages
        .push(format!("{} {}", output::status_cell(Status::Fail), detail));
}

pub fn initialize(paths: &UpstreamPaths) -> Result<()> {
    create_manifest_file(paths)?;
    create_package_dirs(paths)?;
    create_package_database_file(paths)?;
    create_trust_file(paths)?;
    create_metadata_files(paths)?;
    create_default_config_file(paths)?;

    #[cfg(windows)]
    {
        let symlinks_path = paths.state.symlinks_dir.display().to_string();
        crate::utils::platform::windows::path::WindowsPathManager::ensure_present(&symlinks_path)?;
    }

    #[cfg(unix)]
    update_shell_profiles(paths)?;

    Ok(())
}

fn create_manifest_file(paths: &UpstreamPaths) -> Result<()> {
    crate::routines::migrate::run(paths)
}

fn create_package_database_file(paths: &UpstreamPaths) -> Result<()> {
    PackageDatabase::open(&paths.metadata.packages_database_file).map(|_| ())
}

fn create_trust_file(paths: &UpstreamPaths) -> Result<()> {
    TrustStorage::new(&paths.metadata.trust_file)?.ensure_exists()
}

pub fn check(paths: &UpstreamPaths) -> Result<InitCheckReport> {
    let mut report = InitCheckReport {
        ok: true,
        messages: Vec::new(),
    };

    for (label, path) in [
        ("config directory", &paths.dirs.config_dir),
        ("data directory", &paths.dirs.data_dir),
        ("generated directory", &paths.dirs.generated_dir),
        ("metadata directory", &paths.dirs.metadata_dir),
        ("symlinks directory", &paths.state.symlinks_dir),
        ("appimages directory", &paths.install.appimages_dir),
        ("binaries directory", &paths.install.binaries_dir),
        ("archives directory", &paths.install.archives_dir),
    ] {
        if path.exists() {
            check_ok(&mut report, format!("{} exists: {}", label, path.display()));
        } else {
            check_fail(
                &mut report,
                format!("{} missing: {}", label, path.display()),
            );
        }
    }

    let completion_manager = CompletionManager::new(paths);
    let completion_dirs = completion_manager.installed_shell_completion_dirs();
    if completion_dirs.is_empty() {
        check_ok(
            &mut report,
            "no supported shells detected for completion installation",
        );
    }

    for (shell, path) in completion_dirs {
        let label = format!("{shell} completions directory");
        if path.exists() {
            check_ok(&mut report, format!("{} exists: {}", label, path.display()));
        } else {
            check_fail(
                &mut report,
                format!("{} missing: {}", label, path.display()),
            );
        }
    }

    if paths.config.config_file.exists() {
        check_ok(
            &mut report,
            format!("config file exists: {}", paths.config.config_file.display()),
        );
    } else {
        check_fail(
            &mut report,
            format!(
                "config file missing: {}",
                paths.config.config_file.display()
            ),
        );
    }

    let manifest_file = ManifestStorage::path_for_root(&paths.dirs.data_dir);
    if manifest_file.exists() {
        check_ok(
            &mut report,
            format!("manifest file exists: {}", manifest_file.display()),
        );
    } else {
        check_fail(
            &mut report,
            format!("manifest file missing: {}", manifest_file.display()),
        );
    }

    if paths.metadata.trust_file.exists() {
        check_ok(
            &mut report,
            format!(
                "trust metadata file exists: {}",
                paths.metadata.trust_file.display()
            ),
        );
    } else {
        check_fail(
            &mut report,
            format!(
                "trust metadata file missing: {}",
                paths.metadata.trust_file.display()
            ),
        );
    }

    #[cfg(unix)]
    check_unix_integration(paths, &mut report)?;

    #[cfg(windows)]
    check_windows_integration(paths, &mut report)?;

    Ok(report)
}

fn create_package_dirs(paths: &UpstreamPaths) -> io::Result<()> {
    fs::create_dir_all(&paths.dirs.config_dir)?;
    fs::create_dir_all(&paths.dirs.data_dir)?;
    fs::create_dir_all(&paths.dirs.generated_dir)?;
    fs::create_dir_all(&paths.dirs.packages_dir)?;
    fs::create_dir_all(&paths.dirs.cache_dir)?;
    fs::create_dir_all(&paths.dirs.metadata_dir)?;
    fs::create_dir_all(&paths.install.appimages_dir)?;
    fs::create_dir_all(&paths.install.binaries_dir)?;
    fs::create_dir_all(&paths.install.archives_dir)?;
    fs::create_dir_all(&paths.install.tmp_dir)?;
    fs::create_dir_all(&paths.state.icons_dir)?;
    fs::create_dir_all(&paths.state.symlinks_dir)?;
    for (_shell, dir) in CompletionManager::new(paths).installed_shell_completion_dirs() {
        fs::create_dir_all(dir)?;
    }

    Ok(())
}

fn create_default_config_file(paths: &UpstreamPaths) -> Result<()> {
    if paths.config.config_file.exists() {
        return Ok(());
    }

    let storage = ConfigStorage::new(&paths.config.config_file)?;
    storage.save_config()?;
    Ok(())
}

#[cfg(unix)]
fn create_metadata_files(paths: &UpstreamPaths) -> io::Result<()> {
    let mut package_database =
        PackageDatabase::open(&paths.metadata.packages_database_file).map_err(io::Error::other)?;

    ShellManager::new(&paths.generated.paths_file)
        .regenerate_paths(&mut package_database, paths)
        .map_err(io::Error::other)
}

#[cfg(windows)]
fn create_metadata_files(_paths: &UpstreamPaths) -> io::Result<()> {
    // On Windows, we use registry-based PATH, so no metadata files needed
    Ok(())
}

#[cfg(unix)]
fn update_shell_profiles(paths: &UpstreamPaths) -> io::Result<()> {
    for shell in installed_shell_commands() {
        match shell.as_str() {
            "bash" | "sh" => {
                add_line_to_profile(paths, ".bashrc", SOURCE_LINE_BASH)?;
            }
            "zsh" => {
                add_line_to_profile(paths, ".zshenv", &zsh_fpath_line(paths))?;
                add_line_to_profile(paths, ".zshrc", SOURCE_LINE_BASH)?;
            }
            "fish" => {
                let fish_config = Path::new(".config").join("fish").join("config.fish");
                add_line_to_profile(paths, &fish_config.to_string_lossy(), SOURCE_LINE_FISH)?;
            }
            "nu" => {
                let nushell_config = Path::new(".config").join("nushell").join("config.nu");
                add_line_to_profile(
                    paths,
                    &nushell_config.to_string_lossy(),
                    SOURCE_LINE_NUSHELL,
                )?;
            }
            _ => {}
        }
    }

    Ok(())
}

#[cfg(unix)]
fn check_unix_integration(paths: &UpstreamPaths, report: &mut InitCheckReport) -> io::Result<()> {
    let expected_line = format!(
        r#"export PATH="{}:$PATH""#,
        paths.state.symlinks_dir.display()
    );

    if !paths.generated.paths_file.exists() {
        check_fail(
            report,
            format!(
                "PATH metadata file missing: {}",
                paths.generated.paths_file.display()
            ),
        );
    } else {
        let content = fs::read_to_string(&paths.generated.paths_file)?;
        if content.contains(&expected_line) {
            check_ok(
                report,
                format!(
                    "PATH metadata file contains symlink export: {}",
                    paths.generated.paths_file.display()
                ),
            );
        } else {
            check_fail(
                report,
                format!(
                    "PATH metadata file missing expected export line: {}",
                    paths.generated.paths_file.display()
                ),
            );
        }
    }

    let expected_nushell_path = paths.state.symlinks_dir.display().to_string();

    if !paths.generated.paths_nu_file.exists() {
        check_fail(
            report,
            format!(
                "Nushell PATH metadata file missing: {}",
                paths.generated.paths_nu_file.display()
            ),
        );
    } else {
        let content = fs::read_to_string(&paths.generated.paths_nu_file)?;
        if nushell_paths_file_contains_path(&content, &expected_nushell_path) {
            check_ok(
                report,
                format!(
                    "Nushell PATH metadata file contains symlink path: {}",
                    paths.generated.paths_nu_file.display()
                ),
            );
        } else {
            check_fail(
                report,
                format!(
                    "Nushell PATH metadata file missing expected symlink path: {}",
                    paths.generated.paths_nu_file.display()
                ),
            );
        }
    }

    let mut profiles_to_check: BTreeSet<(String, String)> = BTreeSet::new();
    for shell in installed_shell_commands() {
        match shell.as_str() {
            "bash" | "sh" => {
                profiles_to_check.insert((".bashrc".to_string(), SOURCE_LINE_BASH.to_string()));
            }
            "zsh" => {
                profiles_to_check.insert((".zshenv".to_string(), zsh_fpath_line(paths)));
                profiles_to_check.insert((".zshrc".to_string(), SOURCE_LINE_BASH.to_string()));
            }
            "fish" => {
                profiles_to_check.insert((
                    ".config/fish/config.fish".to_string(),
                    SOURCE_LINE_FISH.to_string(),
                ));
            }
            "nu" => {
                profiles_to_check.insert((
                    ".config/nushell/config.nu".to_string(),
                    SOURCE_LINE_NUSHELL.to_string(),
                ));
            }
            _ => {}
        }
    }

    for (profile_rel, expected_line) in profiles_to_check {
        let profile_path = profile_path(paths, &profile_rel);
        if !profile_path.exists() {
            check_fail(
                report,
                format!("Shell profile missing: {}", profile_path.display()),
            );
            continue;
        }

        let content = fs::read_to_string(&profile_path)?;
        if content.contains(&expected_line) {
            check_ok(
                report,
                format!(
                    "Shell profile contains upstream hook: {}",
                    profile_path.display()
                ),
            );
        } else {
            check_fail(
                report,
                format!(
                    "Shell profile missing upstream hook: {}",
                    profile_path.display()
                ),
            );
        }
    }

    Ok(())
}

#[cfg(unix)]
fn profile_path(paths: &UpstreamPaths, profile: &str) -> std::path::PathBuf {
    if matches!(profile, ".zshenv" | ".zshrc")
        && let Some(zdotdir) = std::env::var_os("ZDOTDIR").filter(|value| !value.is_empty())
    {
        return Path::new(&zdotdir).join(profile);
    }

    if let Ok(relative) = Path::new(profile).strip_prefix(".config") {
        paths.integration.xdg_config_dir.join(relative)
    } else {
        paths.dirs.user_dir.join(profile)
    }
}

#[cfg(unix)]
fn add_line_to_profile(paths: &UpstreamPaths, relative_path: &str, line: &str) -> io::Result<()> {
    let profile_path = profile_path(paths, relative_path);

    // Ensure parent directory exists
    if let Some(parent) = profile_path.parent() {
        fs::create_dir_all(parent)?;
    }

    // Backup original file
    if profile_path.exists() {
        let backup_path = profile_path.with_extension("bak");
        if !backup_path.exists() {
            fs::copy(&profile_path, &backup_path)?;
        }
    }

    if !profile_path.exists() {
        fs::write(&profile_path, format!("{}\n", line))?;
        return Ok(());
    }

    let content = fs::read_to_string(&profile_path)?;
    if !content.contains(line) {
        let mut file = fs::OpenOptions::new().append(true).open(&profile_path)?;
        writeln!(file, "\n{}", line)?;
    }

    Ok(())
}

#[cfg(unix)]
pub fn cleanup(paths: &UpstreamPaths) -> Result<()> {
    let zshenv = profile_path(paths, ".zshenv");
    if zshenv.is_file() {
        let content = fs::read_to_string(&zshenv)?;
        let cleaned = content
            .split_inclusive('\n')
            .filter(|line| !line.trim_end().ends_with(ZSH_FPATH_MARKER))
            .collect::<String>();

        if cleaned != content {
            fs::write(zshenv, cleaned)?;
        }
    }

    for shell in installed_shell_commands() {
        let profile = match shell.as_str() {
            "bash" | "sh" => Some(".bashrc"),
            "zsh" => Some(".zshrc"),
            "fish" => Some(".config/fish/config.fish"),
            "nu" => Some(".config/nushell/config.nu"),
            _ => None,
        };

        if let Some(profile_rel) = profile {
            let profile_path = profile_path(paths, profile_rel);
            if !profile_path.exists() {
                continue;
            }

            let mut content = fs::read_to_string(&profile_path)?;
            content = content
                .replace(&format!("{}\n", SOURCE_LINE_BASH), "")
                .replace(SOURCE_LINE_BASH, "")
                .replace(&format!("{}\n", SOURCE_LINE_FISH), "")
                .replace(SOURCE_LINE_FISH, "")
                .replace(&format!("{}\n", SOURCE_LINE_NUSHELL), "")
                .replace(SOURCE_LINE_NUSHELL, "");
            fs::write(&profile_path, content)?;
        }
    }

    Ok(())
}

#[cfg(windows)]
pub fn cleanup(paths: &UpstreamPaths) -> Result<()> {
    remove_from_windows_path(paths)
}

#[cfg(windows)]
fn remove_from_windows_path(paths: &UpstreamPaths) -> Result<()> {
    let symlinks_path = paths.state.symlinks_dir.display().to_string();
    crate::utils::platform::windows::path::WindowsPathManager::remove(&symlinks_path)?;
    Ok(())
}

#[cfg(windows)]
fn check_windows_integration(paths: &UpstreamPaths, report: &mut InitCheckReport) -> Result<()> {
    let symlinks_path = paths.state.symlinks_dir.display().to_string();
    let in_path =
        crate::utils::platform::windows::path::WindowsPathManager::read()?.is_some_and(|value| {
            crate::utils::platform::windows::path::WindowsPathManager::contains(
                &value.value,
                &symlinks_path,
            )
        });

    if in_path {
        check_ok(report, "Windows PATH contains upstream symlinks directory");
    } else {
        check_fail(report, "Windows PATH missing upstream symlinks directory");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::storage::manifest::{CURRENT_LAYOUT_VERSION, MANIFEST_FILE_NAME};
    use crate::utils::static_paths::{
        AppDirs, ConfigPaths, GeneratedPaths, InstallPaths, IntegrationPaths, MetadataPaths,
        StatePaths, UpstreamPaths,
    };
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};
    use std::{fs, io};

    fn temp_root(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);

        std::env::temp_dir().join(format!("upstream-init-test-{name}-{nanos}"))
    }

    fn test_paths(root: &Path) -> UpstreamPaths {
        let dirs = AppDirs {
            user_dir: root.to_path_buf(),
            config_dir: root.join("config"),
            data_dir: root.join(".upstream"),
            generated_dir: root.join(".upstream/generated"),
            state_dir: root.join(".upstream/state"),
            packages_dir: root.join(".upstream/packages"),
            cache_dir: root.join(".upstream/cache"),
            metadata_dir: root.join(".upstream/metadata"),
        };

        UpstreamPaths {
            config: ConfigPaths {
                config_file: dirs.config_dir.join("config.toml"),
            },
            metadata: MetadataPaths {
                auth_file: dirs.metadata_dir.join("auth.toml"),
                packages_file: dirs.metadata_dir.join("packages.json"),
                packages_database_file: dirs.metadata_dir.join("packages.db"),
                trust_file: dirs.metadata_dir.join("trust.json"),
            },
            generated: GeneratedPaths {
                paths_file: dirs.generated_dir.join("paths.sh"),
                paths_nu_file: dirs.generated_dir.join("paths.nu"),
            },
            install: InstallPaths {
                appimages_dir: dirs.packages_dir.join("appimages"),
                binaries_dir: dirs.packages_dir.join("binaries"),
                archives_dir: dirs.packages_dir.join("archives"),
                tmp_dir: dirs.data_dir.join("tmp"),
            },
            state: StatePaths::new(&dirs),
            integration: IntegrationPaths::from_xdg_dirs(
                &dirs.user_dir.join(".local/share"),
                &dirs.user_dir.join(".config"),
            ),
            dirs,
        }
    }

    fn cleanup(path: &Path) -> io::Result<()> {
        if path.exists() {
            fs::remove_dir_all(path)?;
        }

        Ok(())
    }

    #[test]
    fn create_manifest_file_writes_current_layout_manifest() {
        let root = temp_root("manifest-file");
        let paths = test_paths(&root);

        super::create_manifest_file(&paths).expect("create manifest file");

        let manifest_path = paths.dirs.data_dir.join(MANIFEST_FILE_NAME);
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest_path).expect("read manifest"))
                .expect("parse manifest");

        assert_eq!(
            manifest["layout_version"].as_u64(),
            Some(CURRENT_LAYOUT_VERSION as u64)
        );

        assert_eq!(manifest["manifest_version"], 2);
        assert_eq!(manifest.as_object().unwrap().len(), 2);

        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn create_trust_file_writes_empty_trust_storage() {
        let root = temp_root("trust-file");
        let paths = test_paths(&root);

        super::create_trust_file(&paths).expect("create trust file");

        let trust: serde_json::Value =
            serde_json::from_slice(&fs::read(&paths.metadata.trust_file).expect("read trust file"))
                .expect("parse trust file");

        assert_eq!(trust["version"].as_u64(), Some(1));
        assert_eq!(
            trust["minisign_public_keys"].as_array().map(Vec::len),
            Some(0)
        );

        assert_eq!(
            trust["cosign_public_keys"].as_array().map(Vec::len),
            Some(0)
        );

        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn check_reports_manifest_file_status() {
        let root = temp_root("manifest-check");
        let paths = test_paths(&root);

        let missing_report = super::check(&paths).expect("check missing manifest");
        assert!(
            missing_report
                .messages
                .iter()
                .map(|message| console::strip_ansi_codes(message).to_string())
                .any(|message| message.contains("[fail]")
                    && message.contains("manifest file missing"))
        );

        fs::create_dir_all(&paths.dirs.data_dir).expect("create data dir");
        super::create_manifest_file(&paths).expect("create manifest");
        let present_report = super::check(&paths).expect("check present manifest");
        assert!(present_report
            .messages
            .iter()
            .map(|message| console::strip_ansi_codes(message).to_string())
            .any(|message| message.contains("[ok]") && message.contains("manifest file exists")));

        cleanup(&root).expect("cleanup");
    }

    #[test]
    fn check_reports_trust_file_status() {
        let root = temp_root("trust-check");
        let paths = test_paths(&root);

        let missing_report = super::check(&paths).expect("check missing trust");
        assert!(
            missing_report
                .messages
                .iter()
                .map(|message| console::strip_ansi_codes(message).to_string())
                .any(|message| message.contains("[fail]")
                    && message.contains("trust metadata file missing"))
        );

        fs::create_dir_all(&paths.dirs.metadata_dir).expect("create metadata dir");
        super::create_trust_file(&paths).expect("create trust");
        let present_report = super::check(&paths).expect("check present trust");
        assert!(
            present_report
                .messages
                .iter()
                .map(|message| console::strip_ansi_codes(message).to_string())
                .any(|message| message.contains("[ok]")
                    && message.contains("trust metadata file exists"))
        );

        cleanup(&root).expect("cleanup");
    }

    #[cfg(unix)]
    #[test]
    fn create_metadata_files_creates_posix_and_nushell_path_files() {
        let root = temp_root("metadata-files");
        let paths = test_paths(&root);
        fs::create_dir_all(&paths.dirs.metadata_dir).expect("create metadata dir");

        super::create_metadata_files(&paths).expect("create metadata files");

        let posix_content = fs::read_to_string(&paths.generated.paths_file).expect("read paths.sh");
        assert!(posix_content.contains("export PATH="));
        assert!(posix_content.contains(&paths.state.symlinks_dir.display().to_string()));

        let nushell_content =
            fs::read_to_string(&paths.generated.paths_nu_file).expect("read paths.nu");

        assert!(nushell_content.contains("let upstream_paths = ["));
        assert!(nushell_content.contains("$env.PATH = ($upstream_paths ++ $env.PATH)"));
        assert!(nushell_content.contains(&paths.state.symlinks_dir.display().to_string()));

        cleanup(&root).expect("cleanup");
    }

    #[cfg(unix)]
    #[test]
    fn fresh_zsh_loads_managed_completions() {
        use std::process::Command;

        let root = temp_root("zsh-completions");
        let mut paths = test_paths(&root);
        paths.integration.zsh_completions_dir = root.join("managed ' completions");
        fs::create_dir_all(&paths.integration.zsh_completions_dir).unwrap();
        fs::write(
            paths
                .integration
                .zsh_completions_dir
                .join("_upstream-fixture"),
            "#compdef upstream-fixture\n",
        )
        .unwrap();
        fs::write(root.join(".zshenv"), super::zsh_fpath_line(&paths)).unwrap();
        let output = match Command::new("zsh")
            .env("ZDOTDIR", &root)
            .args([
                "-c",
                "autoload -Uz compinit\ncompinit -u -D\n(( ${+_comps[upstream-fixture]} ))",
            ])
            .output()
        {
            Ok(output) => output,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                cleanup(&root).unwrap();
                return;
            }
            Err(error) => panic!("{error}"),
        };

        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );

        cleanup(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn shell_profile_updates_use_custom_xdg_config_home() {
        let root = temp_root("xdg-profiles");
        let mut paths = test_paths(&root);
        let data_dir = root.join("custom-data");
        let config_dir = root.join("custom-config");
        paths.integration = IntegrationPaths::from_xdg_dirs(&data_dir, &config_dir);
        super::add_line_to_profile(&paths, ".config/fish/config.fish", "fish hook").unwrap();
        super::add_line_to_profile(&paths, ".config/nushell/config.nu", "nu hook").unwrap();
        super::add_line_to_profile(&paths, ".bashrc", "bash hook").unwrap();
        assert_eq!(
            fs::read_to_string(config_dir.join("fish/config.fish")).unwrap(),
            "fish hook\n"
        );

        assert_eq!(
            fs::read_to_string(config_dir.join("nushell/config.nu")).unwrap(),
            "nu hook\n"
        );

        assert_eq!(
            fs::read_to_string(root.join(".bashrc")).unwrap(),
            "bash hook\n"
        );

        assert!(!root.join(".config").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
