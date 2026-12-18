use anyhow::{Context, Result};
use jiff::Timestamp;
use reqwest::{Client, Url, header, redirect::Policy};
use std::path::Path;

use super::{download_handler, http_client_builder};
use crate::models::{
    common::Version,
    provider::{Asset, Release},
    upstream::config::DownloadConfig,
};

pub(crate) async fn collect_release_pages<T>(
    per_page: u32,
    max_total: Option<u32>,
    mut fetch_page: impl AsyncFnMut(u32) -> Result<Vec<T>>,
) -> Result<Vec<T>> {
    let mut page = 1;
    let mut releases = Vec::new();

    loop {
        let batch = fetch_page(page)
            .await
            .with_context(|| format!("Failed to get releases page {page}"))?;

        if batch.is_empty() {
            break;
        }

        let partial_page = batch.len() < per_page as usize;
        releases.extend(batch);
        if let Some(max) = max_total
            && releases.len() >= max as usize
        {
            releases.truncate(max as usize);
            break;
        }

        if partial_page {
            break;
        }

        page += 1;
    }

    Ok(releases)
}

pub(crate) async fn collect_newer_releases(
    per_page: u32,
    from_version: &Version,
    from_published_at: Timestamp,
    mut fetch_page: impl AsyncFnMut(u32) -> Result<Vec<Release>>,
) -> Result<Vec<Release>> {
    let mut page = 1;
    let mut releases = Vec::new();

    loop {
        let batch = fetch_page(page).await?;
        if batch.is_empty() {
            break;
        }

        let partial_page = batch.len() < per_page as usize;
        let mut reached_cutoff = false;
        for release in batch {
            if release.is_newer_than(from_version, from_published_at) {
                releases.push(release);
            } else {
                reached_cutoff = true;
            }
        }

        if reached_cutoff || partial_page {
            break;
        }

        page += 1;
    }

    Ok(releases)
}

pub(crate) fn parse_timestamp(raw: &str) -> Timestamp {
    raw.parse().unwrap_or(Timestamp::MIN)
}

pub fn default_origin_token<'a>(
    token: Option<&'a str>,
    base_url: &str,
    default_url: &str,
) -> Result<Option<&'a str>> {
    let origin = Url::parse(base_url)?.origin();
    Ok(token.filter(|_| origin == Url::parse(default_url).expect("valid forge URL").origin()))
}

#[derive(Debug, Clone)]
pub struct ForgeClient {
    api: Client,
    anonymous: Client,
    base_url: Url,
}

impl ForgeClient {
    pub fn new(
        base_url: &str,
        mut headers: header::HeaderMap,
        credential: Option<(header::HeaderName, header::HeaderValue)>,
    ) -> Result<Self> {
        let base_url = Url::parse(base_url)?;
        anyhow::ensure!(
            matches!(base_url.scheme(), "http" | "https"),
            "Forge API requires HTTP(S)"
        );

        let anonymous = http_client_builder()
            .default_headers(headers.clone())
            .build()?;

        let api = if let Some((name, mut value)) = credential {
            value.set_sensitive(true);
            headers.insert(name, value);
            let origin = base_url.origin();
            // Custom credential headers such as GitLab's PRIVATE-TOKEN need an
            // origin check before the client follows a redirect.
            let redirect = Policy::custom(move |attempt| {
                if attempt.url().origin() != origin {
                    attempt.stop()
                } else if attempt.previous().len() > 10 {
                    attempt.error("too many redirects")
                } else {
                    attempt.follow()
                }
            });

            http_client_builder()
                .default_headers(headers)
                .redirect(redirect)
                .build()?
        } else {
            anonymous.clone()
        };

        Ok(Self {
            api,
            anonymous,
            base_url,
        })
    }

    pub fn api(&self) -> &Client {
        &self.api
    }

