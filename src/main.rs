mod bot;
mod calendar;
mod commands;
mod db;
mod float;
mod github;
mod google;

use std::{env, path::PathBuf};

use anyhow::{Context, bail};
use tracing_subscriber::EnvFilter;

const USAGE: &str = "Usage: subbot [-d] <homeserver_url>";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = env::args().skip(1).collect();

    let debug = args.first().is_some_and(|arg| arg == "-d");
    if debug {
        args.remove(0);
    }

    let default_filter = if debug {
        "info,subbot=debug,matrix_sdk=debug"
    } else {
        "info,matrix_sdk=warn"
    };
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| default_filter.into()))
        .init();

    let [homeserver_url] = args.as_slice() else {
        bail!(USAGE);
    };

    let config = bot::Config {
        homeserver_url: homeserver_url.clone(),
        username: env::var("MATRIX_USERNAME").context("Set MATRIX_USERNAME and MATRIX_PASSWORD")?,
        password: env::var("MATRIX_PASSWORD").context("Set MATRIX_USERNAME and MATRIX_PASSWORD")?,
        recovery_key: env::var("MATRIX_RECOVERY_KEY").ok().filter(|key| !key.is_empty()),
        data_dir: env::var("SUBBOT_DATA_DIR").map_or_else(|_| PathBuf::from("data"), PathBuf::from),
        device_name: env::var("SUBBOT_DEVICE_NAME")
            .ok()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("subbot ({})", gethostname::gethostname().to_string_lossy())),
        github_client_id: env::var("GITHUB_CLIENT_ID").ok().filter(|id| !id.is_empty()),
        google: google_config()?,
        float: float_config()?,
        calendar_key_file: env::var("GOOGLE_SERVICE_ACCOUNT_KEY_FILE")
            .ok()
            .filter(|path| !path.is_empty())
            .map(PathBuf::from),
        time_zone: env::var("SUBBOT_TIMEZONE")
            .ok()
            .filter(|zone| !zone.is_empty())
            .unwrap_or_else(|| "Europe/Copenhagen".to_owned()),
    };

    bot::run(config).await
}

/// Google sign-in needs all three variables, or none to leave it disabled.
fn google_config() -> anyhow::Result<Option<bot::GoogleConfig>> {
    let names = ["GOOGLE_CLIENT_ID", "GOOGLE_CLIENT_SECRET", "GOOGLE_WORKSPACE_DOMAIN"];
    let values = names.map(|name| env::var(name).ok().filter(|value| !value.is_empty()));

    match values {
        [Some(client_id), Some(client_secret), Some(domain)] => Ok(Some(bot::GoogleConfig {
            client_id,
            client_secret,
            domain,
        })),
        [None, None, None] => Ok(None),
        _ => bail!(
            "Set all of {} to enable Google sign-in, or none of them",
            names.join(", ")
        ),
    }
}

/// Float needs an API token and a contact email for its required User-Agent,
/// or neither to leave Float projects out of `!today`.
fn float_config() -> anyhow::Result<Option<bot::FloatConfig>> {
    let names = ["FLOAT_API_TOKEN", "FLOAT_CONTACT_EMAIL"];
    let values = names.map(|name| env::var(name).ok().filter(|value| !value.is_empty()));

    match values {
        [Some(token), Some(contact_email)] => Ok(Some(bot::FloatConfig { token, contact_email })),
        [None, None] => Ok(None),
        _ => bail!(
            "Set both {} to show Float projects in !today, or neither",
            names.join(" and ")
        ),
    }
}
