mod archive_detection;
#[cfg(target_os = "linux")]
mod linux_dm;
// Keep the pure PE parser covered by tests on non-Windows hosts as well.
#[cfg(all(test, not(windows)))]
#[path = "windows_dm/detection.rs"]
mod windows_detection;
#[cfg(windows)]
mod windows_dm;

use crate::{
    models::upstream::Package,
    utils::{
        filesystem::{atomic_ops::write_atomic, path_exists_no_follow},
        static_paths::UpstreamPaths,
    },
};
use anyhow::{Context, Result, anyhow};
use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::models::common::enums::Filetype;

#[cfg(target_os = "linux")]
use self::linux_dm::LinuxDesktopHandler;
#[cfg(windows)]
use self::windows_dm::WindowsDesktopHandler;

enum PlatformDesktopHandler {
    #[cfg(target_os = "linux")]
    Linux(LinuxDesktopHandler),
    #[cfg(windows)]
    Windows(WindowsDesktopHandler),
    #[cfg(target_os = "macos")]
    Unsupported,
}

struct StagedDesktopEntry<'a> {
    staged_install_path: &'a Path,
    #[cfg(windows)]
    staged_executable: Option<&'a Path>,
    filetype: &'a Filetype,
    entry: crate::models::artifact::DesktopEntry,
    path: &'a Path,
}

impl PlatformDesktopHandler {
    #[cfg(target_os = "linux")]
    fn linux(handler: LinuxDesktopHandler) -> Self {
        Self::Linux(handler)
    }

    #[cfg(windows)]
    fn windows(handler: WindowsDesktopHandler) -> Self {
        Self::Windows(handler)
    }

    async fn add_icon<H>(
        &self,
        paths: &UpstreamPaths,
        package: &Package,
        path: &Path,
        output_dir: &Path,
        message_callback: &mut Option<H>,
    ) -> Result<Option<PathBuf>>
    where
        H: FnMut(&str),
    {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(handler) => {
                handler
                    .add_icon(paths, package, path, output_dir, message_callback)
                    .await
            }
            #[cfg(windows)]
            Self::Windows(handler) => {
                let _ = paths;
                handler.add_icon(package, path, output_dir, message_callback)
            }
            #[cfg(target_os = "macos")]
            Self::Unsupported => Err(anyhow!("Desktop integration is unsupported on macOS")),
        }
    }

    async fn create_entry<H>(
        &self,
        paths: &UpstreamPaths,
        package_id: &str,
        install_path: &Path,
        filetype: &Filetype,
        entry: crate::models::artifact::DesktopEntry,
        message_callback: &mut Option<H>,
    ) -> Result<PathBuf>
    where
        H: FnMut(&str),
    {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(handler) => {
                handler
                    .create_entry(
                        paths,
                        package_id,
                        install_path,
                        filetype,
                        entry,
                        message_callback,
                    )
                    .await
            }
            #[cfg(windows)]
            Self::Windows(handler) => {
                handler
                    .create_entry(
                        paths,
                        package_id,
                        install_path,
                        filetype,
                        entry,
                        message_callback,
                    )
                    .await
            }
            #[cfg(target_os = "macos")]
            Self::Unsupported => Err(anyhow!("Desktop integration is unsupported on macOS")),
        }
    }

    async fn create_staged_entry<H>(
        &self,
        request: StagedDesktopEntry<'_>,
        message_callback: &mut Option<H>,
    ) -> Result<()>
    where
        H: FnMut(&str),
    {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(handler) => handler.create_staged_entry(request, message_callback).await,
            #[cfg(windows)]
            Self::Windows(handler) => handler.create_staged_entry(request, message_callback).await,
            #[cfg(target_os = "macos")]
            Self::Unsupported => Err(anyhow!("Desktop integration is unsupported on macOS")),
        }
    }

    fn remove_entry(&self, paths: &UpstreamPaths, name: &str) -> Result<()> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(_) => LinuxDesktopHandler::remove_entry(paths, name),
            #[cfg(windows)]
            Self::Windows(_) => WindowsDesktopHandler::remove_entry(paths, name),
            #[cfg(target_os = "macos")]
            Self::Unsupported => Err(anyhow!("Desktop integration is unsupported on macOS")),
        }
    }
}

