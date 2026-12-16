//! A small client for mite (mite.de), the time tracking tool.
//!
//! Every call takes the user's own API key, which they paste in with
//! `!mite login`. A shared admin key could read and write everyone's entries,
//! but mite only lets a key start and stop its own owner's timer.
//!
//! See <https://mite.de/en/api/>.

use std::time::Duration;

use anyhow::{bail, ensure};
use jiff::{Timestamp, civil::Date};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

const USER_AGENT: &str = "subbot Matrix bot";

#[derive(Clone)]
pub struct Mite {
    http: reqwest::Client,
    /// E.g. `https://example.mite.de`.
    base_url: String,
}

/// The user an API key belongs to.
#[derive(Deserialize)]
pub struct Myself {
    pub id: u64,
    pub name: String,
}

#[derive(Clone, Deserialize)]
pub struct Entry {
    pub id: u64,
    /// Doesn't include the time a running timer has added since it started;
    /// see `Entry::minutes`.
    #[serde(rename = "minutes")]
    pub logged_minutes: u32,
    #[serde(deserialize_with = "lenient_date")]
    pub date_at: Date,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub note: String,
    pub customer_name: Option<String>,
    pub project_name: Option<String>,
    pub service_name: Option<String>,
    pub updated_at: Timestamp,
    /// Present only while the timer runs on this entry.
    pub tracking: Option<Tracking>,
}

#[derive(Clone, Deserialize)]
pub struct Tracking {
    pub minutes: u32,
    pub since: Timestamp,
}

#[derive(Deserialize)]
pub struct Project {
    pub id: u64,
    pub name: String,
    pub customer_name: Option<String>,
}

#[derive(Deserialize)]
pub struct Service {
    pub id: u64,
    pub name: String,
}

#[derive(Serialize)]
pub struct NewEntry<'a> {
    pub date_at: Date,
    pub minutes: u32,
    pub note: &'a str,
    pub project_id: Option<u64>,
    pub service_id: Option<u64>,
}

/// The entry a timer runs on, or ran on until it was stopped.
#[derive(Deserialize)]
pub struct TimerEntry {
    pub id: u64,
    pub minutes: u32,
}

/// What starting a timer did.
pub struct Started {
    /// The timer that was running on another entry, which mite stopped.
    pub stopped: Option<TimerEntry>,
}

#[derive(Deserialize)]
struct Tracker {
    tracking_time_entry: Option<TimerEntry>,
    stopped_time_entry: Option<TimerEntry>,
}

// mite wraps every object in a key named after its type.
#[derive(Deserialize)]
struct UserWrapper {
    user: Myself,
}
#[derive(Deserialize)]
struct EntryWrapper {
    time_entry: Entry,
}
#[derive(Deserialize)]
struct ProjectWrapper {
    project: Project,
}
#[derive(Deserialize)]
struct ServiceWrapper {
    service: Service,
}
#[derive(Deserialize)]
struct TrackerWrapper {
    tracker: Tracker,
}
#[derive(Serialize)]
struct NewEntryWrapper<'a> {
    time_entry: NewEntry<'a>,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

