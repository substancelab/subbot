# subbot

A Matrix bot that answers chat commands in rooms and direct messages, including end-to-end encrypted ones. It's `@subbot:matrix.org`; invite it to a room or start a DM with it, and it joins automatically.

## Commands

| Command | What it does |
|---|---|
| `!ping [text]` | Replies with how long your message took to reach the bot |
| `!echo <text>` | Repeats the text |
| `!volunteer` | Picks a random member of the room |
| `!register` | Registers you with the bot so it can store data about you |
| `!unregister` | Unregisters you and deletes everything the bot has stored about you |
| `!github …` | Shows your GitHub pull requests, reviews and assignments, see below |
| `!google …` | Signs you in with your Google Workspace account, see below |
| `!today` | Shows today's calendar events and Float projects, see below |
| `!morning on\|off` | Sends you `!today` when you first show up on a weekday, see below |

## GitHub

Link your GitHub account, and the bot can list your pull requests and issues across every repository you have access to on GitHub, private ones included.

### Getting started

1. Start a direct message with `@subbot:matrix.org`. The GitHub commands only work in a DM, so other people never see your login code or your private repositories.
2. Send `!register`, if you haven't already.
3. Send `!github login`. The bot replies with a code.
4. Go to <https://github.com/login/device>, enter the code and approve access. The code is valid for 15 minutes.
5. The bot confirms in the DM once you're linked.

### Commands

