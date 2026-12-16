use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use anyhow::Context;
use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, UserId};
use rusqlite::{Connection, OptionalExtension, params};

/// Schema migrations, applied in order. `PRAGMA user_version` records how many
/// have run, so only append to this list; never edit an existing entry.
const MIGRATIONS: &[&str] = &[
    "CREATE TABLE users (
        user_id TEXT PRIMARY KEY NOT NULL,
        registered_at INTEGER NOT NULL
    )",
    "CREATE TABLE github_accounts (
        user_id TEXT PRIMARY KEY NOT NULL REFERENCES users (user_id) ON DELETE CASCADE,
        login TEXT NOT NULL,
        access_token TEXT NOT NULL,
        linked_at INTEGER NOT NULL
    )",
    "CREATE TABLE google_accounts (
        user_id TEXT PRIMARY KEY NOT NULL REFERENCES users (user_id) ON DELETE CASCADE,
        email TEXT NOT NULL,
        linked_at INTEGER NOT NULL
    )",
    "CREATE TABLE morning_greetings (
        user_id TEXT PRIMARY KEY NOT NULL REFERENCES users (user_id) ON DELETE CASCADE,
        room_id TEXT NOT NULL,
        last_greeted TEXT NOT NULL
    )",
    "CREATE TABLE mite_accounts (
        user_id TEXT PRIMARY KEY NOT NULL REFERENCES users (user_id) ON DELETE CASCADE,
        mite_user_id INTEGER NOT NULL,
        name TEXT NOT NULL,
        api_key TEXT NOT NULL,
        room_id TEXT NOT NULL,
        last_checked TEXT NOT NULL,
        linked_at INTEGER NOT NULL
    )",
];

/// The bot's own data, separate from the SDK's key store. Users are keyed by
/// their Matrix user ID (`@name:server`), which the homeserver vouches for.
#[derive(Clone)]
pub struct Db {
    connection: Arc<Mutex<Connection>>,
}

pub struct User {
    /// Milliseconds since the Unix epoch.
    pub registered_at: i64,
}

pub struct GitHubAccount {
    pub login: String,
    pub access_token: String,
}

pub struct MiteAccount {
    /// The user's name in mite.
    pub name: String,
    pub api_key: String,
}

/// Where to send the daily mite check, and the key to run it with.
pub struct MiteCheck {
    pub room_id: String,
    pub api_key: String,
}

impl Db {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let connection = Connection::open(path).with_context(|| format!("Couldn't open {}", path.display()))?;
        Self::migrate(connection)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> anyhow::Result<Self> {
        Self::migrate(Connection::open_in_memory()?)
    }