impl Mite {
    /// `account` is the subdomain of the mite account, e.g. `example` for
    /// `https://example.mite.de`.
    pub fn new(account: &str) -> anyhow::Result<Self> {
        ensure!(
            !account.is_empty() && account.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
            "MITE_ACCOUNT should be the subdomain of the mite account, e.g. example for https://example.mite.de"
        );
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            base_url: format!("https://{account}.mite.de"),
        })
    }

    pub async fn myself(&self, key: &str) -> anyhow::Result<Myself> {
        let wrapper: UserWrapper = self.send(key, self.request(Method::GET, "/myself.json")).await?;
        Ok(wrapper.user)
    }

    /// The key owner's entries on `date`.
    pub async fn entries(&self, key: &str, date: Date) -> anyhow::Result<Vec<Entry>> {
        let date = date.to_string();
        let request = self
            .request(Method::GET, "/time_entries.json")
            .query(&[("user_id", "current"), ("at", date.as_str())]);
        let entries: Vec<EntryWrapper> = self.send(key, request).await?;
        Ok(entries.into_iter().map(|wrapper| wrapper.time_entry).collect())
    }

    pub async fn entry(&self, key: &str, id: u64) -> anyhow::Result<Entry> {
        let path = format!("/time_entries/{id}.json");
        let wrapper: EntryWrapper = self.send(key, self.request(Method::GET, &path)).await?;
        Ok(wrapper.time_entry)
    }

    pub async fn create_entry(&self, key: &str, entry: NewEntry<'_>) -> anyhow::Result<Entry> {
        let request = self
            .request(Method::POST, "/time_entries.json")
            .json(&NewEntryWrapper { time_entry: entry });
        let wrapper: EntryWrapper = self.send(key, request).await?;
        Ok(wrapper.time_entry)
    }

    /// All active projects.
    pub async fn projects(&self, key: &str) -> anyhow::Result<Vec<Project>> {
        let projects: Vec<ProjectWrapper> = self.send(key, self.request(Method::GET, "/projects.json")).await?;
        Ok(projects.into_iter().map(|wrapper| wrapper.project).collect())
    }

    /// All active services.
    pub async fn services(&self, key: &str) -> anyhow::Result<Vec<Service>> {
        let services: Vec<ServiceWrapper> = self.send(key, self.request(Method::GET, "/services.json")).await?;
        Ok(services.into_iter().map(|wrapper| wrapper.service).collect())
    }

    /// The entry the key owner's timer is running on, if any.
    pub async fn running(&self, key: &str) -> anyhow::Result<Option<TimerEntry>> {
        let wrapper: TrackerWrapper = self.send(key, self.request(Method::GET, "/tracker.json")).await?;
        Ok(wrapper.tracker.tracking_time_entry)
    }

    /// Starts the timer on the entry. mite stops a timer running on another
    /// entry first, since each user has only one.
    pub async fn start(&self, key: &str, entry_id: u64) -> anyhow::Result<Started> {
        let path = format!("/tracker/{entry_id}.json");
        let wrapper: TrackerWrapper = self.send(key, self.request(Method::PATCH, &path)).await?;
        Ok(Started {
            stopped: wrapper.tracker.stopped_time_entry.filter(|entry| entry.id != entry_id),
        })
    }

    /// Stops the timer on the entry and returns its final state.
    pub async fn stop(&self, key: &str, entry_id: u64) -> anyhow::Result<Option<TimerEntry>> {
        let path = format!("/tracker/{entry_id}.json");
        let wrapper: TrackerWrapper = self.send(key, self.request(Method::DELETE, &path)).await?;
        Ok(wrapper.tracker.stopped_time_entry)
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http.request(method, format!("{}{path}", self.base_url))
    }

    async fn send<T: DeserializeOwned>(&self, key: &str, request: RequestBuilder) -> anyhow::Result<T> {
        let response = request.header("X-MiteApiKey", key).send().await?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            bail!(KeyRejected);
        }
        if status == StatusCode::LOCKED {
            bail!("that entry is locked in mite");
        }
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            match serde_json::from_str::<ErrorBody>(&text) {
                Ok(body) => bail!("mite says: {}", body.error),
                Err(_) => bail!("mite answered with HTTP {status}"),
            }
        }
        Ok(response.json().await?)
    }
}

impl Entry {
    /// Including the time a running timer has added.
    pub fn minutes(&self) -> u32 {
        self.tracking
            .as_ref()
            .map_or(self.logged_minutes, |tracking| tracking.minutes)
    }

    /// "Customer: Project, Service", leaving out what's missing.
    pub fn describe(&self) -> String {
        let mut text = match (&self.customer_name, &self.project_name) {
            (Some(customer), Some(project)) if !customer.is_empty() => format!("{customer}: {project}"),
            (_, Some(project)) => project.clone(),
            _ => "No project".to_owned(),
        };
        if let Some(service) = self.service_name.as_ref().filter(|service| !service.is_empty()) {
            text.push_str(&format!(", {service}"));
        }
        text
    }
}

