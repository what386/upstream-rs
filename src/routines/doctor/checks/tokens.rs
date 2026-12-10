use reqwest::StatusCode;

use crate::{
    models::upstream::AuthenticationConfig,
    providers::{
        shared::http_status,
        sites::{gitea::GiteaClient, github::GithubClient, gitlab::GitlabClient},
    },
};

use super::super::{DoctorReport, Level};

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenValidation {
    Valid,
    Invalid(String),
    RateLimited(String),
    Unknown(String),
}

fn record_token_validation(report: &mut DoctorReport, label: String, validation: TokenValidation) {
    match validation {
        TokenValidation::Valid => {
            report.line(Level::Ok, format!("{label} works"));
        }
        TokenValidation::Invalid(message) => {
            report.line(Level::Fail, format!("{label} is invalid: {message}"));
        }
        TokenValidation::RateLimited(message) => {
            report.line(
                Level::Warn,
                format!("{label} could not be verified: {message}"),
            );
        }
        TokenValidation::Unknown(message) => {
            report.line(
                Level::Warn,
                format!("{label} could not be verified: {message}"),
            );
        }
    }
}

fn token_validation_from_response(
    response: &reqwest::Response,
    service: &str,
    url: &str,
) -> TokenValidation {
    let status = response.status();
    if status.is_success() {
        return TokenValidation::Valid;
    }

    if let Some(message) = http_status::rate_limit_message(status, response.headers(), service, url)
    {
        return TokenValidation::RateLimited(message);
    }

    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return TokenValidation::Invalid(format!("{service} rejected the token ({status})"));
    }

    TokenValidation::Unknown(format!("{service} returned {status}"))
}

async fn validate_github_token(token: &str) -> TokenValidation {
    let client = match GithubClient::new(Some(token), Default::default()) {
        Ok(client) => client,
        Err(err) => return TokenValidation::Unknown(format!("{err}")),
    };

    match client.check_token().await {
        Ok(response) => {
            token_validation_from_response(&response, "GitHub API", "https://api.github.com/user")
        }
        Err(err) => TokenValidation::Unknown(format!("GitHub API request failed: {err}")),
    }
}

async fn validate_gitlab_token(token: &str) -> TokenValidation {
    let client = match GitlabClient::new(Some(token), None, Default::default()) {
        Ok(client) => client,
        Err(err) => return TokenValidation::Unknown(format!("{err}")),
    };

    match client.check_token().await {
        Ok(response) => {
            let url = response.url().to_string();
            token_validation_from_response(&response, "GitLab API", &url)
        }
        Err(err) => TokenValidation::Unknown(format!("GitLab API request failed: {err}")),
    }
}

async fn validate_gitea_token(token: &str) -> TokenValidation {
    let client = match GiteaClient::new(Some(token), None, Default::default()) {
        Ok(client) => client,
        Err(err) => return TokenValidation::Unknown(format!("{err}")),
    };

    match client.check_token().await {
        Ok(response) => {
            let url = response.url().to_string();
            token_validation_from_response(&response, "Gitea API", &url)
        }
        Err(err) => TokenValidation::Unknown(format!("Gitea API request failed: {err}")),
    }
}

pub(in crate::routines::doctor) async fn check_provider_tokens(
    auth: &AuthenticationConfig,
    report: &mut DoctorReport,
) {
    let mut configured = 0_u32;

    match auth.github.api_token.as_deref().map(str::trim) {
        Some("") => {
            configured += 1;
            report.line(Level::Fail, "GitHub API token is configured but empty");
        }
        Some(token) => {
            configured += 1;
            record_token_validation(
                report,
                "GitHub API token".to_owned(),
                validate_github_token(token).await,
            );
        }
        None => {}
    }

    match auth.gitlab.api_token.as_deref().map(str::trim) {
        Some("") => {
            configured += 1;
            report.line(Level::Fail, "GitLab API token is configured but empty");
        }
        Some(token) => {
            configured += 1;
            record_token_validation(
                report,
                "GitLab API token".to_owned(),
                validate_gitlab_token(token).await,
            );
        }
        None => {}
    }

    match auth.gitea.api_token.as_deref().map(str::trim) {
        Some("") => {
            configured += 1;
            report.line(Level::Fail, "Gitea API token is configured but empty");
        }
        Some(token) => {
            configured += 1;
            record_token_validation(
                report,
                "Gitea API token".to_owned(),
                validate_gitea_token(token).await,
            );
        }
        None => {}
    }

    if configured == 0 {
        report.line(Level::Ok, "No provider API tokens configured");
    }
}

#[cfg(test)]
mod tests {
    use crate::routines::doctor::DoctorReport;

    use super::{TokenValidation, record_token_validation};

    #[test]
    fn token_validation_outcomes_update_report_levels() {
        let mut report = DoctorReport::new();

        record_token_validation(
            &mut report,
            "GitHub API token".to_owned(),
            TokenValidation::Valid,
        );
        record_token_validation(
            &mut report,
            "GitLab API token".to_owned(),
            TokenValidation::Invalid("GitLab API rejected the token (401 Unauthorized)".into()),
        );
        record_token_validation(
            &mut report,
            "Gitea API token".to_owned(),
            TokenValidation::RateLimited("Gitea API rate limit hit".into()),
        );

        assert_eq!(report.ok, 1);
        assert_eq!(report.fail, 1);
        assert_eq!(report.warn, 1);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.message == "GitHub API token works")
        );

        assert!(
            report
                .failures
                .iter()
                .any(|failure| failure.contains("GitLab API token is invalid"))
        );

        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("Gitea API token could not be verified"))
        );
    }
}
