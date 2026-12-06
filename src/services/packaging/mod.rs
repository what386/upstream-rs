mod activation;
mod checker;
pub mod disk_impact;
mod filetypes;
mod installer;
pub mod progress;
mod remover;
mod selection;
mod staging;
mod upgrader;

use std::path::{Path, PathBuf};

/// Application policy for choosing a command after automatic discovery fails.
pub type ExecutableSelector = fn(
    &Path,
    &[crate::services::artifact::executable_candidates::ExecutableCandidate],
) -> anyhow::Result<PathBuf>;

use crate::{
    models::{
        common::{enums::TrustMode, version::Version},
        provider::{Asset, Release},
        upstream::Package,
    },
    services::packaging::disk_impact::DiskImpact,
};

/// The caller's requested source for a normal package installation.
#[derive(Clone)]
pub enum InstallSource {
    Release {
        version: Option<String>,
        semver: Option<String>,
    },
    SelectedRelease {
        release: Release,
        asset: Box<Asset>,
    },
    /// Explicit executable files, installed together as one package.
    LocalFiles {
        files: Vec<PathBuf>,
        version: Version,
    },
}

#[derive(Clone)]
pub struct InstallRequest {
    pub package: Package,
    pub source: InstallSource,
    pub add_entry: Option<bool>,
    pub trust_mode: TrustMode,
}

/// An immutable install decision. Release plans execute their selected asset
/// directly and never resolve a different latest release.
#[derive(Clone)]
pub struct InstallPlan {
    pub package: Package,
    pub source: PlannedInstallSource,
    pub add_entry: Option<bool>,
    pub trust_mode: TrustMode,
    pub disk_impact: DiskImpact,
}

#[derive(Clone)]
pub enum PlannedInstallSource {
    Release {
        release: Release,
        asset: Box<Asset>,
    },
    /// Explicit executable files, installed together as one package.
    LocalFiles {
        files: Vec<PathBuf>,
        version: Version,
    },
}

impl InstallPlan {
    pub fn package(&self) -> &Package {
        &self.package
    }

    pub fn resolved_asset(&self) -> Option<ResolvedAssetInstall> {
        let PlannedInstallSource::Release { release, asset } = &self.source else {
            return None;
        };

        let resolved_filetype =
            if self.package.filetype == crate::models::common::enums::Filetype::Auto {
                asset.filetype
            } else {
                self.package.filetype
            };

        Some(ResolvedAssetInstall {
            resolved_filetype,
            disk_impact: self.disk_impact.clone(),
            release: release.clone(),
            asset: asset.as_ref().clone(),
        })
    }
}

pub(crate) use activation::IncompleteRecovery;
pub use activation::{PackageActivator, PendingReplacement, PreparedInstall};
pub use checker::PackageChecker;
pub use installer::PackageInstaller;
pub use installer::ResolvedAssetInstall;
pub use progress::{OperationPhase, OperationProgressEvent, PackagePhase, PackageProgressEvent};
pub use remover::PackageRemover;
pub use staging::InstallWorkspace;
pub use upgrader::PackageUpgrader;
pub use upgrader::ResolvedUpgradeTarget;
