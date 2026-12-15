# AGENTS.md

## Overview

A Matrix chat bot written in Ruby using the `matrix_sdk` gem. It connects to a Matrix homeserver, joins invited rooms, and responds to text commands.

## Running the bot

```bash
script/run [-d] [homeserver_url]
```

`script/run` changes to the repo root and runs `bundle exec ruby bot.rb`, passing its arguments through. If no homeserver URL is given, it uses `MATRIX_HOMESERVER_URL`. The bot is `@subbot:matrix.org`, whose client API is at `https://matrix-client.matrix.org`.

`MATRIX_USERNAME` and `MATRIX_PASSWORD` must be set in the environment. Locally they come from the `[env]` section of `mise.local.toml`, which is gitignored because it holds real credentials. The `-d` flag enables debug logging and sets `Thread.abort_on_exception = true`.

The Ruby version is pinned in `.tool-versions`.

## Linting

```bash
bundle exec rubocop
```

## Architecture

`MatrixBot` (in `lib/matrix_bot.rb`) owns the sync loop and routes incoming `m.room.message` events to command handlers. On startup it does one empty sync to discard stale messages before entering the main loop.

Commands live in `lib/` as plain Ruby classes. `MatrixBot::COMMANDS` is the registry. Each command class must implement:

- `self.command` — the trigger string (e.g. `"!ping"`)
- `self.respond_to?(message_body)` — returns true if this command should handle the message
- `initialize(client)` — receives the `MatrixSdk::Client` instance
- `handle(message)` — processes the event and sends a reply

To add a new command: create a class in `lib/`, add it to `COMMANDS` in `lib/matrix_bot.rb`, and `require_relative` it there.

How dispatch works:

- Only `m.text` messages are routed. The body is stripped of surrounding whitespace before `respond_to?` sees it, but `handle` receives the raw event, so it reads `message.content[:body]` itself.
- The first matching class in `COMMANDS` wins, and a new instance is created for each message, so commands keep no state between messages.
- The class-level `respond_to?` overrides Ruby's `Object.respond_to?` on that class. Match against the message body only.
- If a handler raises, `on_message` logs the error and re-raises it. The sync loop then rescues it, sleeps for 5 seconds and keeps syncing.

How replies are sent:

- For plain text, use `room.send_notice` (see `Echo`).
- For rich replies, build the event hash (`body`, `format: "org.matrix.custom.html"`, `formatted_body`, `msgtype: "m.notice"`, `m.relates_to`) and send it with `client.api.send_message_event` (see `Ping` and `Volunteer`).

## Code style

RuboCop is configured with hash rockets (`{:key => value}`), double-quoted strings, trailing dots on multiline method chains, and consistent array/hash indentation. See `.rubocop.yml` for full config.
