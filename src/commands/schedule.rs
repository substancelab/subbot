use jiff::{Timestamp, civil::Date};
use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;

use super::{Message, escape_html};
use crate::float::{Allocation, Day};

/// `!schedule` shows what the sender is scheduled for today in Float. They're
/// matched to their Float person by the email address they proved with
/// `!google login`.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    let Some(schedule) = message.schedule.clone() else {
        return message
            .reply("Float isn't set up on this bot (FLOAT_API_TOKEN is missing).")
            .await;
    };

    // Schedules include client and project names.
    if !message.is_private() {
        return message.reply("!schedule only works in a direct message with me.").await;
    }

    let Some(email) = message.db.google_email(&message.event.sender)? else {
        return message
            .reply("Sign in with your work Google account first with !google login, so I know who you are in Float.")
            .await;
    };

    let Some(person) = schedule.float.person_by_email(&email).await? else {
        return message
            .reply(&format!(
                "I can't find an active Float person with the email address {email}."
            ))
            .await;
    };

    let today = Timestamp::now().to_zoned_datetime(schedule.time_zone.clone()).date();
    let day = schedule.float.day(&person, today).await?;

    let (plain, html) = format_day(&day, today);
    message
        .room
        .send(RoomMessageEventContent::notice_html(plain, html))
        .await?;
    Ok(())
}

/// Formats the day as plain text and HTML.
fn format_day(day: &Day, date: Date) -> (String, String) {
    let heading = format!("Your schedule for today, {}:", date.strftime("%A %-d %B"));

    if day.allocations.is_empty() && day.time_off.is_empty() {
        let text = format!("Nothing is scheduled for you today, {}.", date.strftime("%A %-d %B"));
        return (text.clone(), escape_html(&text));
    }

    let mut lines = Vec::new();
    for absence in &day.time_off {
        let length = match absence.hours {
            Some(hours) => format!("{} h", format_hours(hours)),
            None => "full day".to_owned(),
        };
        let tentative = if absence.tentative { ", tentative" } else { "" };
        lines.push((format!("Off: {} ({length}{tentative})", absence.kind), None));
    }
    for allocation in &day.allocations {
        lines.push((describe(allocation), allocation.notes.clone()));
    }

    let total: f64 = day.allocations.iter().map(|allocation| allocation.hours).sum();

    let mut plain = heading.clone();
    let mut html = format!("<p>{}</p><ul>", escape_html(&heading));
    for (line, notes) in &lines {
        plain.push_str(&format!("\n- {line}"));
        html.push_str(&format!("<li>{}", escape_html(line)));
        if let Some(notes) = notes {
            plain.push_str(&format!("\n  {notes}"));
            html.push_str(&format!("<br><em>{}</em>", escape_html(notes)));
        }
        html.push_str("</li>");
    }
    html.push_str("</ul>");

    if day.allocations.len() > 1 {
        let total = format!("Total: {} h", format_hours(total));
        plain.push_str(&format!("\n{total}"));
        html.push_str(&format!("<p>{}</p>", escape_html(&total)));
    }

    (plain, html)
}

/// "Client: Project, task (6 h)".
fn describe(allocation: &Allocation) -> String {
    let mut text = match &allocation.client {
        Some(client) => format!("{client}: {}", allocation.project),
        None => allocation.project.clone(),
    };
    if let Some(task) = &allocation.task {
        text.push_str(&format!(", {task}"));
    }
    let tentative = if allocation.tentative { ", tentative" } else { "" };
    text.push_str(&format!(" ({} h{tentative})", format_hours(allocation.hours)));
    text
}

/// "6", "7.5" or "2.25"; Float allows fractions of hours.
fn format_hours(hours: f64) -> String {
    let rounded = (hours * 100.0).round() / 100.0;
    let text = format!("{rounded:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::format_day;
    use crate::float::{Absence, Allocation, Day};

    #[test]
    fn lists_time_off_and_allocations_with_a_total() {
        let day = Day {
            allocations: vec![
                Allocation {
                    client: Some("Acme".into()),
                    project: "Website".into(),
                    task: Some("Frontend".into()),
                    notes: Some("Checkout flow".into()),
                    hours: 4.5,
                    tentative: false,
                },
                Allocation {
                    client: None,
                    project: "Internal".into(),
                    task: None,
                    notes: None,
                    hours: 1.0,
                    tentative: true,
                },
            ],
            time_off: vec![Absence {
                kind: "Doctor".into(),
                hours: Some(2.0),
                tentative: false,
            }],
        };

        let (plain, _) = format_day(&day, date(2026, 12, 15));
        assert_eq!(
            plain,
            "Your schedule for today, Tuesday 15 December:\n\
             - Off: Doctor (2 h)\n\
             - Acme: Website, Frontend (4.5 h)\n  Checkout flow\n\
             - Internal (1 h, tentative)\n\
             Total: 5.5 h"
        );
    }

    #[test]
    fn says_so_when_nothing_is_scheduled() {
        let day = Day {
            allocations: vec![],
            time_off: vec![],
        };
        let (plain, _) = format_day(&day, date(2026, 12, 19));
        assert_eq!(plain, "Nothing is scheduled for you today, Saturday 19 December.");
    }
}

#[cfg(test)]
mod time_zone_tests {
    #[test]
    fn default_time_zone_is_bundled() {
        assert!(jiff::tz::TimeZone::get("Europe/Copenhagen").is_ok());
    }
}
