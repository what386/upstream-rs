use crate::storage::database::PackageDatabase;
use crate::{
    models::common::enums::TrustMode,
    models::{
        common::{Version, enums::Filetype},
        provider::{Asset, Release},
        upstream::Package,
    },
    providers::assets::filenames::filesystem_name,
    providers::provider_manager::ProviderManager,
    services::{
        packaging::{
            InstallPlan, InstallRequest, InstallSource, PackagePhase, PackageProgressEvent,
            PlannedInstallSource,
            activation::{PackageActivator, PreparedInstall},
            disk_impact::{DiskImpact, asset_size_estimate, estimate_fresh_install},
            filetypes,
            selection::AssetSelector,
            staging::InstallWorkspace,
        },
        trust::{
            ChecksumVerificationStatus, SignatureScheme, SignatureVerificationStatus,
            TrustVerificationStatus, TrustVerifier, TrustedSignatureKeys,
        },
    },
    utils::{filesystem::create_temp_dir, static_paths::UpstreamPaths},
};
use anyhow::{Context, Result, anyhow};
use console::style;
use std::{
    fs, io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;

macro_rules! message {
    ($cb:expr, $($arg:tt)*) => {{
        if let Some(cb) = $cb.as_mut() {
            cb(&format!($($arg)*));
        }
    }};
}
macro_rules! progress {
    ($cb:expr, $event:expr) => {{
        let event = $event;
        event.log();
        if let Some(cb) = $cb.as_mut() {
            cb(event);
        }
    }};
}

pub struct PackageInstaller<'a> {
    provider_manager: &'a ProviderManager,
    paths: &'a UpstreamPaths,
    workspace: Option<InstallWorkspace>,
    pub(super) executable_selector: Option<super::ExecutableSelector>,
    scratch_dir: Option<TempDir>,
}

#[derive(Clone)]
pub struct ResolvedAssetInstall {
    pub release: Release,
    pub asset: Asset,
    pub resolved_filetype: Filetype,
    pub disk_impact: DiskImpact,
}

/// Sanitizes a package name into a filesystem-safe cache directory prefix,
/// suffixed with a nanosecond nonce for uniqueness across concurrent runs.
/// Shared with `selection.rs`, which uses it to namespace DotSlash caches.
pub(super) fn package_cache_key(package_name: &str) -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    format!("{}-{timestamp}", filesystem_name(package_name))
}

impl<'a> PackageInstaller<'a> {
    pub fn paths(&self) -> &UpstreamPaths {
        self.paths
    }

    pub fn provider_manager(&self) -> &ProviderManager {
        self.provider_manager
    }

