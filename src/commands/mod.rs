mod echo;
mod github;
mod ping;
mod register;
mod unregister;
mod volunteer;

use std::{future::Future, pin::Pin};

use matrix_sdk::{Room, ruma::events::room::message::OriginalSyncRoomMessageEvent};
use tracing::info;

use crate::{db::Db, github::GitHub};

/// A text message that may contain a command, along with the room it was sent
/// in. Encrypted messages arrive here already decrypted.
pub struct Message {
    pub room: Room,
    pub event: OriginalSyncRoomMessageEvent,
    pub body: String,
    pub db: Db,
    /// `None` when `GITHUB_CLIENT_ID` isn't set.
    pub github: Option<GitHub>,
}

impl Message {
    /// The message body with the command trigger and the whitespace after it
    /// removed.
    pub fn arguments(&self, trigger: &str) -> &str {
        let body = self.body.trim();
        body.strip_prefix(trigger).unwrap_or(body).trim_start()
    }
}

type HandlerFuture = Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;

pub struct Command {
    /// The message prefix that triggers the command, e.g. `"!ping"`.
    pub trigger: &'static str,
    handler: fn(Message) -> HandlerFuture,
}

/// The registry of commands. The first command whose trigger the message
/// starts with handles it.
pub static COMMANDS: &[Command] = &[
    Command {
        trigger: "!echo",
        handler: |message| Box::pin(echo::handle(message)),
    },
    Command {
        trigger: "!github",
        handler: |message| Box::pin(github::handle(message)),
    },
    Command {
        trigger: "!ping",
        handler: |message| Box::pin(ping::handle(message)),
    },
    Command {
        trigger: "!register",
        handler: |message| Box::pin(register::handle(message)),
    },
    Command {
        trigger: "!unregister",
        handler: |message| Box::pin(unregister::handle(message)),
    },
    Command {
        trigger: "!volunteer",
        handler: |message| Box::pin(volunteer::handle(message)),
    },
];

pub async fn dispatch(message: Message) -> anyhow::Result<()> {
    let body = message.body.trim();
    let Some(command) = COMMANDS.iter().find(|command| body.starts_with(command.trigger)) else {
        return Ok(());
    };

    info!(sender = %message.event.sender, room = %message.room.room_id(), body = %message.body, "{}", command.trigger);
    (command.handler)(message).await
}

/// Escapes text for use inside an HTML `formatted_body`.
pub fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A `matrix.to` link that clients render as a mention of the user.
pub fn user_link(user_id: &str) -> String {
    let user_id = escape_html(user_id);
    format!(r#"<a href="https://matrix.to/#/{user_id}">{user_id}</a>"#)
}
