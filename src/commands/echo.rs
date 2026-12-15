use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;

use super::Message;

/// `!echo <text>` replies with the text.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    let text = message.arguments("!echo");
    if text.is_empty() {
        return Ok(());
    }

    message.room.send(RoomMessageEventContent::notice_plain(text)).await?;
    Ok(())
}
