use std::{fs, path::PathBuf, time::Duration};

use anyhow::{Context, bail};
use matrix_sdk::{
    Client, Room, RoomState,
    authentication::matrix::MatrixSession,
    config::SyncSettings,
    encryption::{EncryptionSettings, recovery::RecoveryState},
    event_handler::Ctx,
    ruma::{
        api::error::ErrorKind,
        events::{
            SyncEphemeralRoomEvent,
            receipt::ReceiptEventContent,
            room::{
                member::StrippedRoomMemberEvent,
                message::{MessageType, OriginalSyncRoomMessageEvent},
            },
        },
    },
};
use serde::{Deserialize, Serialize};
use tracing::{error, info, warn};

use crate::{
    calendar::Calendar,
    commands::{self, Message, Services},
    db::Db,
    float::Float,
    github::GitHub,
    google::Google,
    mite::Mite,
};

pub struct Config {
    pub homeserver_url: String,
    pub username: String,
    pub password: String,
    pub recovery_key: Option<String>,
    pub data_dir: PathBuf,
    /// The device's display name, shown in clients' session lists. Defaults to
    /// "subbot (<hostname>)" so runs on different machines can be told apart.
    pub device_name: String,
    /// The client ID of the GitHub OAuth App used by `!github`. Without it,
    /// the GitHub commands are disabled.
    pub github_client_id: Option<String>,
    /// Without it, the `!google` commands are disabled.
    pub google: Option<GoogleConfig>,
    /// Without it, `!today` leaves out Float projects.
    pub float: Option<FloatConfig>,
    /// The contents of a Google service account JSON key with domain-wide
    /// delegation for `calendar.readonly`. Without it, `!today` leaves out
    /// calendar events.
    pub calendar_key: Option<String>,
    /// The subdomain of the mite account, e.g. `example` for
    /// `https://example.mite.de`. Without it, `!mite` is disabled and `!today`
    /// leaves out tracked time.
    pub mite_account: Option<String>,
    /// The IANA time zone that decides what "today" is for `!today`.
    pub time_zone: String,
}

pub struct FloatConfig {
    /// An API token from Float's Account Settings → Integrations. It can read
    /// the whole account.
    pub token: String,
    /// Float requires a contact email in every request's User-Agent.
    pub contact_email: String,
}

/// A Google OAuth client of type "TVs and Limited Input devices", and the
/// Google Workspace domain whose accounts may sign in.
pub struct GoogleConfig {
    pub client_id: String,
    pub client_secret: String,
    pub domain: String,
}

/// What we persist between runs so the bot keeps the same device, and with it
/// the same encryption keys, instead of logging in as a new device each time.
#[derive(Serialize, Deserialize)]
struct StoredSession {
    homeserver_url: String,
    session: MatrixSession,
}

