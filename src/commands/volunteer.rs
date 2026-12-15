use matrix_sdk::{RoomMemberships, ruma::events::room::message::RoomMessageEventContent};
use rand::seq::IndexedRandom;

use super::{Message, user_link};

/// `!volunteer` picks a random member of the room.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    let members = message.room.members(RoomMemberships::JOIN).await?;
    let Some(volunteer) = members
        .choose(&mut rand::rng())
        .map(|member| member.user_id().to_string())
    else {
        return Ok(());
    };

    let plain = format!("{volunteer} has volunteered!");
    let html = format!("{} has volunteered!", user_link(&volunteer));
    message
        .room
        .send(RoomMessageEventContent::notice_html(plain, html))
        .await?;
    Ok(())
}
