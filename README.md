# NoEvidence Discord Moderation Scanner Bot (Rust, regex-only)

This repository contains a Rust rewrite of the Discord moderation scanner bot (`serenity` + `tokio`) that scans messages authored by a target user across guilds the bot belongs to and flags potential violations using configurable regex rules from `detection_rules.json`.

## Setup
1. Create a bot application in the Discord Developer Portal and enable the **Message Content Intent**.
2. Invite the bot to servers where you want it to scan. Required permissions:
   - View Channels
   - Read Message History
   - Send Messages
   - (Optional) Manage Messages — required to delete other users' messages
3. Configure environment variables (or place them in a `.env` file):
   - `DISCORD_BOT_TOKEN` (or `TOKEN`): your Discord bot token (**required**)
   - `BOT_PREFIX`: command prefix (default: `$`)
   - `DETECTION_RULES_PATH`: path to `detection_rules.json` (default: `detection_rules.json`)
   - `SCAN_LIMIT_PER_CHANNEL`: positive integer to cap messages scanned per channel (default: full history)
   - `CHANNEL_DELAY`: seconds to wait between channels (default: `0.8`)
   - `DELETE_DELAY`: seconds to wait between deletions (default: `0.2`)
   - `KEEP_ALIVE_PORT` / `PORT`: starts an optional HTTP health server (`GET /` and `GET /health` -> `Running!`)
   - `KEEP_ALIVE_ENABLED`: set to `true` or `1` to run the keep-alive server on port `8080`

## Commands (default prefix: `$`)
- `$scan <user_id>` — Scans all guilds the bot is in for messages authored by `<user_id>` (raw ID or mention) that match `detection_rules.json` (server only).
- `$confirm_delete DELETE ALL` — Deletes matching messages from your last scan where the bot has permission (server only).
- `$export_scan` — Exports your last scan results as `scan_export.json` via DM (server only).
- `$ping` — Replies with gateway latency and caller info.
- `$help` — Lists available commands.

## Build, test & run

```bash
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
cargo run --release
```

## Repository layout
- `src/main.rs` — Binary entrypoint, signal handling, graceful shutdown
- `src/config.rs` — Environment configuration and validation
- `src/rules.rs` — `detection_rules.json` loader, regex compilation, UTF-8-safe snippet truncation
- `src/scanner.rs` — Guild/channel scanning, oldest-first pagination, permission checks, deletion, JSON export, message splitting
- `src/handler.rs` — Serenity event handler and command dispatch
- `src/keep_alive.rs` — Optional async HTTP/1.1 health-check server
- `tests/bot_tests.rs` — Unit/integration tests
- `detection_rules.json` — Regex detection rules (invalid JSON escapes fixed)

## Notes & safety
- Uses an **official Discord bot account only** (the incomplete `main-selfbot.py` user-account selfbot was intentionally not ported, since automating user accounts violates Discord's Terms of Service).
- Respects Discord permissions and handles `403 Forbidden`, rate limits, and Discord's 2000-character message limit safely.
- Legacy Python files (`bot/main.py`, `keep_alive.py`, `main-selfbot.py`, `requirements.txt`, `runtime.txt`) are left intact for reference.
