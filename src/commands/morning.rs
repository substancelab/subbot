use jiff::{Timestamp, ZonedDateTime, civil::Weekday};
use matrix_sdk::{
    Client,
    ruma::{UserId, events::room::message::RoomMessageEventContent},
};
use tracing::{info, warn};

use super::{Message, Services, escape_html, joined_room, today};

/// `!morning on|off` turns the morning greeting on or off: on weekdays, the
/// first time the sender shows up in any room the bot is in (by sending a
/// message or reading one), the bot sends `!today` to this DM.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    if !today::has_anything(&message.services) {
        return message
            .reply(
                "None of Google Calendar, Float or mite is set up on this bot, so there's nothing to greet you with.",
            )
            .await;
    }

    // The greeting goes to the room it's turned on in, and contains the same
    // private details as !today.
    if !message.is_private() {
        return message.reply("!morning only works in a direct message with me.").await;
    }

    let user_id = &message.event.sender;
    match message.arguments("!morning").split_whitespace().next().unwrap_or("") {
        "on" => {
            if message.db.google_email(user_id)?.is_none() && message.db.mite_account(user_id)?.is_none() {
                return message
                    .reply("Send !register and sign in with !google login (or link mite with !mite login) first, so I know whose day to show.")
                    .await;
            }
            // Counting today as done means the first greeting comes tomorrow,
            // not right after this reply.
            let today = now(&message.services).date().to_string();
            message
                .db
                .enable_morning_greetings(user_id, message.room.room_id().as_str(), &today)?;
            message
                .reply(
                    "Morning greetings are on. On weekdays, the first time I see you in a room \
                     I'll send your day here. Turn them off with !morning off.",
                )
                .await
        }
        "off" => {
            let reply = if message.db.disable_morning_greetings(user_id)? {
                "Morning greetings are off."
            } else {
                "Morning greetings weren't on."
            };
            message.reply(reply).await
        }
        _ => {
            let status = if message.db.morning_greeting_room(user_id)?.is_some() {
                "Morning greetings are on."
            } else {
                "Morning greetings are off."
            };
            message
                .reply(&format!(
                    "{status}\n\n!morning on - on weekdays, send your day here the first time I see you\n\
                     !morning off - stop the greetings"
                ))
                .await
        }
    }
}

/// Called whenever `user_id` does something visible to the bot: sends a
/// message or a read receipt in any room it's in. Greets them if it's their
/// first activity on a weekday and they've turned greetings on. Errors are
/// logged rather than returned, since this runs in the background.
pub async fn on_activity(client: Client, services: Services, user_id: &UserId) {
    if let Err(error) = greet(&client, &services, user_id).await {
        warn!("Couldn't send the morning greeting to {user_id}: {error:#}");
    }
}

async fn greet(client: &Client, services: &Services, user_id: &UserId) -> anyhow::Result<()> {
    let now = now(services);
    if matches!(now.date().weekday(), Weekday::Saturday | Weekday::Sunday) {
        return Ok(());
    }

    // This is the only check that runs for every message and receipt, so it
    // has to be cheap, and it marks the day as done so a burst of activity
    // only sends one greeting.
    let Some(room_id) = services.db.claim_morning_greeting(user_id, &now.date().to_string())? else {
        return Ok(());
    };

    let Some(room) = joined_room(client, &room_id)? else {
        // They left the DM, so there's nowhere to greet them.
        warn!("Turning off morning greetings for {user_id}: the bot is no longer in {room_id}");
        services.db.disable_morning_greetings(user_id)?;
        return Ok(());
    };

    let salutation = salutation(now.hour());
    let email = services.db.google_email(user_id)?;
    let content = if email.is_some() || services.db.mite_account(user_id)?.is_some() {
        let (plain, html) = today::summary(services, user_id, email.as_deref()).await;
        RoomMessageEventContent::notice_html(
            format!("{salutation}!\n\n{plain}"),
            format!("<p>{}!</p>{html}", escape_html(salutation)),
        )
    } else {
        RoomMessageEventContent::notice_plain(format!(
            "{salutation}! Sign in with !google login again to see your day here, or turn this off with !morning off."
        ))
    };

    room.send(content).await?;
    info!("Sent the morning greeting to {user_id}");
    Ok(())
}

fn now(services: &Services) -> ZonedDateTime {
    Timestamp::now().to_zoned_datetime(services.time_zone.clone())
}

/// Someone who first shows up after lunch still gets their day, just not
/// a "good morning".
fn salutation(hour: i8) -> &'static str {
    match hour {
        5..12 => "Good morning",
        12..18 => "Good afternoon",
        _ => "Hello",
    }
}

#[cfg(test)]
mod tests {
    use super::salutation;

    #[test]
    fn salutation_depends_on_the_time_of_day() {
        assert_eq!(salutation(8), "Good morning");
        assert_eq!(salutation(13), "Good afternoon");
        assert_eq!(salutation(2), "Hello");
    }
}
