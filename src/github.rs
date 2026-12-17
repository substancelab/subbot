//! A small GitHub client: the OAuth device flow, for linking a Matrix user to
//! their GitHub account, and the API calls commands make with their token.
//!
//! See <https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps#device-flow>.

use std::time::Duration;

use anyhow::{Context, bail};
use serde::Deserialize;

/// Access to everything the user can reach, including private repos. OAuth
/// Apps have no read-only scope for private repos, so this also grants write
/// access; the bot only ever reads.
const SCOPES: &str = "repo";
const USER_AGENT: &str = "subbot (Matrix bot)";

#[derive(Clone)]
pub struct GitHub {
    http: reqwest::Client,
    client_id: String,
}

#[derive(Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    /// Seconds until the codes expire.
    pub expires_in: u64,
    /// Minimum seconds between polls.
    pub interval: u64,
}

pub struct Authorization {
    pub access_token: String,
    pub login: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct GitHubUser {
    login: String,
}

#[derive(Deserialize)]
pub struct SearchResults {
    pub total_count: u64,
    pub items: Vec<Issue>,
}

/// An issue or pull request, as returned by the search API.
#[derive(Deserialize)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub html_url: String,
    /// Only present on pull requests.
    pull_request: Option<serde_json::Value>,
}

impl Issue {
    pub fn is_pull_request(&self) -> bool {
        self.pull_request.is_some()
    }

    /// "owner/repo", taken from the web URL
    /// (`https://github.com/owner/repo/pull/1`).
    pub fn repository(&self) -> &str {
        let path = self.html_url.trim_start_matches("https://github.com/");
        let mut parts = path.splitn(3, '/');
        match (parts.next(), parts.next()) {
            (Some(owner), Some(repo)) => &path[..owner.len() + 1 + repo.len()],
            _ => path,
        }
    }
}

impl GitHub {
    pub fn new(client_id: String) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { http, client_id })
    }

    /// Starts the device flow. Show the user `user_code` and
    /// `verification_uri`, then call [`Self::wait_for_authorization`].
    pub async fn request_device_code(&self) -> anyhow::Result<DeviceCode> {
        let response = self
            .http
            .post("https://github.com/login/device/code")
            .header("Accept", "application/json")
            .form(&[("client_id", self.client_id.as_str()), ("scope", SCOPES)])
            .send()
            .await?
            .error_for_status()
            .context("GitHub rejected the device code request; is device flow enabled for the OAuth App?")?;
        Ok(response.json().await?)
    }

    /// Polls until the user approves or denies the request, or the code
    /// expires.
    pub async fn wait_for_authorization(&self, code: &DeviceCode) -> anyhow::Result<Authorization> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(code.expires_in);
        let mut interval = code.interval.max(5);

        loop {
            tokio::time::sleep(Duration::from_secs(interval)).await;
            if tokio::time::Instant::now() > deadline {
                bail!("The code expired before it was entered");
            }

            let response: TokenResponse = self
                .http
                .post("https://github.com/login/oauth/access_token")
                .header("Accept", "application/json")
                .form(&[
                    ("client_id", self.client_id.as_str()),
                    ("device_code", code.device_code.as_str()),
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ])
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;

            if let Some(access_token) = response.access_token {
                let login = self.user(&access_token).await?.login;
                return Ok(Authorization { access_token, login });
            }

            match response.error.as_deref() {
                Some("authorization_pending") => {}
                Some("slow_down") => interval = response.interval.unwrap_or(interval + 5),
                Some("expired_token") => bail!("The code expired before it was entered"),
                Some("access_denied") => bail!("The request was denied on GitHub"),
                _ => bail!(
                    "GitHub returned {}: {}",
                    response.error.as_deref().unwrap_or("an unknown error"),
                    response.error_description.as_deref().unwrap_or("no description")
                ),
            }
        }
    }

    async fn user(&self, token: &str) -> anyhow::Result<GitHubUser> {
        self.get(token, "https://api.github.com/user", &[]).await
    }

    /// Searches issues and pull requests the token can see, most recently
    /// updated first. `query` uses GitHub's search syntax, including `AND`,
    /// `OR` and parentheses, which the REST API only accepts with
    /// `advanced_search=true`.
    pub async fn search_issues(&self, token: &str, query: &str, limit: u8) -> anyhow::Result<SearchResults> {
        let limit = limit.to_string();
        self.get(
            token,
            "https://api.github.com/search/issues",
            &[
                ("q", query),
                ("advanced_search", "true"),
                ("sort", "updated"),
                ("per_page", &limit),
            ],
        )
        .await
    }

    async fn get<T: for<'de> Deserialize<'de>>(
        &self,
        token: &str,
        url: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<T> {
        let response = self
            .http
            .get(url)
            .query(query)
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await?;

        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            bail!(TokenRevoked);
        }
        Ok(response.error_for_status()?.json().await?)
    }
}

/// The stored token no longer works, e.g. because the user revoked it on
/// GitHub. Commands should ask them to log in again.
#[derive(Debug)]
pub struct TokenRevoked;

impl std::fmt::Display for TokenRevoked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitHub rejected the stored token")
    }
}

impl std::error::Error for TokenRevoked {}

#[cfg(test)]
mod tests {
    use super::Issue;

    #[test]
    fn repository_comes_from_the_url() {
        let issue = Issue {
            number: 7,
            title: "Fix it".into(),
            html_url: "https://github.com/substancelab/subbot/pull/7".into(),
            pull_request: None,
        };
        assert_eq!(issue.repository(), "substancelab/subbot");
    }
}
