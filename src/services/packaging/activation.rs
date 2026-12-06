use anyhow::{Context, Result, anyhow, bail};

use crate::{
    application::cancellation,
    models::upstream::Package,
    providers::assets::filenames::filesystem_name,
    services::{
        integration::{
            CompletionManager, DesktopManager, ShellManager, SymlinkManager, UnitManager,
        },
        packaging::{
            PackagePhase, PackageProgressEvent, PackageRemover, staging::InstallWorkspace,
        },
    },
    storage::database::PackageDatabase,
    utils::{filesystem::safe_move, static_paths::UpstreamPaths},
};
use std::{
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

        if let Some(parent) = final_install_path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "Failed to create final install parent '{}'",
                    parent.display()
                )
            })?;
        }

        safe_move::move_file_or_dir(staged_install_path, final_install_path).with_context(
            || {
                format!(
                    "Failed to activate prepared package from '{}' to '{}'",
                    staged_install_path.display(),
                    final_install_path.display()
                )
            },
        )?;
        Ok(package)
    }

    fn install_completions(&self, paths: &UpstreamPaths) -> Result<()> {
        if !self.workspace.integration.shell_completions {
            return Ok(());
        }

        let executable_name = filesystem_name(self.package.primary_executable_name());
        let staged = CompletionManager::with_paths(self.workspace.completions())
            .package_completion_paths(&executable_name);

        let installed = CompletionManager::new(paths).package_completion_paths(&executable_name);
        let candidates = staged.into_iter().zip(installed);

        for (source, destination) in candidates {
            if !source.exists() {
                continue;
            }

            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).with_context(|| {
                    format!(
                        "Failed to create completion directory '{}'",
                        parent.display()
                    )
                })?;
            }

            safe_move::move_file_or_dir(&source, &destination).with_context(|| {
                format!(
                    "Failed to activate completion '{}' at '{}'",
                    source.display(),
                    destination.display()
                )
            })?;
        }

        Ok(())
    }

    fn install_desktop_artifacts(&self, paths: &UpstreamPaths) -> Result<()> {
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

            if let Some(parent) = final_icon_path.parent() {
                fs::create_dir_all(parent).with_context(|| {
                    format!("Failed to create icon directory '{}'", parent.display())
                })?;
            }

            safe_move::move_file_or_dir(&staged_icon_path, final_icon_path).with_context(|| {
                format!(
                    "Failed to activate prepared icon '{}' at '{}'",
                    staged_icon_path.display(),
                    final_icon_path.display()
                )
            })?;
        }

        if let Some(staged_desktop_path) = self.staged_desktop_path.as_ref()
            && staged_desktop_path.exists()
        {
            let destination = DesktopManager::managed_entry_path(paths, &self.package.id)?;
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).with_context(|| {
                    format!("Failed to create desktop directory '{}'", parent.display())
                })?;
            }

            safe_move::move_file_or_dir(staged_desktop_path, &destination).with_context(|| {
                format!(
                    "Failed to activate prepared desktop entry '{}' at '{}'",
                    staged_desktop_path.display(),
                    destination.display()
                )
            })?;
            #[cfg(windows)]
            {
                DesktopManager::remove_legacy_entry(paths, &self.package.id)?;
                DesktopManager::notify_start_menu_shortcuts_created(&destination);
            }
        }

        Ok(())
    }
}

