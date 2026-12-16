use jiff::{
    Timestamp,
    civil::{Date, Weekday},
    tz::TimeZone,
};
use matrix_sdk::{
    Client,
    ruma::{UserId, events::room::message::RoomMessageEventContent},
};
use tracing::{info, warn};

use super::{Message, Services, joined_room, today::Section};
use crate::mite::{self, Entry, KeyRejected, Mite, Named, NewEntry, format_minutes};

const HELP: &str = "mite commands (in a direct message with me):
!mite login <API key> - link your mite account
!mite logout - unlink it and forget the key
!mite today - what you've tracked today
!mite log <duration> <project> [/ <service>] [: <note>] - log time for today, e.g. !mite log 1h30 acme website / development: checkout flow
!mite start <project> [/ <service>] [: <note>] - start a timer on a new entry
!mite start - restart the timer on your latest entry today
!mite stop - stop the timer";

const LOGIN_HELP: &str = "Send !mite login followed by your mite API key. You'll find it in mite under \
                          your name (top right) → \"My user\": tick \"Allow API access\" and copy the key.";

/// A workday with more tracked time than this probably has a timer that was
/// left running.
const LONG_DAY_MINUTES: u32 = 10 * 60;

/// How many candidates to list when a project or service name is ambiguous.
const CANDIDATES: usize = 10;

/// `!mite <subcommand>` links the sender's mite account with their personal
/// API key, and logs and tracks time with it.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    let Some(mite) = message.mite.clone() else {
        return message
            .reply("mite isn't set up on this bot (MITE_ACCOUNT is missing).")
            .await;
    };

    // The API key and the project names are only meant for the sender.
    if !message.is_private() {
        return message
            .reply("mite commands only work in a direct message with me.")
            .await;
    }

    let arguments = message.arguments("!mite");
    let (subcommand, rest) = arguments.split_once(char::is_whitespace).unwrap_or((arguments, ""));
    let rest = rest.trim();

    if subcommand == "login" {
        return login(&message, &mite, rest).await;
    }
    if subcommand == "logout" {
        let reply = if message.db.unlink_mite(&message.event.sender)? {
            "I've unlinked your mite account and forgotten the key."
        } else {
            "You hadn't linked a mite account."
        };
        return message.reply(reply).await;
    }

    let Some(account) = message.db.mite_account(&message.event.sender)? else {
        return message
            .reply(&format!("You haven't linked a mite account. {LOGIN_HELP}"))
            .await;
    };
    let key = &account.api_key;

    let result = match subcommand {
        "today" => show_today(&message, &mite, key).await,
        "log" => log(&message, &mite, key, rest).await,
        "start" => start(&message, &mite, key, rest).await,
        "stop" => stop(&message, &mite, key).await,
        _ => {
            message
                .reply(&format!("You're linked to mite as {}.\n\n{HELP}", account.name))
                .await
        }
    };

    match result {
        Err(error) if error.is::<KeyRejected>() => {
            message.db.unlink_mite(&message.event.sender)?;
            message
                .reply(&format!(
                    "mite no longer accepts your API key, so I've unlinked your account. {LOGIN_HELP}"
                ))
                .await
        }
        result => result,
    }
}

async fn login(message: &Message, mite: &Mite, key: &str) -> anyhow::Result<()> {
    let user_id = &message.event.sender;
    if message.db.find_user(user_id)?.is_none() {
        return message.reply("Send !register first, then !mite login.").await;
    }
    if key.is_empty() {
        return message.reply(LOGIN_HELP).await;
    }

    // Whether or not the key works, it shouldn't stay in the room's history.
    let redacted = message
        .room
        .redact(&message.event.event_id, Some("Contains a mite API key"), None)
        .await;
    let redacted_note = match redacted {
        Ok(_) => "",
        Err(error) => {
            warn!("Couldn't redact the mite API key {user_id} sent: {error:#}");
            "\n\nI couldn't remove your message with the key, so please delete it yourself."
        }
    };

    let myself = match mite.myself(key).await {
        Ok(myself) => myself,
        Err(error) if error.is::<KeyRejected>() => {
            return message
                .reply(&format!("mite didn't accept that key.{redacted_note}"))
                .await;
        }
        Err(error) => return Err(error),
    };

    let today = today(&message.services).to_string();
    message.db.link_mite(
        user_id,
        myself.id,
        &myself.name,
        key,
        message.room.room_id().as_str(),
        &today,
    )?;
    info!("Linked {user_id} to mite user {}", myself.id);
    message
        .reply(&format!(
            "You're linked to mite as {}. Try !mite today.\n\n\
             On workdays, the first time I see you, I'll check your timer and the previous \
             workday here, and tell you if a timer seems to have been left running.{redacted_note}",
            myself.name
        ))
        .await
}

