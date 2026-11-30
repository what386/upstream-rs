use crate::models::provider::{Asset, Release};
use std::path::Path;

const COMMON_CHECKSUM_NAMES: &[&str] = &[
    "checksums-bsd",
    "checksums-bsd.txt",
    "checksums.txt",
    "checksum.txt",
    "sha256sums.txt",
    "sha256sum.txt",
    "sha256sums",
    "sha256sum",
    "sha512sums.txt",
    "sha512sum.txt",
    "sha512sums",
    "sha512sum",
    "checksums",
];

pub fn is_checksum_asset_name(name: &str) -> bool {
    let lowered = name.to_ascii_lowercase();
    COMMON_CHECKSUM_NAMES
        .iter()
        .any(|common| lowered == *common)
        || lowered.ends_with(".sha256")
        || lowered.ends_with(".sha512")
        || lowered.ends_with(".sha256sum")
        || lowered.ends_with(".sha512sum")
        || lowered.ends_with(".sha256.txt")
        || lowered.ends_with(".sha512.txt")
        || lowered.ends_with(".sum")
        || lowered.contains("checksums")
}

/// Heuristically find the checksum file that most likely corresponds to
/// `asset_name`, preferring exact per-asset checksum names first.
pub(super) fn find_checksum_asset<'r>(release: &'r Release, asset_name: &str) -> Option<&'r Asset> {
    let basename = Path::new(asset_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(asset_name);

    let specific_candidates = [
        format!("{asset_name}.sha256"),
        format!("{asset_name}.sha512"),
        format!("{basename}.sha256"),
        format!("{basename}.sha512"),
        format!("{basename}.sha256sum"),
        format!("{basename}.sha512sum"),
    ];

    for candidate in &specific_candidates {
        if let Some(asset) = release.get_asset_by_name_invariant(candidate) {
            return Some(asset);
        }
    }

    for name in COMMON_CHECKSUM_NAMES {
        if let Some(asset) = release.get_asset_by_name_invariant(name) {
            return Some(asset);
        }
    }

    release
        .assets
        .iter()
        .find(|asset| is_checksum_asset_name(&asset.name))
}

pub(super) fn find_checksum_order_asset(release: &Release) -> Option<&Asset> {
    release.get_asset_by_name_invariant("checksums_hashes_order")
}
