use super::{
    ChecksumEntry, ChecksumVerificationResult, ChecksumVerifier,
    assets::checksum_assets,
    hashing::{verify_checksum_async, verify_checksum_with_progress},
    manifest::parse_checksums,
    matrix::{looks_like_matrix_manifest, parse_matrix_checksums},
    verify_signed_manifest,
};
use crate::models::common::enums::Provider;
use crate::models::common::version::Version;
use crate::models::provider::{Asset, Release};
use crate::providers::provider_manager::ProviderManager;
use jiff::Timestamp;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

fn temp_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    std::env::temp_dir().join(format!("upstream-checksum-test-{name}-{nanos}"))
}

#[tokio::test]
async fn signed_manifest_must_match_the_selected_asset_name_and_content() {
    let root = temp_root("signed-manifest");
    fs::create_dir_all(&root).expect("create test directory");
    let payload = b"abc";
    let asset = root.join("tool.tar.gz");
    fs::write(&asset, payload).expect("write package");
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let manifest = format!("{digest}  tool.tar.gz\n").into_bytes();

    verify_signed_manifest(&asset, manifest.clone())
        .await
        .expect("match signed manifest");
    for contents in [format!("{digest}  another.tar.gz\n"), digest.to_owned()] {
        assert!(
            verify_signed_manifest(&asset, contents.into_bytes())
                .await
                .is_err()
        );
    }

    fs::write(&asset, b"different contents").expect("replace test payload");
    let error = verify_signed_manifest(&asset, manifest)
        .await
        .expect_err("reject mismatch");

    assert!(error.to_string().contains("Checksum mismatch"));

    fs::remove_dir_all(root).expect("remove test directory");
}

fn empty_release() -> Release {
    Release {
        id: 1,
        tag: "v1.0.0".to_string(),
        name: "v1.0.0".to_string(),
        body: String::new(),
        is_draft: false,
        is_prerelease: false,
        assets: Vec::new(),
        version: Version::new(1, 0, 0, false),
        published_at: Timestamp::now(),
    }
}

fn release_with_assets(assets: Vec<Asset>) -> Release {
    Release {
        id: 1,
        tag: "v1.0.0".to_string(),
        name: "v1.0.0".to_string(),
        body: String::new(),
        is_draft: false,
        is_prerelease: false,
        assets,
        version: Version::new(1, 0, 0, false),
        published_at: Timestamp::now(),
    }
}

fn cleanup(path: &Path) -> io::Result<()> {
    fs::remove_dir_all(path)
}

fn fixture_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(relative)
}

fn fixture_checksum(relative: &str) -> ChecksumEntry {
    let contents = fs::read_to_string(fixture_path(relative)).expect("read fixture");
    parse_checksums(&contents)
        .into_iter()
        .next()
        .expect("parse fixture")
}

fn verify_checksum(asset_path: &Path, checksum: &ChecksumEntry) -> anyhow::Result<bool> {
    verify_checksum_with_progress(asset_path, checksum, |_, _| {})
}

#[test]
fn parse_checksums_supports_standard_colon_and_bare_formats() {
    let digest = "a".repeat(64);
    let contents = format!(
        "{}  tool.tar.gz\n\
         tool2.tar.gz: {}\n\
         {}\n\
         #comment\n",
        digest, digest, digest
    );

    let entries = parse_checksums(&contents);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].filename, "tool.tar.gz");
    assert_eq!(entries[1].filename, "tool2.tar.gz");
    assert_eq!(entries[2].filename, "");
}

#[test]
fn parse_checksums_supports_openssl_style_lines() {
    let digest = "b".repeat(64);
    let contents = format!("SHA256(tool.tar.gz)= {digest}");

    let entries = parse_checksums(&contents);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].filename, "tool.tar.gz");
    assert_eq!(entries[0].digest, digest);
}

