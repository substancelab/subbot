use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;

use super::Message;

/// `!unregister` removes the sender, and everything stored about them, from
/// the bot's user database.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    let user_id = &message.event.sender;

    let reply = if message.db.unregister_user(user_id)? {
        format!("{user_id}: you're unregistered and your data has been deleted.")
    } else {
        format!("{user_id}: you weren't registered.")
    };

    message.room.send(RoomMessageEventContent::notice_plain(reply)).await?;
    Ok(())
}
