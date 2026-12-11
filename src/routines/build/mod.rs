pub mod archive;
pub mod determine;
pub mod downloader;
pub mod git;
pub mod profiles;
pub mod scripts;
pub mod worker;
pub mod workspace;

use std::{path::PathBuf, sync::Arc};

use crate::models::{
    common::{enums::Provider, version::Version},
    provider::Release,
};

pub use crate::models::common::enums::BuildProfile;

#[derive(Debug, Clone)]
pub struct BuildRequest {
    /// Friendly target hint used only to disambiguate build-system targets.
    pub target_hint: String,
    pub repo_slug: String,
    pub provider: Provider,
    pub base_url: Option<String>,
    pub version_tag: Option<String>,
    pub branch: Option<String>,
    pub requested_profile: Option<BuildProfile>,
    pub script_action: scripts::BuildScriptAction,
}

#[derive(Debug, Clone)]
pub struct BuildOutput {
    pub binaries: Vec<PathBuf>,
    pub profile: BuildProfile,
    pub release: Release,
    pub version: Version,
    pub branch: Option<String>,
    pub commit: Option<String>,
    // Keep the staged binaries and their sidecars alive for every output clone.
    _artifact_dir: Arc<tempfile::TempDir>,
}
