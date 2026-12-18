use jiff::Timestamp;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::models::common::{
    Version, VersionTagTemplate,
    enums::{Channel, Provider},
};
use crate::models::provider::{Asset, Release, RepositorySearchFilters, RepositorySearchResult};
use crate::models::upstream::{InstallType, Package, config::DownloadConfig};
use crate::providers::assets::{AssetCandidate, AssetSelector};
use crate::providers::sites::ReleaseProvider;
use crate::providers::sites::appimagehub::{AppImageHubAdapter, AppImageHubClient};
use crate::providers::sites::crates_io::{CratesIoAdapter, CratesIoClient, CratesIoIndexClient};
use crate::providers::sites::gitea::{GiteaAdapter, GiteaClient};
use crate::providers::sites::github::{GithubAdapter, GithubClient};
use crate::providers::sites::gitlab::{GitlabAdapter, GitlabClient};
use crate::providers::sites::http::{DirectAdapter, HttpClient, WebScraperAdapter};

use anyhow::{Result, anyhow};

pub struct ProviderManager {
    github_token: Option<String>,
    gitlab_token: Option<String>,
    gitea_token: Option<String>,
    download_config: DownloadConfig,

    github: OnceLock<GithubAdapter>,
    gitlab: OnceLock<GitlabAdapter>,
    gitea: OnceLock<GiteaAdapter>,
    http: OnceLock<WebScraperAdapter>,
    direct: OnceLock<DirectAdapter>,
    appimagehub: OnceLock<AppImageHubAdapter>,
    crates_io: OnceLock<CratesIoAdapter>,
    crates_io_cache_dir: Option<PathBuf>,

    asset_selector: AssetSelector,
}

impl ProviderManager {
    pub fn new(
        github_token: Option<&str>,
        gitlab_token: Option<&str>,
        gitea_token: Option<&str>,
        download_config: DownloadConfig,
    ) -> Result<Self> {
        Ok(Self {
            github_token: github_token.map(str::to_string),
            gitlab_token: gitlab_token.map(str::to_string),
            gitea_token: gitea_token.map(str::to_string),
            download_config,
            github: OnceLock::new(),
            gitlab: OnceLock::new(),
            gitea: OnceLock::new(),
            http: OnceLock::new(),
            direct: OnceLock::new(),
            appimagehub: OnceLock::new(),
            crates_io: OnceLock::new(),
            crates_io_cache_dir: None,
            asset_selector: AssetSelector::new(),
        })
    }

    // Construction is idempotent; a redundant build on concurrent init is acceptable.
    // Applies to all adapter builds.
    fn github_adapter(&self) -> Result<&GithubAdapter> {
        if let Some(adapter) = self.github.get() {
            return Ok(adapter);
        }

        let adapter = GithubClient::new(self.github_token.as_deref(), self.download_config)
            .map(GithubAdapter::new)?;

        Ok(self.github.get_or_init(|| adapter))
    }

    fn gitlab_adapter(&self) -> Result<&GitlabAdapter> {
        if let Some(adapter) = self.gitlab.get() {
            return Ok(adapter);
        }

        let adapter = GitlabClient::new(self.gitlab_token.as_deref(), None, self.download_config)
            .map(GitlabAdapter::new)?;

        Ok(self.gitlab.get_or_init(|| adapter))
    }

    fn gitea_adapter(&self) -> Result<&GiteaAdapter> {
        if let Some(adapter) = self.gitea.get() {
            return Ok(adapter);
        }

        let adapter = GiteaClient::new(self.gitea_token.as_deref(), None, self.download_config)
            .map(GiteaAdapter::new)?;

        Ok(self.gitea.get_or_init(|| adapter))
    }

    fn webscraper_adapter(&self) -> Result<&WebScraperAdapter> {
        if let Some(adapter) = self.http.get() {
            return Ok(adapter);
        }

        let adapter = HttpClient::new(self.download_config).map(WebScraperAdapter::new)?;
        Ok(self.http.get_or_init(|| adapter))
    }

