use jiff::Timestamp;

use crate::models::common::enums::Filetype;
use crate::providers::assets::filenames::parser::{parse_arch, parse_filetype, parse_os};
use crate::utils::platform::platform_info::{CpuArch, OSKind};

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

#[derive(Debug, Clone)]
pub struct Asset {
    /// Credential-free download location, also used to resolve relative zsync URLs.
    pub download_url: String,
    /// Forge download endpoint eligible for credentials on the configured origin.
    pub api_download_url: Option<String>,
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub expected_sha256: Option<String>,
    pub(crate) dotslash_checksum: Option<DotSlashChecksum>,
    pub(crate) http_etag: Option<String>,
    pub created_at: Timestamp,

    // computed from name
    pub filetype: Filetype,
    pub target_os: Option<OSKind>,
    pub target_arch: Option<CpuArch>,
}

impl Asset {
    pub fn with_authenticated_download(mut self) -> Self {
        self.api_download_url = Some(self.download_url.clone());
        self
    }

    pub fn new(
        download_url: String,
        id: u64,
        name: String,
        size: u64,
        created_at: Timestamp,
    ) -> Self {
        let filetype = parse_filetype(&name);
        Self::with_filetype(download_url, id, name, size, created_at, filetype)
    }

    pub fn with_filetype(
        download_url: String,
        id: u64,
        name: String,
        size: u64,
        created_at: Timestamp,
        filetype: Filetype,
    ) -> Self {
        let os = parse_os(&name);
        let arch = parse_arch(&name);
        Self {
            download_url,
            api_download_url: None,
            id,
            name,
            size,
            expected_sha256: None,
            dotslash_checksum: None,
            http_etag: None,
            created_at,
            filetype,
            target_os: os,
            target_arch: arch,
        }
    }
}