#[derive(Debug)]
pub struct ReplacementBackup {
    previous_package: Package,
    partially_installed_package: Option<Package>,
    original_install_path: PathBuf,
    backup_dir: PathBuf,
    package_backup_path: PathBuf,
    integration_destinations: Vec<PathBuf>,
    moved_integrations: Vec<(PathBuf, PathBuf)>,
    runtime_link_activated: bool,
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
            partially_installed_package: None,
            original_install_path,
            package_backup_path: backup_dir.join("package").join(file_name),
            backup_dir,
            integration_destinations: Vec::new(),
            moved_integrations: Vec::new(),
            runtime_link_activated: false,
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
        self.integration_destinations.push(original.clone());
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
        for path in CompletionManager::new(paths)
            .package_completion_paths(self.previous_package.primary_executable_name())
        {
            self.move_integration(path, "completions")?;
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

    pub fn set_partial_package(&mut self, package: Package) {
        self.partially_installed_package = Some(package);
    }

    fn mark_runtime_link_activated(&mut self) {
        self.runtime_link_activated = true;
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

    fn undo_activation<H>(
        &self,
        package: &Package,
        runtime_link_activated: bool,
        message_callback: &mut Option<H>,
    ) -> Result<()>
    where
        H: FnMut(&str),
    {
        let mut errors = Vec::new();
        if runtime_link_activated {
            for executable in &package.executables {
                if let Err(error) = SymlinkManager::new(&self.paths.state.symlinks_dir)
                    .remove_link(&executable.name)
                {
                    errors.push(format!(
                        "failed to remove runtime link '{}': {error:#}",
                        executable.name
                    ));
                }
            }
        }

        if let Err(error) = UnitManager::new(self.paths).remove(&package.id) {
            errors.push(format!("failed to remove user units: {error:#}"));
        }

        if let Err(error) = CompletionManager::new(self.paths)
            .remove_for_package(package.primary_executable_name(), message_callback)
        {
            errors.push(format!("failed to remove completions: {error:#}"));
        }

        #[cfg(not(target_os = "macos"))]
        if let Err(error) = DesktopManager::remove_entry(self.paths, &package.id) {
            errors.push(format!("failed to remove desktop entry: {error:#}"));
        }

        if let Some(icon_path) = package.icon_path.as_ref()
            && let Err(error) = Self::remove_path_if_exists(icon_path)
        {
            errors.push(format!(
                "failed to remove icon '{}': {error:#}",
                icon_path.display()
            ));
        }

        if let Some(install_path) = package.install_path.as_ref()
            && let Err(error) = Self::remove_path_if_exists(install_path)
        {
            errors.push(format!(
                "failed to remove package '{}': {error:#}",
                install_path.display()
            ));
        }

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

        let updated_package = prepared.activate_payload(self.paths)?;
        let mut runtime_link_activated = false;
        let activation_result = (|| {
            for executable in &updated_package.executables {
                runtime_link_activated = true;
                SymlinkManager::new(&self.paths.state.symlinks_dir)
                    .add_link(&executable.path, &executable.name)
                    .context("Failed to activate runtime link")?;
            }

            prepared.install_completions(self.paths)?;
            UnitManager::new(self.paths)
                .install(&updated_package, &prepared.workspace.units_dir)?;
            if prepared.staged_desktop_path.is_some() {
                prepared.install_desktop_artifacts(self.paths)?;
            }

            Ok::<(), anyhow::Error>(())
        })();

        if let Err(error) = activation_result {
            if let Err(cleanup) = self.undo_activation(
                &updated_package,
                runtime_link_activated,
                &mut None::<fn(&str)>,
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
                &updated_package,
                runtime_link_activated,
                &mut None::<fn(&str)>,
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
                &updated_package,
                runtime_link_activated,
                &mut None::<fn(&str)>,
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

        if final_install_path != &original_install_path
            && fs::symlink_metadata(final_install_path).is_ok()
        {
            bail!(
                "Prepared replacement path '{}' already exists",
                final_install_path.display()
            );
        }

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
        backup.set_partial_package(updated_package.clone());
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

        backup.set_partial_package(updated_package.clone());
        for executable in &previous_package.executables {
            if let Err(error) =
                SymlinkManager::new(&self.paths.state.symlinks_dir).remove_link(&executable.name)
            {
                return self.restore_after_failure(
                    backup,
                    error.context("Failed to remove previous runtime link"),
                    "Failed to activate prepared replacement",
                    message_callback,
                );
            }
        }

        backup.mark_runtime_link_activated();
        for executable in &updated_package.executables {
            if let Err(error) = SymlinkManager::new(&self.paths.state.symlinks_dir)
                .add_link(&executable.path, &executable.name)
            {
                return self.restore_after_failure(
                    backup,
                    error.context("Failed to activate runtime link"),
                    "Failed to activate prepared replacement",
                    message_callback,
                );
            }
        }

        if let Err(error) = prepared.install_completions(self.paths) {
            return self.restore_after_failure(
                backup,
                error,
                "Failed to activate prepared completions",
                message_callback,
            );
        }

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

            if let Err(error) = prepared.install_desktop_artifacts(self.paths) {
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

            backup.set_partial_package(updated_package.clone());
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
        if let Some(package) = backup.partially_installed_package.as_ref()
            && let Err(error) =
                self.undo_activation(package, backup.runtime_link_activated, message_callback)
        {
            errors.push(format!("failed to undo replacement activation: {error:#}"));
        }

        if fs::symlink_metadata(&backup.original_install_path).is_err() {
            if let Err(error) = safe_move::move_file_or_dir(
                &backup.package_backup_path,
                &backup.original_install_path,
            ) {
                errors.push(format!("failed to restore active package: {error:#}"));
            }
        } else if fs::symlink_metadata(&backup.package_backup_path).is_ok() {
            errors.push(format!(
                "cannot restore '{}' because the destination still exists",
                backup.original_install_path.display()
            ));
        }

        if let Err(error) = PackageRemover::new(self.paths)
            .restore_runtime_integrations(&backup.previous_package, message_callback)
        {
            errors.push(format!("failed to restore runtime integrations: {error:#}"));
        }

        for (original, stored) in backup.moved_integrations.iter().rev() {
            if let Some(parent) = original.parent()
                && let Err(error) = fs::create_dir_all(parent)
            {
                errors.push(format!(
                    "failed to recreate integration directory '{}': {error:#}",
                    parent.display()
                ));
                continue;
            }

            if let Err(error) = safe_move::move_file_or_dir(stored, original) {
                errors.push(format!(
                    "failed to restore integration '{}': {error:#}",
                    original.display()
                ));
            }
        }

        if let Err(error) = Self::remove_path_if_exists(&backup.backup_dir) {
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
            let workspace = InstallWorkspace::new(&paths, "tool").unwrap();
            let staged = workspace.archives_dir.join("tool");
            fs::create_dir_all(&staged).unwrap();
            fs::write(staged.join("tool"), b"binary").unwrap();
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
            if expected {
                let content = fs::read_to_string(launcher).unwrap();
                assert!(content.contains(&format!(
                    "Exec={}",
                    crate::models::common::DesktopEntry::quote_exec_path(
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
        fs::create_dir_all(&paths.state.symlinks_dir).expect("create symlinks");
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
            .install_new(
                &mut database,
                PreparedInstall::new(package, workspace),
                None,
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

        assert!(
            database
                .get_package("tool")
                .expect("read package")
                .is_some()
        );

        #[cfg(windows)]
        assert!(paths.state.symlinks_dir.join("tool.exe").exists());

        #[cfg(not(windows))]
        assert!(paths.state.symlinks_dir.join("tool").exists());

        fs::remove_dir_all(root).expect("cleanup");
    }

    #[tokio::test]
    async fn failed_new_activation_removes_package_files_already_moved_live() {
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

        PackageActivator::new(&paths)
            .persist(&mut database, updated)
            .expect("persist replacement");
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

        assert!(result.is_err());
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