async fn show_today(message: &Message, mite: &Mite, key: &str) -> anyhow::Result<()> {
    let entries = mite.entries(key, today(&message.services)).await?;
    let section = section(&entries, &message.time_zone);
    message
        .room
        .send(RoomMessageEventContent::notice_html(section.plain, section.html))
        .await?;
    Ok(())
}

async fn log(message: &Message, mite: &Mite, key: &str, arguments: &str) -> anyhow::Result<()> {
    let Some((minutes, rest)) = mite::split_duration(arguments) else {
        return message
            .reply(
                "Start with how long, e.g. !mite log 1h30 acme website: checkout flow. \
                 I understand 1h30, 1.5h, 90m and 1:30.",
            )
            .await;
    };
    let date = today(&message.services);
    let Some((entry, description)) = new_entry(message, mite, key, rest, date, minutes).await? else {
        return Ok(());
    };
    let note = entry.note;
    mite.create_entry(key, entry).await?;
    info!("{} logged {minutes} minutes in mite", message.event.sender);

    let total: u32 = mite.entries(key, date).await?.iter().map(Entry::minutes).sum();
    let note = if note.is_empty() {
        String::new()
    } else {
        format!(": {note}")
    };
    message
        .reply(&format!(
            "Logged {} on {}{note}. Today: {}.",
            format_minutes(minutes),
            description,
            format_minutes(total)
        ))
        .await
}

async fn start(message: &Message, mite: &Mite, key: &str, arguments: &str) -> anyhow::Result<()> {
    let date = today(&message.services);
    // mite's reply to creating an entry leaves out the project's and
    // customer's names, so describe it from what was picked.
    let (entry_id, description) = if arguments.is_empty() {
        let latest = mite
            .entries(key, date)
            .await?
            .into_iter()
            .max_by_key(|entry| entry.updated_at);
        match latest {
            Some(entry) => (entry.id, entry.describe()),
            None => {
                return message
                    .reply("You have no entries today to restart. Name a project: !mite start <project>")
                    .await;
            }
        }
    } else {
        let Some((entry, description)) = new_entry(message, mite, key, arguments, date, 0).await? else {
            return Ok(());
        };
        (mite.create_entry(key, entry).await?.id, description)
    };

    let started = mite.start(key, entry_id).await?;
    let mut reply = format!("Started the timer on {description}.");
    if let Some(stopped) = started.stopped {
        let stopped_entry = mite.entry(key, stopped.id).await?;
        reply.push_str(&format!(
            " I stopped the one on {} at {}.",
            stopped_entry.describe(),
            format_minutes(stopped.minutes)
        ));
    }
    message.reply(&reply).await
}

async fn stop(message: &Message, mite: &Mite, key: &str) -> anyhow::Result<()> {
    let Some(running) = mite.running(key).await? else {
        return message.reply("No timer is running.").await;
    };
    let minutes = mite
        .stop(key, running.id)
        .await?
        .map_or(running.minutes, |entry| entry.minutes);
    let entry = mite.entry(key, running.id).await?;
    message
        .reply(&format!(
            "Stopped the timer on {} at {}.",
            entry.describe(),
            format_minutes(minutes)
        ))
        .await
}

/// Turns `<project> [/ <service>] [: <note>]` into a new entry and its
/// description ("Customer: Project, Service"). If the project or service
/// can't be told apart, replies with the candidates and returns `None`.
async fn new_entry<'a>(
    message: &Message,
    mite: &Mite,
    key: &str,
    text: &'a str,
    date: Date,
    minutes: u32,
) -> anyhow::Result<Option<(NewEntry<'a>, String)>> {
    let (target, note) = text.split_once(':').unwrap_or((text, ""));
    let (project_query, service_query) = target.split_once('/').unwrap_or((target, ""));
    let (project_query, service_query) = (project_query.trim(), service_query.trim());

    if project_query.is_empty() {
        message
            .reply("Which project? E.g. !mite log 1h acme website / development: checkout flow")
            .await?;
        return Ok(None);
    }

    let projects = mite.projects(key).await?;
    let Some(project) = pick(message, &projects, project_query, "project").await? else {
        return Ok(None);
    };

    let mut description = project.label();
    let service_id = if service_query.is_empty() {
        None
    } else {
        let services = mite.services(key).await?;
        let Some(service) = pick(message, &services, service_query, "service").await? else {
            return Ok(None);
        };
        description.push_str(&format!(", {}", service.name));
        Some(service.id)
    };

    let entry = NewEntry {
        date_at: date,
        minutes,
        note: note.trim(),
        project_id: Some(project.id),
        service_id,
    };
    Ok(Some((entry, description)))
}

