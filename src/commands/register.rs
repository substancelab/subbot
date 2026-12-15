use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, events::room::message::RoomMessageEventContent};

use super::Message;

const MS_PER_DAY: i64 = 86_400_000;

/// `!register` adds the sender to the bot's user database. The sender's Matrix
/// ID is vouched for by their homeserver, so no password is needed.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    let user_id = &message.event.sender;

    let reply = match message.db.find_user(user_id)? {
        Some(user) => {
            let now: i64 = MilliSecondsSinceUnixEpoch::now().get().into();
            match (now - user.registered_at) / MS_PER_DAY {
                0 => format!("{user_id}: you're already registered (since today)."),
                1 => format!("{user_id}: you're already registered (since yesterday)."),
                days => format!("{user_id}: you're already registered (since {days} days ago)."),
            }
        }
        None => {
            message.db.register_user(user_id)?;
            format!("{user_id}: you're now registered.")
        }
    };

    message.room.send(RoomMessageEventContent::notice_plain(reply)).await?;
    Ok(())
}
