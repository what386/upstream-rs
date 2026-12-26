use anyhow::{Context, Result, anyhow, bail};

use crate::{
    application::cancellation,
    models::upstream::Package,
    providers::assets::filenames::filesystem_name,
    services::{
        integration::{
            CompletionManager, DesktopManager, ShellManager, SymlinkManager, UnitManager,
        },
        packaging::{PackagePhase, PackageProgressEvent, staging::InstallWorkspace},
    },
    storage::database::PackageDatabase,
    utils::{
        filesystem::{path_exists_no_follow, safe_move},
        static_paths::UpstreamPaths,
    },
};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

macro_rules! progress {
    ($cb:expr, $event:expr) => {{
        let event = $event;
        event.log();
        if let Some(cb) = $cb.as_mut() {
            cb(event);
        }
    }};
}

pub struct PreparedInstall {
    package: Package,
    workspace: InstallWorkspace,
    final_icon_path: Option<PathBuf>,
    staged_desktop_path: Option<PathBuf>,
}

impl PreparedInstall {
    pub fn new(package: Package, workspace: InstallWorkspace) -> Self {
        Self {
            package,
            workspace,
            final_icon_path: None,
            staged_desktop_path: None,
        }
    }

    fn remap_path(&self, paths: &UpstreamPaths, staged: &Path) -> Result<PathBuf> {
        let relative = staged
            .strip_prefix(self.workspace.root())
            .with_context(|| {
                format!(
                    "Prepared path '{}' is outside replacement payload directory '{}'",
                    staged.display(),
                    self.workspace.root().display()
                )
            })?;

        Ok(paths.dirs.packages_dir.join(relative))
    }

    fn final_package(&self, paths: &UpstreamPaths) -> Result<Package> {
        let mut package = self.package.clone();
        package.install_path = package
            .install_path
            .as_deref()
            .map(|path| self.remap_path(paths, path))
            .transpose()?;
        for executable in &mut package.executables {
            anyhow::ensure!(
                !executable.name.trim().is_empty(),
                "Prepared executable '{}' has an empty command alias",
                executable.path.display()
            );

            executable.path = self.remap_path(paths, &executable.path)?;
        }

        package.icon_path = self.final_icon_path.clone();
        Ok(package)
    }

    async fn prepare_desktop_data<H>(
        &mut self,
        paths: &UpstreamPaths,
        message_callback: &mut Option<H>,
    ) -> Result<()>
    where
        H: FnMut(&str),
    {
        let desktop_manager = DesktopManager::new(paths, &self.package.id)?;
        #[cfg(target_os = "linux")]
        let desktop_manager =
            desktop_manager.with_appimage_resources(self.workspace.appimage_resources_dir());

        let mut final_package = self.final_package(paths)?;
        let desktop_path = self.workspace.desktop_path(&self.package.id)?;
        desktop_manager
            .prepare_package_entry(
                &self.package,
                &mut final_package,
                &desktop_path,
                self.workspace.icons_dir(),
                message_callback,
            )
            .await
            .context("Failed to prepare desktop integration data")?;
        self.final_icon_path = final_package.icon_path;
        self.staged_desktop_path = Some(desktop_path);

        Ok(())
    }

    fn activate_payload(&self, paths: &UpstreamPaths) -> Result<Package> {
        let staged_install_path = self
            .package
            .install_path
            .as_ref()
            .ok_or_else(|| anyhow!("Prepared package has no install path"))?;

        let package = self.final_package(paths)?;
        let final_install_path = package
            .install_path
            .as_ref()
            .ok_or_else(|| anyhow!("Prepared package has no final install path"))?;

        move_into_vacant_path(staged_install_path, final_install_path).with_context(|| {
            format!(
                "Failed to activate prepared package from '{}' to '{}'",
                staged_install_path.display(),
                final_install_path.display()
            )
        })?;
        Ok(package)
    }

    async fn prepare_generated_completions<H>(&self, message_callback: &mut Option<H>) -> Result<()>
    where
        H: FnMut(&str),
    {
        if self.workspace.integration.shell_completions
            && self.workspace.integration.generate_shell_completions
            && let Some(executable) = self.package.primary_executable()
            && !DesktopManager::should_auto_integrate(&self.package)
            && let Err(error) = CompletionManager::with_paths(self.workspace.completions())
                .generate_missing(executable, self.workspace.root(), message_callback)
                .await
        {
            if error.is::<cancellation::Cancelled>() {
                return Err(error);
            }

            if let Some(callback) = message_callback.as_mut() {
                callback(&format!("Completion generation skipped: {error:#}"));
            }
        }

        cancellation::check()
    }

    fn install_completions(
        &self,
        paths: &UpstreamPaths,
        backup_dir: &Path,
        backups: &mut Vec<(PathBuf, PathBuf)>,
        activated: &mut Vec<PathBuf>,
    ) -> Result<()> {
        if !self.workspace.integration.shell_completions {
            return Ok(());
        }

        let executable_name = filesystem_name(self.package.primary_executable_name());
        let staged = CompletionManager::with_paths(self.workspace.completions())
            .package_completion_paths(&executable_name);

        let installed = CompletionManager::new(paths).package_completion_paths(&executable_name);
        for (source, destination) in staged.into_iter().zip(installed) {
            if !source.exists() {
                continue;
            }

            backup_completion(&destination, backup_dir, backups)?;
            move_into_vacant_path(&source, &destination).with_context(|| {
                format!(
                    "Failed to activate completion '{}' at '{}'",
                    source.display(),
                    destination.display()
                )
            })?;
            activated.push(destination);
        }

        Ok(())
    }

    fn install_desktop_artifacts(
        &self,
        paths: &UpstreamPaths,
        activated: &mut Vec<PathBuf>,
    ) -> Result<()> {
        if let Some(staged_icon_path) = self.final_icon_path.as_ref().and_then(|final_icon| {
            final_icon
                .file_name()
                .map(|name| self.workspace.icons_dir().join(name))
        }) && staged_icon_path.exists()
        {
            let final_icon_path = self
                .final_icon_path
                .as_ref()
                .expect("staged icon has a final path");

            move_into_vacant_path(&staged_icon_path, final_icon_path).with_context(|| {
                format!(
                    "Failed to activate prepared icon '{}' at '{}'",
                    staged_icon_path.display(),
                    final_icon_path.display()
                )
            })?;
            activated.push(final_icon_path.clone());
        }

        if let Some(staged_desktop_path) = self.staged_desktop_path.as_ref()
            && staged_desktop_path.exists()
        {
            let destination = DesktopManager::managed_entry_path(paths, &self.package.id)?;
            move_into_vacant_path(staged_desktop_path, &destination).with_context(|| {
                format!(
                    "Failed to activate prepared desktop entry '{}' at '{}'",
                    staged_desktop_path.display(),
                    destination.display()
                )
            })?;
            activated.push(destination.clone());
            #[cfg(windows)]
            {
                DesktopManager::remove_legacy_entry(paths, &self.package.id)?;
                DesktopManager::notify_start_menu_shortcuts_created(&destination);
            }
        }

        Ok(())
    }
}

fn collision_path(path: &Path) -> PathBuf {
    #[cfg(any(windows, target_os = "macos"))]
    {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        path.to_path_buf()
    }
}

fn check_payload_owner(installed: &[Package], package_id: &str, destination: &Path) -> Result<()> {
    let destination_key = collision_path(destination);
    for package in installed {
        if package.id != package_id
            && let Some(path) = &package.install_path
        {
            let existing = collision_path(path);
            if destination_key.starts_with(&existing) || existing.starts_with(&destination_key) {
                bail!(
                    "Activation destination '{}' overlaps the installation of package '{}'",
                    destination.display(),
                    package.id
                );
            }
        }
    }

    Ok(())
}

fn check_vacant_path(destination: &Path) -> Result<()> {
    anyhow::ensure!(
        !path_exists_no_follow(destination)?,
        "Activation destination '{}' already exists",
        destination.display()
    );

    Ok(())
}

