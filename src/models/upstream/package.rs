use jiff::Timestamp;
use serde::{Deserialize, Serialize, Serializer};
use std::path::PathBuf;

use crate::models::common::{
    enums::{BuildProfile, Channel, Filetype, Provider},
    version::{Version, VersionTagTemplate},
};
use crate::models::provider::{Asset, Release};
use crate::providers::pattern_matcher::PatternTable;

const HTTP_RELEASE_TAG_PREFIX: &str = "http:";

fn serialize_release_tag<S: Serializer>(
    tag: &Option<String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if tag
        .as_deref()
        .is_some_and(|tag| tag.starts_with(HTTP_RELEASE_TAG_PREFIX))
    {
        serializer.serialize_none()
    } else {
        tag.serialize(serializer)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum InstallType {
    Release,
    Build,
}

/// A command exposed by a managed package.
///
/// `name` is the user-facing command alias; `path` is the executable inside
/// the installed artifact. They intentionally do not have to match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageExecutable {
    pub path: PathBuf,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Package {
    /// Canonical package identity, for example `github:owner/repo`.
    #[serde(alias = "name")]
    pub id: String,
    pub repo_slug: String,

    pub filetype: Filetype,
    pub version: Version,
    /// Exact release tag, or an internal marker with an optional HTTP ETag fingerprint.
    #[serde(default, serialize_with = "serialize_release_tag")]
    pub release_tag: Option<String>,
    #[serde(default)]
    pub release_published_at: Option<Timestamp>,
    /// Legacy fallback for metadata written before exact release tags were stored.
    #[serde(default)]
    pub version_tag_template: Option<String>,
    pub channel: Channel,
    pub provider: Provider,
    pub base_url: Option<String>,
    pub install_type: InstallType,
    pub build_branch: Option<String>,
    pub build_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_profile: Option<BuildProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_pattern: Option<String>,

    pub is_pinned: bool,
    #[serde(default)]
    pub match_pattern: PatternTable,
    #[serde(default)]
    pub exclude_pattern: PatternTable,
    pub icon_path: Option<PathBuf>,
    pub install_path: Option<PathBuf>,
    #[serde(default)]
    pub executables: Vec<PackageExecutable>,
    /// Legacy database rows only have an alphabetical order.
    #[serde(skip)]
    pub(crate) executable_order_is_legacy: bool,

    pub last_upgraded: Timestamp,
}

impl Package {
    #[allow(clippy::too_many_arguments)]
    pub fn with_defaults(
        id: String,
        repo_slug: String,
        filetype: Filetype,
        match_pattern: Option<String>,
        exclude_pattern: Option<String>,
        channel: Channel,
        provider: Provider,
        base_url: Option<String>,
    ) -> Self {
        Self {
            id,
            repo_slug,

            filetype,
            version: Version::new(0, 0, 0, false),
            release_tag: None,
            release_published_at: None,
            version_tag_template: None,
            channel,
            provider,
            base_url,
            install_type: InstallType::Release,
            build_branch: None,
            build_commit: None,
            build_profile: None,
            tag_pattern: None,

            is_pinned: false,
            match_pattern: PatternTable::from_cli_arg(match_pattern),
            exclude_pattern: PatternTable::from_cli_arg(exclude_pattern),
            icon_path: None,
            install_path: None,
            executables: Vec::new(),
            executable_order_is_legacy: false,

            last_upgraded: Timestamp::now(),
        }
    }

    pub fn is_same_as(&self, other: &Package) -> bool {
        self.provider == other.provider
            && self.repo_slug == other.repo_slug
            && self.channel == other.channel
            && self.id == other.id
            && self.base_url == other.base_url
    }

    pub fn is_update_available(&self, release: &Release) -> bool {
        if self
            .release_tag
            .as_deref()
            .is_some_and(|installed| installed == release.tag)
        {
            let rolling = self.channel == Channel::Nightly
                || matches!(
                    release.tag.to_ascii_lowercase().as_str(),
                    "nightly"
                        | "latest"
                        | "continuous"
                        | "rolling"
                        | "main"
                        | "master"
                        | "canary"
                        | "edge"
                        | "snapshot"
                );

            return rolling
                && release.version.is_unknown()
                && release.published_at > self.release_published_at.unwrap_or(self.last_upgraded);
        }

        // Older records may contain the truncated numeric core of a release tag.
        let recorded_tag_version = self
            .release_tag
            .as_deref()
            .and_then(|tag| Version::from_tag(tag).ok())
            .filter(|version| {
                self.version.full_semver().is_none()
                    && version.full_semver().is_some()
                    && version
                        .semver_components()
                        .zip(self.version.semver_components())
                        .is_some_and(|(tag, stored)| {
                            (tag.0, tag.1, tag.2) == (stored.0, stored.1, stored.2)
                        })
            });

        match release
            .version
            .partial_cmp(recorded_tag_version.as_ref().unwrap_or(&self.version))
        {
            Some(std::cmp::Ordering::Greater) => true,
            Some(_) => false,
            None => match self.release_published_at {
                Some(installed_at) if release.published_at != Timestamp::MIN => {
                    release.published_at > installed_at
                }
                _ if self.release_tag.is_some() => true,
                _ => release.published_at > self.last_upgraded,
            },
        }
    }

    pub fn record_release(&mut self, release: &Release) {
        self.version = release.version.clone();
        if self.provider.is_forge()
            || matches!(self.provider, Provider::AppImageHub | Provider::CratesIo)
        {
            self.release_tag = Some(release.tag.clone());
            self.release_published_at =
                (release.published_at != Timestamp::MIN).then_some(release.published_at);
        } else {
            self.release_tag = None;
            self.release_published_at = None;
        }

        self.version_tag_template = None;
    }

    pub fn installed_release_tag(&self) -> Option<String> {
        if self.provider.is_http_download() {
            return None;
        }

        self.release_tag
            .clone()
            .or_else(|| self.version_tag_from_template())
    }

    pub(crate) fn record_release_asset(&mut self, release: &Release, asset: &Asset) {
        self.record_release(release);
        if self.provider.is_http_download() {
            self.version = Version::from_filename(&asset.name).unwrap_or(Version::Unknown);
            self.release_tag = Some(format!(
                "{HTTP_RELEASE_TAG_PREFIX}{}",
                asset.http_etag.as_deref().unwrap_or("")
            ));
            self.release_published_at =
                (asset.created_at != Timestamp::MIN).then_some(asset.created_at);
        }
    }

    pub(crate) fn http_update_available(&self, asset: &Asset) -> Option<bool> {
        let installed_etag = self
            .release_tag
            .as_deref()
            .and_then(|tag| tag.strip_prefix(HTTP_RELEASE_TAG_PREFIX));

        // Older HTTP packages encoded a modification date as year.day-of-year.second-of-day.
        let legacy_timestamp = installed_etag.is_none()
            && self.version.full_semver().is_none()
            && self
                .version
                .semver_components()
                .is_some_and(|(year, day, seconds, _)| {
                    year >= 1970 && (1..=366).contains(&day) && seconds < 86_400
                });

        let version_order = if !legacy_timestamp && !self.version.is_unknown() {
            Version::from_filename(&asset.name)
                .ok()
                .and_then(|version| version.partial_cmp(&self.version))
        } else {
            None
        };

        match version_order {
            Some(std::cmp::Ordering::Greater) => return Some(true),
            Some(std::cmp::Ordering::Less) => return Some(false),
            _ => {}
        }

        if let Some((resource, etag)) = installed_etag.and_then(|tag| tag.split_once(':'))
            && let Some((candidate_resource, candidate_etag)) =
                asset.http_etag.as_deref().and_then(|s| s.split_once(':'))
            && resource == candidate_resource
        {
            return Some(etag != candidate_etag);
        }

        if let Some(installed) = self.release_published_at
            && asset.created_at != Timestamp::MIN
        {
            return Some(asset.created_at > installed);
        }

        version_order.map(|_| false)
    }

    pub fn version_tag_from_template(&self) -> Option<String> {
        let template = self.version_tag_template.as_ref()?;
        VersionTagTemplate::parse(template.clone()).map(|template| template.render(&self.version))
    }

    pub fn version_tag_template_from_tag(tag: &str, version: &Version) -> Option<String> {
        VersionTagTemplate::from_tag(tag, version).map(|template| template.as_str().to_string())
    }
}

impl Package {
    /// Stable package identity. The provider is part of the key so identical
    /// slugs from different forges do not collide.
    pub fn key(provider: &Provider, repo_slug: &str) -> String {
        format!("{provider}:{}", repo_slug.trim_matches('/'))
    }

    pub fn primary_executable(&self) -> Option<&PackageExecutable> {
        self.executables.first()
    }

    pub fn primary_executable_name(&self) -> &str {
        self.primary_executable()
            .map(|executable| executable.name.as_str())
            .unwrap_or(&self.id)
    }

    /// A filesystem-safe, reversible representation of the canonical key.
    pub fn storage_key(&self) -> String {
        self.id
            .bytes()
            .flat_map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' => {
                    format!("{}", byte as char).chars().collect::<Vec<_>>()
                }
                _ => format!("_{byte:02x}").chars().collect(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{InstallType, Package};
    use crate::models::{
        common::{
            Version,
            enums::{Channel, Filetype, Provider},
        },
        provider::{Asset, Release},
    };
    use crate::providers::pattern_matcher::PatternTable;
    use jiff::{SignedDuration, Timestamp};

    fn update_test_package(version: Version, channel: Channel) -> Package {
        let mut package = Package::with_defaults(
            "tool".to_string(),
            "owner/tool".to_string(),
            Filetype::Archive,
            None,
            None,
            channel,
            Provider::Github,
            None,
        );

        package.version = version;
        package.last_upgraded = "2026-01-01T12:00:00Z"
            .parse::<Timestamp>()
            .expect("valid timestamp");
        package
    }

    fn update_test_release(version: Version, published_offset: SignedDuration) -> Release {
        let base = "2026-01-01T12:00:00Z"
            .parse::<Timestamp>()
            .expect("valid timestamp");

        Release {
            id: 1,
            tag: version.to_string(),
            name: version.to_string(),
            body: String::new(),
            is_draft: false,
            is_prerelease: false,
            assets: Vec::new(),
            version,
            published_at: base + published_offset,
        }
    }

    #[test]
    fn is_same_as_uses_identity_fields_only() {
        let mut a = Package::with_defaults(
            "ripgrep".to_string(),
            "BurntSushi/ripgrep".to_string(),
            Filetype::Archive,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            Some("https://api.github.com".to_string()),
        );

        let mut b = a.clone();
        b.version = Version::new(99, 0, 0, false);
        b.is_pinned = true;
        b.install_type = InstallType::Build;
        b.match_pattern = PatternTable::from_patterns(["x86_64"]);
        assert!(a.is_same_as(&b));

        a.id = "github:other/tool".to_string();
        assert!(!a.is_same_as(&b));
    }

    #[test]
    fn stable_release_uses_semver_when_version_is_known() {
        let package = update_test_package(Version::new(1, 0, 0, false), Channel::Stable);

        assert!(package.is_update_available(&update_test_release(
            Version::new(1, 0, 1, false),
            SignedDuration::from_secs(-1)
        )));

        assert!(!package.is_update_available(&update_test_release(
            Version::new(1, 0, 0, false),
            SignedDuration::from_hours(24)
        )));
    }

    #[test]
    fn stable_unknown_release_uses_published_timestamp() {
        let package = update_test_package(Version::new(0, 0, 0, false), Channel::Stable);

        assert!(package.is_update_available(&update_test_release(
            Version::new(0, 0, 0, false),
            SignedDuration::from_secs(1)
        )));

        assert!(!package.is_update_available(&update_test_release(
            Version::new(0, 0, 0, false),
            SignedDuration::from_secs(0)
        )));
    }

    #[test]
    fn nightly_release_uses_structural_version_when_known() {
        let package = update_test_package(Version::new(9, 9, 9, false), Channel::Nightly);

        assert!(!package.is_update_available(&update_test_release(
            Version::new(1, 0, 0, false),
            SignedDuration::from_secs(1)
        )));

        assert!(package.is_update_available(&update_test_release(
            Version::new(99, 0, 0, false),
            SignedDuration::from_secs(0)
        )));
    }

    #[test]
    fn datetime_updates_use_timestamp_and_publication_fallback() {
        let installed = Version::parse("20240203-110809-5046fc22").expect("installed");
        let package = update_test_package(installed, Channel::Stable);

        assert!(package.is_update_available(&update_test_release(
            Version::parse("20240204-000000-aaaaaaaa").expect("later timestamp"),
            SignedDuration::from_secs(-1),
        )));

        assert!(!package.is_update_available(&update_test_release(
            Version::parse("20240202-235959-bbbbbbbb").expect("earlier timestamp"),
            SignedDuration::from_hours(24),
        )));

        assert!(package.is_update_available(&update_test_release(
            Version::parse("20240203-110809-cccccccc").expect("revision collision"),
            SignedDuration::from_secs(1),
        )));
    }

    #[test]
    fn exact_and_opaque_release_tags_control_update_identity() {
        let mut package = update_test_package(Version::new(0, 0, 0, false), Channel::Stable);
        package.release_tag = Some("snapshot-alpha".to_string());

        let same =
            update_test_release(Version::new(0, 0, 0, false), SignedDuration::from_hours(24));

        assert!(!package.is_update_available(&Release {
            tag: "snapshot-alpha".to_string(),
            ..same.clone()
        }));

        let changed_without_timestamp = Release {
            tag: "snapshot-beta".to_string(),
            published_at: Timestamp::MIN,
            ..same
        };

        assert!(package.is_update_available(&changed_without_timestamp));
    }

    #[test]
    fn rolling_tags_update_only_when_publication_advances() {
        let mut package = update_test_package(Version::Unknown, Channel::Nightly);
        let mut release = update_test_release(Version::Unknown, SignedDuration::from_hours(24));
        release.tag = "nightly".into();
        package.record_release(&release);
        assert!(!package.is_update_available(&release));
        release.published_at += SignedDuration::from_secs(1);
        assert!(package.is_update_available(&release));
    }

    #[test]
    fn record_release_keeps_exact_tag_and_publication_time_for_forges() {
        let mut package = update_test_package(Version::new(1, 0, 0, false), Channel::Stable);
        let release =
            update_test_release(Version::new(1, 2, 3, false), SignedDuration::from_hours(48));

        package.record_release(&Release {
            tag: "rust-v1.2.3".to_string(),
            ..release.clone()
        });
        assert_eq!(package.release_tag.as_deref(), Some("rust-v1.2.3"));
        assert_eq!(package.release_published_at, Some(release.published_at));
        assert!(package.version_tag_template.is_none());
    }

    #[test]
    fn http_updates_compare_artifact_metadata_and_filename_versions() {
        let mut package = update_test_package(Version::Unknown, Channel::Stable);
        package.provider = Provider::WebScraper;
        let release = update_test_release(Version::Unknown, SignedDuration::from_hours(24));
        let mut asset = Asset::new(
            "https://example.test/tool.bin".into(),
            1,
            "tool.bin".into(),
            8,
            Timestamp::MIN,
        );

        package.record_release_asset(&release, &asset);
        assert_eq!(package.http_update_available(&asset), None);
        assert_eq!(package.release_published_at, None);

        asset.http_etag = Some("resource:old".into());
        package.record_release_asset(&release, &asset);
        assert_eq!(package.http_update_available(&asset), Some(false));
        assert_eq!(package.installed_release_tag(), None);
        assert!(serde_json::to_value(&package).unwrap()["release_tag"].is_null());

        asset.http_etag = Some("resource:new".into());
        assert_eq!(package.http_update_available(&asset), Some(true));
        asset.http_etag = Some("another-resource:new".into());
        assert_eq!(package.http_update_available(&asset), None);

        asset.http_etag = None;
        asset.created_at = release.published_at;
        package.record_release_asset(&release, &asset);
        assert_eq!(package.http_update_available(&asset), Some(false));
        asset.created_at += SignedDuration::from_secs(1);
        assert_eq!(package.http_update_available(&asset), Some(true));

        asset.created_at = Timestamp::MIN;
        asset.name = "tool-1.0.0.bin".into();
        package.record_release_asset(&release, &asset);
        assert_eq!(package.http_update_available(&asset), Some(false));
        asset.name = "tool-2.0.0.bin".into();
        assert_eq!(package.http_update_available(&asset), Some(true));
    }

    #[test]
    fn version_tag_template_from_tag_keeps_prefix_and_suffix() {
        let version = Version::new(1, 2, 3, false);

        assert_eq!(
            Package::version_tag_template_from_tag("rust-v1.2.3", &version).as_deref(),
            Some("rust-v{}")
        );

        assert_eq!(
            Package::version_tag_template_from_tag("v1.2.3-beta.4", &version).as_deref(),
            Some("v{}-beta.4")
        );
    }

    #[test]
    fn version_tag_from_template_reconstructs_current_version() {
        let mut package = update_test_package(Version::new(1, 2, 3, false), Channel::Stable);
        package.version_tag_template = Some("rust-v{}-beta.4".to_string());

        assert_eq!(
            package.version_tag_from_template().as_deref(),
            Some("rust-v1.2.3-beta.4")
        );
    }

    #[test]
    fn datetime_tag_template_preserves_wrappers() {
        let version = Version::parse("20240203-110809-5046fc22").expect("datetime");
        let mut package = update_test_package(version.clone(), Channel::Stable);
        package.version_tag_template =
            Package::version_tag_template_from_tag("v20240203-110809-5046fc22-linux", &version);

        assert_eq!(package.version_tag_template.as_deref(), Some("v{}-linux"));
        assert_eq!(
            package.version_tag_from_template().as_deref(),
            Some("v20240203-110809-5046fc22-linux")
        );
    }
}