#[test]
fn parse_checksums_normalizes_uppercase_prefixed_digest_tokens() {
    let digest = "A".repeat(64);
    let contents = format!("sha256={digest}  tool.tar.gz");

    let entries = parse_checksums(&contents);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].filename, "tool.tar.gz");
    assert_eq!(entries[0].digest, digest.to_ascii_lowercase());
}

#[test]
fn parse_audacity_style_checksums_and_verify_matching_asset() {
    let asset_path = fixture_path("trust/checksums/valid-asset.bin");
    let expected = fixture_checksum("trust/checksums/valid-checksums.txt");
    let contents = format!(
        "Name                 Length  Hash\r\n\
         ----                 ------  ----\r\n\
         another asset.bin    14      {}\r\n\
         valid-asset.bin      14      {}  \r\n",
        "0".repeat(64),
        expected.digest
    );

    let entries = parse_checksums(&contents);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].filename, "another asset.bin");
    assert_eq!(entries[1].filename, "valid-asset.bin");
    assert!(verify_checksum(&asset_path, &entries[1]).expect("verify asset"));
    assert!(!verify_checksum(&asset_path, &entries[0]).expect("check mismatch"));

    let headerless = contents.lines().nth(2).expect("table row");
    assert!(parse_checksums(headerless).is_empty());
    assert!(looks_like_matrix_manifest(headerless));
}

#[test]
fn parse_matrix_checksums_supports_yq_style_manifests() {
    let sha256 = "a".repeat(64);
    let sha512 = "b".repeat(128);
    let contents = format!("tool.tar.gz deadbeef {sha256} ignored {sha512}");
    let order = "CRC-32\nSHA-256\nBLAKE2b-256\nSHA-512\n";

    let entries = parse_matrix_checksums(&contents, order).expect("parse matrix checksums");

    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].filename, "tool.tar.gz");
    assert_eq!(entries[0].digest, sha256);
    assert_eq!(entries[1].filename, "tool.tar.gz");
    assert_eq!(entries[1].digest, sha512);
}

#[test]
fn parse_matrix_checksums_requires_supported_hash_order_entries() {
    let err = parse_matrix_checksums("tool.tar.gz deadbeef", "CRC-32\n")
        .err()
        .expect("matrix manifest without supported hashes should fail");

    assert!(
        err.to_string()
            .contains("does not describe supported hashes")
    );
}

#[test]
fn verify_checksum_validates_sha256_digest() {
    let asset_path = fixture_path("trust/checksums/valid-asset.bin");
    let entry = fixture_checksum("trust/checksums/valid-checksums.txt");

    assert!(verify_checksum(&asset_path, &entry).expect("verify checksum"));
}

#[test]
fn verify_checksum_rejects_sha256_mismatch() {
    let asset_path = fixture_path("trust/checksums/mismatch-asset.bin");
    let entry = fixture_checksum("trust/checksums/mismatch-checksums.txt");

    assert!(!verify_checksum(&asset_path, &entry).expect("verify checksum"));
}

#[tokio::test]
async fn try_verify_file_returns_missing_when_release_has_no_checksum_asset() {
    let root = temp_root("no-checksum");
    fs::create_dir_all(&root).expect("create root");
    let asset_path = root.join("tool.tar.gz");
    fs::write(&asset_path, b"payload").expect("write asset");

    let manager =
        ProviderManager::new(None, None, None, Default::default()).expect("provider manager");

    let verifier = ChecksumVerifier::new(&manager, &root);
    let mut progress: Option<fn(u64, u64)> = None;
    let mut checksum_progress: Option<fn(u64, u64)> = None;

    let verified = verifier
        .try_verify_file(
            &asset_path,
            &empty_release(),
            &Provider::Github,
            &mut progress,
            &mut checksum_progress,
        )
        .await
        .expect("verify without checksum");

    assert!(matches!(verified, ChecksumVerificationResult::Missing));

    cleanup(&root).expect("cleanup");
}