fn move_into_vacant_path(source: &Path, destination: &Path) -> Result<()> {
    check_vacant_path(destination)?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }

    safe_move::move_file_or_dir(source, destination)
}

fn backup_completion(
    path: &Path,
    backup_dir: &Path,
    backups: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };

    anyhow::ensure!(
        metadata.is_file() || metadata.is_symlink(),
        "Refusing to replace non-file completion path '{}'",
        path.display()
    );

    let stored = backup_dir
        .join("completions")
        .join(backups.len().to_string());

    move_into_vacant_path(path, &stored)
        .with_context(|| format!("Failed to back up completion '{}'", path.display()))?;
    backups.push((path.to_path_buf(), stored));
    Ok(())
}

fn restore_integrations(backups: &[(PathBuf, PathBuf)], errors: &mut Vec<String>) {
    for (original, stored) in backups.iter().rev() {
        if let Err(error) = move_into_vacant_path(stored, original) {
            errors.push(format!(
                "failed to restore integration '{}': {error:#}",
                original.display()
            ));
        }
    }
}

#[derive(Debug)]
pub struct ReplacementBackup {
    previous_package: Package,
    original_install_path: PathBuf,
    backup_dir: PathBuf,
    package_backup_path: PathBuf,
    moved_integrations: Vec<(PathBuf, PathBuf)>,
    removed_links: Vec<(PathBuf, PathBuf)>,
    activated_paths: Vec<PathBuf>,
    units_attempted: bool,
}

#[derive(Debug)]
pub(crate) struct IncompleteRecovery {
    action: &'static str,
    package: String,
    errors: Vec<String>,
}

impl std::fmt::Display for IncompleteRecovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} for '{}' (recovery incomplete): {}",
            self.action,
            self.package,
            self.errors.join("; ")
        )
    }
}

impl ReplacementBackup {
    pub fn new(
        previous_package: Package,
        original_install_path: PathBuf,
        backup_dir: PathBuf,
    ) -> Result<Self> {
        let file_name = original_install_path
            .file_name()
            .ok_or_else(|| {
                anyhow!(
                    "Install path '{}' has no filename",
                    original_install_path.display()
                )
            })?
            .to_os_string();

        Ok(Self {
            previous_package,
            original_install_path,
            package_backup_path: backup_dir.join("package").join(file_name),
            backup_dir,
            moved_integrations: Vec::new(),
            removed_links: Vec::new(),
            activated_paths: Vec::new(),
            units_attempted: false,
        })
    }

    fn move_package(&self) -> Result<()> {
        let parent = self
            .package_backup_path
            .parent()
            .expect("package backup path has a parent");

        fs::create_dir_all(parent).with_context(|| {
            format!(
                "Failed to create package backup directory '{}'",
                parent.display()
            )
        })?;
        safe_move::move_file_or_dir(&self.original_install_path, &self.package_backup_path)
    }

    fn move_integration(&mut self, original: PathBuf, category: &str) -> Result<()> {
        match fs::symlink_metadata(&original) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("Failed to inspect integration '{}'", original.display())
                });
            }
        }

        let file_name = original
            .file_name()
            .ok_or_else(|| anyhow!("Integration path '{}' has no filename", original.display()))?;

        let backup = self.backup_dir.join(category).join(file_name);
        if let Some(parent) = backup.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "Failed to create integration backup directory '{}'",
                    parent.display()
                )
            })?;
        }

        safe_move::move_file_or_dir(&original, &backup)?;
        self.moved_integrations.push((original, backup));
        Ok(())
    }

    pub fn move_integrations(&mut self, paths: &UpstreamPaths) -> Result<()> {
        for path in CompletionManager::new(paths).installed_paths(&self.previous_package) {
            backup_completion(&path, &self.backup_dir, &mut self.moved_integrations)?;
        }

        for path in UnitManager::new(paths).backup_paths(&self.previous_package.id)? {
            self.move_integration(path, "units")?;
        }

        #[cfg(not(target_os = "macos"))]
        self.move_integration(
            DesktopManager::managed_entry_path(paths, &self.previous_package.id)?,
            "desktop",
        )?;
        #[cfg(windows)]
        self.move_integration(
            DesktopManager::legacy_entry_path(paths, &self.previous_package.id),
            "legacy-desktop",
        )?;
        if let Some(icon_path) = self.previous_package.icon_path.clone() {
            self.move_integration(icon_path, "icons")?;
        }

        Ok(())
    }

    #[cfg(test)]
    pub(super) fn record_activated_path(&mut self, path: PathBuf) {
        self.activated_paths.push(path);
    }
}

/// A fully activated replacement whose transient snapshot is retained until
/// package metadata has been persisted.
#[derive(Debug)]
pub struct PendingReplacement {
    package: Package,
    backup: ReplacementBackup,
}

impl PendingReplacement {
    pub fn package(&self) -> &Package {
        &self.package
    }
}

pub struct PackageActivator<'a> {
    paths: &'a UpstreamPaths,
}

impl<'a> PackageActivator<'a> {
    pub fn new(paths: &'a UpstreamPaths) -> Self {
        Self { paths }
    }

    fn check_activation_aliases(
        &self,
        installed: &[Package],
        package: &Package,
        previous_links: &[(PathBuf, PathBuf)],
        replacing: bool,
    ) -> Result<()> {
        let manager = SymlinkManager::new(&self.paths.state.symlinks_dir);
        let mut reserved_paths = HashMap::new();
        for installed_package in installed {
            if replacing && installed_package.id == package.id {
                continue;
            }

            for executable in &installed_package.executables {
                for path in manager.link_paths(&executable.name) {
                    reserved_paths.insert(collision_path(&path), &installed_package.id);
                }
            }
        }

        let previous_paths: HashSet<_> = previous_links
            .iter()
            .map(|(path, _)| collision_path(path))
            .collect();

        let mut link_names = HashSet::new();
        for executable in &package.executables {
            let alias = &executable.name;
            SymlinkManager::validate_name(alias)?;
            for path in manager.link_paths(alias) {
                let key = collision_path(&path);
                if let Some(owner) = reserved_paths.get(&key) {
                    bail!("Command alias '{alias}' is already owned by package '{owner}'");
                }

                let was_owned = previous_paths.contains(&key);
                anyhow::ensure!(
                    link_names.insert(key),
                    "Duplicate runtime link '{}'",
                    path.display()
                );

                if path_exists_no_follow(&path)? {
                    anyhow::ensure!(
                        was_owned,
                        "Runtime link '{}' already exists",
                        path.display()
                    );
                }
            }
        }

        Ok(())
    }

    fn runtime_links_for_replacement(&self, package: &Package) -> Result<Vec<(PathBuf, PathBuf)>> {
        let manager = SymlinkManager::new(&self.paths.state.symlinks_dir);
        let mut links = Vec::new();
        for executable in &package.executables {
            SymlinkManager::validate_name(&executable.name)?;
            for path in manager.link_paths(&executable.name) {
                if path_exists_no_follow(&path)? {
                    anyhow::ensure!(
                        SymlinkManager::points_to(&path, &executable.path)?,
                        "Runtime link '{}' does not belong to package '{}'",
                        path.display(),
                        package.id
                    );

                    if !links.iter().any(|(link, _)| link == &path) {
                        links.push((path, executable.path.clone()));
                    }
                }
            }
        }

        Ok(links)
    }

    fn undo_activation(
        &self,
        package_id: &str,
        activated_paths: &[PathBuf],
        completion_backups: &[(PathBuf, PathBuf)],
        units_attempted: bool,
    ) -> Result<()> {
        let mut errors = Vec::new();
        if units_attempted && let Err(error) = UnitManager::new(self.paths).remove(package_id) {
            errors.push(format!("failed to remove user units: {error:#}"));
        }

        for path in activated_paths.iter().rev() {
            if let Err(error) = Self::remove_path_if_exists(path) {
                errors.push(format!(
                    "failed to undo activation at '{}': {error:#}",
                    path.display()
                ));
            }
        }

        restore_integrations(completion_backups, &mut errors);

        if errors.is_empty() {
            Ok(())
        } else {
            Err(anyhow!("Activation cleanup failed: {}", errors.join("; ")))
        }
    }

