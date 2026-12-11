use std::collections::BTreeMap;

use serde::Deserialize;

use crate::models::common::enums::Filetype;
use crate::utils::platform::platform_info::{CpuArch, OSKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DotSlashAsset {
    pub dotslash_name: String,
    pub platform: DotSlashPlatform,
    pub filename: String,
    pub url: String,
    pub size: u64,
    pub hash: String,
    pub digest: String,
    pub filetype: Filetype,
    pub format: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DotSlashPlatform {
    pub key: String,
    pub os: OSKind,
    pub arch: CpuArch,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DotSlashFile {
    pub name: String,
    pub platforms: BTreeMap<String, DotSlashPlatformEntry>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DotSlashPlatformEntry {
    pub size: u64,
    pub hash: String,
    pub digest: String,
    pub format: String,
    pub path: String,
    pub providers: Vec<DotSlashProvider>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DotSlashProvider {
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum DotSlashHash {
    Sha256,
    Blake3,
}

#[derive(Debug, Clone)]
pub(crate) struct DotSlashChecksum {
    pub hash: DotSlashHash,
    pub digest: String,
}