    pub async fn download<F>(
        &self,
        asset: &Asset,
        destination: &Path,
        progress: &mut Option<F>,
        config: DownloadConfig,
    ) -> Result<()>
    where
        F: FnMut(u64, u64),
    {
        let api_url = asset.api_download_url.as_deref();
        let url = Url::parse(api_url.unwrap_or(&asset.download_url))
            .map_err(|_| anyhow::anyhow!("Invalid asset download URL"))?;

        let (client, redirect_client) =
            if api_url.is_some() && self.base_url.origin() == url.origin() {
                (&self.api, Some(&self.anonymous))
            } else {
                (&self.anonymous, None)
            };

        download_handler::download_file_with_redirect(
            client,
            redirect_client,
            url.as_str(),
            destination,
            progress,
            config,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_timestamp_returns_min_for_invalid_or_empty_values() {
        for input in ["", "  ", "not-a-date"] {
            assert_eq!(parse_timestamp(input), Timestamp::MIN);
        }
    }

    #[tokio::test]
    async fn release_cutoff_keeps_newer_releases_from_the_entire_last_page() {
        let release = |major| Release {
            id: u64::from(major),
            tag: format!("v{major}.0.0"),
            name: String::new(),
            body: String::new(),
            is_draft: false,
            is_prerelease: false,
            assets: Vec::new(),
            version: Version::new(major, 0, 0, false),
            published_at: Timestamp::MIN,
        };

        let releases = collect_newer_releases(
            2,
            &Version::new(2, 0, 0, false),
            Timestamp::MIN,
            async |page| match page {
                1 => Ok(vec![release(6), release(5)]),
                2 => Ok(vec![release(2), release(3)]),
                _ => panic!("requested a page after the cutoff"),
            },
        )
        .await
        .unwrap();

        assert_eq!(
            releases
                .iter()
                .map(|release| release.id)
                .collect::<Vec<_>>(),
            [6, 5, 3]
        );
    }

    #[test]
    fn legacy_tokens_apply_only_to_the_default_https_origin() {
        let default = "https://gitlab.com";
        let token = Some("test-token");
        assert_eq!(
            default_origin_token(token, "https://gitlab.com:443/", default).unwrap(),
            token
        );

        for base in [
            "http://gitlab.com",
            "https://gitlab.com:8443",
            "https://forge.example.invalid",
        ] {
            assert_eq!(default_origin_token(token, base, default).unwrap(), None);
        }
    }

    #[tokio::test]
    async fn forge_downloads_require_opt_in_and_keep_tokens_off_redirects() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            time::Duration,
        };

        fn server(response: String) -> (String, std::thread::JoinHandle<String>) {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let thread = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept test request");
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }

                    request.push_str(&line);
                }

                stream.write_all(response.as_bytes()).unwrap();
                request.to_ascii_lowercase()
            });

            (origin, thread)
        }

        for use_credentials in [false, true] {
            let (external, recipient) = server(
                "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfixture"
                    .to_owned(),
            );

            let (origin, forge) = server(format!(
                "HTTP/1.1 302 Found\r\nLocation: {external}/file\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ));

            let client = ForgeClient::new(
                &origin,
                header::HeaderMap::new(),
                Some((
                    header::HeaderName::from_static("private-token"),
                    header::HeaderValue::from_static("test-token"),
                )),
            )
            .unwrap();

            let mut asset = Asset::new(
                format!("{origin}/file"),
                0,
                "file".to_owned(),
                7,
                jiff::Timestamp::MIN,
            );

            if use_credentials {
                asset = asset.with_authenticated_download();
            }

            let file = crate::utils::test_support::temp_root("upstream-test", "forge-download");
            tokio::time::timeout(
                Duration::from_secs(10),
                client.download(&asset, &file, &mut None::<fn(u64, u64)>, Default::default()),
            )
            .await
            .expect("test download timed out")
            .expect("download fixture");

            assert_eq!(
                forge.join().unwrap().contains("private-token: test-token"),
                use_credentials,
            );

            assert!(!recipient.join().unwrap().contains("private-token:"));
            assert_eq!(std::fs::read(&file).unwrap(), b"fixture");
            std::fs::remove_file(file).unwrap();
        }
    }
}
