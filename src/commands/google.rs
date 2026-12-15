use tracing::{info, warn};

use super::Message;
use crate::google::Google;

/// `!google <subcommand>` proves the sender's Google Workspace email address
/// by having them sign in with Google.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    let Some(google) = message.google.clone() else {
        return message
            .reply("Google sign-in isn't set up on this bot (GOOGLE_CLIENT_ID is missing).")
            .await;
    };

    // Someone else in the room could enter the code with their own Google
    // account and have it linked to the sender's Matrix ID.
    if !message.is_private() {
        return message
            .reply("Google commands only work in a direct message with me.")
            .await;
    }

    let subcommand = message.arguments("!google").split_whitespace().next().unwrap_or("");
    match subcommand {
        "login" => login(message, google).await,
        "logout" => logout(&message).await,
        _ => status(&message, &google).await,
    }
}

async fn status(message: &Message, google: &Google) -> anyhow::Result<()> {
    let linked = match message.db.google_email(&message.event.sender)? {
        Some(email) => format!("You're signed in with Google as {email}."),
        None => "You haven't signed in with Google.".to_owned(),
    };
    message
        .reply(&format!(
            "{linked}\n\nGoogle commands (in a direct message with me):\n\
             !google login - sign in with your {} Google account\n\
             !google logout - forget your Google email address",
            google.domain()
        ))
        .await
}

async fn login(message: Message, google: Google) -> anyhow::Result<()> {
    if message.db.find_user(&message.event.sender)?.is_none() {
        return message.reply("Send !register first, then !google login.").await;
    }

    let code = google.request_device_code().await?;
    let minutes = code.expires_in / 60;
    message
        .reply(&format!(
            "Go to {} and enter the code {} within {minutes} minutes, then sign in with your {} account. \
             I'll let you know when it's done.",
            code.verification_url,
            code.user_code,
            google.domain()
        ))
        .await?;

    // Waiting can take minutes, so do it in the background instead of holding
    // up the handling of other messages.
    tokio::spawn(async move {
        let user_id = &message.event.sender;
        let result = match google.wait_for_email(&code).await {
            Ok(email) => message.db.link_google(user_id, &email).map(|()| email),
            Err(error) => Err(error),
        };

        let text = match result {
            Ok(email) => {
                info!("Linked {user_id} to Google account {email}");
                format!("You're signed in with Google as {email}.")
            }
            Err(error) => {
                warn!("Google sign-in for {user_id} failed: {error:#}");
                format!("Signing in with Google didn't work: {error}")
            }
        };
        if let Err(error) = message.reply(&text).await {
            warn!("Couldn't send the Google sign-in result to {user_id}: {error:#}");
        }
    });

    Ok(())
}

async fn logout(message: &Message) -> anyhow::Result<()> {
    let text = if message.db.unlink_google(&message.event.sender)? {
        "Forgot your Google email address."
    } else {
        "You haven't signed in with Google."
    };
    message.reply(text).await
}
