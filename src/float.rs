//! A read-only client for Float (float.com), the scheduling tool.
//!
//! Float has no per-user authorization: one API token reads the whole account,
//! so callers must only ever look up the person whose email has been verified
//! (see `Db::google_email`).
//!
//! See <https://developer.float.com/>.

use std::{
    collections::{HashMap, hash_map::Entry},
    time::Duration,
};

use anyhow::Context;
use jiff::civil::Date;
use serde::{Deserialize, de::DeserializeOwned};

const API: &str = "https://api.float.com/v3";

/// Float plus the time zone that decides what "today" is.
#[derive(Clone)]
pub struct Schedule {
    pub float: Float,
    pub time_zone: jiff::tz::TimeZone,
}

#[derive(Clone)]
pub struct Float {
    http: reqwest::Client,
    token: String,
}

#[derive(Deserialize)]
pub struct Person {
    pub people_id: u64,
}

/// An allocation of a person to a project, which Float's API calls a task.
#[derive(Deserialize)]
struct Task {
    project_id: u64,
    /// Hours per day.
    hours: f64,
    /// The project task's name, e.g. "Design".
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    /// `0` = draft, `1` = tentative, `2` = confirmed, `3` = complete,
    /// `4` = canceled.
    #[serde(default)]
    status: Option<i64>,
    start_date: Date,
    end_date: Date,
    /// The dates the person actually works on this allocation, after repeats,
    /// weekends, holidays and availability. Present with `expand=task_days`.
    #[serde(default)]
    task_days: Option<Vec<Date>>,
}

#[derive(Deserialize)]
struct TimeOff {
    timeoff_type_name: Option<String>,
    start_date: Date,
    end_date: Date,
    #[serde(default)]
    hours: Option<f64>,
    #[serde(default)]
    full_day: Option<i64>,
    #[serde(default)]
    people_ids: Vec<u64>,
    /// `-1` = declined, `1` = tentative, `2` = confirmed.
    #[serde(default)]
    status: Option<i64>,
}

#[derive(Deserialize)]
struct Project {
    name: String,
    client_id: Option<u64>,
}

#[derive(Deserialize)]
struct Client {
    name: String,
}

/// One person's schedule for one day.
pub struct Day {
    pub allocations: Vec<Allocation>,
    pub time_off: Vec<Absence>,
}

pub struct Allocation {
    pub client: Option<String>,
    pub project: String,
    pub task: Option<String>,
    pub notes: Option<String>,
    pub hours: f64,
    pub tentative: bool,
}

pub struct Absence {
    pub kind: String,
    /// `None` for a full day.
    pub hours: Option<f64>,
    pub tentative: bool,
}

