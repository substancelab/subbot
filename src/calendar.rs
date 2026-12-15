//! Reads Google Calendar through a service account with domain-wide
//! delegation: a Workspace admin lets the service account act as any user in
//! the domain, read-only for calendars.
//!
//! That key can read every calendar in the domain, so callers must only ever
//! read the calendar of the user whose email has been verified (see
//! `Db::google_email`).
//!
//! See <https://developers.google.com/identity/protocols/oauth2/service-account>.

use std::time::Duration;

use anyhow::{Context, bail};
use jiff::{
    Timestamp,
    civil::{Date, Time},
    tz::TimeZone,
};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize};

const SCOPE: &str = "https://www.googleapis.com/auth/calendar.readonly";

#[derive(Clone)]
pub struct Calendar {
    http: reqwest::Client,
    client_email: String,
    token_uri: String,
    key: EncodingKey,
}

/// The fields we need from a service account's JSON key file.
#[derive(Deserialize)]
struct ServiceAccountKey {
    client_email: String,
    private_key: String,
    token_uri: String,
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'a str,
    /// The user to act as.
    sub: &'a str,
    scope: &'a str,
    aud: &'a str,
    iat: i64,
    exp: i64,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Deserialize)]
struct Events {
    #[serde(default)]
    items: Vec<ApiEvent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiEvent {
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    event_type: Option<String>,
    start: EventTime,
    end: EventTime,
    #[serde(default)]
    attendees: Vec<Attendee>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventTime {
    /// Set for timed events, as RFC 3339.
    date_time: Option<Timestamp>,
    /// Set for all-day events.
    date: Option<Date>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attendee {
    #[serde(default, rename = "self")]
    is_self: bool,
    #[serde(default)]
    response_status: Option<String>,
}

pub struct Event {
    pub summary: String,
    /// `None` for all-day events.
    pub times: Option<(Time, Time)>,
    pub tentative: bool,
}

impl Calendar {
    /// `key` is the contents of the service account's JSON key file, either as
    /// is or base64-encoded. Base64 is for places like systemd environment
    /// files, which can't hold multi-line values and strip backslashes.
    pub fn from_key(key: &str) -> anyhow::Result<Self> {
        let key = key.trim();
        let json = if key.starts_with('{') {
            key.to_owned()
        } else {
            use base64::Engine as _;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(key)
                .context("The service account key is neither JSON nor base64-encoded JSON")?;
            String::from_utf8(bytes).context("The base64-encoded service account key isn't text")?
        };
        let key: ServiceAccountKey =
            serde_json::from_str(&json).context("The service account key isn't a valid service account JSON key")?;
        let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;

        Ok(Self {
            http,
            client_email: key.client_email,
            token_uri: key.token_uri,
            key: EncodingKey::from_rsa_pem(key.private_key.as_bytes())
                .context("Couldn't read the service account's private key")?,
        })
    }

    /// The user's events on `date`, in time order. Declined and canceled
    /// events, and working-location markers, are left out.
    pub async fn events(&self, email: &str, date: Date, time_zone: &TimeZone) -> anyhow::Result<Vec<Event>> {
        let token = self.access_token(email).await?;

        let start = date.to_zoned_datetime(time_zone.clone())?;
        let end = date.tomorrow()?.to_zoned_datetime(time_zone.clone())?;
        let time_zone_name = time_zone.iana_name().unwrap_or("UTC");

        let events: Events = self
            .http
            .get("https://www.googleapis.com/calendar/v3/calendars/primary/events")
            .bearer_auth(token)
            .query(&[
                ("timeMin", start.timestamp().to_string().as_str()),
                ("timeMax", end.timestamp().to_string().as_str()),
                ("timeZone", time_zone_name),
                // Expand recurring events into their occurrences.
                ("singleEvents", "true"),
                ("orderBy", "startTime"),
                ("maxResults", "100"),
            ])
            .send()
            .await?
            .error_for_status()
            .context("Couldn't read the calendar")?
            .json()
            .await?;

        Ok(events
            .items
            .into_iter()
            .filter_map(|event| event.into_event(time_zone))
            .collect())
    }

    /// Exchanges a signed assertion for a token that acts as `email`.
    async fn access_token(&self, email: &str) -> anyhow::Result<String> {
        let now = Timestamp::now().as_second();
        let claims = Claims {
            iss: &self.client_email,
            sub: email,
            scope: SCOPE,
            aud: &self.token_uri,
            iat: now,
            exp: now + 3600,
        };
        let assertion = jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.key)?;

        let response: TokenResponse = self
            .http
            .post(&self.token_uri)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion.as_str()),
            ])
            .send()
            .await?
            .json()
            .await
            .context("Couldn't read Google's token response")?;

