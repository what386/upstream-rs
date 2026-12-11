use anyhow::Result;
use reqwest::{Client, Url, header, redirect::Policy};
use std::path::Path;

use super::download_handler;
use crate::models::{provider::Asset, upstream::config::DownloadConfig};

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

        let anonymous = Client::builder().default_headers(headers.clone()).build()?;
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

            Client::builder()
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
