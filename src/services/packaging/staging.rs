use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(target_os = "macos")]
use anyhow::anyhow;
use anyhow::{Context, Result};

use crate::{
    models::upstream::{Package, config::IntegrationConfig},
    providers::assets::filenames::filesystem_name,
    services::integration::CompletionPaths,
    storage::system::config::ConfigStorage,
    utils::static_paths::UpstreamPaths,
};

/// Temporary filesystem owned by one package preparation operation.
///
/// Nothing in this workspace is a managed live path.  The workspace is moved
/// into place only by the package activation service after preparation has
/// completed successfully.
pub struct InstallWorkspace {
    root: PathBuf,
    pub integration: IntegrationConfig,
    pub appimages_dir: PathBuf,
    pub binaries_dir: PathBuf,
    pub archives_dir: PathBuf,
    pub completions: CompletionPaths,
    pub desktop_dir: PathBuf,
    pub icons_dir: PathBuf,
    pub units_dir: PathBuf,
    pub previous_executables: Vec<PathBuf>,
    pub previous_primary: Option<PathBuf>,
    pub executable_selector: Option<super::ExecutableSelector>,
}

impl InstallWorkspace {
    pub fn new(paths: &UpstreamPaths, package_name: &str) -> Result<Self> {
        let integration = ConfigStorage::new(&paths.config.config_file)?
            .get_config()
            .integration;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);

        let root = paths
            .install
            .tmp_dir
            .join(format!("{}-{nonce}", filesystem_name(package_name)));

        fs::create_dir_all(&paths.install.tmp_dir)?;
        fs::create_dir(&root)
            .with_context(|| format!("Failed to create install workspace '{}'", root.display()))?;
        let workspace = Self {
            integration,
            appimages_dir: root.join("appimages"),
            binaries_dir: root.join("binaries"),
            archives_dir: root.join("archives"),
            completions: CompletionPaths::under(&root.join("completions")),
            desktop_dir: root.join("desktop"),
            icons_dir: root.join("icons"),
            units_dir: root.join("units"),
            root,
            previous_executables: Vec::new(),
            previous_primary: None,
            executable_selector: None,
        };

        for path in [
            &workspace.appimages_dir,
            &workspace.binaries_dir,
            &workspace.archives_dir,
            &workspace.completions.bash_dir,
            &workspace.completions.fish_dir,
            &workspace.completions.zsh_dir,
            &workspace.completions.nushell_dir,
            &workspace.desktop_dir,
            &workspace.icons_dir,
            &workspace.units_dir,
        ] {
            fs::create_dir_all(path).with_context(|| {
                format!(
                    "Failed to create install workspace directory '{}'",
                    path.display()
                )
            })?;
        }

        Ok(workspace)
    }

    /// Carry installed command paths into preparation before the upgrader
    /// clears live paths from the replacement package. Package metadata already
    /// persists these choices; keep only paths relative to the old install root.
    pub fn reuse_executables_from(mut self, package: &Package) -> Self {
        if let Some(root) = &package.install_path {
            let relative_path = |path: &Path| {
                let relative = path.strip_prefix(root).ok()?;
                (!relative.as_os_str().is_empty()
                    && relative
                        .components()
                        .all(|part| matches!(part, std::path::Component::Normal(_))))
                .then(|| relative.to_path_buf())
            };

            self.previous_executables = package
                .executables
                .iter()
                .filter_map(|executable| relative_path(&executable.path))
                .collect();
            self.previous_primary = package
                .primary_executable()
                .filter(|_| !package.executable_order_is_legacy)
                .and_then(|executable| {
                    if executable.path == *root {
                        executable.path.file_name().map(PathBuf::from)
                    } else {
                        relative_path(&executable.path)
                    }
                });
        }

        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    #[cfg(target_os = "linux")]
    pub(super) fn appimage_resources_dir(&self) -> PathBuf {
        self.root.join("appimage-resources")
    }

    pub fn completions(&self) -> CompletionPaths {
        self.completions.clone()
    }

    pub fn icons_dir(&self) -> &Path {
        &self.icons_dir
    }

    #[cfg(target_os = "linux")]
    pub fn desktop_path(&self, package_name: &str) -> Result<PathBuf> {
        Ok(self
            .desktop_dir
            .join(format!("{}.desktop", filesystem_name(package_name))))
    }

    #[cfg(target_os = "macos")]
    pub fn desktop_path(&self, _package_name: &str) -> Result<PathBuf> {
        Err(anyhow!("Desktop integration is unsupported on macOS"))
    }

    #[cfg(windows)]
    pub fn desktop_path(&self, package_name: &str) -> Result<PathBuf> {
        // Keep the friendly shortcut filename inside a stable package directory.
        Ok(self.desktop_dir.join(filesystem_name(package_name)))
    }
}

impl Drop for InstallWorkspace {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.root)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(path = %self.root.display(), %error, "Failed to remove install workspace");
        }
    }
}