        match (response.access_token, response.error.as_deref()) {
            (Some(token), _) => Ok(token),
            (None, Some("unauthorized_client")) => bail!(
                "Google refused to let the service account read calendars; \
                 has a Workspace admin set up domain-wide delegation for {SCOPE}?"
            ),
            (None, error) => bail!(
                "Google returned {}: {}",
                error.unwrap_or("an unknown error"),
                response.error_description.as_deref().unwrap_or("no description")
            ),
        }
    }
}

impl ApiEvent {
    fn into_event(self, time_zone: &TimeZone) -> Option<Event> {
        if self.status.as_deref() == Some("cancelled") {
            return None;
        }
        // "Working from home/office" markers aren't events.
        if self.event_type.as_deref() == Some("workingLocation") {
            return None;
        }
        let own_response = self
            .attendees
            .iter()
            .find(|attendee| attendee.is_self)
            .and_then(|attendee| attendee.response_status.as_deref());
        if own_response == Some("declined") {
            return None;
        }

        let times = match (self.start.date_time, self.end.date_time) {
            (Some(start), Some(end)) => Some((
                start.to_zoned_datetime(time_zone.clone()).time(),
                end.to_zoned_datetime(time_zone.clone()).time(),
            )),
            _ if self.start.date.is_some() => None,
            _ => return None,
        };

        Some(Event {
            summary: self
                .summary
                .filter(|summary| !summary.is_empty())
                .unwrap_or_else(|| "(No title)".to_owned()),
            times,
            tentative: own_response == Some("tentative") || self.status.as_deref() == Some("tentative"),
        })
    }
}

#[cfg(test)]
mod tests {
    use jiff::{civil::time, tz::TimeZone};

    use super::ApiEvent;

    fn parse(json: &str) -> Option<super::Event> {
        let event: ApiEvent = serde_json::from_str(json).unwrap();
        event.into_event(&TimeZone::get("Europe/Copenhagen").unwrap())
    }

    #[test]
    fn signs_assertions_with_the_service_account_key() {
        // A throwaway key generated for this test; it isn't used anywhere else.
        let calendar = super::Calendar::from_key(include_str!("../tests/fixtures/service-account.json")).unwrap();
        let claims = super::Claims {
            iss: &calendar.client_email,
            sub: "alice@example.org",
            scope: super::SCOPE,
            aud: &calendar.token_uri,
            iat: 0,
            exp: 3600,
        };
        let header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
        let token = jsonwebtoken::encode(&header, &claims, &calendar.key).unwrap();
        assert_eq!(token.split('.').count(), 3);
    }

    #[test]
    fn accepts_base64_encoded_keys() {
        use base64::Engine as _;
        let json = include_str!("../tests/fixtures/service-account.json");
        let encoded = base64::engine::general_purpose::STANDARD.encode(json);

        let calendar = super::Calendar::from_key(&encoded).unwrap();
        assert_eq!(calendar.client_email, "subbot-test@example.iam.gserviceaccount.com");
        assert!(super::Calendar::from_key("not a key").is_err());
    }

    #[test]
    fn timed_events_are_shown_in_local_time() {
        let event = parse(
            r#"{"summary": "Standup",
                "start": {"dateTime": "2026-12-15T08:30:00Z"},
                "end": {"dateTime": "2026-12-15T08:45:00Z"}}"#,
        )
        .unwrap();
        assert_eq!(event.summary, "Standup");
        assert_eq!(event.times, Some((time(9, 30, 0, 0), time(9, 45, 0, 0))));
    }

    #[test]
    fn all_day_events_have_no_times() {
        let event = parse(r#"{"summary": "Offsite", "start": {"date": "2026-12-15"}, "end": {"date": "2026-12-16"}}"#);
        assert_eq!(event.unwrap().times, None);
    }

    #[test]
    fn declined_canceled_and_location_events_are_skipped() {
        let times = r#""start": {"date": "2026-12-15"}, "end": {"date": "2026-12-16"}"#;
        assert!(parse(&format!(r#"{{"status": "cancelled", {times}}}"#)).is_none());
        assert!(parse(&format!(r#"{{"eventType": "workingLocation", {times}}}"#)).is_none());
        assert!(
            parse(&format!(
                r#"{{"attendees": [{{"self": true, "responseStatus": "declined"}}], {times}}}"#
            ))
            .is_none()
        );
        let tentative = parse(&format!(
            r#"{{"attendees": [{{"self": true, "responseStatus": "tentative"}}], {times}}}"#
        ));
        assert!(tentative.unwrap().tentative);
    }
}