    pub(crate) fn asset_selector(&self) -> AssetSelector<'_> {
        AssetSelector::new(self.provider_manager, self.scratch_path())
    }

    fn scratch_path(&self) -> &Path {
        self.scratch_dir
            .as_ref()
            .expect("installer scratch directory")
            .path()
    }

    pub async fn plan_install(&self, request: InstallRequest) -> Result<InstallPlan> {
        if request.package.install_path.is_some() {
            return Err(anyhow!(
                "Package '{}' is already installed",
                request.package.id
            ));
        }

        let source = match request.source {
            InstallSource::Release { version, semver } => {
                let resolved = self
                    .preview_single_install(&request.package, &version, &semver)
                    .await?;

                PlannedInstallSource::Release {
                    release: resolved.release,
                    asset: Box::new(resolved.asset),
                }
            }
            InstallSource::SelectedRelease { release, asset } => {
                PlannedInstallSource::Release { release, asset }
            }
            InstallSource::LocalFiles { files, version } => {
                Self::validate_local_files(&files)?;

                PlannedInstallSource::LocalFiles { files, version }
            }
        };

        let disk_impact = match &source {
            PlannedInstallSource::Release { asset, .. } => {
                let filetype = if request.package.filetype == Filetype::Auto {
                    asset.filetype
                } else {
                    request.package.filetype
                };

                estimate_fresh_install(filetype, asset_size_estimate(asset.size))
            }

            PlannedInstallSource::LocalFiles { .. } => DiskImpact::unknown(),
        };

        Ok(InstallPlan {
            package: request.package,
            source,
            add_entry: request.add_entry,
            trust_mode: request.trust_mode,
            disk_impact,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn install<F, H, P>(
        &mut self,
        package_database: &mut PackageDatabase,
        trusted_keys: &TrustedSignatureKeys,
        plan: InstallPlan,
        download_progress_callback: &mut Option<F>,
        message_callback: &mut Option<H>,
        progress_callback: &mut Option<P>,
    ) -> Result<Package>
    where
        F: FnMut(u64, u64),
        H: FnMut(&str),
        P: FnMut(PackageProgressEvent),
    {
        self.ensure_name_available(package_database, &plan.package.id)?;
        let add_entry = plan.add_entry;
        let trust_mode =
            matches!(&plan.source, PlannedInstallSource::Release { .. }).then_some(plan.trust_mode);

        let installed = self
            .materialize_install(
                trusted_keys,
                plan,
                download_progress_callback,
                message_callback,
                progress_callback,
            )
            .await?;

        let prepared = PreparedInstall::new(installed, self.take_workspace()?);
        PackageActivator::new(self.paths)
            .install_new_with_settings(
                package_database,
                prepared,
                add_entry,
                trust_mode,
                message_callback,
                progress_callback,
            )
            .await
    }

    #[allow(clippy::too_many_arguments)]
    #[tracing::instrument(skip_all, fields(package = %plan.package.id))]
    pub async fn materialize_install<F, H, P>(
        &mut self,
        trusted_keys: &TrustedSignatureKeys,
        plan: InstallPlan,
        download_progress_callback: &mut Option<F>,
        message_callback: &mut Option<H>,
        progress_callback: &mut Option<P>,
    ) -> Result<Package>
    where
        F: FnMut(u64, u64),
        H: FnMut(&str),
        P: FnMut(PackageProgressEvent),
    {
        self.ensure_workspace(&plan.package.id)?;
        match plan.source {
            PlannedInstallSource::Release { release, asset } => {
                self.install_selected_asset(
                    trusted_keys,
                    plan.package,
                    &release,
                    &asset,
                    &plan.add_entry,
                    plan.trust_mode,
                    download_progress_callback,
                    message_callback,
                    progress_callback,
                )
                .await
            }
            PlannedInstallSource::LocalFiles { files, version } => self
                .install_local_files_to_workspace(plan.package, &files, version, message_callback)
                .context("Failed to install local files"),
        }
    }

    pub fn ensure_name_available(&self, database: &PackageDatabase, name: &str) -> Result<()> {
        if database.package_exists(name)? {
            return Err(anyhow!("Package '{}' already exists", name));
        }

        Ok(())
    }

    pub fn new(provider_manager: &'a ProviderManager, paths: &'a UpstreamPaths) -> Result<Self> {
        Self::new_with_workspace(provider_manager, paths, None)
    }

    pub fn new_for_workspace(
        provider_manager: &'a ProviderManager,
        paths: &'a UpstreamPaths,
        workspace: InstallWorkspace,
    ) -> Result<Self> {
        Self::new_with_workspace(provider_manager, paths, Some(workspace))
    }

    fn new_with_workspace(
        provider_manager: &'a ProviderManager,
        paths: &'a UpstreamPaths,
        workspace: Option<InstallWorkspace>,
    ) -> Result<Self> {
        let scratch_parent = workspace.as_ref().map(|_| paths.install.tmp_dir.as_path());
        let scratch_dir = create_scratch_dir(scratch_parent)?;
        Ok(Self {
            provider_manager,
            paths,
            executable_selector: workspace
                .as_ref()
                .and_then(|workspace| workspace.executable_selector),
            workspace,
            scratch_dir: Some(scratch_dir),
        })
    }

    pub fn with_executable_selector(mut self, selector: super::ExecutableSelector) -> Self {
        self.executable_selector = Some(selector);
        if let Some(workspace) = &mut self.workspace {
            workspace.executable_selector = Some(selector);
        }

        self
    }

    fn workspace(&self) -> &InstallWorkspace {
        self.workspace
            .as_ref()
            .expect("installer workspace has not been initialized")
    }

    fn ensure_workspace(&mut self, package_name: &str) -> Result<()> {
        if self.workspace.is_none() {
            let mut workspace = InstallWorkspace::new(self.paths, package_name)?;
            let scratch_dir = create_scratch_dir(Some(&self.paths.install.tmp_dir))?;
            workspace.executable_selector = self.executable_selector;
            self.workspace = Some(workspace);
            if let Some(preview_scratch) = self.scratch_dir.replace(scratch_dir) {
                close_scratch_dir(preview_scratch);
            }
        }

        Ok(())
    }

    pub fn take_workspace(&mut self) -> Result<InstallWorkspace> {
        self.workspace
            .take()
            .ok_or_else(|| anyhow!("Installer workspace has already been consumed"))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn install_selected_asset<F, H, P>(
        &mut self,
        trusted_keys: &TrustedSignatureKeys,
        package: Package,
        release: &Release,
        asset: &Asset,
        add_entry: &Option<bool>,
        trust_mode: TrustMode,
        download_progress_callback: &mut Option<F>,
        message_callback: &mut Option<H>,
        progress_callback: &mut Option<P>,
    ) -> Result<Package>
    where
        F: FnMut(u64, u64),
        H: FnMut(&str),
        P: FnMut(PackageProgressEvent),
    {
        if package.install_path.is_some() {
            return Err(anyhow!("Package '{}' is already installed", package.id));
        }

        self.ensure_workspace(&package.id)?;
        let package_name = package.id.clone();
        {
            let progress_callback = std::cell::RefCell::new(progress_callback.as_mut());
            let mut bridged_progress = Some(|event: PackageProgressEvent| {
                if let Some(cb) = progress_callback.borrow_mut().as_deref_mut() {
                    cb(event);
                }
            });

            let mut bridged_download_progress = Some(|downloaded: u64, total: u64| {
                if let Some(cb) = download_progress_callback.as_mut() {
                    cb(downloaded, total);
                }

                if let Some(cb) = progress_callback.borrow_mut().as_deref_mut() {
                    cb(PackageProgressEvent::Download { downloaded, total });
                }
            });

            self.install_package_asset_files(
                package,
                release,
                asset,
                *add_entry,
                trust_mode,
                trusted_keys,
                &mut bridged_download_progress,
                message_callback,
                &mut bridged_progress,
            )
            .await
        }
        .context(format!(
            "Failed to perform installation for '{}'",
            package_name
        ))
    }

    pub async fn preview_single_install(
        &self,
        package: &Package,
        version: &Option<String>,
        semver: &Option<String>,
    ) -> Result<ResolvedAssetInstall> {
        if package.install_path.is_some() {
            return Err(anyhow!("Package '{}' is already installed", package.id));
        }

        let release = if let Some(version_tag) = version {
            self.provider_manager
                .get_release_by_tag(
                    &package.repo_slug,
                    version_tag,
                    &package.provider,
                    package.base_url.as_deref(),
                )
                .await
                .context(format!(
                    "Failed to fetch release '{}' for '{}'. Verify the version tag exists",
                    version_tag, package.repo_slug
                ))?
        } else if let Some(semver) = semver {
            let requested = Version::parse(semver)
                .with_context(|| format!("Invalid semantic version '{semver}'"))?;

            self.provider_manager
                .get_release_by_semver(
                    &package.repo_slug,
                    &requested,
                    &package.provider,
                    &package.channel,
                    package.base_url.as_deref(),
                )
                .await
                .with_context(|| {
                    format!(
                        "Failed to resolve semantic version '{}' for '{}'",
                        semver, package.repo_slug
                    )
                })?
        } else {
            self.provider_manager
                .latest_release_for_package(package)
                .await
                .context(format!(
                    "Failed to fetch latest {} release for '{}'",
                    package.channel, package.repo_slug
                ))?
                .ok_or_else(|| {
                    anyhow!(
                        "No {} release matches the selection for '{}'",
                        package.channel,
                        package.id
                    )
                })?
        };

        let best_asset = self
            .asset_selector()
            .select_asset(package, &release, None::<&mut fn(&str)>)
            .await?;

        let resolved_filetype = if package.filetype == Filetype::Auto {
            best_asset.filetype
        } else {
            package.filetype
        };

        let disk_impact =
            estimate_fresh_install(resolved_filetype, asset_size_estimate(best_asset.size));

        Ok(ResolvedAssetInstall {
            release,
            asset: best_asset,
            resolved_filetype,
            disk_impact,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn install_package_asset_files<F, H, P>(
        &self,
        mut package: Package,
        release: &Release,
        asset: &Asset,
        add_entry: Option<bool>,
        trust_mode: TrustMode,
        trusted_keys: &TrustedSignatureKeys,
        download_progress_callback: &mut Option<F>,
        message_callback: &mut Option<H>,
        progress_callback: &mut Option<P>,
    ) -> Result<Package>
    where
        F: FnMut(u64, u64),
        H: FnMut(&str),
        P: FnMut(PackageProgressEvent),
    {
        #[cfg(not(target_os = "linux"))]
        let _ = add_entry;

        let cache_key = package_cache_key(&package.id);
        let package_download_cache = self.scratch_path().join("downloads").join(&cache_key);
        let package_extract_cache = self.scratch_path().join("extracts").join(&cache_key);
        fs::create_dir_all(&package_download_cache).context(format!(
            "Failed to create package download cache '{}'",
            package_download_cache.display()
        ))?;
        fs::create_dir_all(&package_extract_cache).context(format!(
            "Failed to create package extraction cache '{}'",
            package_extract_cache.display()
        ))?;

        if package.filetype == Filetype::Auto {
            message!(
                message_callback,
                "Resolved filetype to '{}'",
                &asset.filetype
            );

            package.filetype = asset.filetype;
        }

        progress!(
            progress_callback,
            PackageProgressEvent::Phase(PackagePhase::DownloadingPackage)
        );

        let download_path = self
            .provider_manager
            .download_asset(
                asset,
                &package.provider,
                &package_download_cache,
                download_progress_callback,
            )
            .await
            .context(format!("Failed to download asset '{}'", asset.name))?;

        let trust_verifier = TrustVerifier::new(
            self.provider_manager,
            &package_download_cache,
            trust_mode,
            trusted_keys,
        );

        let mut verifier_download_progress: Option<fn(u64, u64)> = None;
        let status = trust_verifier
            .verify_file(
                &download_path,
                release,
                &package.provider,
                &mut verifier_download_progress,
                message_callback,
                progress_callback,
            )
            .await
            .context("Failed trust verification")?;

        match status {
            TrustVerificationStatus::Skipped => {
                message!(
                    message_callback,
                    "{}",
                    style("Skipping checksum/signature verification (--trust none)").yellow()
                );
            }
            TrustVerificationStatus::Verified {
                checksum,
                signature,
            } => {
                match checksum {
                    ChecksumVerificationStatus::NotChecked => {}
                    ChecksumVerificationStatus::Verified => {
                        message!(message_callback, "{}", style("Checksum verified").green());
                    }
                    ChecksumVerificationStatus::Missing => {
                        if matches!(trust_mode, TrustMode::Signature | TrustMode::All) {
                            message!(
                                message_callback,
                                "{}",
                                style("Checksum missing (warning)").yellow()
                            );
                        } else {
                            message!(
                                message_callback,
                                "{}",
                                style("No checksum available").yellow()
                            );
                        }
                    }
                }

                match signature {
                    SignatureVerificationStatus::NotChecked => {}
                    SignatureVerificationStatus::Verified {
                        scheme,
                        key_id,
                        signature_asset,
                    } => {
                        let scheme_name = match scheme {
                            SignatureScheme::Minisign => "minisign",
                            SignatureScheme::Cosign => "cosign",
                            SignatureScheme::Gpg => "GPG",
                        };

                        if let Some(id) = key_id {
                            message!(
                                message_callback,
                                "{}",
                                style(format!(
                                    "{} signature verified with key '{}'",
                                    scheme_name, id
                                ))
                                .green()
                            );
                        } else {
                            message!(
                                message_callback,
                                "{}",
                                style(format!("{scheme_name} signature verified")).green()
                            );
                        }

                        if !signature_asset.is_empty() {
                            message!(
                                message_callback,
                                "Verified against signature asset '{}'",
                                signature_asset
                            );
                        }
                    }
                    SignatureVerificationStatus::MissingSignature => {
                        if matches!(trust_mode, TrustMode::Checksum | TrustMode::All) {
                            message!(
                                message_callback,
                                "{}",
                                style("Signature missing (warning)").yellow()
                            );
                        } else {
                            message!(
                                message_callback,
                                "{}",
                                style("No signature available").yellow()
                            );
                        }
                    }
                    SignatureVerificationStatus::InvalidSignature => {}
                    SignatureVerificationStatus::NoTrustedKeyMatched => {
                        message!(
                            message_callback,
                            "{}",
                            style("Signature could not be verified with the configured keys")
                                .yellow()
                        );
                    }
                }
            }
        }

        progress!(
            progress_callback,
            PackageProgressEvent::Phase(PackagePhase::InstallingPackage)
        );

        package.record_release_asset(release, asset);
        let package_provider = package.provider.clone();

        let installed_package = match package.filetype {
            Filetype::AppImage => {
                #[cfg(target_os = "linux")]
                {
                    if crate::providers::assets::filenames::parser::wrapped_appimage_name(
                        &asset.name,
                    )
                    .is_some()
                    {
                        progress!(
                            progress_callback,
                            PackageProgressEvent::Phase(PackagePhase::ExtractingPackage)
                        );
                    }

                    let appimage_path = filetypes::prepare_appimage(
                        &download_path,
                        &package_extract_cache,
                        &mut |extracted, total| {
                            progress!(
                                progress_callback,
                                PackageProgressEvent::Extraction { extracted, total }
                            );
                        },
                    )?;

                    filetypes::handle_appimage(
                        self.workspace(),
                        &appimage_path,
                        package,
                        add_entry != Some(false),
                        message_callback,
                        &mut |extracted, total| {
                            if extracted == 0 {
                                progress!(
                                    progress_callback,
                                    PackageProgressEvent::Phase(PackagePhase::ExtractingPackage)
                                );
                            }

                            progress!(
                                progress_callback,
                                PackageProgressEvent::Extraction { extracted, total }
                            );
                        },
                    )
                    .context("Failed to install AppImage")
                }

                #[cfg(not(target_os = "linux"))]
                {
                    anyhow::bail!("AppImage installation is only supported on Linux hosts");
                }
            }
            Filetype::WinExe => {
                if crate::providers::assets::filenames::parser::wrapped_winexe_name(&asset.name)
                    .is_some()
                {
                    progress!(
                        progress_callback,
                        PackageProgressEvent::Phase(PackagePhase::ExtractingPackage)
                    );
                }

                let executable = filetypes::prepare_winexe(
                    &download_path,
                    &package_extract_cache,
                    &mut |extracted, total| {
                        progress!(
                            progress_callback,
                            PackageProgressEvent::Extraction { extracted, total }
                        );
                    },
                )?;

                filetypes::handle_file(self.workspace(), &executable, package, message_callback)
                    .context("Failed to install Windows executable")
            }
            Filetype::Compressed => {
                progress!(
                    progress_callback,
                    PackageProgressEvent::Phase(PackagePhase::ExtractingPackage)
                );

                filetypes::handle_compressed(
                    self.workspace(),
                    &download_path,
                    &package_extract_cache,
                    package,
                    message_callback,
                )
                .context("Failed to install compressed file")
            }
            Filetype::Archive => {
                progress!(
                    progress_callback,
                    PackageProgressEvent::Phase(PackagePhase::ExtractingPackage)
                );

                let mut extraction_progress = |extracted: u64, total: u64| {
                    progress!(
                        progress_callback,
                        PackageProgressEvent::Extraction { extracted, total }
                    );
                };

                filetypes::handle_archive(
                    self.workspace(),
                    &download_path,
                    &package_extract_cache,
                    package,
                    message_callback,
                    &mut extraction_progress,
                )
                .context("Failed to install archive")
            }
            _ => {
                progress!(
                    progress_callback,
                    PackageProgressEvent::Phase(PackagePhase::CreatingRuntimeLinks)
                );

                filetypes::handle_file(self.workspace(), &download_path, package, message_callback)
                    .context("Failed to install file")
            }
        }?;

        self.finish_verified_release_install(
            installed_package,
            &package_provider,
            release,
            &trust_verifier,
            message_callback,
            progress_callback,
        )
        .await
    }

    /// Complete a release artifact that has already been downloaded, verified,
    /// and materialized into this installer's temporary workspace.
    ///
    /// This is shared by the normal download path and zsync so that staged
    /// installs always receive identical cleanup and completion handling.
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_verified_release_install<H, P>(
        &self,
        installed_package: Package,
        package_provider: &crate::models::common::enums::Provider,
        release: &Release,
        trust_verifier: &TrustVerifier<'_>,
        message_callback: &mut Option<H>,
        progress_callback: &mut Option<P>,
    ) -> Result<Package>
    where
        H: FnMut(&str),
        P: FnMut(PackageProgressEvent),
    {
        if self.workspace().integration.shell_completions {
            progress!(
                progress_callback,
                PackageProgressEvent::Phase(PackagePhase::InstallingCompletions)
            );

            let executable_name = installed_package.primary_executable_name().to_owned();
            if let Err(err) = crate::services::integration::CompletionManager::with_paths(
                self.workspace().completions.clone(),
            )
            .install_from_release_assets(
                &executable_name,
                release,
                trust_verifier,
                package_provider,
                &self.workspace().root().join("completion-assets"),
                message_callback,
            )
            .await
            {
                progress!(
                    progress_callback,
                    PackageProgressEvent::Warning(format!("Completion install skipped: {err}"))
                );
            }
        }

        if self.workspace().integration.systemd_units
            && let Err(error) = crate::services::integration::UnitManager::stage_release_assets(
                release,
                trust_verifier,
                package_provider,
                &self.workspace().root().join("unit-assets"),
                &self.workspace().units_dir,
            )
            .await
        {
            progress!(
                progress_callback,
                PackageProgressEvent::Warning(format!(
                    "User unit asset discovery skipped: {error:#}"
                ))
            );
        }

        Ok(installed_package)
    }

    pub fn install_local_artifact_files<H>(
        &self,
        mut package: Package,
        artifact_path: &Path,
        version: crate::models::common::version::Version,
        message_callback: &mut Option<H>,
    ) -> Result<Package>
    where
        H: FnMut(&str),
    {
        anyhow::ensure!(
            artifact_path.is_file(),
            "Local artifact '{}' is not a file",
            artifact_path.display()
        );

        package.version = version;
        filetypes::handle_file(self.workspace(), artifact_path, package, message_callback)
    }

    pub fn install_local_files_to_workspace<H>(
        &self,
        mut package: Package,
        files: &[std::path::PathBuf],
        version: crate::models::common::version::Version,
        message_callback: &mut Option<H>,
    ) -> Result<Package>
    where
        H: FnMut(&str),
    {
        Self::validate_local_files(files)?;
        if self.workspace().integration.systemd_units
            && let Some(parent) = files.first().and_then(|path| path.parent())
            && let Err(error) = crate::services::integration::UnitManager::stage_from_root(
                parent,
                &self.workspace().units_dir,
            )
        {
            message!(message_callback, "User unit discovery skipped: {error:#}");
        }

        message!(message_callback, "Installing local files ...");
        package.version = version;
        package.filetype = Filetype::Binary;
        filetypes::handle_local_files(self.workspace(), files, package)
    }

    fn validate_local_files(files: &[std::path::PathBuf]) -> Result<()> {
        anyhow::ensure!(!files.is_empty(), "No local executable files were supplied");
        let mut names = std::collections::HashSet::new();
        for path in files {
            anyhow::ensure!(
                path.is_file(),
                "Local file '{}' is not a file",
                path.display()
            );

            let name = path
                .file_name()
                .ok_or_else(|| anyhow!("Local file has no filename"))?;

            let alias = filetypes::local_executable_name(path)?;
            anyhow::ensure!(
                names.insert(alias),
                "Duplicate local executable name: {}",
                name.to_string_lossy()
            );
        }

        Ok(())
    }
}

fn create_scratch_dir(parent: Option<&Path>) -> Result<TempDir> {
    match parent {
        Some(parent) => create_temp_dir(parent, "upstream-"),
        None => tempfile::Builder::new()
            .prefix("upstream-")
            .tempdir()
            .map_err(anyhow::Error::from),
    }
    .context("Failed to create installer cache directory")
}

fn close_scratch_dir(scratch_dir: TempDir) {
    let path = scratch_dir.path().to_path_buf();
    if let Err(error) = scratch_dir.close()
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), %error, "Could not remove installer cache");
    }
}

impl Drop for PackageInstaller<'_> {
    fn drop(&mut self) {
        if let Some(scratch_dir) = self.scratch_dir.take() {
            close_scratch_dir(scratch_dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{InstallWorkspace, PackageInstaller};
    use crate::models::common::enums::{Channel, Filetype, Provider, TrustMode};
    use crate::models::upstream::Package;
    use crate::providers::provider_manager::ProviderManager;
    use crate::services::artifact::archive_layout;
    use crate::utils::test_support;
    use std::fs;

    #[test]
    #[cfg(unix)]
    fn cache_cleanup_logs_failure() {
        let root = tempfile::tempdir().unwrap();
        let paths = test_support::upstream_paths(root.path());
        let provider_manager = ProviderManager::new(None, None, None, Default::default()).unwrap();
        let installer = PackageInstaller::new(&provider_manager, &paths).unwrap();
        let scratch_path = installer.scratch_path().to_path_buf();
        fs::remove_dir_all(&scratch_path).unwrap();
        fs::write(&scratch_path, b"not a directory").unwrap();
        let log_path = root.path().join("cleanup.log");

        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_writer(fs::File::create(&log_path).unwrap())
            .finish();

        tracing::subscriber::with_default(subscriber, || drop(installer));

        let log = fs::read_to_string(log_path).unwrap();
        let event: serde_json::Value = serde_json::from_str(&log).unwrap();
        assert_eq!(event["level"], "WARN");
        assert_eq!(
            event["fields"]["message"],
            "Could not remove installer cache"
        );

        assert_eq!(event["fields"]["path"], scratch_path.to_str().unwrap());

        fs::remove_file(scratch_path).unwrap();
    }

    #[tokio::test]
    async fn failed_install_plan_cleans_up_scratch_directory() {
        use crate::services::packaging::{InstallRequest, InstallSource};

        let root = tempfile::tempdir().unwrap();
        let paths = test_support::upstream_paths(root.path());
        let provider_manager = ProviderManager::new(None, None, None, Default::default()).unwrap();
        let installer = PackageInstaller::new(&provider_manager, &paths).unwrap();
        let scratch_path = installer.scratch_path().to_path_buf();
        fs::write(scratch_path.join("descriptor"), b"preview metadata").unwrap();
        assert!(!paths.install.tmp_dir.exists());

        let error = installer
            .plan_install(InstallRequest {
                package: make_package("tool", None, None),
                source: InstallSource::LocalFiles {
                    files: Vec::new(),
                    version: crate::models::common::Version::new(1, 0, 0, false),
                },
                add_entry: None,
                trust_mode: TrustMode::BestEffort,
            })
            .await
            .err()
            .expect("empty file list should fail planning");

        assert!(
            error
                .to_string()
                .contains("No local executable files were supplied")
        );

        drop(installer);
        assert!(!scratch_path.exists());
    }

    fn make_package(
        name: &str,
        match_pattern: Option<&str>,
        exclude_pattern: Option<&str>,
    ) -> Package {
        Package::with_defaults(
            name.to_string(),
            format!("owner/{name}"),
            Filetype::Archive,
            match_pattern.map(str::to_string),
            exclude_pattern.map(str::to_string),
            Channel::Stable,
            Provider::Github,
            None,
        )
    }

    #[cfg(target_os = "linux")]
    fn host_linux_gnu_dir() -> Option<&'static str> {
        if cfg!(target_arch = "x86_64") {
            Some("x86_64-unknown-linux-gnu")
        } else if cfg!(target_arch = "x86") {
            Some("x86_32-unknown-linux-gnu")
        } else if cfg!(target_arch = "aarch64") {
            Some("aarch64-unknown-linux-gnu")
        } else if cfg!(target_arch = "arm") {
            Some("armv7-unknown-linux-gnueabihf")
        } else {
            None
        }
    }

    #[cfg(target_os = "linux")]
    fn host_linux_glibc_dir() -> Option<&'static str> {
        if cfg!(target_arch = "x86_64") {
            Some("x86_64-unknown-linux-gnu-glibc2.28")
        } else if cfg!(target_arch = "x86") {
            Some("x86_32-unknown-linux-gnu-glibc2.28")
        } else if cfg!(target_arch = "aarch64") {
            Some("aarch64-unknown-linux-gnu-glibc2.28")
        } else if cfg!(target_arch = "arm") {
            Some("armv7-unknown-linux-gnueabihf-glibc2.28")
        } else {
            None
        }
    }

    #[cfg(target_os = "linux")]
    fn host_linux_musl_dir() -> Option<&'static str> {
        if cfg!(target_arch = "x86_64") {
            Some("x86_64-unknown-linux-musl")
        } else if cfg!(target_arch = "x86") {
            Some("x86_32-unknown-linux-musl")
        } else if cfg!(target_arch = "aarch64") {
            Some("aarch64-unknown-linux-musl")
        } else if cfg!(target_arch = "arm") {
            Some("armv7-unknown-linux-musleabihf")
        } else {
            None
        }
    }

    #[test]
    fn installer_preserves_selection_policy_when_staging() {
        let root = test_support::temp_root("upstream-installer-test", "selection-policy");
        let paths = test_support::upstream_paths(&root);
        let provider_manager = ProviderManager::new(None, None, None, Default::default()).unwrap();
        let mut installer = PackageInstaller::new(&provider_manager, &paths)
            .unwrap()
            .with_executable_selector(|root, _| Ok(root.join("application-choice")));

        let preview_scratch = installer.scratch_path().to_path_buf();
        installer.ensure_workspace("tool").unwrap();
        assert!(!preview_scratch.exists());
        assert_eq!(
            installer.scratch_path().parent(),
            Some(paths.install.tmp_dir.as_path())
        );

        let workspace = installer.take_workspace().unwrap();
        let staged =
            PackageInstaller::new_for_workspace(&provider_manager, &paths, workspace).unwrap();

        let select = staged.workspace().executable_selector.unwrap();
        assert_eq!(
            select(staged.workspace().root(), &[]).unwrap(),
            staged.workspace().root().join("application-choice")
        );

        drop(staged);
        drop(installer);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn built_commands_activate_and_replace_as_one_package() {
        use crate::{
            models::{common::Version, upstream::InstallType},
            services::packaging::{PackageActivator, PackageProgressEvent, PreparedInstall},
            storage::database::PackageDatabase,
        };
        let root = test_support::temp_root("upstream-installer-test", "built-commands");
        let paths = test_support::upstream_paths(&root);
        fs::create_dir_all(&paths.state.symlinks_dir).unwrap();
        fs::create_dir_all(&paths.dirs.config_dir).unwrap();
        let source = root.join("source");
        fs::create_dir_all(&source).unwrap();
        for name in ["tool", "helper-linux", "next-helper"] {
            fs::write(source.join(name), name.as_bytes()).unwrap();
        }

        let manager = ProviderManager::new(None, None, None, Default::default()).unwrap();
        let mut database = PackageDatabase::open(&paths.metadata.packages_database_file).unwrap();
        let activator = PackageActivator::new(&paths);
        let mut previous = None;
        for (version, commands) in [(1, ["tool", "helper-linux"]), (2, ["tool", "next-helper"])] {
            let workspace = InstallWorkspace::new(&paths, "tool").unwrap();
            let mut installer =
                PackageInstaller::new_for_workspace(&manager, &paths, workspace).unwrap();

            let mut package = make_package("tool", None, None);
            package.install_type = InstallType::Build;
            let files = commands
                .iter()
                .map(|name| source.join(name))
                .collect::<Vec<_>>();

            let staged = installer
                .install_local_files_to_workspace(
                    package,
                    &files,
                    Version::new(version, 0, 0, false),
                    &mut None::<fn(&str)>,
                )
                .unwrap();

            assert_eq!(
                staged
                    .executables
                    .iter()
                    .map(|e| e.name.as_str())
                    .collect::<Vec<_>>(),
                commands
            );

            let prepared = PreparedInstall::new(staged, installer.take_workspace().unwrap());
            let active = if let Some(previous) = &previous {
                let pending = activator
                    .replace(
                        previous,
                        prepared,
                        false,
                        &mut None::<fn(&str)>,
                        &mut None::<fn(PackageProgressEvent)>,
                    )
                    .await
                    .unwrap();

                activator.persist(&mut database, pending).unwrap()
            } else {
                activator
                    .install_new(
                        &mut database,
                        prepared,
                        Some(false),
                        &mut None::<fn(&str)>,
                        &mut None::<fn(PackageProgressEvent)>,
                    )
                    .await
                    .unwrap()
            };

            assert!(active.install_path.as_ref().unwrap().is_dir());
            for executable in &active.executables {
                assert!(executable.path.is_file());
                assert_eq!(
                    fs::read_link(paths.state.symlinks_dir.join(&executable.name)).unwrap(),
                    executable.path
                );
            }

            previous = Some(active);
        }

        let installed = database.get_package("tool").unwrap().unwrap();
        assert_eq!(installed.executables.len(), 2);
        assert!(
            !installed
                .install_path
                .unwrap()
                .join("helper-linux")
                .exists()
        );

        assert!(fs::symlink_metadata(paths.state.symlinks_dir.join("helper-linux")).is_err());
        assert!(source.join("helper-linux").is_file());

        // A failed metadata commit must restore every previous command link.
        let workspace = InstallWorkspace::new(&paths, "tool").unwrap();
        let mut installer =
            PackageInstaller::new_for_workspace(&manager, &paths, workspace).unwrap();

        let candidate = installer
            .install_local_files_to_workspace(
                previous.clone().unwrap(),
                &[source.join("tool"), source.join("helper-linux")],
                Version::new(3, 0, 0, false),
                &mut None::<fn(&str)>,
            )
            .unwrap();

        let pending = activator
            .replace(
                previous.as_ref().unwrap(),
                PreparedInstall::new(candidate, installer.take_workspace().unwrap()),
                false,
                &mut None::<fn(&str)>,
                &mut None::<fn(PackageProgressEvent)>,
            )
            .await
            .unwrap();

        rusqlite::Connection::open(&paths.metadata.packages_database_file)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER reject_replacement BEFORE INSERT ON packages BEGIN
             SELECT RAISE(FAIL, 'injected persistence failure'); END;",
            )
            .unwrap();
        assert!(activator.persist(&mut database, pending).is_err());
        for executable in &previous.as_ref().unwrap().executables {
            assert!(executable.path.is_file());
            assert_eq!(
                fs::read_link(paths.state.symlinks_dir.join(&executable.name)).unwrap(),
                executable.path
            );
        }

        assert!(fs::symlink_metadata(paths.state.symlinks_dir.join("helper-linux")).is_err());
        assert_eq!(
            database.get_package("tool").unwrap().unwrap().version,
            Version::new(2, 0, 0, false)
        );

        drop(database);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn staged_install_writes_only_to_its_workspace() {
        let root = test_support::temp_root("upstream-installer-test", "staged-workspace");
        let paths = test_support::upstream_paths(&root);
        let source_dir = root.join("source");
        fs::create_dir_all(&source_dir).expect("create source");
        let artifact = source_dir.join("tool-bin");
        fs::write(&artifact, b"<html>download failed</html>").expect("write invalid artifact");
        let workspace = InstallWorkspace::new(&paths, "tool").expect("workspace");
        let staged_root = workspace.root().to_path_buf();
        let provider_manager =
            ProviderManager::new(None, None, None, Default::default()).expect("provider manager");

        let installer = PackageInstaller::new_for_workspace(&provider_manager, &paths, workspace)
            .expect("staged installer");

        let scratch_path = installer.scratch_path().to_path_buf();
        assert_eq!(scratch_path.parent(), Some(paths.install.tmp_dir.as_path()));

        let mut package = make_package("tool", None, None);
        package.filetype = Filetype::Binary;
        let mut no_messages: Option<fn(&str)> = None;
        let result = installer.install_local_artifact_files(
            package.clone(),
            &artifact,
            crate::models::common::Version::new(1, 0, 0, false),
            &mut no_messages,
        );

        let error = result.expect_err("reject the invalid artifact");
        assert!(error.to_string().contains("not a recognized executable"));
        assert!(artifact.exists());
        assert_eq!(
            fs::read_dir(&installer.workspace().binaries_dir)
                .unwrap()
                .count(),
            0
        );

        fs::write(&artifact, b"#!/bin/sh\nexit 0\n").expect("write executable artifact");
        let installed = installer
            .install_local_artifact_files(
                package,
                &artifact,
                crate::models::common::Version::new(1, 0, 0, false),
                &mut no_messages,
            )
            .expect("stage local artifact");

        let staged_path = staged_root.join("binaries/tool-bin");
        assert_eq!(
            installed.install_path.as_deref(),
            Some(staged_path.as_path())
        );

        assert!(staged_path.exists());
        assert!(!paths.install.binaries_dir.join("tool-bin").exists());
        assert!(!paths.state.symlinks_dir.join("tool").exists());

        drop(installer);
        assert!(!scratch_path.exists());
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn nested_archive_root_honors_match_and_exclude_patterns() {
        let (Some(musl_dir), Some(gnu_dir), Some(glibc_dir)) = (
            host_linux_musl_dir(),
            host_linux_gnu_dir(),
            host_linux_glibc_dir(),
        ) else {
            return;
        };

        let root = test_support::temp_root("upstream-installer-test", "nested-patterns");
        let extracted = root.join("tool_1.0.0");
        fs::create_dir_all(&extracted).expect("create extracted root");
        for dir in [musl_dir, gnu_dir, glibc_dir] {
            let payload = extracted.join(dir);
            fs::create_dir_all(&payload).expect("create payload");
            let binary = payload.join("tool");
            fs::write(&binary, b"bin").expect("write payload binary");
            set_executable(&binary);
        }

        let selected_musl = archive_layout::select_nested_archive_root(
            &extracted,
            &make_package("tool", Some("musl"), None),
            &[],
        )
        .expect("select musl root");

        assert!(selected_musl.ends_with(musl_dir));
        let selected_glibc = archive_layout::select_nested_archive_root(
            &extracted,
            &make_package("tool", None, Some("linux-gnu")),
            &[],
        )
        .expect("select non-excluded root");

        assert!(selected_glibc.ends_with(musl_dir));

        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            extracted.join(musl_dir).join("tool"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let remembered = [std::path::PathBuf::from("tool")];
        let normal = archive_layout::select_nested_archive_root(
            &extracted,
            &make_package("tool", Some("musl"), None),
            &remembered,
        )
        .unwrap();

        assert!(
            !normal.ends_with(musl_dir),
            "normal executable discovery must beat the remembered path"
        );

        for dir in [gnu_dir, glibc_dir] {
            fs::set_permissions(
                extracted.join(dir).join("tool"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap();
        }

        let reused = archive_layout::select_nested_archive_root(
            &extracted,
            &make_package("tool", Some("musl"), None),
            &remembered,
        )
        .unwrap();

        assert!(reused.ends_with(musl_dir));
        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[cfg(unix)]
    fn set_executable(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("make executable");
    }

    #[test]
    fn nested_archive_root_ignores_ordinary_archive_layouts() {
        let root = test_support::temp_root("upstream-installer-test", "ordinary-archive");
        let extracted = root.join("tool_1.0.0");
        fs::create_dir_all(extracted.join("bin")).expect("create bin");
        fs::write(extracted.join("bin").join("tool"), b"bin").expect("write binary");
        fs::create_dir_all(extracted.join("docs")).expect("create docs");
        assert!(
            archive_layout::select_nested_archive_root(
                &extracted,
                &make_package("tool", None, None),
                &[],
            )
            .is_none()
        );

        fs::remove_dir_all(&root).expect("cleanup");
    }
}