#[tokio::test]
async fn checksum_worker_reports_byte_progress() {
    let asset_path = fixture_path("trust/checksums/valid-asset.bin");
    let entry = fixture_checksum("trust/checksums/valid-checksums.txt");

    let mut updates = Vec::new();
    let mut progress = Some(|checked: u64, total: u64| updates.push((checked, total)));

    let verified = verify_checksum_async(&asset_path, &entry, &mut progress)
        .await
        .expect("verify checksum");

    assert!(verified);
    assert!(!updates.is_empty());
    assert!(updates.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    assert_eq!(
        updates.last().expect("final progress").0,
        asset_path.metadata().expect("asset metadata").len()
    );
}

#[test]
fn find_checksum_asset_prefers_asset_specific_files_then_common_names() {
    let assets = vec![
        Asset::new(
            "https://example.invalid/checksums.txt".to_string(),
            1,
            "checksums.txt".to_string(),
            10,
            Timestamp::now(),
        ),
        Asset::new(
            "https://example.invalid/tool.tar.gz.sha256".to_string(),
            2,
            "tool.tar.gz.sha256".to_string(),
            10,
            Timestamp::now(),
        ),
    ];

    let release = release_with_assets(assets);

    let selected = checksum_assets(&release, "tool.tar.gz")[0].0;

    assert_eq!(selected.name, "tool.tar.gz.sha256");
}

#[test]
fn find_checksum_asset_prefers_checksums_bsd_over_generic_checksums() {
    let assets = vec![
        Asset::new(
            "https://example.invalid/checksums".to_string(),
            1,
            "checksums".to_string(),
            10,
            Timestamp::now(),
        ),
        Asset::new(
            "https://example.invalid/checksums-bsd".to_string(),
            2,
            "checksums-bsd".to_string(),
            10,
            Timestamp::now(),
        ),
    ];

    let release = release_with_assets(assets);

    let selected = checksum_assets(&release, "tool.tar.gz")[0].0;

    assert_eq!(selected.name, "checksums-bsd");
}

#[test]
fn checksum_candidates_ignore_unrelated_sidecars_and_require_names_in_manifests() {
    let release = release_with_assets(
        ["other-checksums.tar.gz.sha256", "checksums-linux.txt"]
            .into_iter()
            .map(|name| Asset::new(String::new(), 0, name.into(), 0, Timestamp::now()))
            .collect(),
    );

    let candidates = checksum_assets(&release, "tool.tar.gz");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].0.name, "checksums-linux.txt");
    assert!(!candidates[0].1);
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let bare = parse_checksums(digest);
    assert!(super::matching_entry(&bare, "tool.tar.gz", false).is_none());
    assert!(super::matching_entry(&bare, "tool.tar.gz", true).is_some());
    let manifest = parse_checksums(&format!("{digest}  dist/tool.tar.gz"));
    assert!(super::matching_entry(&manifest, "tool.tar.gz", false).is_some());
}

#[tokio::test]
async fn verifies_dotslash_size_and_digests() {
    use crate::models::artifact::dotslash::{DotSlashChecksum, DotSlashHash};

    let root = temp_root("dotslash-integrity");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("tool");

    for (hash, digest) in [
        (
            DotSlashHash::Sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            DotSlashHash::Blake3,
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
        ),
    ] {
        let mut asset = Asset::new(String::new(), 0, "tool".into(), 3, Timestamp::now());
        asset.dotslash_checksum = Some(DotSlashChecksum {
            hash,
            digest: digest.into(),
        });
        fs::write(&path, b"abc").unwrap();
        super::verify_downloaded_asset(&asset, &path).await.unwrap();

        fs::write(&path, b"abcd").unwrap();
        let error = super::verify_downloaded_asset(&asset, &path)
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains("DotSlash size mismatch"),
            "{error}"
        );

        fs::write(&path, b"def").unwrap();
        let error = super::verify_downloaded_asset(&asset, &path)
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains("DotSlash digest mismatch"),
            "{error}"
        );
    }

    cleanup(&root).unwrap();
}