    fn migrate(mut connection: Connection) -> anyhow::Result<Self> {
        // So tables referencing `users` with `ON DELETE CASCADE` are cleaned up
        // when a user unregisters. SQLite has this off by default.
        connection.pragma_update(None, "foreign_keys", true)?;

        let version: usize = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let transaction = connection.transaction()?;
        for migration in MIGRATIONS.iter().skip(version) {
            transaction.execute_batch(migration)?;
        }
        transaction.pragma_update(None, "user_version", MIGRATIONS.len())?;
        transaction.commit()?;

        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
        })
    }

    fn connection(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding the lock can't leave SQLite half-written, so
        // a poisoned lock is safe to keep using.
        self.connection.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn find_user(&self, user_id: &UserId) -> anyhow::Result<Option<User>> {
        let user = self
            .connection()
            .query_row(
                "SELECT registered_at FROM users WHERE user_id = ?1",
                params![user_id.as_str()],
                |row| {
                    Ok(User {
                        registered_at: row.get(0)?,
                    })
                },
            )
            .optional()?;
        Ok(user)
    }

    /// Adds the user. Returns false if they were already registered.
    pub fn register_user(&self, user_id: &UserId) -> anyhow::Result<bool> {
        let now: i64 = MilliSecondsSinceUnixEpoch::now().get().into();
        let inserted = self.connection().execute(
            "INSERT INTO users (user_id, registered_at) VALUES (?1, ?2) ON CONFLICT (user_id) DO NOTHING",
            params![user_id.as_str(), now],
        )?;
        Ok(inserted == 1)
    }

    /// Deletes the user and, through `ON DELETE CASCADE`, everything stored
    /// about them. Returns false if they weren't registered.
    pub fn unregister_user(&self, user_id: &UserId) -> anyhow::Result<bool> {
        let deleted = self
            .connection()
            .execute("DELETE FROM users WHERE user_id = ?1", params![user_id.as_str()])?;
        Ok(deleted == 1)
    }

    pub fn github_account(&self, user_id: &UserId) -> anyhow::Result<Option<GitHubAccount>> {
        let account = self
            .connection()
            .query_row(
                "SELECT login, access_token FROM github_accounts WHERE user_id = ?1",
                params![user_id.as_str()],
                |row| {
                    Ok(GitHubAccount {
                        login: row.get(0)?,
                        access_token: row.get(1)?,
                    })
                },
            )
            .optional()?;
        Ok(account)
    }

    /// Links the user to a GitHub account, replacing any earlier link. The
    /// user must be registered.
    pub fn link_github(&self, user_id: &UserId, login: &str, access_token: &str) -> anyhow::Result<()> {
        let now: i64 = MilliSecondsSinceUnixEpoch::now().get().into();
        self.connection().execute(
            "INSERT INTO github_accounts (user_id, login, access_token, linked_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (user_id) DO UPDATE SET login = ?2, access_token = ?3, linked_at = ?4",
            params![user_id.as_str(), login, access_token, now],
        )?;
        Ok(())
    }

    /// Returns false if the user had no linked account.
    pub fn unlink_github(&self, user_id: &UserId) -> anyhow::Result<bool> {
        let deleted = self.connection().execute(
            "DELETE FROM github_accounts WHERE user_id = ?1",
            params![user_id.as_str()],
        )?;
        Ok(deleted == 1)
    }

    /// The user's verified Google Workspace email address, if they've signed
    /// in with Google.
    pub fn google_email(&self, user_id: &UserId) -> anyhow::Result<Option<String>> {
        let email = self
            .connection()
            .query_row(
                "SELECT email FROM google_accounts WHERE user_id = ?1",
                params![user_id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(email)
    }

    /// Records the user's verified email address, replacing any earlier one.
    /// The user must be registered.
    pub fn link_google(&self, user_id: &UserId, email: &str) -> anyhow::Result<()> {
        let now: i64 = MilliSecondsSinceUnixEpoch::now().get().into();
        self.connection().execute(
            "INSERT INTO google_accounts (user_id, email, linked_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (user_id) DO UPDATE SET email = ?2, linked_at = ?3",
            params![user_id.as_str(), email, now],
        )?;
        Ok(())
    }

    /// Returns false if the user hadn't signed in with Google.
    pub fn unlink_google(&self, user_id: &UserId) -> anyhow::Result<bool> {
        let deleted = self.connection().execute(
            "DELETE FROM google_accounts WHERE user_id = ?1",
            params![user_id.as_str()],
        )?;
        Ok(deleted == 1)
    }

    /// Turns on morning greetings, sent to `room_id`. `today` (YYYY-MM-DD)
    /// counts as already greeted, so the first greeting comes the next day.
    pub fn enable_morning_greetings(&self, user_id: &UserId, room_id: &str, today: &str) -> anyhow::Result<()> {
        self.connection().execute(
            "INSERT INTO morning_greetings (user_id, room_id, last_greeted) VALUES (?1, ?2, ?3)
             ON CONFLICT (user_id) DO UPDATE SET room_id = ?2, last_greeted = ?3",
            params![user_id.as_str(), room_id, today],
        )?;
        Ok(())
    }

    /// Returns false if they weren't on.
    pub fn disable_morning_greetings(&self, user_id: &UserId) -> anyhow::Result<bool> {
        let deleted = self.connection().execute(
            "DELETE FROM morning_greetings WHERE user_id = ?1",
            params![user_id.as_str()],
        )?;
        Ok(deleted == 1)
    }

    /// The room morning greetings go to, if they're on.
    pub fn morning_greeting_room(&self, user_id: &UserId) -> anyhow::Result<Option<String>> {
        let room_id = self
            .connection()
            .query_row(
                "SELECT room_id FROM morning_greetings WHERE user_id = ?1",
                params![user_id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(room_id)
    }

    /// Marks the user as greeted on `today` (YYYY-MM-DD) and returns the room
    /// to greet them in, or `None` if greetings are off or they've already
    /// been greeted today. Checking and marking is one statement, so only one
    /// of several simultaneous triggers wins.
    pub fn claim_morning_greeting(&self, user_id: &UserId, today: &str) -> anyhow::Result<Option<String>> {
        let room_id = self
            .connection()
            .query_row(
                "UPDATE morning_greetings SET last_greeted = ?2
                 WHERE user_id = ?1 AND last_greeted < ?2
                 RETURNING room_id",
                params![user_id.as_str(), today],
                |row| row.get(0),
            )
            .optional()?;
        Ok(room_id)
    }

    pub fn mite_account(&self, user_id: &UserId) -> anyhow::Result<Option<MiteAccount>> {
        let account = self
            .connection()
            .query_row(
                "SELECT name, api_key FROM mite_accounts WHERE user_id = ?1",
                params![user_id.as_str()],
                |row| {
                    Ok(MiteAccount {
                        name: row.get(0)?,
                        api_key: row.get(1)?,
                    })
                },
            )
            .optional()?;
        Ok(account)
    }

    /// Links the user to a mite account, replacing any earlier link. The daily
    /// check goes to `room_id`, starting the day after `today` (YYYY-MM-DD).
    /// The user must be registered.
    pub fn link_mite(
        &self,
        user_id: &UserId,
        mite_user_id: u64,
        name: &str,
        api_key: &str,
        room_id: &str,
        today: &str,
    ) -> anyhow::Result<()> {
        let now: i64 = MilliSecondsSinceUnixEpoch::now().get().into();
        self.connection().execute(
            "INSERT INTO mite_accounts (user_id, mite_user_id, name, api_key, room_id, last_checked, linked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (user_id) DO UPDATE SET
                 mite_user_id = ?2, name = ?3, api_key = ?4, room_id = ?5, last_checked = ?6, linked_at = ?7",
            params![user_id.as_str(), mite_user_id, name, api_key, room_id, today, now],
        )?;
        Ok(())
    }

    /// Returns false if the user had no linked account.
    pub fn unlink_mite(&self, user_id: &UserId) -> anyhow::Result<bool> {
        let deleted = self.connection().execute(
            "DELETE FROM mite_accounts WHERE user_id = ?1",
            params![user_id.as_str()],
        )?;
        Ok(deleted == 1)
    }

    /// Marks the user's mite account as checked on `today` (YYYY-MM-DD), and
    /// returns what's needed to check it, or `None` if they haven't linked
    /// mite or were already checked today. Like `claim_morning_greeting`, this
    /// runs on every message and receipt, so it's one cheap statement.
    pub fn claim_mite_check(&self, user_id: &UserId, today: &str) -> anyhow::Result<Option<MiteCheck>> {
        let check = self
            .connection()
            .query_row(
                "UPDATE mite_accounts SET last_checked = ?2
                 WHERE user_id = ?1 AND last_checked < ?2
                 RETURNING room_id, api_key",
                params![user_id.as_str(), today],
                |row| {
                    Ok(MiteCheck {
                        room_id: row.get(0)?,
                        api_key: row.get(1)?,
                    })
                },
            )
            .optional()?;
        Ok(check)
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::user_id;

    use super::Db;

    #[test]
    fn registers_each_user_once() {
        let db = Db::open_in_memory().unwrap();
        let alice = user_id!("@alice:example.org");

        assert!(db.find_user(alice).unwrap().is_none());
        assert!(db.register_user(alice).unwrap());
        assert!(!db.register_user(alice).unwrap());
        assert!(db.find_user(alice).unwrap().is_some());
        assert!(db.find_user(user_id!("@bob:example.org")).unwrap().is_none());
    }

    #[test]
    fn unregistering_removes_the_user() {
        let db = Db::open_in_memory().unwrap();
        let alice = user_id!("@alice:example.org");

        assert!(!db.unregister_user(alice).unwrap());
        db.register_user(alice).unwrap();
        assert!(db.unregister_user(alice).unwrap());
        assert!(db.find_user(alice).unwrap().is_none());
        assert!(db.register_user(alice).unwrap());
    }

    #[test]
    fn github_accounts_are_deleted_with_the_user() {
        let db = Db::open_in_memory().unwrap();
        let alice = user_id!("@alice:example.org");

        assert!(
            db.link_github(alice, "alice", "token").is_err(),
            "unregistered users can't link"
        );
        db.register_user(alice).unwrap();
        db.link_github(alice, "alice", "token").unwrap();
        db.link_github(alice, "alice-work", "token2").unwrap();
        assert_eq!(db.github_account(alice).unwrap().unwrap().login, "alice-work");

        db.unregister_user(alice).unwrap();
        assert!(db.github_account(alice).unwrap().is_none());
    }

    #[test]
    fn google_accounts_are_deleted_with_the_user() {
        let db = Db::open_in_memory().unwrap();
        let alice = user_id!("@alice:example.org");

        assert!(
            db.link_google(alice, "alice@example.org").is_err(),
            "unregistered users can't link"
        );
        db.register_user(alice).unwrap();
        db.link_google(alice, "alice@example.org").unwrap();
        assert_eq!(db.google_email(alice).unwrap().as_deref(), Some("alice@example.org"));

        db.unregister_user(alice).unwrap();
        assert!(db.google_email(alice).unwrap().is_none());
    }

    #[test]
    fn morning_greetings_are_claimed_once_a_day() {
        let db = Db::open_in_memory().unwrap();
        let alice = user_id!("@alice:example.org");
        db.register_user(alice).unwrap();

        assert_eq!(
            db.claim_morning_greeting(alice, "2026-12-16").unwrap(),
            None,
            "off by default"
        );

        db.enable_morning_greetings(alice, "!dm:example.org", "2026-12-15")
            .unwrap();
        assert_eq!(
            db.claim_morning_greeting(alice, "2026-12-15").unwrap(),
            None,
            "not on the day it's turned on"
        );
        assert_eq!(
            db.claim_morning_greeting(alice, "2026-12-16").unwrap().as_deref(),
            Some("!dm:example.org")
        );
        assert_eq!(
            db.claim_morning_greeting(alice, "2026-12-16").unwrap(),
            None,
            "once a day"
        );

        assert!(db.disable_morning_greetings(alice).unwrap());
        assert_eq!(db.claim_morning_greeting(alice, "2026-12-17").unwrap(), None);

        db.enable_morning_greetings(alice, "!dm:example.org", "2026-12-17")
            .unwrap();
        db.unregister_user(alice).unwrap();
        assert_eq!(db.morning_greeting_room(alice).unwrap(), None, "deleted with the user");
    }

    #[test]
    fn mite_accounts_are_checked_once_a_day_and_deleted_with_the_user() {
        let db = Db::open_in_memory().unwrap();
        let alice = user_id!("@alice:example.org");

        assert!(
            db.link_mite(alice, 1, "Alice", "key", "!dm:example.org", "2026-12-15")
                .is_err(),
            "unregistered users can't link"
        );
        db.register_user(alice).unwrap();
        assert!(
            db.claim_mite_check(alice, "2026-12-16").unwrap().is_none(),
            "not linked"
        );

        db.link_mite(alice, 1, "Alice", "key", "!dm:example.org", "2026-12-15")
            .unwrap();
        assert_eq!(db.mite_account(alice).unwrap().unwrap().name, "Alice");
        assert!(
            db.claim_mite_check(alice, "2026-12-15").unwrap().is_none(),
            "not on the day of linking"
        );
        let check = db.claim_mite_check(alice, "2026-12-16").unwrap().unwrap();
        assert_eq!(
            (check.room_id.as_str(), check.api_key.as_str()),
            ("!dm:example.org", "key")
        );
        assert!(
            db.claim_mite_check(alice, "2026-12-16").unwrap().is_none(),
            "once a day"
        );

        assert!(db.unlink_mite(alice).unwrap());
        assert!(!db.unlink_mite(alice).unwrap());

        db.link_mite(alice, 1, "Alice", "key", "!dm:example.org", "2026-12-16")
            .unwrap();
        db.unregister_user(alice).unwrap();
        assert!(db.mite_account(alice).unwrap().is_none(), "deleted with the user");
    }

    #[test]
    fn migrations_are_idempotent() {
        let path = std::env::temp_dir().join(format!("subbot-test-{}.db", std::process::id()));
        Db::open(&path)
            .unwrap()
            .register_user(user_id!("@alice:example.org"))
            .unwrap();
        let reopened = Db::open(&path).unwrap();
        assert!(reopened.find_user(user_id!("@alice:example.org")).unwrap().is_some());
        std::fs::remove_file(path).unwrap();
    }
}
