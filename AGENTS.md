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
- `GITHUB_CLIENT_ID`: the client ID of the GitHub OAuth App that `!github` uses. The app must have "Enable Device Flow" switched on. No client secret is needed. If this isn't set, the `!github` commands are disabled.
- `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, `GOOGLE_WORKSPACE_DOMAIN`: a Google OAuth client of type "TVs and Limited Input devices", and the Workspace domain allowed to sign in. Set all three or none; a partial set stops the bot at startup. If none are set, the `!google` commands are disabled.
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

### GitHub

`src/github.rs` is a small client for the GitHub API. `src/commands/github.rs` builds the `!github` commands on top of it.

- **Linking accounts.** Users link their own GitHub account with `!github login`, using the OAuth device flow: the bot posts a code, and the user enters it at github.com/login/device.
- **Background polling.** Waiting for approval can take minutes, so the polling runs in a spawned task. Event handlers must never block for that long.
- **Tokens.** Each user's token is stored in `github_accounts` with scope `repo`, which covers everything that user can reach on GitHub. Every query runs with the sender's own token.
- **Search queries.** They use `@me` rather than the stored login, so a renamed GitHub account keeps working.
- **Rejected tokens.** If GitHub rejects a token (HTTP 401, surfaced as `TokenRevoked`), the bot unlinks the account and asks the user to log in again.
- **DMs only.** `!github` only works in rooms with at most two members (joined or invited), because the login code and the private repo data are meant for the sender alone.

### Google

`src/google.rs` and `src/commands/google.rs` implement `!google login`, which proves a user's work email address. Features that look people up in company tools by email (e.g. Float) should get the address with `db.google_email(user_id)`, and nothing else. Email addresses users type in themselves are unverified.

- **Device flow.** This is the same flow as GitHub's, with Google's differences:
  - Polling needs the client secret.
  - "Still waiting" comes back as HTTP 428 or 403, so the token response body is parsed whatever the status.
  - The response field is `verification_url`, not `verification_uri`.
- **What's checked.** After approval, the bot reads `email`, `email_verified` and `hd` (the hosted domain) from the userinfo endpoint. It only accepts verified addresses whose `hd` matches `GOOGLE_WORKSPACE_DOMAIN`.
- **No tokens kept.** The token is revoked right after the userinfo call, which also revokes the refresh token Google always issues for devices. Only the lower-cased email is stored, in `google_accounts`.

Command helpers shared by all commands: `message.reply(text)` and `message.is_private()`. `is_private()` is true for rooms with at most two members (joined or invited).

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
