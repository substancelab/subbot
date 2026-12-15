use jiff::{Timestamp, civil::Date};
use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use tracing::warn;

use super::{Message, Services, escape_html};
use crate::{
    calendar::Event,
    float::{Allocation, Day},
};

/// `!today` shows the sender's calendar events and Float projects for today.
/// Both are looked up by the email address they proved with `!google login`,
/// and each part is left out when its integration isn't configured.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    if message.calendar.is_none() && message.float.is_none() {
        return message
            .reply("Neither Google Calendar nor Float is set up on this bot.")
            .await;
    }

    // Calendars and schedules include meeting titles and client names.
    if !message.is_private() {
        return message.reply("!today only works in a direct message with me.").await;
    }

    let Some(email) = message.db.google_email(&message.event.sender)? else {
        return message
            .reply("Sign in with your work Google account first with !google login, so I know who you are.")
            .await;
    };

    let (plain, html) = summary(&message.services, &email).await;
    message
        .room
        .send(RoomMessageEventContent::notice_html(plain, html))
        .await?;
    Ok(())
}

/// Today's calendar events and Float projects for the person with this
/// verified email address, as plain text and HTML. Used by `!today` and the
/// morning greeting.
pub async fn summary(services: &Services, email: &str) -> (String, String) {
    let today = Timestamp::now().to_zoned_datetime(services.time_zone.clone()).date();

    // Fetch both at once; a failure in one shouldn't hide the other.
    let (events, day) = tokio::join!(
        calendar_section(services, email, today),
        float_section(services, email, today)
    );

    let mut plain = format!("Today, {}", today.strftime("%A %-d %B"));
    let mut html = format!("<p><strong>{}</strong></p>", escape_html(&plain));
    for section in [events, day].into_iter().flatten() {
        plain.push_str(&format!("\n\n{}", section.plain));
        html.push_str(&section.html);
    }
    (plain, html)
}

/// A titled part of the reply.
struct Section {
    plain: String,
    html: String,
}

impl Section {
    /// A section with a heading and a bulleted list. Each item may have a
    /// second, emphasized line.
    fn list(heading: &str, items: &[(String, Option<String>)], footer: Option<String>) -> Self {
        let mut plain = heading.to_owned();
        let mut html = format!("<p>{}</p><ul>", escape_html(heading));
        for (line, detail) in items {
            plain.push_str(&format!("\n- {line}"));
            html.push_str(&format!("<li>{}", escape_html(line)));
            if let Some(detail) = detail {
                plain.push_str(&format!("\n  {detail}"));
                html.push_str(&format!("<br><em>{}</em>", escape_html(detail)));
            }
            html.push_str("</li>");
        }
        html.push_str("</ul>");
        if let Some(footer) = footer {
            plain.push_str(&format!("\n{footer}"));
            html.push_str(&format!("<p>{}</p>", escape_html(&footer)));
        }
        Self { plain, html }
    }

    fn text(text: String) -> Self {
        Self {
            html: format!("<p>{}</p>", escape_html(&text)),
            plain: text,
        }
    }
}

async fn calendar_section(services: &Services, email: &str, today: Date) -> Option<Section> {
    let calendar = services.calendar.as_ref()?;
    Some(match calendar.events(email, today, &services.time_zone).await {
        Ok(events) => format_events(&events),
        Err(error) => {
            warn!("Couldn't read the calendar of {email}: {error:#}");
            Section::text(format!("Calendar: couldn't read your calendar ({error})."))
        }
    })
}

async fn float_section(services: &Services, email: &str, today: Date) -> Option<Section> {
    let float = services.float.as_ref()?;
    let result: anyhow::Result<Option<Day>> = async {
        match float.person_by_email(email).await? {
            Some(person) => Ok(Some(float.day(&person, today).await?)),
            None => Ok(None),
        }
    }
    .await;

    Some(match result {
        Ok(Some(day)) => format_day(&day),
        Ok(None) => Section::text(format!(
            "Projects: there's no active Float person with the email address {email}."
        )),
        Err(error) => {
            warn!("Couldn't read the Float schedule of {email}: {error:#}");
            Section::text(format!("Projects: couldn't read your Float schedule ({error})."))
        }
    })
}

fn format_events(events: &[Event]) -> Section {
    if events.is_empty() {
        return Section::text("Calendar: no events.".to_owned());
    }

    let items: Vec<_> = events
        .iter()
        .map(|event| {
            let when = match event.times {
                Some((start, end)) => format!("{}–{}", start.strftime("%H:%M"), end.strftime("%H:%M")),
                None => "All day".to_owned(),
            };
            let tentative = if event.tentative { " (tentative)" } else { "" };
            (format!("{when} {}{tentative}", event.summary), None)
        })
        .collect();
    Section::list("Calendar:", &items, None)
}

fn format_day(day: &Day) -> Section {
    if day.allocations.is_empty() && day.time_off.is_empty() {
        return Section::text("Projects: nothing scheduled.".to_owned());
    }

    let mut items = Vec::new();
    for absence in &day.time_off {
        let length = match absence.hours {
            Some(hours) => format!("{} h", format_hours(hours)),
            None => "full day".to_owned(),
        };
        let tentative = if absence.tentative { ", tentative" } else { "" };
        items.push((format!("Off: {} ({length}{tentative})", absence.kind), None));
    }
    for allocation in &day.allocations {
        items.push((describe(allocation), allocation.notes.clone()));
    }

    let footer = (day.allocations.len() > 1).then(|| {
        let total: f64 = day.allocations.iter().map(|allocation| allocation.hours).sum();
        format!("Total: {} h", format_hours(total))
    });
    Section::list("Projects:", &items, footer)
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
    use jiff::civil::time;

    use super::{format_day, format_events};
    use crate::{
        calendar::Event,
        float::{Absence, Allocation, Day},
    };

    #[test]
    fn lists_events_with_times() {
        let events = [
            Event {
                summary: "Offsite".into(),
                times: None,
                tentative: false,
            },
            Event {
                summary: "Standup".into(),
                times: Some((time(9, 30, 0, 0), time(9, 45, 0, 0))),
                tentative: true,
            },
        ];
        assert_eq!(
            format_events(&events).plain,
            "Calendar:\n- All day Offsite\n- 09:30–09:45 Standup (tentative)"
        );
        assert_eq!(format_events(&[]).plain, "Calendar: no events.");
    }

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

        assert_eq!(
            format_day(&day).plain,
            "Projects:\n\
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
        assert_eq!(format_day(&day).plain, "Projects: nothing scheduled.");
    }

    #[test]
    fn default_time_zone_is_bundled() {
        assert!(jiff::tz::TimeZone::get("Europe/Copenhagen").is_ok());
    }
}
