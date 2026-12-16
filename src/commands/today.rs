use jiff::{Timestamp, civil::Date};
use matrix_sdk::ruma::{UserId, events::room::message::RoomMessageEventContent};
use tracing::warn;

use super::{Message, Services, escape_html, mite};
use crate::{
    calendar::Event,
    float::{Allocation, Day},
};

/// `!today` shows the sender's calendar events, Float projects and tracked
/// time for today. Calendar and Float are looked up by the email address they
/// proved with `!google login`, mite with their own API key. Each part is left
/// out when its integration isn't configured.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    if !has_anything(&message.services) {
        return message
            .reply("None of Google Calendar, Float or mite is set up on this bot.")
            .await;
    }

    // Calendars and schedules include meeting titles and client names.
    if !message.is_private() {
        return message.reply("!today only works in a direct message with me.").await;
    }

    let user_id = &message.event.sender;
    let email = message.db.google_email(user_id)?;
    if email.is_none() && message.db.mite_account(user_id)?.is_none() {
        return message
            .reply("Sign in with your work Google account first with !google login (or link mite with !mite login), so I know who you are.")
            .await;
    }

    let (plain, html) = summary(&message.services, user_id, email.as_deref()).await;
    message
        .room
        .send(RoomMessageEventContent::notice_html(plain, html))
        .await?;
    Ok(())
}

/// Whether any integration `!today` shows is configured.
pub fn has_anything(services: &Services) -> bool {
    services.calendar.is_some() || services.float.is_some() || services.mite.is_some()
}

/// Today's calendar events, Float projects and tracked time for the user, as
/// plain text and HTML. `email` is their verified email address; without it,
/// the calendar and Float are left out. Used by `!today` and the morning
/// greeting.
pub async fn summary(services: &Services, user_id: &UserId, email: Option<&str>) -> (String, String) {
    let today = Timestamp::now().to_zoned_datetime(services.time_zone.clone()).date();

    // Fetch everything at once; a failure in one part shouldn't hide the others.
    let (events, day, tracked) = tokio::join!(
        async {
            match email {
                Some(email) => calendar_section(services, email, today).await,
                None => None,
            }
        },
        async {
            match email {
                Some(email) => float_section(services, email, today).await,
                None => None,
            }
        },
        mite_section(services, user_id, today)
    );
    let sign_in = (email.is_none() && (services.calendar.is_some() || services.float.is_some()))
        .then(|| Section::text("Sign in with !google login to also see your calendar and projects here.".to_owned()));

    let mut plain = format!("Today, {}", today.strftime("%A %-d %B"));
    let mut html = format!("<p><strong>{}</strong></p>", escape_html(&plain));
    for section in [events, day, tracked, sign_in].into_iter().flatten() {
        plain.push_str(&format!("\n\n{}", section.plain));
        html.push_str(&section.html);
    }
    (plain, html)
}

/// A titled part of the reply.
pub struct Section {
    pub plain: String,
    pub html: String,
}

impl Section {
    /// A section with a heading and a bulleted list. Each item may have a
    /// second, emphasized line.
    pub fn list(heading: &str, items: &[(String, Option<String>)]) -> Self {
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
        Self { plain, html }
    }

    pub fn text(text: String) -> Self {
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

/// Left out when mite isn't configured or the user hasn't linked it.
async fn mite_section(services: &Services, user_id: &UserId, today: Date) -> Option<Section> {
    let mite = services.mite.as_ref()?;
    let account = match services.db.mite_account(user_id) {
        Ok(account) => account?,
        Err(error) => {
            warn!("Couldn't look up the mite account of {user_id}: {error:#}");
            return None;
        }
    };
    Some(match mite.entries(&account.api_key, today).await {
        Ok(entries) => mite::section(&entries, &services.time_zone),
        Err(error) => {
            warn!("Couldn't read the mite entries of {user_id}: {error:#}");
            Section::text(format!("Tracked: couldn't read your mite entries ({error})."))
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
    Section::list("Calendar:", &items)
}

fn format_day(day: &Day) -> Section {
    if day.allocations.is_empty() && day.time_off.is_empty() {
        return Section::text("Projects: nothing scheduled.".to_owned());
    }

    let mut items = Vec::new();
    for absence in &day.time_off {
        let tentative = if absence.tentative { " (tentative)" } else { "" };
        items.push((format!("Off: {}{tentative}", absence.kind), None));
    }
    for allocation in &day.allocations {
        items.push((describe(allocation), allocation.notes.clone()));
    }
    Section::list("Projects:", &items)
}

/// "Client: Project, task", with "(tentative)" if it is.
fn describe(allocation: &Allocation) -> String {
    let mut text = match &allocation.client {
        Some(client) => format!("{client}: {}", allocation.project),
        None => allocation.project.clone(),
    };
    if let Some(task) = &allocation.task {
        text.push_str(&format!(", {task}"));
    }
    if allocation.tentative {
        text.push_str(" (tentative)");
    }
    text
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
                    tentative: false,
                },
                Allocation {
                    client: None,
                    project: "Internal".into(),
                    task: None,
                    notes: None,
                    tentative: true,
                },
            ],
            time_off: vec![Absence {
                kind: "Doctor".into(),
                tentative: false,
            }],
        };

        assert_eq!(
            format_day(&day).plain,
            "Projects:\n\
             - Off: Doctor\n\
             - Acme: Website, Frontend\n  Checkout flow\n\
             - Internal (tentative)"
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