impl Float {
    /// Float requires a User-Agent naming the application and giving a
    /// contact email.
    pub fn new(token: String, contact_email: &str) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(format!("subbot Matrix bot ({contact_email})"))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { http, token })
    }

    /// Finds the active Float person with this email address (matched
    /// case-insensitively by Float).
    pub async fn person_by_email(&self, email: &str) -> anyhow::Result<Option<Person>> {
        let people: Vec<Person> = self
            .get("/people", &[("email", email), ("active", "1"), ("fields", "people_id")])
            .await?;
        Ok(people.into_iter().next())
    }

    pub async fn day(&self, person: &Person, date: Date) -> anyhow::Result<Day> {
        let date_string = date.to_string();
        let people_id = person.people_id.to_string();
        let range = [("start_date", date_string.as_str()), ("end_date", date_string.as_str())];

        let tasks: Vec<Task> = self
            .get(
                "/tasks",
                &[
                    range[0],
                    range[1],
                    ("people_id", people_id.as_str()),
                    ("expand", "task_days"),
                    ("per-page", "200"),
                ],
            )
            .await?;

        // Time off can't be filtered by person, so fetch the day's time off
        // for everyone and pick out theirs.
        let time_off: Vec<TimeOff> = self
            .get("/timeoffs", &[range[0], range[1], ("per-page", "200")])
            .await?;

        let mut projects: HashMap<u64, (String, Option<String>)> = HashMap::new();
        let mut allocations = Vec::new();
        for task in tasks.into_iter().filter(|task| task.is_on(date)) {
            if let Entry::Vacant(entry) = projects.entry(task.project_id) {
                entry.insert(self.project(task.project_id).await?);
            }
            let (project, client) = projects[&task.project_id].clone();
            allocations.push(Allocation {
                client,
                project,
                task: task.name.filter(|name| !name.is_empty()),
                notes: task.notes.filter(|notes| !notes.is_empty()),
                hours: task.hours,
                tentative: task.status == Some(1),
            });
        }

        let time_off = time_off
            .into_iter()
            .filter(|entry| entry.people_ids.contains(&person.people_id) && entry.is_on(date))
            .map(|entry| Absence {
                kind: entry.timeoff_type_name.unwrap_or_else(|| "Time off".to_owned()),
                hours: if entry.full_day == Some(1) { None } else { entry.hours },
                tentative: entry.status == Some(1),
            })
            .collect();

        Ok(Day { allocations, time_off })
    }

    /// The project's name and its client's name, if it has a client.
    async fn project(&self, project_id: u64) -> anyhow::Result<(String, Option<String>)> {
        let project: Project = self.get(&format!("/projects/{project_id}"), &[]).await?;
        let client = match project.client_id.filter(|id| *id != 0) {
            Some(client_id) => Some(self.get::<Client>(&format!("/clients/{client_id}"), &[]).await?.name),
            None => None,
        };
        Ok((project.name, client))
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> anyhow::Result<T> {
        let response = self
            .http
            .get(format!("{API}{path}"))
            .query(query)
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
            .send()
            .await?
            .error_for_status()
            .with_context(|| format!("Float request to {path} failed"))?;
        Ok(response.json().await?)
    }
}

impl Task {
    fn is_on(&self, date: Date) -> bool {
        // Drafts aren't published to the person yet, and canceled work isn't
        // happening.
        if matches!(self.status, Some(0) | Some(4)) {
            return false;
        }
        match &self.task_days {
            Some(days) => days.contains(&date),
            None => self.start_date <= date && date <= self.end_date,
        }
    }
}

impl TimeOff {
    fn is_on(&self, date: Date) -> bool {
        self.status != Some(-1) && self.start_date <= date && date <= self.end_date
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::{Task, TimeOff};

    fn task(status: Option<i64>, task_days: Option<Vec<jiff::civil::Date>>) -> Task {
        Task {
            project_id: 1,
            hours: 8.0,
            name: None,
            notes: None,
            status,
            start_date: date(2026, 12, 14),
            end_date: date(2026, 12, 20),
            task_days,
        }
    }

    #[test]
    fn task_days_decide_when_present() {
        // A week-long allocation where the 19th and 20th are a weekend.
        let days = (14..=18).map(|day| date(2026, 12, day)).collect();
        let allocation = task(Some(2), Some(days));
        assert!(allocation.is_on(date(2026, 12, 15)));
        assert!(!allocation.is_on(date(2026, 12, 19)));
    }

    #[test]
    fn falls_back_to_the_date_range() {
        assert!(task(None, None).is_on(date(2026, 12, 20)));
        assert!(!task(None, None).is_on(date(2026, 12, 21)));
    }

    #[test]
    fn drafts_and_canceled_allocations_are_skipped() {
        assert!(!task(Some(0), None).is_on(date(2026, 12, 15)));
        assert!(!task(Some(4), None).is_on(date(2026, 12, 15)));
        assert!(task(Some(1), None).is_on(date(2026, 12, 15)));
    }

    #[test]
    fn declined_time_off_is_skipped() {
        let entry = |status| TimeOff {
            timeoff_type_name: Some("Vacation".into()),
            start_date: date(2026, 12, 14),
            end_date: date(2026, 12, 18),
            hours: None,
            full_day: Some(1),
            people_ids: vec![1],
            status,
        };
        assert!(entry(Some(2)).is_on(date(2026, 12, 15)));
        assert!(!entry(Some(-1)).is_on(date(2026, 12, 15)));
    }
}
