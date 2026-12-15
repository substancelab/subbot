use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use anyhow::Context;
use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, UserId};
use rusqlite::{Connection, OptionalExtension, params};

/// Schema migrations, applied in order. `PRAGMA user_version` records how many
/// have run, so only append to this list; never edit an existing entry.
const MIGRATIONS: &[&str] = &["CREATE TABLE users (
        user_id TEXT PRIMARY KEY NOT NULL,
        registered_at INTEGER NOT NULL
    )"];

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
