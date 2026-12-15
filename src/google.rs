//! Google sign-in through the OAuth device flow, used to prove which Google
//! Workspace email address belongs to a Matrix user. The bot only needs the
//! address once, so it revokes the token straight after reading it.
//!
//! See <https://developers.google.com/identity/protocols/oauth2/limited-input-device>.

use std::time::Duration;

use anyhow::{Context, bail};
use serde::Deserialize;
use tracing::warn;

/// Just enough to read the user's verified email address and domain.
const SCOPES: &str = "openid email";

#[derive(Clone)]
pub struct Google {
    http: reqwest::Client,
    client_id: String,
    /// Google requires this for the device flow, but for "TVs and Limited
    /// Input devices" clients it isn't treated as confidential.
    client_secret: String,
    /// Only accounts in this Google Workspace domain can sign in.
    domain: String,
}

#[derive(Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    /// Seconds until the codes expire.
    pub expires_in: u64,
    /// Minimum seconds between polls.
    pub interval: u64,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Deserialize)]
struct UserInfo {
    email: String,
    #[serde(default)]
    email_verified: bool,
    /// The Workspace domain. Absent for personal Google accounts.
    hd: Option<String>,
}

impl Google {
    pub fn new(client_id: String, client_secret: String, domain: String) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;
        Ok(Self {
            http,
            client_id,
            client_secret,
            domain: domain.to_lowercase(),
        })
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// Starts the device flow. Show the user `user_code` and
    /// `verification_url`, then call [`Self::wait_for_email`].
    pub async fn request_device_code(&self) -> anyhow::Result<DeviceCode> {
        let response = self
            .http
            .post("https://oauth2.googleapis.com/device/code")
            .form(&[("client_id", self.client_id.as_str()), ("scope", SCOPES)])
            .send()
            .await?
            .error_for_status()
            .context("Google rejected the device code request; is the OAuth client a \"TVs and Limited Input devices\" client?")?;
        Ok(response.json().await?)
    }

    /// Polls until the user approves or denies the request, then returns their
    /// verified email address in the Workspace domain.
    pub async fn wait_for_email(&self, code: &DeviceCode) -> anyhow::Result<String> {
        let access_token = self.wait_for_token(code).await?;
        let user = self.user_info(&access_token).await;
        self.revoke(&access_token).await;
        let user = user?;

        if !user.email_verified {
            bail!("Google hasn't verified the email address {}", user.email);
        }
        if user.hd.as_deref().map(str::to_lowercase).as_deref() != Some(self.domain.as_str()) {
            bail!("{} isn't a {} Google Workspace account", user.email, self.domain);
        }
        Ok(user.email.to_lowercase())
    }

    async fn wait_for_token(&self, code: &DeviceCode) -> anyhow::Result<String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(code.expires_in);
        let mut interval = code.interval.max(5);

        loop {
            tokio::time::sleep(Duration::from_secs(interval)).await;
            if tokio::time::Instant::now() > deadline {
                bail!("The code expired before it was entered");
            }

            // Google reports "still waiting" with HTTP 428 and 403, so read the
            // body whatever the status is.
            let response: TokenResponse = self
                .http
                .post("https://oauth2.googleapis.com/token")
                .form(&[
                    ("client_id", self.client_id.as_str()),
                    ("client_secret", self.client_secret.as_str()),
                    ("device_code", code.device_code.as_str()),
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ])
                .send()
                .await?
                .json()
                .await
                .context("Couldn't read Google's token response")?;

            if let Some(access_token) = response.access_token {
                return Ok(access_token);
            }

            match response.error.as_deref() {
                Some("authorization_pending") => {}
                Some("slow_down") => interval += 5,
                Some("access_denied") => bail!("The request was denied on Google"),
                Some("expired_token") => bail!("The code expired before it was entered"),
                Some("org_internal") | Some("admin_policy_enforced") => {
                    bail!(
                        "Your Google account isn't allowed to use this app; sign in with your {} account",
                        self.domain
                    )
                }
                _ => bail!(
                    "Google returned {}: {}",
                    response.error.as_deref().unwrap_or("an unknown error"),
                    response.error_description.as_deref().unwrap_or("no description")
                ),
            }
        }
    }

    async fn user_info(&self, access_token: &str) -> anyhow::Result<UserInfo> {
        let response = self
            .http
            .get("https://openidconnect.googleapis.com/v1/userinfo")
            .bearer_auth(access_token)
            .send()
            .await?
            .error_for_status()
            .context("Couldn't read the Google account's email address")?;
        Ok(response.json().await?)
    }

    /// Revokes the token, and with it the refresh token Google always issues
    /// for devices. Best effort: an unrevoked token expires within an hour,
    /// but the refresh token would otherwise stay valid.
    async fn revoke(&self, access_token: &str) {
        let result = self
            .http
            .post("https://oauth2.googleapis.com/revoke")
            .form(&[("token", access_token)])
            .send()
            .await
            .and_then(reqwest::Response::error_for_status);
        if let Err(error) = result {
            warn!("Couldn't revoke the Google token: {error}");
        }
    }
}