    pub fn remove_path_if_exists(path: &Path) -> Result<()> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error).context(format!("Failed to inspect path '{}'", path.display()));
            }
        };

        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            fs::remove_dir_all(path)
                .context(format!("Failed to remove directory '{}'", path.display()))?;
        } else {
            fs::remove_file(path).context(format!("Failed to remove file '{}'", path.display()))?;
        }

        Ok(())
    }

    pub fn transient_snapshot_paths(paths: &UpstreamPaths) -> Result<Vec<PathBuf>> {
        let entries = match fs::read_dir(&paths.install.tmp_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).context(format!(
                    "Failed to inspect replacement temp directory '{}'",
                    paths.install.tmp_dir.display()
                ));
            }
        };

        let mut snapshots = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".old"))
            })
            .collect::<Vec<_>>();

        snapshots.sort();
        Ok(snapshots)
    }

    pub fn cleanup_transient_snapshots(paths: &UpstreamPaths) -> Result<()> {
        for snapshot in Self::transient_snapshot_paths(paths)? {
            Self::remove_path_if_exists(&snapshot).context(format!(
                "Failed to remove transient snapshot '{}'",
                snapshot.display()
            ))?;
        }

        Ok(())
    }
}

// Activate a package with no existing install.
// No previous version or backup — failure just means
// undoing whatever partial activation happened and leaving no trace.
impl<'a> PackageActivator<'a> {
    pub async fn install_new<H, P>(
        &self,
        package_database: &mut PackageDatabase,
        prepared: PreparedInstall,
        add_entry: Option<bool>,
        message_callback: &mut Option<H>,
        progress_callback: &mut Option<P>,
    ) -> Result<Package>
    where
        H: FnMut(&str),
        P: FnMut(PackageProgressEvent),
    {
        self.install_new_with_settings(
            package_database,
            prepared,
            add_entry,
            None,
            message_callback,
            progress_callback,
        )
        .await
    }

    #[tracing::instrument(skip_all, fields(package = %prepared.package.id, version = %prepared.package.version))]
    pub async fn install_new_with_settings<H, P>(
        &self,
        package_database: &mut PackageDatabase,
        mut prepared: PreparedInstall,
        add_entry: Option<bool>,
        trust_mode: Option<crate::models::common::enums::TrustMode>,
        message_callback: &mut Option<H>,
        progress_callback: &mut Option<P>,
    ) -> Result<Package>
    where
        H: FnMut(&str),
        P: FnMut(PackageProgressEvent),
    {
        cancellation::check()?;
        let started = Instant::now();
        tracing::debug!("Package activation started");
        let installed = package_database.list_packages()?;
        anyhow::ensure!(
            installed
                .iter()
                .all(|package| package.id != prepared.package.id),
            "Package '{}' is already installed",
            prepared.package.id
        );

        self.check_activation_aliases(&installed, &prepared.package, &[], false)
            .context("Failed to activate runtime link")?;
        let destination = prepared
            .package
            .install_path
            .as_deref()
            .ok_or_else(|| anyhow!("Prepared package has no install path"))?;

        let destination = prepared.remap_path(self.paths, destination)?;
        check_payload_owner(&installed, &prepared.package.id, &destination)?;
        check_vacant_path(&destination)?;
        let auto_desktop =
            add_entry.is_none() && DesktopManager::should_auto_integrate(&prepared.package);

        if add_entry == Some(true) || auto_desktop {
            progress!(
                progress_callback,
                PackageProgressEvent::Phase(PackagePhase::CreatingDesktopEntry)
            );

            let result = prepared
                .prepare_desktop_data(self.paths, message_callback)
                .await;

            if add_entry == Some(true) {
                result?;
            } else if let Err(error) = result {
                if let Some(callback) = message_callback.as_mut() {
                    callback(&format!("Automatic desktop integration skipped: {error:#}"));
                }
            } else if let Some(callback) = message_callback.as_mut() {
                callback("Detected desktop application; creating launcher");
            }
        }

        prepared
            .prepare_generated_completions(message_callback)
            .await?;
        let updated_package = prepared.activate_payload(self.paths)?;
        let mut activated_paths: Vec<_> = updated_package.install_path.iter().cloned().collect();
        let mut completion_backups = Vec::new();
        let mut units_attempted = false;
        let activation_result = (|| {
            let links = SymlinkManager::new(&self.paths.state.symlinks_dir);
            for executable in &updated_package.executables {
                activated_paths.push(
                    links
                        .create_link(&executable.path, &executable.name)
                        .context("Failed to activate runtime link")?,
                );
            }

            prepared.install_completions(
                self.paths,
                &prepared.workspace.root().join("backup"),
                &mut completion_backups,
                &mut activated_paths,
            )?;
            units_attempted = true;
            UnitManager::new(self.paths)
                .install(&updated_package, &prepared.workspace.units_dir)?;
            if prepared.staged_desktop_path.is_some() {
                prepared.install_desktop_artifacts(self.paths, &mut activated_paths)?;
            }

            Ok::<(), anyhow::Error>(())
        })();

        if let Err(error) = activation_result {
            if let Err(cleanup) = self.undo_activation(
                &updated_package.id,
                &activated_paths,
                &completion_backups,
                units_attempted,
            ) {
                return Err(anyhow!(
                    "{error:#}. Additionally failed to undo partial install activation: {cleanup:#}"
                ));
            }

            return Err(error);
        }

        progress!(
            progress_callback,
            PackageProgressEvent::Phase(PackagePhase::SavingMetadata)
        );

        let persist_result = if trust_mode.is_some() {
            let mut settings = crate::storage::database::PackageSettings::new(&updated_package.id);

            settings.trust_mode = trust_mode;
            package_database.upsert_package_with_settings(&updated_package, &settings)
        } else {
            package_database.upsert_package(&updated_package)
        };

        if let Err(error) = persist_result {
            let _ = self.undo_activation(
                &updated_package.id,
                &activated_paths,
                &completion_backups,
                units_attempted,
            );

            return Err(error).context(format!(
                "Failed to save package '{}' to storage",
                updated_package.id
            ));
        }

        crate::storage::updates::invalidate(self.paths, &updated_package.id);

        if let Err(error) = ShellManager::new(&self.paths.generated.paths_file)
            .regenerate_paths(package_database, self.paths)
        {
            let _ = package_database.remove_package(&updated_package.id);
            let _ = self.undo_activation(
                &updated_package.id,
                &activated_paths,
                &completion_backups,
                units_attempted,
            );

            return Err(error).context(format!(
                "Failed to refresh shell PATH after installing '{}'",
                updated_package.id
            ));
        }

        UnitManager::new(self.paths)
            .notify_available_with_progress(&updated_package.id, progress_callback);
        tracing::info!(
            destination = updated_package
                .install_path
                .as_ref()
                .map(|path| path.display().to_string()),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "Package activated"
        );

        Ok(updated_package)
    }
}