pub async fn run(config: Config) -> anyhow::Result<()> {
    // The database in here is opened before the first login would create it.
    fs::create_dir_all(&config.data_dir)
        .with_context(|| format!("Couldn't create the data directory {}", config.data_dir.display()))?;

    // Before logging in, so configuration mistakes show up right away.
    let services = services(&config)?;
    let client = login(&config).await?;

    if let Err(error) = update_device_name(&client, &config.device_name).await {
        warn!("Couldn't update the device name: {error:#}");
    }

    // Join rooms we're invited to, including DMs. Registered before the first
    // sync so invites that arrived while the bot was offline are handled too.
    client.add_event_handler(on_invite);

    // Sync once without handling messages, so the bot doesn't reply to
    // commands sent while it was offline.
    client
        .sync_once(SyncSettings::default())
        .await
        .context("Initial sync failed")?;

    setup_encryption(&client, &config).await?;

    client.add_event_handler_context(services);
    client.add_event_handler(on_message);
    client.add_event_handler(on_receipt);

    info!(
        "Logged in as {}, listening for commands",
        client.user_id().context("Missing user ID")?
    );

    loop {
        match client.sync(SyncSettings::default()).await {
            Ok(()) => {}
            Err(error) if matches!(error.client_api_error_kind(), Some(ErrorKind::UnknownToken(_))) => {
                bail!(
                    "The access token was rejected. Delete {} and restart to log in as a new device.",
                    config.data_dir.display()
                );
            }
            Err(error) => error!("Failed to sync - {error}"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Sets up the integrations from the config, logging which are disabled.
fn services(config: &Config) -> anyhow::Result<Services> {
    let github = config.github_client_id.clone().map(GitHub::new).transpose()?;
    if github.is_none() {
        info!("GITHUB_CLIENT_ID isn't set, so the !github commands are disabled");
    }

    let google = match &config.google {
        Some(google) => Some(Google::new(
            google.client_id.clone(),
            google.client_secret.clone(),
            google.domain.clone(),
        )?),
        None => {
            info!("GOOGLE_CLIENT_ID isn't set, so the !google commands are disabled");
            None
        }
    };

    let float = match &config.float {
        Some(float) => Some(Float::new(float.token.clone(), &float.contact_email)?),
        None => {
            info!("FLOAT_API_TOKEN isn't set, so !today leaves out Float projects");
            None
        }
    };

    let calendar = match &config.calendar_key {
        Some(json) => Some(Calendar::from_key(json)?),
        None => {
            info!("GOOGLE_SERVICE_ACCOUNT_KEY isn't set, so !today leaves out calendar events");
            None
        }
    };

    let mite = match &config.mite_account {
        Some(account) => Some(Mite::new(account)?),
        None => {
            info!("MITE_ACCOUNT isn't set, so the !mite commands are disabled");
            None
        }
    };

    Ok(Services {
        db: Db::open(&config.data_dir.join("subbot.db"))?,
        github,
        google,
        float,
        calendar,
        mite,
        time_zone: jiff::tz::TimeZone::get(&config.time_zone)
            .with_context(|| format!("Unknown time zone {}", config.time_zone))?,
    })
}

async fn login(config: &Config) -> anyhow::Result<Client> {
    let session_path = config.data_dir.join("session.json");
    let store_path = config.data_dir.join("store");

    let stored: Option<StoredSession> = match fs::read_to_string(&session_path) {
        Ok(json) => Some(serde_json::from_str(&json).context("Couldn't parse the stored session")?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).context("Couldn't read the stored session"),
    };

    if let Some(stored) = &stored
        && stored.homeserver_url != config.homeserver_url
    {
        bail!(
            "{} belongs to {}, not {}. Delete {} to log in on the new homeserver.",
            session_path.display(),
            stored.homeserver_url,
            config.homeserver_url,
            config.data_dir.display()
        );
    }
    // The store is created before logging in, so a failed first login leaves
    // one behind without a session. Without a session nothing in it can be
    // used, so start over instead of refusing to start.
    if stored.is_none() && store_path.exists() {
        warn!(
            "Found a key store but no session in {}, probably from a failed login. Deleting it.",
            config.data_dir.display()
        );
        fs::remove_dir_all(&store_path).context("Couldn't delete the leftover key store")?;
    }

    let client = Client::builder()
        .homeserver_url(&config.homeserver_url)
        .sqlite_store(&store_path, None)
        .with_encryption_settings(EncryptionSettings {
            // Element only shares message keys with devices their owner has
            // cross-signed, so the bot has to sign its own device.
            auto_enable_cross_signing: true,
            ..Default::default()
        })
        .build()
        .await?;

    match stored {
        Some(stored) => {
            client.restore_session(stored.session).await?;
            info!("Restored session from {}", session_path.display());
        }
        None => {
            client
                .matrix_auth()
                .login_username(&config.username, &config.password)
                .initial_device_display_name(&config.device_name)
                .await
                .context("Login failed")?;

            let session = client.matrix_auth().session().context("Missing session after login")?;
            let stored = StoredSession {
                homeserver_url: config.homeserver_url.clone(),
                session,
            };
            fs::create_dir_all(&config.data_dir)?;
            fs::write(&session_path, serde_json::to_string(&stored)?)?;
            info!("Logged in as a new device, session saved to {}", session_path.display());
        }
    }

    Ok(client)
}

/// Makes sure this device is cross-signed, and that the account has a recovery
/// key so a new device can take over the bot's identity if the store is lost.
async fn setup_encryption(client: &Client, config: &Config) -> anyhow::Result<()> {
    let encryption = client.encryption();
    encryption.wait_for_e2ee_initialization_tasks().await;

    if !is_cross_signed(client).await {
        match &config.recovery_key {
            Some(key) => {
                encryption
                    .recovery()
                    .recover(key)
                    .await
                    .context("Couldn't recover using MATRIX_RECOVERY_KEY")?;
                info!("Restored the bot's cross-signing identity using MATRIX_RECOVERY_KEY");
            }
            None => warn!(
                "This device isn't cross-signed, so Element users can't send it encrypted messages. \
                 The account already has a cross-signing identity from another device: \
                 set MATRIX_RECOVERY_KEY to that account's recovery key and restart."
            ),
        }
    }

    if is_cross_signed(client).await && encryption.recovery().state() == RecoveryState::Disabled {
        let key = encryption
            .recovery()
            .enable()
            .await
            .context("Couldn't enable recovery")?;
        warn!(
            "Created a recovery key for the bot account. Save it as MATRIX_RECOVERY_KEY; \
             it's needed to restore the bot's identity if {} is lost: {key}",
            config.data_dir.display()
        );
    }

    Ok(())
}

/// Renames this device if its display name differs from the configured one,
/// e.g. for a session that was created before the name changed.
async fn update_device_name(client: &Client, name: &str) -> anyhow::Result<()> {
    let device_id = client.device_id().context("Missing device ID")?;
    let devices = client.devices().await?.devices;
    let current = devices.iter().find(|device| device.device_id == device_id);

    if current.and_then(|device| device.display_name.as_deref()) != Some(name) {
        client.rename_device(device_id, name).await?;
        info!("Renamed device {device_id} to \"{name}\"");
    }

    info!("Running as device {device_id} (\"{name}\")");
    Ok(())
}

async fn is_cross_signed(client: &Client) -> bool {
    client
        .encryption()
        .cross_signing_status()
        .await
        .is_some_and(|status| status.is_complete())
}

async fn on_invite(event: StrippedRoomMemberEvent, client: Client, room: Room) {
    if Some(event.state_key.as_ref()) != client.user_id() {
        return;
    }

    tokio::spawn(async move {
        // The server can briefly reject joins right after an invite, so retry
        // with a growing delay.
        let mut delay = 2;
        while let Err(error) = room.join().await {
            if delay > 3600 {
                error!("Giving up joining {}: {error}", room.room_id());
                return;
            }
            warn!("Failed to join {} ({error}), retrying in {delay}s", room.room_id());
            tokio::time::sleep(Duration::from_secs(delay)).await;
            delay *= 2;
        }
        info!("Joined {} after invite from {}", room.room_id(), event.sender);
    });
}

async fn on_message(event: OriginalSyncRoomMessageEvent, room: Room, client: Client, Ctx(services): Ctx<Services>) {
    if room.state() != RoomState::Joined || Some(event.sender.as_ref()) == client.user_id() {
        return;
    }

    // Any message counts as showing up, not just commands.
    let sender = event.sender.clone();
    let greeting_services = services.clone();
    tokio::spawn(async move { commands::on_activity(client, greeting_services, &sender).await });

    let MessageType::Text(text) = &event.content.msgtype else {
        return;
    };

    let body = text.body.clone();
    if let Err(error) = commands::dispatch(Message {
        room,
        event,
        body,
        services,
    })
    .await
    {
        error!("Command failed: {error:#}");
    }
}

/// Read receipts show someone is around even when they don't write anything.
async fn on_receipt(
    event: SyncEphemeralRoomEvent<ReceiptEventContent>,
    room: Room,
    client: Client,
    Ctx(services): Ctx<Services>,
) {
    if room.state() != RoomState::Joined {
        return;
    }

    let mut users: Vec<_> = event
        .content
        .values()
        .flat_map(|receipts| receipts.values())
        .flat_map(|users| users.keys())
        .filter(|user_id| Some(user_id.as_ref()) != client.user_id())
        .cloned()
        .collect();
    users.sort();
    users.dedup();

    for user_id in users {
        let (client, services) = (client.clone(), services.clone());
        tokio::spawn(async move { commands::on_activity(client, services, &user_id).await });
    }
}
