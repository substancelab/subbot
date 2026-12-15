use matrix_sdk::ruma::MilliSecondsSinceUnixEpoch;
use serde_json::json;

use super::{Message, escape_html, user_link};

const MS_PER_SECOND: f64 = 1_000.0;
const MS_PER_MINUTE: f64 = 60_000.0;
const MS_PER_HOUR: f64 = 3_600_000.0;
const MS_PER_DAY: f64 = 86_400_000.0;

/// `!ping [text]` replies with how long the ping took to reach the bot. The
/// reply uses maubot's pong format, which some clients and tools understand.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    let text: String = message.arguments("!ping").chars().take(21).collect();
    let text = text.trim();

    let event = &message.event;
    let room_id = message.room.room_id();
    let sent: i64 = event.origin_server_ts.get().into();
    let now: i64 = MilliSecondsSinceUnixEpoch::now().get().into();
    let milliseconds = now - sent;
    let time = duration_format(milliseconds);

    let quoted = if text.is_empty() {
        String::new()
    } else {
        format!(" \"{text}\"")
    };
    let quoted_html = escape_html(&quoted);
    let sender = event.sender.as_str();
    let event_link = format!("https://matrix.to/#/{room_id}/{}", event.event_id);
    let homeserver = event.sender.server_name().as_str();

    let content = json!({
        "msgtype": "m.notice",
        "body": format!("{sender}: Pong! (ping{quoted} took {time} to arrive)"),
        "format": "org.matrix.custom.html",
        "formatted_body": format!(
            r#"{}: Pong! (<a href="{event_link}">ping</a>{quoted_html} took {time} to arrive)"#,
            user_link(sender)
        ),
        "m.relates_to": {
            "rel_type": "xyz.maubot.pong",
            "event_id": event.event_id,
            "from": homeserver,
            "ms": milliseconds,
        },
        "pong": {
            "from": homeserver,
            "ms": milliseconds,
            "ping": event.event_id,
        },
    });

    message.room.send_raw("m.room.message", content).await?;
    Ok(())
}

/// Formats a duration the way maubot's echo bot does, e.g. "850 ms",
/// "12.3 seconds" or "1 minute and 5 seconds".
fn duration_format(milliseconds: i64) -> String {
    if milliseconds <= 9000 {
        return format!("{milliseconds} ms");
    }

    let mut remaining = milliseconds as f64;
    let mut parts = Vec::new();

    for (unit, name) in [(MS_PER_DAY, "day"), (MS_PER_HOUR, "hour"), (MS_PER_MINUTE, "minute")] {
        if remaining > unit * 1.1 {
            let count = (remaining / unit).floor();
            remaining -= count * unit;
            if count > 0.0 {
                parts.push(plural(count, name));
            }
        }
    }

    let seconds = remaining / MS_PER_SECOND;
    let seconds = if parts.is_empty() {
        (seconds * 10.0).round() / 10.0
    } else {
        seconds.round()
    };
    if seconds > 0.0 {
        parts.push(plural(seconds, "second"));
    }

    parts.join(" and ")
}

fn plural(count: f64, name: &str) -> String {
    let suffix = if count > 1.0 { "s" } else { "" };
    format!("{count} {name}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::duration_format;

    #[test]
    fn short_durations_are_milliseconds() {
        assert_eq!(duration_format(0), "0 ms");
        assert_eq!(duration_format(9000), "9000 ms");
    }

    #[test]
    fn seconds_keep_one_decimal_when_alone() {
        assert_eq!(duration_format(9050), "9.1 seconds");
        assert_eq!(duration_format(12_000), "12 seconds");
    }

    #[test]
    fn larger_units_are_joined_with_and() {
        assert_eq!(duration_format(65_400), "65.4 seconds");
        assert_eq!(duration_format(125_000), "2 minutes and 5 seconds");
        assert_eq!(duration_format(3 * 3_600_000 + 60_000 * 2), "3 hours and 2 minutes");
        assert_eq!(duration_format(2 * 86_400_000 + 1000), "2 days and 1 second");
    }
}