#[derive(Debug, Clone)]
enum FileSnapshot {
    Missing(PathBuf),
    File {
        path: PathBuf,
        contents: Vec<u8>,
    },
    Symlink {
        path: PathBuf,
        target: PathBuf,
    },
    Directory {
        path: PathBuf,
        entries: Vec<FileSnapshot>,
    },
}

impl FileSnapshot {
    fn capture(path: PathBuf) -> Result<Self> {
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::Missing(path));
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Failed to inspect '{}'", path.display()));
            }
        };

        if metadata.file_type().is_symlink() {
            let target = fs::read_link(&path)
                .with_context(|| format!("Failed to snapshot symlink '{}'", path.display()))?;

            return Ok(Self::Symlink { path, target });
        }

        if metadata.is_file() {
            let contents = fs::read(&path)
                .with_context(|| format!("Failed to snapshot file '{}'", path.display()))?;

            return Ok(Self::File { path, contents });
        }

        if metadata.is_dir() {
            let entries = fs::read_dir(&path)?
                .map(|entry| Self::capture(entry?.path()))
                .collect::<Result<Vec<_>>>()?;

            return Ok(Self::Directory { path, entries });
        }

        Err(anyhow!(
            "Cannot snapshot unsupported desktop integration path '{}'",
            path.display()
        ))
    }

    fn path(&self) -> &Path {
        match self {
            Self::Missing(path)
            | Self::File { path, .. }
            | Self::Symlink { path, .. }
            | Self::Directory { path, .. } => path,
        }
    }

    fn restore(&self) -> Result<()> {
        let path = self.path();
        if path_exists_no_follow(path)? {
            let metadata = fs::symlink_metadata(path)?;
            let removed = if metadata.is_dir() && !metadata.file_type().is_symlink() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            };

            removed.with_context(|| {
                format!(
                    "Failed to remove replacement desktop integration '{}'",
                    path.display()
                )
            })?;
        }

        match self {
            Self::Missing(_) => Ok(()),
            Self::Directory { path, entries } => {
                fs::create_dir_all(path)?;
                for entry in entries {
                    entry.restore()?;
                }

                Ok(())
            }
            Self::File { path, contents } => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }

                write_atomic(path, contents).with_context(|| {
                    format!(
                        "Failed to restore desktop integration file '{}'",
                        path.display()
                    )
                })
            }
            Self::Symlink { path, target } => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }

                create_file_symlink(target, path).with_context(|| {
                    format!(
                        "Failed to restore desktop integration symlink '{}'",
                        path.display()
                    )
                })
            }
        }
    }
}

#[cfg(unix)]
fn create_file_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_file_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[derive(Debug, Clone)]
pub struct DesktopSnapshot {
    entry: FileSnapshot,
    icon: Option<FileSnapshot>,
}

impl DesktopSnapshot {
    pub fn restore(&self, replacement: Option<&Package>) -> Result<()> {
        if let Some(replacement_icon) = replacement.and_then(|package| package.icon_path.as_ref())
            && self
                .icon
                .as_ref()
                .is_none_or(|snapshot| snapshot.path() != replacement_icon)
            && path_exists_no_follow(replacement_icon)?
        {
            fs::remove_file(replacement_icon).with_context(|| {
                format!(
                    "Failed to remove replacement icon '{}'",
                    replacement_icon.display()
                )
            })?;
        }

        if let Some(icon) = &self.icon {
            icon.restore()?;
        }

        self.entry.restore()
    }
}