/// Parses a date like `2015-09-12`, and also `2015-9-12`, which mite's
/// documentation shows in places.
fn lenient_date<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Date, D::Error> {
    let text = String::deserialize(deserializer)?;
    let parts: Vec<&str> = text.splitn(3, '-').collect();
    let date = match parts.as_slice() {
        [year, month, day] => match (year.parse(), month.parse(), day.parse()) {
            (Ok(year), Ok(month), Ok(day)) => Date::new(year, month, day).ok(),
            _ => None,
        },
        _ => None,
    };
    date.ok_or_else(|| serde::de::Error::custom(format!("invalid date {text:?}")))
}

fn null_as_empty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

/// The key doesn't work (anymore), e.g. because the user turned off API
/// access in mite. Commands should ask them to log in again.
#[derive(Debug)]
pub struct KeyRejected;

impl std::fmt::Display for KeyRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("mite rejected the API key")
    }
}

impl std::error::Error for KeyRejected {}

/// Something that can be picked by typing part of its name.
pub trait Named {
    fn name(&self) -> &str;
    /// The text shown in lists and searched by `find`.
    fn label(&self) -> String;
}

impl Named for Project {
    fn name(&self) -> &str {
        &self.name
    }

    fn label(&self) -> String {
        match self.customer_name.as_deref().filter(|customer| !customer.is_empty()) {
            Some(customer) => format!("{customer}: {}", self.name),
            None => self.name.clone(),
        }
    }
}

impl Named for Service {
    fn name(&self) -> &str {
        &self.name
    }

    fn label(&self) -> String {
        self.name.clone()
    }
}

/// Finds the items whose label contains every word of the query, ignoring
/// case. If the query is exactly one item's name or label, that's the only
/// match, so a short name that's part of longer ones can still be picked.
pub fn find<'a, T: Named>(items: &'a [T], query: &str) -> Vec<&'a T> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let matches: Vec<&T> = items
        .iter()
        .filter(|item| {
            let label = item.label().to_lowercase();
            words.iter().all(|word| label.contains(word))
        })
        .collect();

    let exact: Vec<&T> = matches
        .iter()
        .copied()
        .filter(|item| item.name().to_lowercase() == query || item.label().to_lowercase() == query)
        .collect();
    if exact.len() == 1 { exact } else { matches }
}

/// Parses a duration like `1h30`, `1h 30m`, `1.5h`, `1,5h`, `2h`, `90m`,
/// `90min` or `1:30` into minutes. A bare number is rejected, because it's
/// unclear whether it means hours or minutes. Only durations from one minute
/// up to a day are accepted.
pub fn parse_duration(text: &str) -> Option<u32> {
    let text: String = text
        .to_lowercase()
        .replace(',', ".")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();

    let minutes = if let Some((hours, minutes)) = text.split_once(':') {
        if minutes.len() != 2 {
            return None;
        }
        let minutes: u32 = minutes.parse().ok()?;
        if minutes >= 60 {
            return None;
        }
        hours.parse::<u32>().ok()? * 60 + minutes
    } else if let Some((hours, rest)) = text.split_once('h') {
        let rest = rest
            .strip_suffix("min")
            .or_else(|| rest.strip_suffix('m'))
            .unwrap_or(rest);
        let minutes: u32 = if rest.is_empty() { 0 } else { rest.parse().ok()? };
        // "1.5h30" makes no sense.
        if minutes >= 60 || (hours.contains('.') && minutes > 0) {
            return None;
        }
        let hours: f64 = hours.parse().ok()?;
        if !hours.is_finite() || !(0.0..=24.0).contains(&hours) {
            return None;
        }
        (hours * 60.0).round() as u32 + minutes
    } else {
        let minutes = text.strip_suffix("min").or_else(|| text.strip_suffix('m'))?;
        minutes.parse().ok()?
    };

    (1..=24 * 60).contains(&minutes).then_some(minutes)
}

/// Splits a duration off the start of the text, which may be written as one
/// word (`1h30`) or two (`1h 30m`). Returns the minutes and the rest.
pub fn split_duration(text: &str) -> Option<(u32, &str)> {
    let text = text.trim_start();
    let mut words = text.split_whitespace();
    let first = words.next()?;
    let first_end = text.find(first)? + first.len();

    if let Some(second) = words.next() {
        let second_end = first_end + text[first_end..].find(second)? + second.len();
        if let Some(minutes) = parse_duration(&text[..second_end]) {
            return Some((minutes, text[second_end..].trim_start()));
        }
    }
    parse_duration(first).map(|minutes| (minutes, text[first_end..].trim_start()))
}