/// The one item matching the query. Otherwise replies with what's wrong and
/// returns `None`.
async fn pick<'a, T: Named>(
    message: &Message,
    items: &'a [T],
    query: &str,
    kind: &str,
) -> anyhow::Result<Option<&'a T>> {
    let matches = mite::find(items, query);
    match matches.as_slice() {
        [item] => Ok(Some(item)),
        [] => {
            message.reply(&format!("No active {kind} matches \"{query}\".")).await?;
            Ok(None)
        }
        _ => {
            let mut reply = format!("Several {kind}s match \"{query}\", which one?");
            for item in matches.iter().take(CANDIDATES) {
                reply.push_str(&format!("\n- {}", item.label()));
            }
            if matches.len() > CANDIDATES {
                reply.push_str(&format!("\n…and {} more", matches.len() - CANDIDATES));
            }
            message.reply(&reply).await?;
            Ok(None)
        }
    }
}

/// The day's entries for `!mite today` and `!today`.
pub fn section(entries: &[Entry], time_zone: &TimeZone) -> Section {
    if entries.is_empty() {
        return Section::text("Tracked: nothing yet.".to_owned());
    }

    let total: u32 = entries.iter().map(Entry::minutes).sum();
    let items: Vec<_> = entries
        .iter()
        .map(|entry| {
            let mut line = format!("{} {}", format_minutes(entry.minutes()), entry.describe());
            if let Some(tracking) = &entry.tracking {
                let since = tracking.since.to_zoned_datetime(time_zone.clone()).strftime("%H:%M");
                line.push_str(&format!(" (running since {since})"));
            }
            let note = Some(entry.note.clone()).filter(|note| !note.is_empty());
            (line, note)
        })
        .collect();
    Section::list(&format!("Tracked: {}", format_minutes(total)), &items)
}

/// Called whenever `user_id` does something visible to the bot. On the first
/// activity of a workday, warns them in the DM where they linked mite if a
/// timer seems to have been left running. Errors are logged rather than
/// returned, since this runs in the background.
pub async fn on_activity(client: Client, services: Services, user_id: &UserId) {
    if let Err(error) = check(&client, &services, user_id).await {
        warn!("Couldn't run the mite check for {user_id}: {error:#}");
    }
}

async fn check(client: &Client, services: &Services, user_id: &UserId) -> anyhow::Result<()> {
    let Some(mite) = &services.mite else {
        return Ok(());
    };
    let today = today(services);
    // Monday's check covers Friday, so don't use it up on the weekend.
    if is_weekend(today) {
        return Ok(());
    }

    // Runs for every message and receipt, so this has to come first.
    let Some(check) = services.db.claim_mite_check(user_id, &today.to_string())? else {
        return Ok(());
    };

    let Some(room) = joined_room(client, &check.room_id)? else {
        warn!(
            "Skipping the mite check for {user_id}: the bot is no longer in {}",
            check.room_id
        );
        return Ok(());
    };

    let text = match warning(mite, &check.api_key, today, &services.time_zone).await {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(()),
        Err(error) if error.is::<KeyRejected>() => {
            services.db.unlink_mite(user_id)?;
            format!("mite no longer accepts your API key, so I've unlinked your account. {LOGIN_HELP}")
        }
        Err(error) => return Err(error),
    };

    room.send(RoomMessageEventContent::notice_plain(text)).await?;
    info!("Sent a mite warning to {user_id}");
    Ok(())
}

async fn warning(mite: &Mite, key: &str, today: Date, time_zone: &TimeZone) -> anyhow::Result<Option<String>> {
    let running = match mite.running(key).await? {
        Some(timer) => Some(mite.entry(key, timer.id).await?),
        None => None,
    };
    let workday = previous_workday(today);
    let entries = mite.entries(key, workday).await?;
    Ok(overtime_warning(running.as_ref(), &entries, workday, today, time_zone))
}