pub struct DesktopManager<'a> {
    paths: &'a UpstreamPaths,
    backend: PlatformDesktopHandler,
}

impl<'a> DesktopManager<'a> {
    /// Detect a desktop application without initializing integration services
    /// or extracting AppImages. Each platform owns its detection policy.
    pub fn should_auto_integrate(package: &Package) -> bool {
        #[cfg(target_os = "linux")]
        {
            LinuxDesktopHandler::should_auto_integrate(package)
        }

        #[cfg(windows)]
        {
            WindowsDesktopHandler::should_auto_integrate(package)
        }

        #[cfg(target_os = "macos")]
        {
            let _ = package;
            false
        }
    }

    #[cfg(target_os = "macos")]
    pub fn new(_paths: &'a UpstreamPaths, _package_id: &str) -> Result<Self> {
        Err(anyhow!("Desktop integration is unsupported on macOS"))
    }

    #[cfg(not(target_os = "macos"))]
    pub fn new(paths: &'a UpstreamPaths, package_id: &str) -> Result<Self> {
        #[cfg(target_os = "linux")]
        let backend = PlatformDesktopHandler::linux(LinuxDesktopHandler::new(
            package_id,
            &paths.install.tmp_dir,
        )?);

        #[cfg(windows)]
        let backend = {
            let _ = package_id;
            PlatformDesktopHandler::windows(WindowsDesktopHandler::new())
        };

        Ok(Self { paths, backend })
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn with_appimage_resources(mut self, path: PathBuf) -> Self {
        let PlatformDesktopHandler::Linux(handler) = &mut self.backend;
        handler.staged_resources = path.is_dir().then_some(path);
        self
    }

    fn package_settings(
        paths: &UpstreamPaths,
        package: &Package,
    ) -> Result<crate::storage::database::PackageSettings> {
        use crate::storage::database::{PackageDatabase, PackageSettings};
        if !paths.metadata.packages_database_file.exists() {
            return Ok(PackageSettings::new(&package.id));
        }

        Ok(
            PackageDatabase::open(&paths.metadata.packages_database_file)?
                .get_package_settings(&package.id)?
                .unwrap_or_else(|| PackageSettings::new(&package.id)),
        )
    }

    /// Rewrite only launch commands in an existing managed entry, preserving metadata.
    pub fn update_launch_targets(
        paths: &UpstreamPaths,
        package: &Package,
        settings: &crate::storage::database::PackageSettings,
    ) -> Result<()> {
        #[cfg(any(target_os = "linux", windows))]
        {
            let entry = Self::managed_entry_path(paths, &package.id)?;
            Self::update_entry_launch_targets(package, settings, &entry)?;
        }

        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = (paths, package, settings);

        Ok(())
    }

    fn update_entry_launch_targets(
        package: &Package,
        settings: &crate::storage::database::PackageSettings,
        entry: &Path,
    ) -> Result<()> {
        #[cfg(target_os = "linux")]
        if entry.is_file() {
            let content = fs::read_to_string(entry)?;
            let updated = LinuxDesktopHandler::adapt_launch_commands(
                &content,
                package,
                settings.desktop_launch_options.as_deref(),
            )?;

            if updated != content {
                write_atomic(entry, updated.as_bytes())?;
            }
        }

        #[cfg(windows)]
        WindowsDesktopHandler::update_launch_commands(
            entry,
            package,
            settings.desktop_launch_options.as_deref(),
        )?;
        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = (package, settings, entry);

        Ok(())
    }

    pub async fn enable_package_entry<H>(
        &self,
        package: &mut Package,
        message_callback: &mut Option<H>,
    ) -> Result<()>
    where
        H: FnMut(&str),
    {
        let install_path = package
            .install_path
            .clone()
            .ok_or_else(|| anyhow!("Package '{}' has no install path recorded", package.id))?;

        let previous_icon_path = package.icon_path.clone();
        let icon_path = self
            .backend
            .add_icon(
                self.paths,
                package,
                &install_path,
                &self.paths.state.icons_dir,
                message_callback,
            )
            .await
            .context(format!("Failed to add icon for '{}'", package.id))?;

        let mut desktop_package = package.clone();
        desktop_package.icon_path = icon_path.clone();
        let desktop_entry = crate::models::artifact::DesktopEntry::from_package(&desktop_package);

        if let Err(err) = self
            .backend
            .create_entry(
                self.paths,
                &desktop_package.id,
                &install_path,
                &desktop_package.filetype,
                desktop_entry,
                message_callback,
            )
            .await
            .context(format!(
                "Failed to create desktop entry for '{}'",
                desktop_package.id
            ))
        {
            if let Some(new_icon_path) = icon_path.as_ref()
                && Some(new_icon_path) != previous_icon_path.as_ref()
                && new_icon_path.exists()
            {
                fs::remove_file(new_icon_path).context(format!(
                    "Failed to remove icon file at '{}'",
                    new_icon_path.display()
                ))?;
            }

            return Err(err);
        }

        Self::update_launch_targets(
            self.paths,
            &desktop_package,
            &Self::package_settings(self.paths, &desktop_package)?,
        )?;
        package.icon_path = icon_path;
        if let Some(previous_icon_path) = previous_icon_path
            && Some(&previous_icon_path) != package.icon_path.as_ref()
            && previous_icon_path.exists()
        {
            fs::remove_file(&previous_icon_path).context(format!(
                "Failed to remove previous icon file at '{}'",
                previous_icon_path.display()
            ))?;
        }

        Ok(())
    }

    pub async fn prepare_package_entry<H>(
        &self,
        staged_package: &Package,
        final_package: &mut Package,
        entry_path: &Path,
        icons_dir: &Path,
        message_callback: &mut Option<H>,
    ) -> Result<Option<PathBuf>>
    where
        H: FnMut(&str),
    {
        let staged_install_path = staged_package
            .install_path
            .as_ref()
            .ok_or_else(|| anyhow!("Staged package '{}' has no install path", staged_package.id))?;

        let staged_icon = self
            .backend
            .add_icon(
                self.paths,
                staged_package,
                staged_install_path,
                icons_dir,
                message_callback,
            )
            .await
            .context(format!("Failed to prepare icon for '{}'", final_package.id))?;

        let final_icon = staged_icon.as_ref().map(|path| {
            self.paths
                .state
                .icons_dir
                .join(path.file_name().expect("staged icon output has a filename"))
        });

        let mut desktop_package = final_package.clone();
        desktop_package.icon_path = final_icon.clone();
        let desktop_entry = crate::models::artifact::DesktopEntry::from_package(&desktop_package);
        self.backend
            .create_staged_entry(
                StagedDesktopEntry {
                    staged_install_path,
                    #[cfg(windows)]
                    staged_executable: staged_package
                        .primary_executable()
                        .map(|exec| exec.path.as_path()),
                    filetype: &final_package.filetype,
                    entry: desktop_entry,
                    path: entry_path,
                },
                message_callback,
            )
            .await?;

        Self::update_entry_launch_targets(
            &desktop_package,
            &Self::package_settings(self.paths, &desktop_package)?,
            entry_path,
        )?;
        final_package.icon_path = final_icon;
        Ok(staged_icon)
    }

    pub fn disable_package_entry<H>(
        &self,
        package: &mut Package,
        message_callback: &mut Option<H>,
    ) -> Result<()>
    where
        H: FnMut(&str),
    {
        if let Some(callback) = message_callback.as_mut() {
            callback("Removing desktop entry ...");
        }

        self.backend
            .remove_entry(self.paths, &package.id)
            .context(format!(
                "Failed to remove desktop entry for '{}'",
                package.id
            ))?;

        if let Some(icon_path) = package.icon_path.take()
            && icon_path.exists()
        {
            fs::remove_file(&icon_path).context(format!(
                "Failed to remove icon file at '{}'",
                icon_path.display()
            ))?;
            if let Some(callback) = message_callback.as_mut() {
                callback(&format!("Removed stored icon: {}", icon_path.display()));
            }
        }

        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn remove_entry(_paths: &UpstreamPaths, _name: &str) -> Result<()> {
        Err(anyhow!("Desktop integration is unsupported on macOS"))
    }

    #[cfg(not(target_os = "macos"))]
    pub fn remove_entry(paths: &UpstreamPaths, name: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        return LinuxDesktopHandler::remove_entry(paths, name);
        #[cfg(windows)]
        return WindowsDesktopHandler::remove_entry(paths, name);
    }

    pub fn snapshot_for_package(
        paths: &UpstreamPaths,
        package: &Package,
    ) -> Result<DesktopSnapshot> {
        let entry = FileSnapshot::capture(Self::managed_entry_path(paths, &package.id)?)?;
        let icon = package
            .icon_path
            .as_ref()
            .map(|path| FileSnapshot::capture(path.clone()))
            .transpose()?;

        Ok(DesktopSnapshot { entry, icon })
    }

    pub fn rename_entry(paths: &UpstreamPaths, old_name: &str, new_name: &str) -> Result<bool> {
        let source = Self::managed_entry_path(paths, old_name)?;
        let destination = Self::managed_entry_path(paths, new_name)?;

        if path_exists_no_follow(&destination)? {
            return Err(anyhow!(
                "Refusing to overwrite existing desktop entry '{}'",
                destination.display()
            ));
        }

        if !path_exists_no_follow(&source)? {
            return Ok(false);
        }

        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }

        fs::rename(&source, &destination).with_context(|| {
            format!(
                "Failed to rename desktop entry '{}' to '{}'",
                source.display(),
                destination.display()
            )
        })?;
        Ok(true)
    }

    #[cfg(target_os = "macos")]
    pub fn managed_entry_path(_paths: &UpstreamPaths, _name: &str) -> Result<PathBuf> {
        Err(anyhow!("Desktop integration is unsupported on macOS"))
    }

    #[cfg(not(target_os = "macos"))]
    pub fn managed_entry_path(paths: &UpstreamPaths, name: &str) -> Result<PathBuf> {
        #[cfg(target_os = "linux")]
        return Ok(LinuxDesktopHandler::managed_entry_path(paths, name));
        #[cfg(windows)]
        return Ok(WindowsDesktopHandler::managed_entry_path(paths, name));
    }

    #[cfg(windows)]
    pub fn legacy_entry_path(paths: &UpstreamPaths, name: &str) -> PathBuf {
        WindowsDesktopHandler::legacy_entry_path(paths, name)
    }

    #[cfg(windows)]
    pub fn remove_legacy_entry(paths: &UpstreamPaths, name: &str) -> Result<()> {
        WindowsDesktopHandler::remove_legacy_entry(paths, name)
    }

    #[cfg(windows)]
    pub fn notify_start_menu_shortcuts_created(directory: &Path) {
        if let Err(error) = WindowsDesktopHandler::notify_shortcuts_created(directory) {
            tracing::warn!(path = %directory.display(), %error, "Could not notify Windows about new Start menu shortcuts");
        }
    }

    pub fn entry_exists(paths: &UpstreamPaths, name: &str) -> Result<bool> {
        #[cfg(target_os = "macos")]
        {
            let _ = (paths, name);
            Ok(false)
        }

        #[cfg(not(target_os = "macos"))]
        {
            let managed_path = Self::managed_entry_path(paths, name)?;

            #[cfg(windows)]
            {
                Ok(path_exists_no_follow(&managed_path)?
                    || path_exists_no_follow(&Self::legacy_entry_path(paths, name))?)
            }

            #[cfg(not(windows))]
            path_exists_no_follow(&managed_path)
        }
    }
}