/// Minutes as `h:mm`, the way mite shows them.
pub fn format_minutes(minutes: u32) -> String {
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::{Entry, Project, Service, find, format_minutes, parse_duration, split_duration};

    #[test]
    fn parses_entries_as_mite_sends_them() {
        let json = r#"{"time_entry": {"id": 52324, "minutes": 185, "date_at": "2015-9-12", "note": null,
            "billable": true, "locked": false, "revenue": null, "hourly_rate": 0, "user_id": 211,
            "user_name": "Fridolin Frei", "project_id": null, "service_id": 243,
            "service_name": "Documentation", "created_at": "2015-09-13T18:54:45+02:00",
            "updated_at": "2015-09-13T18:54:45+02:00",
            "tracking": {"since": "2015-10-16T12:44:17+02:00", "minutes": 190}}}"#;
        let entry: Entry = serde_json::from_str::<super::EntryWrapper>(json).unwrap().time_entry;
        assert_eq!(entry.date_at, date(2015, 9, 12));
        assert_eq!(entry.note, "");
        assert_eq!(entry.minutes(), 190, "a running timer's minutes count");
        assert_eq!(entry.describe(), "No project, Documentation");
    }

    #[test]
    fn parses_durations() {
        for (text, minutes) in [
            ("1h30", 90),
            ("1h30m", 90),
            ("1h 30m", 90),
            ("1H30MIN", 90),
            ("2h", 120),
            ("1.5h", 90),
            ("1,5h", 90),
            ("0.25h", 15),
            ("90m", 90),
            ("90min", 90),
            ("1:30", 90),
            ("0:05", 5),
            ("24h", 1440),
        ] {
            assert_eq!(parse_duration(text), Some(minutes), "{text}");
        }

        for text in [
            "", "45", "h", "m", "0m", "0h", "1:3", "1:60", "1h60", "1.5h30", "-1h", "25h", "inf h", "1h30x", "acme",
        ] {
            assert_eq!(parse_duration(text), None, "{text}");
        }
    }

    #[test]
    fn splits_the_duration_off() {
        assert_eq!(split_duration("1h30 acme: note"), Some((90, "acme: note")));
        assert_eq!(split_duration("1h 30m acme"), Some((90, "acme")));
        assert_eq!(split_duration("  2h   acme website"), Some((120, "acme website")));
        assert_eq!(split_duration("45m"), Some((45, "")));
        assert_eq!(split_duration("acme 1h"), None);
        assert_eq!(split_duration(""), None);
    }

    #[test]
    fn formats_minutes() {
        assert_eq!(format_minutes(5), "0:05");
        assert_eq!(format_minutes(90), "1:30");
        assert_eq!(format_minutes(800), "13:20");
    }

    fn project(id: u64, customer: Option<&str>, name: &str) -> Project {
        Project {
            id,
            name: name.into(),
            customer_name: customer.map(Into::into),
        }
    }

    #[test]
    fn finds_projects_by_customer_and_name() {
        let projects = [
            project(1, Some("Acme"), "Website"),
            project(2, Some("Acme"), "App"),
            project(3, Some("Globex"), "Website"),
            project(4, None, "Internal"),
        ];
        let ids = |query| find(&projects, query).iter().map(|p| p.id).collect::<Vec<_>>();

        assert_eq!(ids("acme web"), [1]);
        assert_eq!(ids("WEBSITE globex"), [3]);
        assert_eq!(ids("website"), [1, 3]);
        assert_eq!(ids("acme"), [1, 2]);
        assert_eq!(ids("intern"), [4]);
        assert!(ids("nothing").is_empty());
    }

    #[test]
    fn an_exact_name_wins() {
        let services = [
            Service {
                id: 1,
                name: "Design".into(),
            },
            Service {
                id: 2,
                name: "Design review".into(),
            },
        ];
        let ids = |query| find(&services, query).iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids("design"), [1]);
        assert_eq!(ids("desi"), [1, 2]);
        assert_eq!(ids("review"), [2]);
    }
}