/// A timer still running from an earlier day, or else a suspiciously long
/// previous workday, makes a warning.
fn overtime_warning(
    running: Option<&Entry>,
    workday_entries: &[Entry],
    workday: Date,
    today: Date,
    time_zone: &TimeZone,
) -> Option<String> {
    if let Some(entry) = running
        && let Some(tracking) = &entry.tracking
    {
        let since = tracking.since.to_zoned_datetime(time_zone.clone());
        if entry.date_at < today || since.date() < today {
            return Some(format!(
                "Your mite timer on {} has been running since {} and is at {}. \
                 Stop it with !mite stop and correct the entry in mite.",
                entry.describe(),
                since.strftime("%A %H:%M"),
                format_minutes(entry.minutes())
            ));
        }
    }

    let total: u32 = workday_entries.iter().map(Entry::minutes).sum();
    if total <= LONG_DAY_MINUTES {
        return None;
    }
    let longest = workday_entries.iter().max_by_key(|entry| entry.minutes())?;
    Some(format!(
        "You tracked {} in mite on {}. The longest entry is {} at {}. Did a timer run on? \
         If so, correct it in mite.",
        format_minutes(total),
        workday.strftime("%A"),
        longest.describe(),
        format_minutes(longest.minutes())
    ))
}

fn previous_workday(date: Date) -> Date {
    let mut day = date.yesterday().unwrap_or(date);
    while is_weekend(day) {
        day = day.yesterday().unwrap_or(day);
    }
    day
}

fn is_weekend(date: Date) -> bool {
    matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday)
}

fn today(services: &Services) -> Date {
    Timestamp::now().to_zoned_datetime(services.time_zone.clone()).date()
}

#[cfg(test)]
mod tests {
    use jiff::{civil::date, tz::TimeZone};

    use super::{overtime_warning, previous_workday, section};
    use crate::mite::{Entry, Tracking};

    fn entry(minutes: u32, project: &str, tracking_since: Option<&str>) -> Entry {
        Entry {
            id: 1,
            logged_minutes: if tracking_since.is_some() { 0 } else { minutes },
            date_at: date(2026, 12, 14),
            note: String::new(),
            customer_name: Some("Acme".into()),
            project_name: Some(project.into()),
            service_name: None,
            updated_at: "2026-12-14T10:00:00Z".parse().unwrap(),
            tracking: tracking_since.map(|since| Tracking {
                minutes,
                since: since.parse().unwrap(),
            }),
        }
    }

    #[test]
    fn previous_workday_skips_weekends() {
        // 2026-12-14 is a Monday.
        assert_eq!(previous_workday(date(2026, 12, 14)), date(2026, 12, 11));
        assert_eq!(previous_workday(date(2026, 12, 15)), date(2026, 12, 14));
        assert_eq!(previous_workday(date(2026, 12, 13)), date(2026, 12, 11));
    }

    #[test]
    fn warns_about_a_timer_running_since_an_earlier_day() {
        let zone = TimeZone::UTC;
        let running = entry(1150, "Website", Some("2026-12-14T14:03:00Z"));
        let warning = overtime_warning(Some(&running), &[], date(2026, 12, 14), date(2026, 12, 15), &zone).unwrap();
        assert!(
            warning.contains("Acme: Website has been running since Monday 14:03 and is at 19:10"),
            "{warning}"
        );

        let mut started_today = entry(30, "Website", Some("2026-12-14T09:00:00Z"));
        started_today.date_at = date(2026, 12, 14);
        assert_eq!(
            overtime_warning(Some(&started_today), &[], date(2026, 12, 11), date(2026, 12, 14), &zone),
            None
        );
    }

    #[test]
    fn warns_about_a_long_workday() {
        let zone = TimeZone::UTC;
        let (friday, monday) = (date(2026, 12, 11), date(2026, 12, 14));

        let normal = [entry(300, "Website", None), entry(300, "App", None)];
        assert_eq!(
            overtime_warning(None, &normal, friday, monday, &zone),
            None,
            "10 hours is fine"
        );

        let long = [entry(260, "Website", None), entry(545, "App", None)];
        let warning = overtime_warning(None, &long, friday, monday, &zone).unwrap();
        assert!(warning.contains("13:25 in mite on Friday"), "{warning}");
        assert!(warning.contains("Acme: App at 9:05"), "{warning}");
    }

    #[test]
    fn lists_entries_with_a_total() {
        let zone = TimeZone::UTC;
        let mut running = entry(20, "App", Some("2026-12-14T13:05:00Z"));
        running.note = "Login".into();
        let entries = [entry(75, "Website", None), running];
        assert_eq!(
            section(&entries, &zone).plain,
            "Tracked: 1:35\n- 1:15 Acme: Website\n- 0:20 Acme: App (running since 13:05)\n  Login"
        );
        assert_eq!(section(&[], &zone).plain, "Tracked: nothing yet.");
    }
}
