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

/// Match sidecars by filename. Other candidates must name the asset in their contents.
pub(super) fn checksum_assets<'r>(
    release: &'r Release,
    asset_name: &str,
) -> Vec<(&'r Asset, bool)> {
    const SIDECAR_SUFFIXES: &[&str] = &[
        ".sha256",
        ".sha512",
        ".sha256sum",
        ".sha512sum",
        ".sha256.txt",
        ".sha512.txt",
        ".sum",
    ];
    let basename = Path::new(asset_name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(asset_name);

    let find = |filename: &str| {
        release.assets.iter().find(|asset| {
            Path::new(&asset.name)
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(filename))
        })
    };

    let mut candidates = Vec::new();
    for suffix in SIDECAR_SUFFIXES {
        let filename = format!("{basename}{suffix}");
        if let Some(asset) = find(&filename) {
            candidates.push((asset, true));
        }
    }

    for name in COMMON_CHECKSUM_NAMES {
        if let Some(asset) = find(name) {
            candidates.push((asset, false));
        }
    }

    for asset in &release.assets {
        let name = asset.name.to_ascii_lowercase();
        if name.contains("checksums")
            && name != "checksums_hashes_order"
            && !SIDECAR_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
            && !candidates
                .iter()
                .any(|(candidate, _)| std::ptr::eq(*candidate, asset))
        {
            candidates.push((asset, false));
        }
    }

    candidates
}

pub(super) fn find_checksum_order_asset(release: &Release) -> Option<&Asset> {
    release.get_asset_by_name_invariant("checksums_hashes_order")
}
