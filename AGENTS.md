# AGENTS.md

## Overview

A Matrix chat bot written in Rust using [`matrix-sdk`](https://docs.rs/matrix-sdk). It connects to a Matrix homeserver, joins rooms and DMs it's invited to, and responds to text commands, including in end-to-end encrypted rooms.

## Running the bot

```bash
script/run [-d] [homeserver_url]
```

`script/run` changes to the repo root and runs `cargo run --release`, passing its arguments through. If no homeserver URL is given, it uses `MATRIX_HOMESERVER_URL`. The bot is `@subbot:matrix.org`, whose client API is at `https://matrix-client.matrix.org`. `-d` turns on debug logging; `RUST_LOG` overrides the log filter entirely.

Environment variables (locally set in the `[env]` section of `mise.local.toml`, which is gitignored because it holds real credentials):

- `MATRIX_USERNAME`, `MATRIX_PASSWORD`: required, used only for the first login.
- `MATRIX_RECOVERY_KEY`: the account's recovery key. Needed only to restore the bot's cross-signing identity on a new device.
- `SUBBOT_DATA_DIR`: where the session and key store live. Defaults to `data/`.
- `SUBBOT_DEVICE_NAME`: the device's display name, shown in clients' session lists. Defaults to `subbot (<hostname>)`. The bot renames its device on startup if the name has changed.

## Development

```bash
cargo build
cargo test                # unit tests
cargo test duration       # run tests whose name matches "duration"
cargo clippy --all-targets
cargo fmt                 # max_width is 120, see rustfmt.toml
```

Tests cover pure logic only. To check behaviour end to end, run the bot and send commands in a room or DM it has joined.

## Architecture

- `src/main.rs` parses arguments and environment into `bot::Config`.
- `src/bot.rs` owns login, encryption setup, event handlers and the sync loop.
- `src/commands/` holds the commands and the registry.

### Encryption and the data directory

Element encrypts DMs by default and only sends message keys to devices that their owner has cross-signed. So the bot needs a persistent device with its own cross-signing identity. Most of the startup logic exists for this:

1. **Session.** The first run logs in with the password and saves the session to `data/session.json`. Later runs restore it, so the device ID and keys stay the same. Never log in again on every start: each new device loses the keys of the old one.
2. **Key store.** Encryption keys live in the SQLite store at `data/store`. If `data/` is lost, delete it completely; the bot then logs in as a new device.
3. **Cross-signing.** `EncryptionSettings::auto_enable_cross_signing` creates the account's cross-signing identity the first time. The server accepts that first upload without extra authentication.
4. **Recovery.** `setup_encryption` creates a recovery key once and logs it; it should be saved as `MATRIX_RECOVERY_KEY`. If the account already has a cross-signing identity but this device isn't signed (for example after `data/` was deleted), the bot uses `MATRIX_RECOVERY_KEY` to sign itself. Without the key it logs a warning, and encrypted rooms won't work.

`session.json` holds an access token and the store holds private keys, so `data/` is gitignored.

### Database

`src/db.rs` holds the bot's own data in `data/subbot.db` (SQLite, through the same `rusqlite` version `matrix-sdk` uses, so only one SQLite is linked). Handlers reach it through `message.db`.

- **Keys.** Users are keyed by their Matrix user ID (`event.sender`). Never use display names, which anyone can set to anything.
- **User data.** `!unregister` deletes the user's row, and it must delete everything stored about them. Foreign keys are switched on, so any new table holding per-user data needs `user_id TEXT NOT NULL REFERENCES users (user_id) ON DELETE CASCADE`.
- **Migrations.** `MIGRATIONS` lists the schema changes in order, and `PRAGMA user_version` records how many have run. To change the schema, append a new entry; never edit an existing one.
- **Locking.** Queries run synchronously behind a mutex. That's fine while they're tiny.

### Sync and dispatch

- The invite handler is registered before the first sync, so invites that arrived while the bot was offline are still accepted. Joins are retried with backoff.
- That first sync runs before the message handler is registered, so commands sent while the bot was offline are ignored.
- `on_message` gets messages that the SDK has already decrypted. It ignores everything except `m.text` messages from other users, then calls `commands::dispatch`.
- If a command returns an error, it's logged and the bot carries on. Sync errors are retried every 5 seconds, except a rejected access token, which stops the bot.

### Commands

Each command is a module in `src/commands/` with `pub async fn handle(message: Message) -> anyhow::Result<()>`. To add one, create the module, declare it in `src/commands/mod.rs` and add it to `COMMANDS`, a static registry of triggers and handlers:

- The first entry whose `trigger` the trimmed message body starts with handles the message.
- `Message::arguments(trigger)` returns the text after the trigger.
- Reply with `message.room.send(...)`, using `RoomMessageEventContent::notice_plain` or `notice_html`. For custom fields, use `send_raw` with JSON, as `ping` does with maubot's pong format.
- Both methods encrypt automatically in encrypted rooms.
- Pass user-supplied text through `escape_html` before putting it in a `formatted_body`.

`example.rb` is an untracked leftover from the old Ruby version of the bot. It's reference material only.