| Command | What it does |
|---|---|
| `!github` | Shows which GitHub account you're linked to, and lists the commands |
| `!github login` | Links your GitHub account |
| `!github prs` | Your open pull requests |
| `!github reviews` | Open pull requests waiting for your review |
| `!github me` | Open issues and pull requests assigned to you, and unreviewed pull requests waiting for your review (or your team's) |
| `!github logout` | Unlinks your GitHub account and deletes your token |

Lists show the 20 most recently updated items, with links to GitHub, and skip archived repositories. Each item is labelled `PR` or `Issue`.

### Access and privacy

- **What the bot can see.** When you approve access, the bot gets the `repo` permission, which covers everything your GitHub account can reach. GitHub has no read-only version of this permission, so it also allows changes. The bot only ever reads.
- **Organizations.** Some organizations block third-party apps. Their repositories are missing from your results until an organization owner approves subbot. GitHub lets you request approval when you log in, or later at <https://github.com/settings/applications>.
- **Your token.** The bot stores your token linked to your Matrix ID and uses it only for your own commands. `!github logout` and `!unregister` delete it.
- **Revoking access.** To also revoke the bot's access on GitHub, go to <https://github.com/settings/applications> and revoke subbot. If you revoke there first, the bot notices the next time you use a command and unlinks you.

## Google

Signing in with your company Google Workspace account proves your work email address to the bot. `!today` uses that address to find your calendar and your Float profile.

1. Start a direct message with `@subbot:matrix.org` and send `!register`, if you haven't already.
2. Send `!google login`. The bot replies with a code.
3. Go to <https://www.google.com/device>, enter the code and sign in with your work account.
4. The bot confirms in the DM once you're signed in.

| Command | What it does |
|---|---|
| `!google` | Shows which email address you're signed in with, and lists the commands |
| `!google login` | Signs you in with your Google Workspace account |
| `!google logout` | Makes the bot forget your email address |

- **What the bot gets.** It only asks Google for your email address, and only accepts accounts in the company's Workspace domain. It stores the address, revokes its Google access straight away, and keeps no Google token.
- **DMs only.** The Google commands only work in a DM. Otherwise someone else in the room could enter your code with their own account.
- **Deleting it.** `!google logout` and `!unregister` delete the stored address.

## Today

`!today` shows your day: the events in your Google Calendar, and the projects you're assigned to in [Float](https://www.float.com/), with any time off.

1. Sign in with `!google login` first (see above). The bot finds your calendar and your Float profile by your verified work email address.
2. Send `!today` in a direct message with the bot.

```
Today, Tuesday 15 December

Calendar:
- All day Offsite
- 09:30–09:45 Standup
- 13:00–14:00 Acme review (tentative)

Projects:
- Off: Doctor
- Acme: Website, Frontend
  Checkout flow
- Internal (tentative)
```

- **What's shown.**
  - Calendar: events from your primary calendar. Declined and canceled events are left out, and so are working-location markers. Events you've answered "maybe" to are marked tentative.
  - Projects: tentative allocations and time off are marked as such. Draft, canceled and declined entries are left out, and so are weekends and holidays.
- **Email has to match.** If the bot can't find your Float profile, check that it uses the same email address as your Google account.
- **DMs only.** `!today` only works in a DM, because it shows meeting titles and client names.

### Morning greeting

Send `!morning on` in your DM with the bot, and it greets you there with your day the first time it sees you on a weekday. `!morning off` stops it, and `!morning` shows whether it's on.

- **What counts as showing up.** Sending a message or reading one (a read receipt) in any room the bot is in. Matrix.org doesn't share online status, so this is the closest signal there is. If you've hidden read receipts in your client, only messages count.
- **Once a day.** The first greeting comes the day after you turn it on. If you first show up after noon, it says "Good afternoon" instead.
- **Same requirements as `!today`.** You need to be signed in with `!google login`. If you leave the DM, the greeting turns itself off.

## Running the bot

```bash
script/run [-d]
```

The homeserver URL comes from `MATRIX_HOMESERVER_URL`, or from an argument after `-d`.

It needs Rust (see `.tool-versions`). Set these environment variables, for example in `mise.local.toml`, which is gitignored:

| Variable | |
|---|---|
| `MATRIX_HOMESERVER_URL` | The homeserver's client API, e.g. `https://matrix-client.matrix.org` |
| `MATRIX_USERNAME`, `MATRIX_PASSWORD` | The bot's account |
| `MATRIX_RECOVERY_KEY` | The account's recovery key, needed for encrypted rooms on a new device |
| `GITHUB_CLIENT_ID` | Enables the `!github` commands, see below |
| `GOOGLE_SERVICE_ACCOUNT_KEY` or `GOOGLE_SERVICE_ACCOUNT_KEY_FILE` | A Google service account's JSON key, inline (as JSON or base64-encoded JSON) or as a file path, so `!today` can show calendar events, see below |
| `FLOAT_API_TOKEN`, `FLOAT_CONTACT_EMAIL` | Let `!today` show Float projects, see below. Set both or neither. |
| `SUBBOT_TIMEZONE` | The time zone that decides what "today" is for `!today` and the morning greeting. Defaults to `Europe/Copenhagen`. |
| `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, `GOOGLE_WORKSPACE_DOMAIN` | Enable the `!google` commands, see below. Set all three or none. |

The bot keeps its login, encryption keys and database in `data/`. Keep that folder private: it contains access tokens.

### Deploying to Hatchbox

The bot runs as a worker process on a native Hatchbox cluster. Nothing is compiled on the server. Each push to `main` runs the **Build and deploy** workflow (`.github/workflows/deploy.yml`):

1. It checks formatting, runs clippy and runs the tests.
2. It builds a Linux binary for ARM (`aarch64`, the Hatchbox server's architecture) inside Ubuntu 22.04, so it runs on any server Hatchbox supports.
3. It publishes them as a GitHub pre-release tagged `build-<commit>`. Only the 10 newest are kept.
4. It deploys that commit to Hatchbox with [Hatchbox's deploy action](https://github.com/hatchboxio/github-hatchbox-deploy-action).

During the deploy, `.hatchbox/build` downloads the binary for the server's architecture from that release, checks its checksum and installs it as `bin/subbot`.

One-time setup:

1. **Turn off automatic deploys** on the Hatchbox app's Repository tab. CI starts deploys once the binaries exist; a deploy started by a push alone would find no build.
2. **GitHub secret:** add `HATCHBOX_DEPLOY_KEY` to the repository. The key is in the deploy URL on the Hatchbox app's Repository tab.
3. **Download token:** create a fine-grained GitHub token with read-only **Contents** access to this repository. Add it to the Hatchbox app as `SUBBOT_DOWNLOAD_TOKEN`.

In the app's settings on Hatchbox:

1. **Process:** one worker process with the command `bin/subbot`. Remove any process left over from the old Ruby bot.
2. **Environment variables:** everything from the table above that you use, plus:

   | Variable | Value |
   |---|---|
   | `SUBBOT_DATA_DIR` | A directory **outside** the release directories, e.g. `/home/deploy/subbot/data`. The bot's Matrix device, encryption keys and database live here, and they must survive deploys. |
   | `SUBBOT_DEVICE_NAME` | e.g. `subbot (production)` |
   | `GOOGLE_SERVICE_ACCOUNT_KEY` | The service account's JSON key, **base64-encoded** on one line: `base64 -i key.json \| tr -d '\n'`. Hatchbox can't upload files, and the raw JSON doesn't survive its systemd environment file, which can't hold multi-line values and strips backslashes. |

Things to know:

- **Deploying a commit by hand.** Run the **Build and deploy** workflow from GitHub's Actions tab. A deploy started from Hatchbox only works for commits CI has already built.
- **First start.** Production logs in as a new Matrix device with an empty database. It needs `MATRIX_RECOVERY_KEY` to cross-sign itself, and users have to `!register` and sign in again there.
- **Backups.** Back up `SUBBOT_DATA_DIR`. If it's lost, the bot logs in as a new device and has to recover its identity with the recovery key.
- **Only one bot.** Run one bot at a time. A local copy running against the same Matrix account answers every command too.

### Setting up the GitHub integration

1. Create an OAuth App on GitHub, under your organization's or your own **Settings → Developer settings → OAuth Apps**. The homepage and callback URLs aren't used; your repository's URL works for both.
2. Tick **Enable Device Flow**.
3. Set `GITHUB_CLIENT_ID` to the app's client ID and restart the bot. No client secret is needed.

Without `GITHUB_CLIENT_ID`, the bot runs normally and replies to `!github` that GitHub isn't set up.

### Setting up Google sign-in

1. In the [Google Cloud console](https://console.cloud.google.com/), create or pick a project that belongs to your Workspace organization.
2. Under **Google Auth Platform → Branding/Audience**, set up the consent screen with the user type **Internal**. Then only your Workspace accounts can sign in, and Google doesn't need to review the app.
3. Under **Clients**, create an OAuth client of type **TVs and Limited Input devices**.
4. Set `GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET` to the client's ID and secret, set `GOOGLE_WORKSPACE_DOMAIN` to your domain (e.g. `substancelab.com`), and restart the bot.

The bot also checks the domain itself, so a personal Google account is rejected even if the consent screen allows it.

### Setting up Float

1. As the Float account owner, copy the API token from **Account Settings → Integrations**. It can read and change everything in the Float account, so treat it like a password. The bot only reads.
2. Set `FLOAT_API_TOKEN` to the token, and `FLOAT_CONTACT_EMAIL` to an address Float can contact about the integration. Float requires one in every request.
3. Restart the bot. `!today` needs Google sign-in to be set up as well.

### Setting up Google Calendar

The bot reads calendars through a Google service account with domain-wide delegation. This needs a Workspace super admin.

1. In the same Google Cloud project as the sign-in client, enable the **Google Calendar API**.
2. Under **IAM & Admin → Service accounts**, create a service account and add a **JSON key**. Save the file outside the repository, or in the gitignored `secrets/` folder, e.g. `secrets/google-service-account.json`.
3. Copy the service account's **Client ID**: the long number on its details page, not its email address.
4. A super admin opens the [Admin console](https://admin.google.com/) → **Security → Access and data control → API controls → Manage domain-wide delegation**. There, they add that client ID with exactly this scope:
   ```
   https://www.googleapis.com/auth/calendar.readonly
   ```
5. Set `GOOGLE_SERVICE_ACCOUNT_KEY_FILE` to the key file's path, or put the file's contents into `GOOGLE_SERVICE_ACCOUNT_KEY` (base64-encode it first on Hatchbox, see [Deploying to Hatchbox](#deploying-to-hatchbox)), and restart the bot.

Delegation can take a few minutes to take effect. Until it does, `!today` shows that Google refused access to the calendar.

The key can read **every** calendar in the domain, so protect it like a password. The bot only ever reads the calendar of the person who sent `!today`, as proven by `!google login`.
