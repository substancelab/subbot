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
- `FLOAT_API_TOKEN`, `FLOAT_CONTACT_EMAIL`: a Float API token, and the contact email Float requires in the User-Agent. Set both or neither; without them, `!today` leaves out Float projects.
- `GOOGLE_SERVICE_ACCOUNT_KEY` (the JSON itself, or the JSON base64-encoded; production must use base64, because systemd environment files mangle multi-line values and backslashes) or `GOOGLE_SERVICE_ACCOUNT_KEY_FILE` (a path to it), not both: a Google service account key with domain-wide delegation for `calendar.readonly`. Without it, `!today` leaves out calendar events. Real key files belong outside the repo or in the gitignored `secrets/`.
- `MITE_ACCOUNT`: the subdomain of the mite account (`example` for `https://example.mite.de`). If it isn't set, the `!mite` commands are disabled and `!today` leaves out tracked time. Each user links mite with their own API key, so there's no shared secret.
- `SUBBOT_TIMEZONE`: the IANA time zone that decides what "today" is for `!today` and the morning greeting. Defaults to `Europe/Copenhagen`. The time zone database is bundled into the binary (jiff's `tzdb-bundle-always`), so this works on systems without tzdata.
- `SUBBOT_DEVICE_NAME`: the device's display name, shown in clients' session lists. Defaults to `subbot (<hostname>)`. The bot renames its device on startup if the name has changed.

## Deployment

Production runs on a native Hatchbox cluster as a worker process with the command `bin/subbot`. The server compiles nothing.

`.github/workflows/deploy.yml` runs on each push to `main`:

1. fmt, clippy with `-D warnings`, and the tests
2. a release build for `aarch64` only, the production server's architecture (add `x86_64` to the matrix if that changes), inside an `ubuntu:22.04` container so the binary needs only Ubuntu 22.04's glibc
3. a pre-release tagged `build-<full sha>`, with assets `subbot-<arch>` and `subbot-<arch>.sha256`; only the newest 10 are kept
4. a deploy of that exact commit through `hatchboxio/github-hatchbox-deploy-action@v2`

`.hatchbox/build` downloads `subbot-$(uname -m)` from the `build-$REVISION` release, using `SUBBOT_DOWNLOAD_TOKEN`, checks it against the checksum file and installs it as `bin/subbot`. Hatchbox's auto-deploy on push must stay off, otherwise deploys race CI.

Warnings fail CI, so keep `cargo clippy --all-targets -- -D warnings` clean locally.

Some consequences for development:

- **Rust version.** `rust-toolchain.toml` pins it; bump it there.
- **SQLite.** It's bundled (`rusqlite` with `bundled`, which `matrix-sdk-sqlite` shares), so servers need no SQLite library.
- **Configuration** comes only from environment variables (`MATRIX_HOMESERVER_URL` included), because Hatchbox can't upload files.
- **The data directory.** `SUBBOT_DATA_DIR` must point outside the release directories.
- **Logs** go to stdout, without ANSI colors when it isn't a terminal.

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

`src/db.rs` holds the bot's own data in `data/subbot.db` (SQLite, through the same `rusqlite` version `matrix-sdk` uses, so only one SQLite is linked). Handlers reach it through `message.db`. All integrations are built once in `bot::services` (before login, so configuration errors show up immediately) and handed to the message handler as a single `Services` context.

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

### Float

`src/float.rs` is a read-only Float client, used by `!today` (`src/commands/today.rs`).

- **One token reads everything.** Float's API token reads the whole account. So the bot only ever looks up the person whose email the user proved with `!google login` (`db.google_email`). Never let users name another person or type in an email address.
- **Allocations.** Float's API calls them tasks. `/tasks` is filtered by `people_id` and the date, with `expand=task_days`. A task counts for today only if `task_days` contains today. That list accounts for repeats, weekends, holidays and availability. Draft (status 0) and canceled (4) allocations are skipped.
- **Time off.** `/timeoffs` can't be filtered by person, so the bot fetches everyone's time off for the day and keeps the entries whose `people_ids` include the user. Declined entries (status -1) are skipped. Repeating time off is only matched against its first occurrence's date range.
- **Project names.** Project and client names come from `/projects/{id}` and `/clients/{id}`, cached per request.
- **Rate limit.** Float allows 200 GET requests a minute for the whole company, and `!today` makes roughly 3 + 2 per project.

### Google Calendar

`src/calendar.rs` reads calendars for `!today` through a service account with domain-wide delegation.

- **Signing in as the user.** For each request, it signs a JWT with the service account's key: RS256, `sub` set to the user's verified email, scope `calendar.readonly`. It exchanges that for a one-hour token, then calls `events.list` on the user's `primary` calendar for today in `SUBBOT_TIMEZONE`, with `singleEvents=true` so recurring events come back as individual occurrences.
- **Same rule as Float.** The key reads every calendar in the domain, so only ever pass `db.google_email(sender)` as the user.
- **What's skipped.** Canceled events, events the user declined, and `workingLocation` markers.
- **Signing backend.** `jsonwebtoken` uses the `aws_lc_rs` backend, the same crypto library rustls already pulls in. The test in `calendar.rs` signs with `tests/fixtures/service-account.json`, a throwaway key that exists only for tests, so a broken backend setup fails the tests rather than production.

### mite

`src/mite.rs` is a client for mite, the time tracking tool. `src/commands/mite.rs` builds `!mite` on top of it: `login`, `logout`, `today`, `log`, `start` and `stop`.

- **Per-user API keys.** Users paste their own key with `!mite login <key>`; it's stored in `mite_accounts`. A shared admin key could read and write everyone's entries, but mite only lets a key start and stop its owner's timer.
- **Keeping the key secret.** `!mite` only works in DMs. The bot redacts the message containing the key (if it can't, it asks the user to delete it), and `commands::loggable` keeps the key out of the command log. Add any new command that takes a secret to `loggable`.
- **Rejected keys.** HTTP 401 is surfaced as `KeyRejected`; the bot then unlinks the account and asks the user to log in again.
- **Picking projects.** `!mite log 1h30 acme website / development: note`. A project matches if its "Customer: Project" label contains every word typed, ignoring case; an exact name wins. Ambiguous input gets a list of candidates instead of a guess.
- **Creating entries.** mite's response to creating an entry leaves out the customer and project names, so replies describe the entry from what was picked.
- **The daily check.** On the first activity of a weekday (the same trigger as the morning greeting, claimed once a day with `db.claim_mite_check`), the bot warns in the DM where the user logged in if a timer is still running from an earlier day, or if the previous workday has more than 10 hours tracked. It's on for everyone who links mite.

### Today

`src/commands/today.rs` fetches the calendar, Float and mite sections concurrently. Each one is left out when its integration isn't configured (mite also when the user hasn't linked it), and if one fails, it shows an error line without hiding the others. Calendar and Float need the user's `!google login` email; a user who has only linked mite still gets their tracked time.

### Morning greeting

`src/commands/morning.rs` holds `!morning on|off` and `on_activity`, which sends `today::summary` to the DM where the user turned it on, the first time they show up on a weekday.

- **Activity, not presence.** matrix.org has presence switched off, so "showing up" means any `m.room.message` (not just commands) or read receipt from the user in any room the bot is in. `bot::on_message` and `bot::on_receipt` spawn `commands::on_activity` for each, which runs the morning greeting and the mite check.
- **Once a day.** `db.claim_morning_greeting` checks and updates `last_greeted` in one `UPDATE … RETURNING`, so simultaneous messages and receipts send one greeting. It runs on every message and receipt, so it must stay cheap. Turning greetings on sets `last_greeted` to today, so the first greeting comes the next day.

### Sync and dispatch

- The invite handler is registered before the first sync, so invites that arrived while the bot was offline are still accepted. Joins are retried with backoff.
- That first sync runs before the message handler is registered, so commands sent while the bot was offline are ignored.
- `on_message` gets messages that the SDK has already decrypted. It reports every message from other users to the morning greeting, then ignores everything except `m.text` messages and calls `commands::dispatch`.
- If a command returns an error, it's logged and the bot carries on. Sync errors are retried every 5 seconds, except a rejected access token, which stops the bot.

### Commands

Each command is a module in `src/commands/` with `pub async fn handle(message: Message) -> anyhow::Result<()>`. To add one, create the module, declare it in `src/commands/mod.rs` and add it to `COMMANDS`, a static registry of triggers and handlers:

- The first entry whose `trigger` the trimmed message body starts with handles the message.
- `Message::arguments(trigger)` returns the text after the trigger.
- Reply with `message.room.send(...)`, using `RoomMessageEventContent::notice_plain` or `notice_html`. For custom fields, use `send_raw` with JSON, as `ping` does with maubot's pong format.
- Both methods encrypt automatically in encrypted rooms.
- Pass user-supplied text through `escape_html` before putting it in a `formatted_body`.

`example.rb` is an untracked leftover from the old Ruby version of the bot. It's reference material only.