// Replace a package that is already installed.
// A previous version exists, so every step backs up before it overwrites and
// restore_after_failure can put the old version fully back if anything fails.
impl<'a> PackageActivator<'a> {
    #[tracing::instrument(skip_all, fields(package = %previous_package.id, from_version = %previous_package.version, to_version = %prepared.package.version))]
    pub async fn replace<H, P>(
        &self,
        previous_package: &Package,
        mut prepared: PreparedInstall,
        restore_desktop: bool,
        message_callback: &mut Option<H>,
        progress_callback: &mut Option<P>,
    ) -> Result<PendingReplacement>
    where
        H: FnMut(&str),
        P: FnMut(PackageProgressEvent),
    {
        cancellation::check()?;
        let started = Instant::now();
        tracing::debug!("Package replacement activation started");
        anyhow::ensure!(
            previous_package.id == prepared.package.id,
            "Replacement package ID does not match the installed package"
        );

        let previous_links = self.runtime_links_for_replacement(previous_package)?;
        let installed =
            PackageDatabase::open(&self.paths.metadata.packages_database_file)?.list_packages()?;

        self.check_activation_aliases(&installed, &prepared.package, &previous_links, true)?;
        if restore_desktop {
            prepared
                .prepare_desktop_data(self.paths, message_callback)
                .await?;
        }

        cancellation::check()?;
        let original_install_path = previous_package
            .install_path
            .as_ref()
            .ok_or_else(|| {
                anyhow!(
                    "Package '{}' has no install path recorded",
                    previous_package.id
                )
            })?
            .clone();

        let updated_package = prepared.final_package(self.paths)?;
        let final_install_path = updated_package
            .install_path
            .as_ref()
            .ok_or_else(|| anyhow!("Prepared replacement has no final install path"))?;

        check_payload_owner(&installed, &previous_package.id, &original_install_path)?;
        check_payload_owner(&installed, &previous_package.id, final_install_path)?;
        if final_install_path != &original_install_path {
            check_vacant_path(final_install_path)?;
        }

        prepared
            .prepare_generated_completions(message_callback)
            .await?;
        let backup_dir = Self::backup_dir(self.paths, &previous_package.id)?;
        let mut backup = ReplacementBackup::new(
            previous_package.clone(),
            original_install_path.clone(),
            backup_dir.clone(),
        )?;

        progress!(
            progress_callback,
            PackageProgressEvent::Phase(PackagePhase::CreatingSnapshot)
        );

        backup.move_package().with_context(|| {
            format!(
                "Failed to move active package '{}' into transient snapshot '{}'",
                original_install_path.display(),
                backup_dir.display()
            )
        })?;
        if let Err(error) = backup.move_integrations(self.paths) {
            return self.restore_after_failure(
                backup,
                error,
                "Failed to move existing integrations into transient snapshot",
                message_callback,
            );
        }

        if cancellation::is_requested() {
            return self.restore_after_failure(
                backup,
                crate::application::cancellation::Cancelled.into(),
                "Replacement interrupted",
                message_callback,
            );
        }

        for (path, target) in previous_links {
            if let Err(error) = fs::remove_file(&path) {
                return self.restore_after_failure(
                    backup,
                    anyhow::Error::from(error).context(format!(
                        "Failed to remove previous runtime link '{}'",
                        path.display()
                    )),
                    "Failed to activate prepared replacement",
                    message_callback,
                );
            }

            backup.removed_links.push((path, target));
        }

        let updated_package = match prepared.activate_payload(self.paths) {
            Ok(package) => package,
            Err(error) => {
                return self.restore_after_failure(
                    backup,
                    error,
                    "Failed to activate prepared replacement",
                    message_callback,
                );
            }
        };

        backup
            .activated_paths
            .extend(updated_package.install_path.iter().cloned());
        let links = SymlinkManager::new(&self.paths.state.symlinks_dir);
        for executable in &updated_package.executables {
            match links.create_link(&executable.path, &executable.name) {
                Ok(link) => backup.activated_paths.push(link),
                Err(error) => {
                    return self.restore_after_failure(
                        backup,
                        error.context("Failed to activate runtime link"),
                        "Failed to activate prepared replacement",
                        message_callback,
                    );
                }
            }
        }

        if let Err(error) = prepared.install_completions(
            self.paths,
            &backup.backup_dir,
            &mut backup.moved_integrations,
            &mut backup.activated_paths,
        ) {
            return self.restore_after_failure(
                backup,
                error,
                "Failed to activate prepared completions",
                message_callback,
            );
        }

        backup.units_attempted = true;
        if let Err(error) =
            UnitManager::new(self.paths).install(&updated_package, &prepared.workspace.units_dir)
        {
            return self.restore_after_failure(
                backup,
                error,
                "Failed to activate prepared user units",
                message_callback,
            );
        }

        if restore_desktop {
            progress!(
                progress_callback,
                PackageProgressEvent::Phase(PackagePhase::CreatingRuntimeLinks)
            );

            if let Err(error) =
                prepared.install_desktop_artifacts(self.paths, &mut backup.activated_paths)
            {
                progress!(
                    progress_callback,
                    PackageProgressEvent::Phase(PackagePhase::RollingBack)
                );

                return self.restore_after_failure(
                    backup,
                    error.context("Failed to activate prepared desktop integration"),
                    "Failed to activate prepared desktop integration",
                    message_callback,
                );
            }
        }

        tracing::debug!(
            destination = updated_package
                .install_path
                .as_ref()
                .map(|path| path.display().to_string()),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "Replacement activated; awaiting metadata persistence"
        );

        Ok(PendingReplacement {
            package: updated_package,
            backup,
        })
    }

    fn backup_dir(paths: &UpstreamPaths, package_name: &str) -> Result<PathBuf> {
        fs::create_dir_all(&paths.install.tmp_dir).context(format!(
            "Failed to create replacement temp directory '{}'",
            paths.install.tmp_dir.display()
        ))?;
        let backup_dir = paths
            .install
            .tmp_dir
            .join(format!("{}.old", filesystem_name(package_name)));

        if fs::symlink_metadata(&backup_dir).is_ok() {
            bail!(
                "Transient snapshot '{}' already exists",
                backup_dir.display()
            );
        }

        Ok(backup_dir)
    }

    #[tracing::instrument(skip_all, fields(package = %backup.previous_package.id))]
    pub fn restore_after_failure<H, T>(
        &self,
        backup: ReplacementBackup,
        failure: anyhow::Error,
        failure_context: &'static str,
        message_callback: &mut Option<H>,
    ) -> Result<T>
    where
        H: FnMut(&str),
    {
        let started = Instant::now();
        tracing::warn!(
            reason = failure_context,
            "Restoring previous package after failed replacement"
        );

        let mut errors = Vec::new();
        if let Err(error) = self.undo_activation(
            &backup.previous_package.id,
            &backup.activated_paths,
            &[],
            backup.units_attempted,
        ) {
            errors.push(format!("failed to undo replacement activation: {error:#}"));
        }

        if fs::symlink_metadata(&backup.original_install_path).is_err() {
            if let Err(error) =
                move_into_vacant_path(&backup.package_backup_path, &backup.original_install_path)
            {
                errors.push(format!("failed to restore active package: {error:#}"));
            }
        } else if fs::symlink_metadata(&backup.package_backup_path).is_ok() {
            errors.push(format!(
                "cannot restore '{}' because the destination still exists",
                backup.original_install_path.display()
            ));
        }

        for (path, target) in &backup.removed_links {
            if let Some(callback) = message_callback.as_mut() {
                callback(&format!("Restoring runtime link '{}'", path.display()));
            }

            if let Err(error) = SymlinkManager::create_symlink(target, path) {
                errors.push(format!(
                    "failed to restore runtime link '{}': {error:#}",
                    path.display()
                ));
            }
        }

        restore_integrations(&backup.moved_integrations, &mut errors);

        if errors.is_empty()
            && let Err(error) = Self::remove_path_if_exists(&backup.backup_dir)
        {
            errors.push(format!(
                "failed to remove transient snapshot '{}': {error:#}",
                backup.backup_dir.display()
            ));
        }

        if !errors.is_empty() {
            tracing::error!(
                recovery_errors = errors.len(),
                details = ?errors,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "Previous package restoration incomplete"
            );

            return Err(failure).context(IncompleteRecovery {
                action: failure_context,
                package: backup.previous_package.id,
                errors,
            });
        }

        tracing::info!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            "Previous package restored"
        );

        Err(failure).context(format!(
            "{} for '{}' (previous version restored)",
            failure_context, backup.previous_package.id
        ))
    }
}

// Persisting a replacement's metadata after activation has already succeeded
// on disk. Only relevant to the replace path — a new install persists inline
// as part of install_new_with_settings above.
impl<'a> PackageActivator<'a> {
    pub fn persist(
        &self,
        package_database: &mut PackageDatabase,
        replacement: PendingReplacement,
    ) -> Result<Package> {
        self.persist_with_progress(
            package_database,
            replacement,
            &mut None::<fn(PackageProgressEvent)>,
        )
    }