    fn direct_adapter(&self) -> Result<&DirectAdapter> {
        if let Some(adapter) = self.direct.get() {
            return Ok(adapter);
        }

        let adapter = HttpClient::new(self.download_config).map(DirectAdapter::new)?;
        Ok(self.direct.get_or_init(|| adapter))
    }

    pub fn with_crates_io_cache_dir(mut self, path: PathBuf) -> Self {
        self.crates_io_cache_dir = Some(path);
        self
    }

    fn crates_io_adapter(&self) -> Result<&CratesIoAdapter> {
        if let Some(adapter) = self.crates_io.get() {
            return Ok(adapter);
        }

        let path = match &self.crates_io_cache_dir {
            Some(path) => path.clone(),
            None => crate::utils::static_paths::UpstreamPaths::new()?
                .dirs
                .cache_dir
                .join("source/crates-io-index"),
        };

        let adapter = CratesIoAdapter::new(
            CratesIoClient::new(self.download_config)?,
            CratesIoIndexClient::new(path)?,
        );

        Ok(self.crates_io.get_or_init(|| adapter))
    }

    fn resolve_provider(
        &self,
        provider: &Provider,
        base_url: Option<&str>,
    ) -> Result<Box<dyn ReleaseProvider + '_>> {
        match provider {
            Provider::CratesIo => Ok(Box::new(self.crates_io_adapter()?)),
            Provider::AppImageHub => {
                if let Some(base) = base_url {
                    return Ok(Box::new(AppImageHubAdapter::new(AppImageHubClient::new(
                        Some(base),
                        self.download_config,
                    )?)));
                }

                if let Some(adapter) = self.appimagehub.get() {
                    return Ok(Box::new(adapter));
                }

                let adapter =
                    AppImageHubAdapter::new(AppImageHubClient::new(None, self.download_config)?);

                Ok(Box::new(self.appimagehub.get_or_init(|| adapter)))
            }
            Provider::Github => {
                if let Some(base) = base_url {
                    let client = GithubClient::with_base_url(
                        self.github_token.as_deref(),
                        Some(base),
                        self.download_config,
                    )?;

                    Ok(Box::new(GithubAdapter::new(client)))
                } else {
                    Ok(Box::new(self.github_adapter()?))
                }
            }
            Provider::Gitlab => {
                if let Some(base) = base_url {
                    let adapter = GitlabAdapter::new(GitlabClient::new(
                        self.gitlab_token.as_deref(),
                        Some(base),
                        self.download_config,
                    )?);

                    Ok(Box::new(adapter))
                } else {
                    Ok(Box::new(self.gitlab_adapter()?))
                }
            }
            Provider::Gitea => {
                if let Some(base) = base_url {
                    let adapter = GiteaAdapter::new(GiteaClient::new(
                        self.gitea_token.as_deref(),
                        Some(base),
                        self.download_config,
                    )?);

                    Ok(Box::new(adapter))
                } else {
                    Ok(Box::new(self.gitea_adapter()?))
                }
            }
            Provider::WebScraper => Ok(Box::new(self.webscraper_adapter()?)),
            Provider::Direct => Ok(Box::new(self.direct_adapter()?)),
        }
    }

    #[tracing::instrument(level = "debug", skip_all, fields(%provider, ?channel))]
    pub async fn get_latest_release(
        &self,
        slug: &str,
        provider: &Provider,
        channel: &Channel,
        base_url: Option<&str>,
    ) -> Result<Release> {
        tracing::debug!("Resolving latest release");
        if *provider == Provider::CratesIo {
            return self.crates_io_adapter()?.latest(slug, channel).await;
        }

        let release = match channel {
            Channel::Stable => {
                self.get_latest_stable_release(slug, provider, base_url)
                    .await
            }
            Channel::Preview => {
                self.get_latest_preview_release(slug, provider, base_url)
                    .await
            }
            Channel::Nightly => {
                self.get_latest_nightly_release(slug, provider, base_url)
                    .await
            }
        }?;

        tracing::debug!(tag = %release.tag, assets = release.assets.len(), "Latest release resolved");
        Ok(release)
    }

    pub(crate) async fn latest_release_for_package(
        &self,
        package: &Package,
    ) -> Result<Option<Release>> {
        let Some(tag_pattern) = package.tag_pattern.as_deref() else {
            return self
                .get_latest_release(
                    &package.repo_slug,
                    &package.provider,
                    &package.channel,
                    package.base_url.as_deref(),
                )
                .await
                .map(Some);
        };

        let tag_pattern = glob::Pattern::new(tag_pattern)?;
        let releases = self
            .get_releases(
                &package.repo_slug,
                &package.provider,
                None,
                None,
                package.base_url.as_deref(),
            )
            .await?;

        Ok(releases
            .into_iter()
            .filter(|release| {
                !release.is_draft
                    && Self::release_matches_channel(release, &package.channel)
                    && tag_pattern.matches(&release.tag)
            })
            .max_by(Release::cmp_version_then_published))
    }

    pub async fn check_for_updates(&self, package: &Package) -> Result<Option<Release>> {
        if package.provider.is_http_download() {
            let resolved = self.resolve_provider(&package.provider, package.base_url.as_deref())?;
            let mut release = resolved.get_latest_release(&package.repo_slug).await?;
            let asset = self.find_recommended_asset(&release, package)?;
            return match package.http_update_available(&asset) {
                Some(true) => {
                    release.version =
                        Version::from_filename(&asset.name).unwrap_or(Version::Unknown);
                    Ok(Some(release))
                }
                Some(false) => Ok(None),
                None => {
                    let url = crate::logging::source_url(&package.repo_slug);
                    eprintln!(
                        "Warning: {}",
                        crate::output::warning(format!(
                            "Could not determine whether {url} changed. No comparable ETag, Last-Modified, or filename version. Assuming no update."
                        ))
                    );

                    Ok(None)
                }
            };
        }

        self.latest_release_for_package(package)
            .await
            .map(|release| release.filter(|release| package.is_update_available(release)))
    }

    pub fn is_nightly_release(tag: &str) -> bool {
        tag.to_lowercase().contains("nightly")
    }

    pub fn is_preview_release(release: &Release) -> bool {
        release.is_prerelease && !Self::is_nightly_release(&release.tag)
    }

    pub fn release_matches_channel(release: &Release, channel: &Channel) -> bool {
        match channel {
            Channel::Stable => !release.is_prerelease && !Self::is_nightly_release(&release.tag),
            Channel::Preview => Self::is_preview_release(release),
            Channel::Nightly => Self::is_nightly_release(&release.tag),
        }
    }

    pub async fn get_release_by_semver(
        &self,
        slug: &str,
        requested: &Version,
        provider: &Provider,
        channel: &Channel,
        base_url: Option<&str>,
    ) -> Result<Release> {
        if *provider == Provider::CratesIo {
            return self
                .get_release_by_tag(slug, &requested.to_string(), provider, base_url)
                .await;
        }

        if !matches!(requested, Version::Semver { .. }) {
            return Err(anyhow!(
                "Semantic version selection requires a semver value"
            ));
        }

        if matches!(provider, Provider::Direct | Provider::WebScraper) {
            return Err(anyhow!(
                "Semantic version selection is not supported for {} sources",
                provider
            ));
        }

        // Most repositories reuse the latest release's tag format. A verified
        // exact tag avoids fetching the full release history.
        if let Ok(latest) = self
            .get_latest_release(slug, provider, channel, base_url)
            .await
            && let Some(template) = VersionTagTemplate::from_tag(&latest.tag, &latest.version)
        {
            let candidate = template.render(requested);
            if let Ok(release) = self
                .get_release_by_tag(slug, &candidate, provider, base_url)
                .await
                && release.version == *requested
                && !release.is_draft
                && Self::release_matches_channel(&release, channel)
            {
                return Ok(release);
            }
        }

        let mut matches = Self::semver_matches(
            self.get_releases(slug, provider, None, None, base_url)
                .await?,
            requested,
            channel,
        );

        matches.sort_by(|a, b| a.tag.cmp(&b.tag));
        matches.dedup_by(|a, b| a.tag == b.tag);

        match matches.len() {
            0 => Err(anyhow!(
                "No {} release matching semantic version {} was found for '{}'",
                channel,
                requested,
                slug
            )),
            1 => Ok(matches.remove(0)),
            _ => Err(anyhow!(
                "Semantic version {} is ambiguous for '{}': {}. Use --tag with an exact tag",
                requested,
                slug,
                matches
                    .iter()
                    .map(|release| release.tag.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    fn semver_matches(
        releases: Vec<Release>,
        requested: &Version,
        channel: &Channel,
    ) -> Vec<Release> {
        releases
            .into_iter()
            .filter(|release| !release.is_draft)
            .filter(|release| Self::release_matches_channel(release, channel))
            .filter(|release| release.version == *requested)
            .collect()
    }

    pub async fn get_latest_nightly_release(
        &self,
        slug: &str,
        provider: &Provider,
        base_url: Option<&str>,
    ) -> Result<Release> {
        let releases = self
            .get_releases(slug, provider, Some(20), Some(20), base_url)
            .await?;

        releases
            .into_iter()
            .filter(|r| !r.is_draft)
            .filter(|r| Self::is_nightly_release(&r.tag))
            .max_by(Release::cmp_version_then_published)
            .ok_or_else(|| anyhow!("No nightly releases found for '{}'.", slug))
    }

    pub async fn get_latest_preview_release(
        &self,
        slug: &str,
        provider: &Provider,
        base_url: Option<&str>,
    ) -> Result<Release> {
        let releases = self
            .get_releases(slug, provider, Some(20), Some(20), base_url)
            .await?;

        releases
            .into_iter()
            .filter(|r| !r.is_draft)
            .filter(Self::is_preview_release)
            .max_by(Release::cmp_version_then_published)
            .ok_or_else(|| anyhow!("No preview releases found for '{}'.", slug))
    }

    pub async fn get_latest_stable_release(
        &self,
        slug: &str,
        provider: &Provider,
        base_url: Option<&str>,
    ) -> Result<Release> {
        let resolved = self.resolve_provider(provider, base_url)?;
        resolved.get_latest_release(slug).await
    }

    pub async fn get_releases(
        &self,
        slug: &str,
        provider: &Provider,
        per_page: Option<u32>,
        max_total: Option<u32>,
        base_url: Option<&str>,
    ) -> Result<Vec<Release>> {
        let resolved = self.resolve_provider(provider, base_url)?;
        resolved.get_releases(slug, per_page, max_total).await
    }

    pub async fn get_releases_newer_than(
        &self,
        slug: &str,
        provider: &Provider,
        from_version: &Version,
        from_published_at: Timestamp,
        per_page: Option<u32>,
        base_url: Option<&str>,
    ) -> Result<Vec<Release>> {
        let resolved = self.resolve_provider(provider, base_url)?;
        resolved
            .get_releases_newer_than(slug, from_version, from_published_at, per_page)
            .await
    }

    pub async fn get_release_by_tag(
        &self,
        slug: &str,
        tag: &str,
        provider: &Provider,
        base_url: Option<&str>,
    ) -> Result<Release> {
        let resolved = self.resolve_provider(provider, base_url)?;
        resolved.get_release_by_tag(slug, tag).await
    }

    pub fn install_type_override(
        &self,
        provider: &Provider,
        base_url: Option<&str>,
    ) -> Result<Option<InstallType>> {
        Ok(self
            .resolve_provider(provider, base_url)?
            .install_type_override())
    }

    pub async fn search_repositories(
        &self,
        query: &str,
        provider: &Provider,
        limit: Option<u32>,
        filters: &RepositorySearchFilters,
        base_url: Option<&str>,
    ) -> Result<Vec<RepositorySearchResult>> {
        let resolved = self.resolve_provider(provider, base_url)?;
        resolved.search_repositories(query, limit, filters).await
    }

    pub async fn get_branch_head_sha(
        &self,
        slug: &str,
        provider: &Provider,
        branch: &str,
        base_url: Option<&str>,
    ) -> Result<String> {
        // Keep this explicit guard for a clear forge-only error before provider resolution.
        if !provider.is_forge() {
            return Err(anyhow!(
                "Branch builds support forge providers only (github/gitlab/gitea)"
            ));
        }

        let resolved = self.resolve_provider(provider, base_url)?;
        resolved.get_branch_head_sha(slug, branch).await
    }

    pub async fn get_project_readme(
        &self,
        slug: &str,
        provider: &Provider,
        base_url: Option<&str>,
    ) -> Result<String> {
        let resolved = self.resolve_provider(provider, base_url)?;
        resolved.get_project_readme(slug).await
    }

    pub async fn get_source_archive(
        &self,
        slug: &str,
        provider: &Provider,
        reference: &str,
        base_url: Option<&str>,
    ) -> Result<Asset> {
        self.resolve_provider(provider, base_url)?
            .get_source_archive(slug, reference)
            .await
    }

    #[tracing::instrument(skip_all, fields(asset = %asset.name, %provider))]
    pub async fn download_asset<F>(
        &self,
        asset: &Asset,
        provider: &Provider,
        cache_path: &Path,
        dl_progress: &mut Option<F>,
    ) -> Result<PathBuf>
    where
        F: FnMut(u64, u64),
    {
        let file_name = Path::new(&asset.name)
            .file_name()
            .ok_or_else(|| anyhow!("Invalid asset name: {}", asset.name))?;

        fs::create_dir_all(cache_path)?;

        let download_filepath = cache_path.join(file_name);
        let resolved = self.resolve_provider(provider, None)?;
        let callback = dl_progress
            .as_mut()
            .map(|cb| cb as &mut dyn FnMut(u64, u64));

        resolved
            .download_asset(asset, &download_filepath, callback)
            .await?;

        crate::services::trust::checksums::verify_downloaded_asset(asset, &download_filepath)
            .await?;

        Ok(download_filepath)
    }

    pub fn find_recommended_asset(&self, release: &Release, package: &Package) -> Result<Asset> {
        let asset = self
            .asset_selector
            .find_recommended_asset(release, package)?;

        tracing::debug!(package = %package.id, asset = %asset.name, "Release asset selected");
        Ok(asset)
    }

    pub fn get_candidate_assets(
        &self,
        release: &Release,
        package: &Package,
    ) -> Result<Vec<AssetCandidate>> {
        self.asset_selector.get_candidate_assets(release, package)
    }

    pub fn get_installable_candidate_assets(
        &self,
        release: &Release,
        package: &Package,
    ) -> Vec<AssetCandidate> {
        self.asset_selector
            .get_installable_candidate_assets(release, package)
    }
}

#[cfg(test)]
mod tests {
    use super::ProviderManager;
    use crate::models::common::{Version, enums::Channel};
    use crate::models::provider::Release;
    use jiff::Timestamp;

    fn make_release(prerelease: bool, tag: &str) -> Release {
        Release {
            id: 1,
            tag: tag.to_string(),
            name: tag.to_string(),
            body: String::new(),
            is_draft: false,
            is_prerelease: prerelease,
            assets: Vec::new(),
            version: Version::new(1, 0, 0, prerelease),
            published_at: Timestamp::now(),
        }
    }

    #[test]
    fn preview_release_excludes_nightly_tags() {
        let preview = make_release(true, "v1.2.3-rc1");
        let nightly = make_release(true, "nightly-20260221");

        assert!(ProviderManager::is_preview_release(&preview));
        assert!(!ProviderManager::is_preview_release(&nightly));
    }

    #[test]
    fn semantic_matches_filter_channel_and_keep_ambiguity_visible() {
        let requested = Version::new(1, 2, 4, false);
        let mut stable_a = make_release(false, "v1.2.4");
        stable_a.version = requested.clone();
        let mut stable_b = make_release(false, "release-1.2.4");
        stable_b.version = requested.clone();
        let mut preview = make_release(true, "v1.2.4-rc1");
        preview.version = requested.clone();
        let mut other = make_release(false, "v1.2.3");
        other.version = Version::new(1, 2, 3, false);

        let matches = ProviderManager::semver_matches(
            vec![stable_a, stable_b, preview, other],
            &requested,
            &Channel::Stable,
        );

        assert_eq!(matches.len(), 2);
        assert!(matches.iter().all(|release| !release.is_prerelease));
    }
}
