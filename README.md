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
| `!github me` | Open issues and pull requests assigned to you |
| `!github logout` | Unlinks your GitHub account and deletes your token |

Lists show the 20 most recently updated items, with links to GitHub, and skip archived repositories. Each item is labelled `PR` or `Issue`.

### Access and privacy

- **What the bot can see.** When you approve access, the bot gets the `repo` permission, which covers everything your GitHub account can reach. GitHub has no read-only version of this permission, so it also allows changes. The bot only ever reads.
- **Organizations.** Some organizations block third-party apps. Their repositories are missing from your results until an organization owner approves subbot. GitHub lets you request approval when you log in, or later at <https://github.com/settings/applications>.
- **Your token.** The bot stores your token linked to your Matrix ID and uses it only for your own commands. `!github logout` and `!unregister` delete it.
- **Revoking access.** To also revoke the bot's access on GitHub, go to <https://github.com/settings/applications> and revoke subbot. If you revoke there first, the bot notices the next time you use a command and unlinks you.

## Running the bot

```bash
script/run [-d]
```

It needs Rust (see `.tool-versions`). Set these environment variables, for example in `mise.local.toml`, which is gitignored:

| Variable | |
|---|---|
| `MATRIX_HOMESERVER_URL` | The homeserver's client API, e.g. `https://matrix-client.matrix.org` |
| `MATRIX_USERNAME`, `MATRIX_PASSWORD` | The bot's account |
| `MATRIX_RECOVERY_KEY` | The account's recovery key, needed for encrypted rooms on a new device |
| `GITHUB_CLIENT_ID` | Enables the `!github` commands, see below |

The bot keeps its login, encryption keys and database in `data/`. Keep that folder private: it contains access tokens.

### Setting up the GitHub integration

1. Create an OAuth App on GitHub, under your organization's or your own **Settings → Developer settings → OAuth Apps**. The homepage and callback URLs aren't used; your repository's URL works for both.
2. Tick **Enable Device Flow**.
3. Set `GITHUB_CLIENT_ID` to the app's client ID and restart the bot. No client secret is needed.

Without `GITHUB_CLIENT_ID`, the bot runs normally and replies to `!github` that GitHub isn't set up.