    #[tracing::instrument(skip_all, fields(package = %replacement.package.id, version = %replacement.package.version))]
    pub fn persist_with_progress<P>(
        &self,
        package_database: &mut PackageDatabase,
        replacement: PendingReplacement,
        progress_callback: &mut Option<P>,
    ) -> Result<Package>
    where
        P: FnMut(PackageProgressEvent),
    {
        let started = Instant::now();
        tracing::debug!("Persisting replacement metadata");
        if let Err(persistence_error) = package_database.upsert_package(&replacement.package) {
            return self.restore_after_failure(
                replacement.backup,
                persistence_error,
                "Failed to persist replacement",
                &mut None::<fn(&str)>,
            );
        }

        crate::storage::updates::invalidate(self.paths, &replacement.package.id);

        let had_units = replacement
            .backup
            .moved_integrations
            .iter()
            .any(|(path, _)| path.starts_with(&self.paths.integration.user_units_dir));

        let package = replacement.package;
        let backup_dir = replacement.backup.backup_dir;
        if let Err(error) = Self::remove_path_if_exists(&backup_dir) {
            #[cfg(windows)]
            {
                tracing::warn!(
                    package = %package.id,
                    path = %backup_dir.display(),
                    error = %format_args!("{error:#}"),
                    "Could not remove transient replacement snapshot"
                );

                eprintln!(
                    "Replacement succeeded, but transient snapshot couldn't be removed: '{}'. Run `upstream doctor --fix` after the conflicting process exits.",
                    backup_dir.display()
                );
            }

            #[cfg(not(windows))]
            return Err(error).context(format!(
                "Replacement succeeded, but transient snapshot couldn't be removed: '{}'",
                backup_dir.display()
            ));
        }

        ShellManager::new(&self.paths.generated.paths_file)
            .regenerate_paths(package_database, self.paths)
            .context(format!(
                "Replacement for '{}' was persisted, but shell PATH files could not be refreshed",
                package.id
            ))?;

        let units = UnitManager::new(self.paths);
        if had_units && units.installed_paths(&package.id)?.is_empty() {
            units.reload_after_change();
        }

        units.notify_available_with_progress(&package.id, progress_callback);
        tracing::info!(
            destination = package
                .install_path
                .as_ref()
                .map(|path| path.display().to_string()),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "Package replacement committed"
        );

        Ok(package)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        IncompleteRecovery, InstallWorkspace, PackageActivator, PreparedInstall, ReplacementBackup,
    };
    use crate::{
        models::{
            common::enums::{Channel, Filetype, Provider},
            upstream::Package,
        },
        storage::database::PackageDatabase,
        utils::test_support,
    };
    use std::fs;

    fn stage_binary(
        paths: &crate::utils::static_paths::UpstreamPaths,
        id: &str,
        alias: &str,
        filename: &str,
        bytes: &[u8],
    ) -> PreparedInstall {
        let workspace = InstallWorkspace::new(paths, id).unwrap();
        let asset = workspace.root().join(filename);
        fs::write(&asset, bytes).unwrap();
        let package = Package::with_defaults(
            id.to_owned(),
            id.to_owned(),
            Filetype::Binary,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        );

        let mut package = super::super::filetypes::handle_file(
            &workspace,
            &asset,
            package,
            &mut None::<fn(&str)>,
        )
        .unwrap();

        package.executables[0].name = alias.to_owned();
        PreparedInstall::new(package, workspace)
    }

