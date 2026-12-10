use anyhow::Result;
use jiff::Timestamp;
use std::path::Path;

use crate::models::common::Version;
use crate::models::provider::{Asset, Release};
use crate::providers::sites::ReleaseProvider;

use super::gitea_client::GiteaClient;
use super::gitea_dtos::{GiteaAssetDto, GiteaReleaseDto};

#[derive(Debug, Clone)]
pub struct GiteaAdapter {
    client: GiteaClient,
}

impl GiteaAdapter {
    pub fn new(client: GiteaClient) -> Self {
        Self { client }
    }

    pub async fn download_asset<F>(
        &self,
        asset: &Asset,
        destination_path: &Path,
        dl_callback: &mut Option<F>,
    ) -> Result<()>
    where
        F: FnMut(u64, u64),
    {
        self.client
            .download_file(asset, destination_path, dl_callback)
            .await
    }

    pub async fn get_release_by_tag(&self, slug: &str, tag: &str) -> Result<Release> {
        let dto = self.client.get_release_by_tag(slug, tag).await?;
        Ok(self.convert_release(dto))
    }

    pub async fn get_latest_release(&self, slug: &str) -> Result<Release> {
        let dto = self.client.get_latest_release(slug).await?;
        Ok(self.convert_release(dto))
    }

    pub async fn get_releases(
        &self,
        slug: &str,
        per_page: Option<u32>,
        max_total: Option<u32>,
    ) -> Result<Vec<Release>> {
        let dtos = self.client.get_releases(slug, per_page, max_total).await?;
        Ok(dtos
            .into_iter()
            .map(|dto| self.convert_release(dto))
            .collect())
    }

    pub async fn get_releases_newer_than(
        &self,
        slug: &str,
        from_version: &Version,
        from_published_at: Timestamp,
        per_page: Option<u32>,
    ) -> Result<Vec<Release>> {
        let per_page = per_page.unwrap_or(30).min(50);
        let mut page = 1;
        let mut releases = Vec::new();

        loop {
            let batch = self.client.get_releases_page(slug, per_page, page).await?;
            if batch.is_empty() {
                break;
            }

            let partial_page = batch.len() < per_page as usize;
            let mut reached_from_version = false;
            for dto in batch {
                let release = self.convert_release(dto);
                let is_newer = release.is_newer_than(from_version, from_published_at);
                if !is_newer {
                    reached_from_version = true;
                    continue;
                }

                releases.push(release);
            }

            if reached_from_version || partial_page {
                break;
            }

            page += 1;
        }

        Ok(releases)
    }

    pub async fn get_branch_head_sha(&self, slug: &str, branch: &str) -> Result<String> {
        self.client.get_branch_head_sha(slug, branch).await
    }

    pub async fn get_project_readme(&self, slug: &str) -> Result<String> {
        self.client.get_project_readme(slug).await
    }

    fn convert_asset(dto: GiteaAssetDto) -> Asset {
        let created_at = Self::parse_timestamp(&dto.created_at);
        Asset::new(
            dto.browser_download_url,
            dto.id as u64,
            dto.name,
            dto.size as u64,
            created_at,
        )
        .with_authenticated_download()
    }

    fn convert_release(&self, dto: GiteaReleaseDto) -> Release {
        let assets: Vec<Asset> = dto.assets.into_iter().map(Self::convert_asset).collect();
        let version =
            Version::from_tag(&dto.tag_name).unwrap_or_else(|_| Version::new(0, 0, 0, false));

        Release {
            id: dto.id as u64,
            tag: dto.tag_name,
            name: dto.name,
            body: dto.body,
            is_draft: dto.draft,
            is_prerelease: dto.prerelease,
            published_at: Self::parse_timestamp(&dto.published_at),
            assets,
            version,
        }
    }

    fn parse_timestamp(raw: &str) -> Timestamp {
        if raw.trim().is_empty() {
            return Timestamp::MIN;
        }

        raw.parse::<Timestamp>().unwrap_or(Timestamp::MIN)
    }
}

#[async_trait::async_trait(?Send)]
impl ReleaseProvider for GiteaAdapter {
    async fn get_source_archive(&self, slug: &str, reference: &str) -> Result<Asset> {
        Ok(Asset::new(
            self.client.source_archive_url(slug, reference),
            0,
            format!("{}-{reference}.tar.gz", slug.replace('/', "-")),
            0,
            Timestamp::MIN,
        )
        .with_authenticated_download())
    }

    async fn get_latest_release(&self, slug: &str) -> Result<Release> {
        GiteaAdapter::get_latest_release(self, slug).await
    }

    async fn get_releases(
        &self,
        slug: &str,
        per_page: Option<u32>,
        max_total: Option<u32>,
    ) -> Result<Vec<Release>> {
        GiteaAdapter::get_releases(self, slug, per_page, max_total).await
    }

    async fn get_releases_newer_than(
        &self,
        slug: &str,
        from_version: &Version,
        from_published_at: Timestamp,
        per_page: Option<u32>,
    ) -> Result<Vec<Release>> {
        GiteaAdapter::get_releases_newer_than(self, slug, from_version, from_published_at, per_page)
            .await
    }

    async fn get_release_by_tag(&self, slug: &str, tag: &str) -> Result<Release> {
        GiteaAdapter::get_release_by_tag(self, slug, tag).await
    }

    async fn get_branch_head_sha(&self, slug: &str, branch: &str) -> Result<String> {
        GiteaAdapter::get_branch_head_sha(self, slug, branch).await
    }

    async fn get_project_readme(&self, slug: &str) -> Result<String> {
        GiteaAdapter::get_project_readme(self, slug).await
    }

    async fn download_asset(
        &self,
        asset: &Asset,
        destination_path: &Path,
        dl_callback: Option<&mut (dyn FnMut(u64, u64) + '_)>,
    ) -> Result<()> {
        let mut forwarded = dl_callback;
        GiteaAdapter::download_asset(self, asset, destination_path, &mut forwarded).await
    }
}

#[cfg(test)]
mod tests {
    use super::GiteaAdapter;
    use crate::providers::sites::gitea::gitea_client::GiteaClient;
    use crate::providers::sites::gitea::gitea_dtos::{GiteaAssetDto, GiteaReleaseDto};
    use jiff::Timestamp;

    #[test]
    fn parse_timestamp_returns_min_on_invalid_inputs() {
        assert_eq!(GiteaAdapter::parse_timestamp(""), Timestamp::MIN);

        assert_eq!(GiteaAdapter::parse_timestamp("bad"), Timestamp::MIN);
    }

    #[test]
    fn convert_release_maps_core_fields() {
        let adapter = GiteaAdapter::new(
            GiteaClient::new(None, None, Default::default()).expect("gitea client"),
        );

        let dto = GiteaReleaseDto {
            id: 7,
            tag_name: "v3.1.4".to_string(),
            name: "release".to_string(),
            body: "notes".to_string(),
            prerelease: false,
            draft: true,
            published_at: "2026-02-21T00:00:00Z".to_string(),
            assets: vec![GiteaAssetDto {
                id: 10,
                name: "tool-linux.tar.gz".to_string(),
                browser_download_url: "https://example.invalid/tool-linux.tar.gz".to_string(),
                size: 55,
                content_type: "application/gzip".to_string(),
                created_at: "2026-02-20T00:00:00Z".to_string(),
            }],
        };

        let release = adapter.convert_release(dto);
        assert_eq!(release.id, 7);
        assert_eq!(release.version.to_string(), "3.1.4");
        assert!(release.is_draft);
        assert_eq!(release.assets.len(), 1);
        assert_eq!(release.assets[0].id, 10);
    }
}
