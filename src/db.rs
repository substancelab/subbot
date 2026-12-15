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