    #[tokio::test]
    async fn activation_rejects_payload_and_alias_collisions() {
        use crate::services::integration::SymlinkManager;
        use crate::services::packaging::PackageProgressEvent;

        let root = test_support::temp_root("upstream-package-activation", "collision");
        let paths = test_support::upstream_paths(&root);
        fs::create_dir_all(&paths.state.symlinks_dir).unwrap();
        let mut db = PackageDatabase::open(&paths.metadata.packages_database_file).unwrap();
        let activator = PackageActivator::new(&paths);
        let mut messages = None::<fn(&str)>;
        let mut progress = None::<fn(PackageProgressEvent)>;

        let first = activator
            .install_new(
                &mut db,
                stage_binary(
                    &paths,
                    "owner/tool",
                    "tool",
                    "release-tool.bin",
                    b"#!/bin/sh\n# first\n",
                ),
                Some(false),
                &mut messages,
                &mut progress,
            )
            .await
            .unwrap();

        let rejected = activator
            .install_new(
                &mut db,
                stage_binary(
                    &paths,
                    "other/tool",
                    "tool",
                    "distinct.bin",
                    b"#!/bin/sh\n# second\n",
                ),
                Some(false),
                &mut messages,
                &mut progress,
            )
            .await
            .unwrap_err();

        assert!(format!("{rejected:#}").contains("already owned by package 'owner/tool'"));
        assert!(db.get_package("other/tool").unwrap().is_none());

        let rejected = activator
            .install_new(
                &mut db,
                stage_binary(
                    &paths,
                    "other/tool",
                    "other-tool",
                    "release-tool.bin",
                    b"#!/bin/sh\n# second\n",
                ),
                Some(false),
                &mut messages,
                &mut progress,
            )
            .await
            .unwrap_err();

        assert!(
            rejected
                .to_string()
                .contains("overlaps the installation of package")
        );

        assert!(db.get_package("other/tool").unwrap().is_none());

        let second = activator
            .install_new(
                &mut db,
                stage_binary(
                    &paths,
                    "other/tool",
                    "other-tool",
                    "distinct.bin",
                    b"#!/bin/sh\n# second\n",
                ),
                Some(false),
                &mut messages,
                &mut progress,
            )
            .await
            .unwrap();

        let rejected = activator
            .replace(
                &second,
                stage_binary(
                    &paths,
                    "other/tool",
                    "tool",
                    "distinct.bin",
                    b"#!/bin/sh\n# replacement\n",
                ),
                false,
                &mut messages,
                &mut progress,
            )
            .await
            .unwrap_err();

        assert!(
            rejected
                .to_string()
                .contains("already owned by package 'owner/tool'")
        );

        let rejected = activator
            .replace(
                &second,
                stage_binary(
                    &paths,
                    "other/tool",
                    "other-tool",
                    "release-tool.bin",
                    b"#!/bin/sh\n# replacement\n",
                ),
                false,
                &mut messages,
                &mut progress,
            )
            .await
            .unwrap_err();

        assert!(
            rejected
                .to_string()
                .contains("overlaps the installation of package")
        );

        let first_path = first.install_path.as_ref().unwrap();
        let second_path = second.install_path.as_ref().unwrap();
        assert_eq!(
            first_path,
            &paths.install.binaries_dir.join("release-tool.bin")
        );

        assert_eq!(
            second_path,
            &paths.install.binaries_dir.join("distinct.bin")
        );

        let links = SymlinkManager::new(&paths.state.symlinks_dir);
        for (name, path, contents) in [
            ("tool", first_path, b"#!/bin/sh\n# first\n".as_slice()),
            (
                "other-tool",
                second_path,
                b"#!/bin/sh\n# second\n".as_slice(),
            ),
        ] {
            assert_eq!(fs::read(path).unwrap(), contents);
            assert_eq!(fs::read(&links.link_paths(name)[0]).unwrap(), contents);
        }

        assert!(!paths.install.tmp_dir.join("other_tool.old").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn install_and_upgrade_overwrite_completions_by_command_name() {
        use crate::services::integration::CompletionManager;
        use crate::services::packaging::{PackageProgressEvent, PackageRemover};

        let root = test_support::temp_root("upstream-package-activation", "completion-conflict");
        let paths = test_support::upstream_paths(&root);
        fs::create_dir_all(&paths.state.symlinks_dir).unwrap();
        let mut db = PackageDatabase::open(&paths.metadata.packages_database_file).unwrap();
        let mut prepared = stage_binary(
            &paths,
            "owner/tool",
            "tool",
            "tool.bin",
            b"#!/bin/sh\n# payload\n",
        );

        let mut helper = prepared.package.executables[0].clone();
        helper.name = "helper".to_string();
        prepared.package.executables.push(helper);
        let completions = CompletionManager::new(&paths);
        let [bash, fish, ..] = completions.package_completion_paths("tool");
        let [legacy_helper, ..] = completions.package_completion_paths("helper");
        let [first, second, ..] = CompletionManager::with_paths(prepared.workspace.completions())
            .package_completion_paths("tool");

        fs::create_dir_all(fish.parent().unwrap()).unwrap();
        fs::write(&fish, b"existing completion").unwrap();
        let unrelated = fish.with_file_name("another-command.fish");
        fs::write(&unrelated, b"another command's completion").unwrap();
        fs::write(first, b"staged completion").unwrap();
        fs::write(second, b"staged fish completion").unwrap();
        let activator = PackageActivator::new(&paths);
        let package = activator
            .install_new(
                &mut db,
                prepared,
                Some(false),
                &mut None::<fn(&str)>,
                &mut None::<fn(PackageProgressEvent)>,
            )
            .await
            .unwrap();

        assert_eq!(fs::read(&bash).unwrap(), b"staged completion");
        assert_eq!(fs::read(&fish).unwrap(), b"staged fish completion");
        fs::write(&bash, b"edited completion\n").unwrap();
        fs::write(&legacy_helper, b"old secondary completion").unwrap();

        let prepared = stage_binary(
            &paths,
            "owner/tool",
            "tool",
            "tool.bin",
            b"#!/bin/sh\n# new payload\n",
        );

        let [first, second, ..] = CompletionManager::with_paths(prepared.workspace.completions())
            .package_completion_paths("tool");

        fs::write(first, b"updated completion").unwrap();
        fs::write(second, b"updated fish completion").unwrap();
        let replacement = activator
            .replace(
                &package,
                prepared,
                false,
                &mut None::<fn(&str)>,
                &mut None::<fn(PackageProgressEvent)>,
            )
            .await
            .unwrap();

        let package = activator.persist(&mut db, replacement).unwrap();
        assert_eq!(fs::read(&bash).unwrap(), b"updated completion");
        assert_eq!(fs::read(&fish).unwrap(), b"updated fish completion");
        assert!(!legacy_helper.exists());

        PackageRemover::new(&paths)
            .remove_package_files(&package, &mut None::<fn(&str)>)
            .unwrap();
        assert!(!bash.exists());
        assert!(!fish.exists());
        assert_eq!(
            fs::read(unrelated).unwrap(),
            b"another command's completion"
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn generates_missing_completions_only_when_enabled() {
        use crate::{
            services::integration::{CompletionManager, CompletionShell},
            storage::system::config::ConfigStorage,
        };

        if !CompletionManager::installed_shells().contains(&CompletionShell::Bash) {
            return;
        }

        let root = tempfile::tempdir().unwrap();
        let paths = test_support::upstream_paths(root.path());
        fs::create_dir_all(&paths.state.symlinks_dir).unwrap();
        let mut database = PackageDatabase::open(&paths.metadata.packages_database_file).unwrap();
        let activator = PackageActivator::new(&paths);
        let [bash, ..] = CompletionManager::new(&paths).package_completion_paths("tool");
        let stage = |bytes: &[u8]| stage_binary(&paths, "owner/tool", "tool", "tool.bin", bytes);
        let generator = b"#!/bin/sh\ncase \"$*\" in\n  --help) echo '  completions    Generate shell completions' ;;\n  'completions bash') echo '# generated bash completion' ;;\n  *) exit 1 ;;\nesac\n";
        let unsupported = b"#!/bin/sh\necho 'Shell completions are available online.'\n";
        let mut messages = None::<fn(&str)>;
        let mut progress = None::<fn(super::PackageProgressEvent)>;

        let installed = activator
            .install_new(
                &mut database,
                stage(generator),
                Some(false),
                &mut messages,
                &mut progress,
            )
            .await
            .unwrap();

        assert!(!bash.exists());

        ConfigStorage::new(&paths.config.config_file)
            .unwrap()
            .try_set_value("integration.generate_shell_completions", "true")
            .unwrap();
        let replacement = activator
            .replace(
                &installed,
                stage(unsupported),
                false,
                &mut messages,
                &mut progress,
            )
            .await
            .unwrap();

        let installed = activator.persist(&mut database, replacement).unwrap();
        assert!(!bash.exists());

        let replacement = activator
            .replace(
                &installed,
                stage(generator),
                false,
                &mut messages,
                &mut progress,
            )
            .await
            .unwrap();

        let installed = activator.persist(&mut database, replacement).unwrap();
        assert_eq!(
            fs::read_to_string(&bash).unwrap(),
            "# generated bash completion\n"
        );

        let prepared = stage(generator);
        let [staged_bash, ..] = CompletionManager::with_paths(prepared.workspace.completions())
            .package_completion_paths("tool");

        fs::write(staged_bash, "# bundled bash completion\n").unwrap();
        let replacement = activator
            .replace(&installed, prepared, false, &mut messages, &mut progress)
            .await
            .unwrap();

        activator.persist(&mut database, replacement).unwrap();
        assert_eq!(
            fs::read_to_string(&bash).unwrap(),
            "# bundled bash completion\n"
        );
    }

    #[tokio::test]
    async fn failed_install_restores_a_completion_it_overwrote() {
        use crate::services::integration::CompletionManager;
        use crate::services::packaging::PackageProgressEvent;

        let root = test_support::temp_root("upstream-package-activation", "completion-rollback");
        let paths = test_support::upstream_paths(&root);
        fs::create_dir_all(&paths.state.symlinks_dir).unwrap();
        let mut db = PackageDatabase::open(&paths.metadata.packages_database_file).unwrap();
        let prepared = stage_binary(
            &paths,
            "owner/tool",
            "tool",
            "tool.bin",
            b"#!/bin/sh\n# payload\n",
        );

        let [bash, fish, ..] = CompletionManager::new(&paths).package_completion_paths("tool");
        fs::create_dir_all(bash.parent().unwrap()).unwrap();
        fs::write(&bash, b"existing completion").unwrap();
        fs::create_dir_all(&fish).unwrap();
        let [first, second, ..] = CompletionManager::with_paths(prepared.workspace.completions())
            .package_completion_paths("tool");

        fs::write(first, b"staged completion").unwrap();
        fs::write(second, b"staged fish completion").unwrap();

        let result = PackageActivator::new(&paths)
            .install_new(
                &mut db,
                prepared,
                Some(false),
                &mut None::<fn(&str)>,
                &mut None::<fn(PackageProgressEvent)>,
            )
            .await;

        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("non-file completion")
        );

        assert_eq!(fs::read(bash).unwrap(), b"existing completion");
        assert!(fish.is_dir());
        assert!(db.get_package("owner/tool").unwrap().is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn incomplete_recovery_keeps_the_activation_cause_and_recovery_details() {
        let root = test_support::temp_root("upstream-package-replacement-test", "missing-backup");
        let paths = test_support::upstream_paths(&root);
        let install_path = paths.install.binaries_dir.join("tool");
        let mut previous = Package::with_defaults(
            "tool".into(),
            "owner/tool".into(),
            Filetype::Binary,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        );

        previous.install_path = Some(install_path.clone());
        let backup = ReplacementBackup::new(previous, install_path, root.join("tool.old")).unwrap();
        let failure =
            anyhow::anyhow!("Runtime link is blocked").context("Could not activate command");

        let result: anyhow::Result<()> = PackageActivator::new(&paths).restore_after_failure(
            backup,
            failure,
            "Replacement failed",
            &mut None::<fn(&str)>,
        );

        let err = result.unwrap_err();
        assert!(err.is::<IncompleteRecovery>());
        assert_eq!(
            crate::output::error_summary(&err),
            "Runtime link is blocked — Could not activate command"
        );

        assert!(format!("{err:#}").contains("failed to restore active package"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn archive_desktop_detection_and_force_override() {
        use std::os::unix::fs::PermissionsExt;

        use crate::{
            services::integration::CompletionManager, storage::system::config::ConfigStorage,
        };

        for (terminal, forced, expected) in [
            (false, None, true),
            (true, None, false),
            (true, Some(true), true),
            (false, Some(false), false),
        ] {
            let root = test_support::temp_root(
                "upstream-desktop-activation",
                &format!("{terminal}-{forced:?}"),
            );

            let paths = test_support::upstream_paths(&root);
            fs::create_dir_all(&paths.state.symlinks_dir).unwrap();
            ConfigStorage::new(&paths.config.config_file)
                .unwrap()
                .try_set_value("integration.generate_shell_completions", "true")
                .unwrap();
            let workspace = InstallWorkspace::new(&paths, "tool").unwrap();
            let staged = workspace.archives_dir.join("tool");
            fs::create_dir_all(&staged).unwrap();
            let executable = staged.join("tool");
            fs::write(
                &executable,
                b"#!/bin/sh\n[ \"$1\" != --help ] || touch help-probed\n",
            )
            .unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
            fs::write(staged.join("icon.png"), b"icon").unwrap();
            fs::write(staged.join("tool.desktop"), format!("[Desktop Entry]\nType=Application\nExec=tool\nTerminal={terminal}\nIcon=icon.png\n")).unwrap();
            let mut package = Package::with_defaults(
                "tool".into(),
                "owner/tool".into(),
                Filetype::Archive,
                None,
                None,
                Channel::Stable,
                Provider::Github,
                None,
            );

            package.install_path = Some(staged.clone());
            package.executables = vec![crate::models::upstream::PackageExecutable {
                name: "tool".into(),
                path: staged.join("tool"),
            }];
            let mut database =
                PackageDatabase::open(&paths.metadata.packages_database_file).unwrap();

            let installed = PackageActivator::new(&paths)
                .install_new(
                    &mut database,
                    PreparedInstall::new(package, workspace),
                    forced,
                    &mut None::<fn(&str)>,
                    &mut None::<fn(crate::services::packaging::PackageProgressEvent)>,
                )
                .await
                .unwrap();

            let launcher = paths.integration.xdg_applications_dir.join("tool.desktop");
            assert_eq!(launcher.exists(), expected);
            assert_eq!(installed.icon_path.is_some(), expected);
            assert_eq!(
                installed.install_path.unwrap().join("help-probed").exists(),
                terminal && !CompletionManager::installed_shells().is_empty(),
            );

            if expected {
                let content = fs::read_to_string(launcher).unwrap();
                assert!(content.contains(&format!(
                    "Exec={}",
                    crate::models::artifact::DesktopEntry::quote_exec_path(
                        &installed.executables[0].path
                    )
                )));

                assert!(installed.icon_path.unwrap().exists());
            }

            drop(database);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[tokio::test]
    async fn staged_new_install_activates_before_persisting_metadata() {
        let root = test_support::temp_root("upstream-package-replacement-test", "new-install");
        let paths = test_support::upstream_paths(&root);
        fs::create_dir_all(&paths.install.binaries_dir).expect("create binaries");
        fs::create_dir_all(&paths.install.tmp_dir).expect("create temp");
        assert!(!paths.state.symlinks_dir.exists());
        fs::create_dir_all(&paths.dirs.config_dir).expect("create config");

        let workspace = InstallWorkspace::new(&paths, "tool").expect("create workspace");
        let staged_path = workspace.root().join("binaries/tool");
        fs::create_dir_all(staged_path.parent().expect("staged parent"))
            .expect("create staged binaries");
        fs::write(&staged_path, b"new binary").expect("write staged binary");

        let nushell_content = b"export extern tool []\n";
        fs::write(
            workspace.completions.nushell_dir.join("tool.nu"),
            nushell_content,
        )
        .expect("stage Nushell completion");
        let installed_nushell = paths.integration.nushell_completions_dir.join("tool.nu");
        assert!(!installed_nushell.exists());

        let mut package = Package::with_defaults(
            "tool".to_string(),
            "owner/tool".to_string(),
            Filetype::Binary,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        );

        package.install_path = Some(staged_path.clone());
        package.executables = vec![crate::models::upstream::PackageExecutable {
            path: staged_path,
            name: "tool".to_string(),
        }];

        let mut database = PackageDatabase::open(&paths.metadata.packages_database_file)
            .expect("open package database");

        let updated = PackageActivator::new(&paths)
            .install_new_with_settings(
                &mut database,
                PreparedInstall::new(package, workspace),
                None,
                Some(crate::models::common::enums::TrustMode::None),
                &mut None::<fn(&str)>,
                &mut None::<fn(crate::services::packaging::PackageProgressEvent)>,
            )
            .await
            .expect("activate new package");

        let active_path = paths.install.binaries_dir.join("tool");
        assert_eq!(fs::read(installed_nushell).unwrap(), nushell_content);
        assert_eq!(updated.install_path.as_deref(), Some(active_path.as_path()));
        assert_eq!(
            fs::read(&active_path).expect("read active binary"),
            b"new binary"
        );

        assert_eq!(
            database
                .get_package_settings("tool")
                .unwrap()
                .unwrap()
                .trust_mode,
            Some(crate::models::common::enums::TrustMode::None)
        );

        let runtime_name = if cfg!(windows) { "tool.exe" } else { "tool" };
        assert_eq!(
            fs::read(paths.state.symlinks_dir.join(runtime_name)).expect("read runtime link"),
            b"new binary"
        );

        fs::remove_dir_all(root).expect("cleanup");
    }

    #[tokio::test]
    async fn new_activation_rejects_an_existing_runtime_path_before_moving_payload() {
        let root = test_support::temp_root("upstream-package-replacement-test", "failed-new");
        let paths = test_support::upstream_paths(&root);
        fs::create_dir_all(&paths.install.binaries_dir).expect("create binaries");
        fs::create_dir_all(&paths.install.tmp_dir).expect("create temp");
        fs::create_dir_all(&paths.state.symlinks_dir).expect("create symlinks");
        fs::create_dir_all(&paths.dirs.config_dir).expect("create config");

        let workspace = InstallWorkspace::new(&paths, "tool").expect("create workspace");
        let staged_path = workspace.root().join("binaries/tool");
        fs::create_dir_all(staged_path.parent().expect("staged parent"))
            .expect("create staged binaries");
        fs::write(&staged_path, b"new binary").expect("write staged binary");

        let link_blocker =
            paths
                .state
                .symlinks_dir
                .join(if cfg!(windows) { "tool.exe" } else { "tool" });

        fs::create_dir_all(&link_blocker).expect("create link blocker");

        let mut package = Package::with_defaults(
            "tool".to_string(),
            "owner/tool".to_string(),
            Filetype::Binary,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        );

        package.install_path = Some(staged_path.clone());
        package.executables = vec![crate::models::upstream::PackageExecutable {
            path: staged_path,
            name: "tool".to_string(),
        }];

        let mut database = PackageDatabase::open(&paths.metadata.packages_database_file)
            .expect("open package database");

        let error = PackageActivator::new(&paths)
            .install_new(
                &mut database,
                PreparedInstall::new(package, workspace),
                None,
                &mut None::<fn(&str)>,
                &mut None::<fn(crate::services::packaging::PackageProgressEvent)>,
            )
            .await
            .expect_err("blocked runtime link should fail activation");

        assert!(format!("{error:#}").contains("Failed to activate runtime link"));
        assert!(!paths.install.binaries_dir.join("tool").exists());
        assert!(link_blocker.is_dir());
        assert!(
            database
                .get_package("tool")
                .expect("read package")
                .is_none()
        );

        fs::remove_dir_all(root).expect("cleanup");
    }

    #[tokio::test]
    async fn staged_replacement_keeps_old_active_until_cutover_then_removes_backup() {
        let root = test_support::temp_root("upstream-package-replacement-test", "staged-cutover");
        let paths = test_support::upstream_paths(&root);
        fs::create_dir_all(&paths.install.binaries_dir).expect("create binaries");
        fs::create_dir_all(&paths.install.tmp_dir).expect("create temp");
        fs::create_dir_all(&paths.state.symlinks_dir).expect("create symlinks");
        fs::create_dir_all(&paths.state.icons_dir).expect("create icons");
        fs::create_dir_all(&paths.dirs.config_dir).expect("create config");

        let install_path = paths.install.binaries_dir.join("tool");
        fs::write(&install_path, b"old binary").expect("write active binary");
        let mut previous = Package::with_defaults(
            "tool".to_string(),
            "owner/tool".to_string(),
            Filetype::Binary,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        );

        previous.install_path = Some(install_path.clone());
        previous.executables = vec![crate::models::upstream::PackageExecutable {
            path: install_path.clone(),
            name: "tool".to_string(),
        }];
        let old_icon = paths.state.icons_dir.join("tool.png");
        fs::write(&old_icon, b"old icon").expect("write old icon");
        previous.icon_path = Some(old_icon.clone());

        let workspace = InstallWorkspace::new(&paths, "tool").expect("create workspace");
        let staged_path = workspace.root().join("binaries/tool");
        fs::create_dir_all(staged_path.parent().expect("staged parent"))
            .expect("create staged binaries");
        fs::write(&staged_path, b"new binary").expect("write staged binary");
        let mut candidate = previous.clone();
        candidate.install_path = Some(staged_path.clone());
        candidate.executables = vec![crate::models::upstream::PackageExecutable {
            path: staged_path,
            name: "tool".to_string(),
        }];

        assert_eq!(
            fs::read(&install_path).expect("read active before cutover"),
            b"old binary"
        );

        let updated = PackageActivator::new(&paths)
            .replace(
                &previous,
                PreparedInstall::new(candidate, workspace),
                false,
                &mut None::<fn(&str)>,
                &mut None::<fn(crate::services::packaging::PackageProgressEvent)>,
            )
            .await
            .expect("replace staged package");

        assert_eq!(
            updated.package().install_path.as_deref(),
            Some(install_path.as_path())
        );

        assert_eq!(
            fs::read(&install_path).expect("read active after cutover"),
            b"new binary"
        );

        let mut database = PackageDatabase::open(&paths.metadata.packages_database_file)
            .expect("open package database");

        let mut settings = crate::storage::database::PackageSettings::new(&previous.id);
        settings.trust_mode = Some(crate::models::common::enums::TrustMode::None);
        database
            .upsert_package_with_settings(&previous, &settings)
            .expect("store previous package settings");

        PackageActivator::new(&paths)
            .persist(&mut database, updated)
            .expect("persist replacement");
        assert_eq!(
            database.get_package_settings(&previous.id).unwrap(),
            Some(settings)
        );

        assert!(!old_icon.exists());

        assert!(
            fs::read_dir(&paths.install.tmp_dir)
                .expect("read temp")
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().ends_with(".old"))
        );

        fs::remove_dir_all(root).expect("cleanup");
    }

    #[tokio::test]
    async fn failed_candidate_activation_restores_old_without_retaining_backup() {
        let root = test_support::temp_root("upstream-package-replacement-test", "failed-cutover");
        let paths = test_support::upstream_paths(&root);
        fs::create_dir_all(&paths.install.binaries_dir).expect("create binaries");
        fs::create_dir_all(&paths.install.tmp_dir).expect("create temp");
        fs::create_dir_all(&paths.state.symlinks_dir).expect("create symlinks");

        let install_path = paths.install.binaries_dir.join("tool");
        fs::write(&install_path, b"old binary").expect("write active binary");
        let mut previous = Package::with_defaults(
            "tool".to_string(),
            "owner/tool".to_string(),
            Filetype::Binary,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        );

        previous.install_path = Some(install_path.clone());
        previous.executables = vec![crate::models::upstream::PackageExecutable {
            path: install_path.clone(),
            name: "tool".to_string(),
        }];
        let links = crate::services::integration::SymlinkManager::new(&paths.state.symlinks_dir);
        let runtime_link = links.create_link(&install_path, "tool").unwrap();

        #[cfg(target_os = "linux")]
        {
            let old_units = root.join("old-units");
            fs::create_dir_all(&old_units).unwrap();
            fs::write(
                old_units.join("tool.service"),
                "[Service]\nExecStart=/usr/bin/tool --old\n",
            )
            .unwrap();
            crate::services::integration::UnitManager::new(&paths)
                .install(&previous, &old_units)
                .unwrap();
        }

        let workspace = InstallWorkspace::new(&paths, "tool").expect("create workspace");
        let missing_staged_path = workspace.root().join("binaries/tool");
        let mut candidate = previous.clone();
        candidate.install_path = Some(missing_staged_path.clone());
        candidate.executables = vec![crate::models::upstream::PackageExecutable {
            path: missing_staged_path,
            name: "tool".to_string(),
        }];

        let error = PackageActivator::new(&paths)
            .replace(
                &previous,
                PreparedInstall::new(candidate, workspace),
                false,
                &mut None::<fn(&str)>,
                &mut None::<fn(crate::services::packaging::PackageProgressEvent)>,
            )
            .await
            .expect_err("missing staged payload should fail activation");

        assert!(error.to_string().contains("previous version restored"));
        assert_eq!(
            fs::read(&install_path).expect("read restored binary"),
            b"old binary"
        );

        assert_eq!(fs::read(runtime_link).unwrap(), b"old binary");

        assert!(
            fs::read_dir(&paths.install.tmp_dir)
                .expect("read temp")
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().ends_with(".old"))
        );

        #[cfg(target_os = "linux")]
        {
            let units = crate::services::integration::UnitManager::new(&paths)
                .installed_paths(&previous.id)
                .unwrap();

            assert_eq!(units.len(), 1);
            assert!(fs::read_to_string(&units[0]).unwrap().contains("--old"));
        }

        fs::remove_dir_all(root).expect("cleanup");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn failed_metadata_persistence_removes_activated_units() {
        let root = test_support::temp_root("upstream-unit-activation", "failed-persist");
        let paths = test_support::upstream_paths(&root);
        fs::create_dir_all(&paths.state.symlinks_dir).unwrap();
        let workspace = InstallWorkspace::new(&paths, "tool").unwrap();
        let staged = workspace.binaries_dir.join("tool");
        fs::write(&staged, b"binary").unwrap();
        fs::write(
            workspace.units_dir.join("tool.service"),
            "[Service]\nExecStart=/usr/bin/tool\n",
        )
        .unwrap();
        fs::write(
            workspace.completions.nushell_dir.join("tool.nu"),
            "export extern tool []\n",
        )
        .unwrap();
        let mut package = Package::with_defaults(
            "tool".into(),
            "owner/tool".into(),
            Filetype::Binary,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        );

        package.install_path = Some(staged.clone());
        package.executables = vec![crate::models::upstream::PackageExecutable {
            name: "tool".into(),
            path: staged,
        }];
        let mut database = PackageDatabase::open(&paths.metadata.packages_database_file).unwrap();
        rusqlite::Connection::open(&paths.metadata.packages_database_file)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER reject_install BEFORE INSERT ON packages BEGIN
             SELECT RAISE(FAIL, 'injected persistence failure'); END;",
            )
            .unwrap();
        let result = PackageActivator::new(&paths)
            .install_new(
                &mut database,
                PreparedInstall::new(package, workspace),
                None,
                &mut None::<fn(&str)>,
                &mut None::<fn(crate::services::packaging::PackageProgressEvent)>,
            )
            .await;

        assert!(format!("{:#}", result.unwrap_err()).contains("injected persistence failure"));
        assert!(
            !paths
                .integration
                .nushell_completions_dir
                .join("tool.nu")
                .exists()
        );

        assert!(
            !paths
                .integration
                .user_units_dir
                .join("tool.service")
                .exists()
        );

        assert!(!paths.install.binaries_dir.join("tool").exists());
        assert!(
            crate::services::integration::UnitManager::new(&paths)
                .installed_paths("tool")
                .unwrap()
                .is_empty()
        );

        fs::remove_dir_all(root).unwrap();
    }
}
