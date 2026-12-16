mod echo;
mod github;
mod google;
mod mite;
mod morning;
mod ping;
mod register;
mod today;
mod unregister;
mod volunteer;

use std::{future::Future, pin::Pin};

use matrix_sdk::{
    Client, Room, RoomState,
    ruma::{
        RoomId, UserId,
        events::room::message::{OriginalSyncRoomMessageEvent, RoomMessageEventContent},
    },
};
use tracing::info;

use jiff::tz::TimeZone;

use crate::{calendar::Calendar, db::Db, float::Float, github::GitHub, google::Google, mite::Mite};

/// The bot's integrations, shared by all messages. The optional ones are
/// `None` when they aren't configured.
#[derive(Clone)]
pub struct Services {
    pub db: Db,
    pub github: Option<GitHub>,
    pub google: Option<Google>,
    pub float: Option<Float>,
    pub calendar: Option<Calendar>,
    pub mite: Option<Mite>,
    /// Decides what "today" is.
    pub time_zone: TimeZone,
}

/// A text message that may contain a command, along with the room it was sent
/// in. Encrypted messages arrive here already decrypted.
pub struct Message {
    pub room: Room,
    pub event: OriginalSyncRoomMessageEvent,
    pub body: String,
    pub services: Services,
}

/// So handlers can write `message.db` instead of `message.services.db`.
impl std::ops::Deref for Message {
    type Target = Services;

    fn deref(&self) -> &Services {
        &self.services
    }
}

impl Message {
    /// The message body with the command trigger and the whitespace after it
    /// removed.
    pub fn arguments(&self, trigger: &str) -> &str {
        let body = self.body.trim();
        body.strip_prefix(trigger).unwrap_or(body).trim_start()
    }

    /// Whether only the sender and the bot are in the room (joined or
    /// invited), so a reply can't be read by anyone else.
    pub fn is_private(&self) -> bool {
        self.room.active_members_count() <= 2
    }

    /// Replies in the same room with a plain-text notice.
    pub async fn reply(&self, text: &str) -> anyhow::Result<()> {
        self.room.send(RoomMessageEventContent::notice_plain(text)).await?;
        Ok(())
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
        trigger: "!google",
        handler: |message| Box::pin(google::handle(message)),
    },
    Command {
        trigger: "!mite",
        handler: |message| Box::pin(mite::handle(message)),
    },
    Command {
        trigger: "!morning",
        handler: |message| Box::pin(morning::handle(message)),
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
        trigger: "!today",
        handler: |message| Box::pin(today::handle(message)),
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

    info!(sender = %message.event.sender, room = %message.room.room_id(), body = %loggable(body), "{}", command.trigger);
    (command.handler)(message).await
}

/// Called whenever `user_id` does something visible to the bot: sends a
/// message or a read receipt in any room it's in. Sends the morning greeting
/// and runs the daily mite check, when they're due.
pub async fn on_activity(client: Client, services: Services, user_id: &UserId) {
    tokio::join!(
        morning::on_activity(client.clone(), services.clone(), user_id),
        mite::on_activity(client, services, user_id)
    );
}

/// The room, if the bot is still in it.
fn joined_room(client: &Client, room_id: &str) -> anyhow::Result<Option<Room>> {
    let room_id = <&RoomId>::try_from(room_id)?;
    Ok(client
        .get_room(room_id)
        .filter(|room| room.state() == RoomState::Joined))
}

/// The message body, minus secrets that shouldn't end up in the logs.
fn loggable(body: &str) -> &str {
    const SECRET_COMMANDS: &[&str] = &["!mite login"];
    SECRET_COMMANDS
        .iter()
        .find(|command| body.starts_with(*command))
        .map_or(body, |command| command)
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

#[cfg(test)]
mod tests {
    use super::loggable;

    #[test]
    fn api_keys_stay_out_of_the_logs() {
        assert_eq!(loggable("!mite login 0123456789abcdef"), "!mite login");
        assert_eq!(loggable("!mite log 1h acme"), "!mite log 1h acme");
    }
}
