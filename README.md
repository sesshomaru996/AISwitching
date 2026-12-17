# AISwitching

[Tiếng Việt](README.vi.md) · [Architecture](docs/ARCHITECTURE.md) · [Changelog](CHANGELOG.md)

![AISwitching icon](assets/icon/aiswitching-128.png)

AISwitching is a native Windows desktop app for switching between your **Codex CLI**, **Claude Code** and **Antigravity (CLI: `agy`)** accounts. Save a working login as a profile, then activate it from the window or system tray. You can also check quota, inspect local sessions and estimate usage costs.

**Before switching:** save your work. AISwitching changes the credentials and configuration used by the CLI, not just a label in the app. Processes already running may keep the previous login. Profiles are not isolated workspaces.

```mermaid
flowchart LR
    A["Current CLI login"] --> C["Save as a profile"]
    B["Custom API endpoint"] --> C
    C --> D["Switch from the window or tray"]
    D --> E["Start a new CLI session"]
```

## Install on Windows

Use Windows 10/11 x64. Install the official CLIs you want to manage and make them available on `PATH`. AISwitching does not install them. To build from source, install Git and [Rust via rustup](https://rustup.rs/), then run in PowerShell:

```powershell
git clone https://github.com/sesshomaru996/AISwitching.git
cd AISwitching
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --release --locked
.\target\release\aiswitching.exe
```

Copy `aiswitching.exe` to a stable location before enabling startup with Windows. Icons and translations are embedded. Run it as the Windows user who owns the CLI logins.

**Language:** The default is **English**. Under **Settings → Language**, choose **English**, **Tiếng Việt** or **Auto (Windows language)**. Auto selects Vietnamese for a Vietnamese Windows user locale and English otherwise. Changes take effect immediately, including the title and tray menu. The choice is saved in `settings.json`. Existing log entries and CLI output are not rewritten.

## Account and endpoint checks

- **Antigravity**: quota checks prefer the plan reported by the CLI. If usage omits the plan, AISwitching reads the matched active CLI’s Antigravity tier from an empty ACP session without sending a prompt. The result is cached in memory for up to one hour. Cloud Code eligibility is not a Google AI subscription. Neither remaining quota nor eligible plans establish a subscription.
- **Codex / Claude → Check endpoint**: available in the endpoint form and on saved profiles outside privacy mode. Use only trusted URLs (HTTPS or loopback HTTP). The app sends the key to that URL to list models and compares with an anonymous request. No redirects or inference. A + indicates a partial list. Click a model to fill the form or change a saved profile. In-use profiles also update the local CLI settings. Use the copy button for the ID only. Overview checks the active endpoint’s model list without a key every five minutes while visible outside privacy mode. HTTP 401 indicates a responding server, not an invalid saved key.

## Start from Overview

- **Review local logins** checks the three configured CLI homes. Select new accounts to import. **Add account** offers supported CLI login, local capture, endpoints and backups. Explicitly saving OAuth logins can trigger a quota check even with scheduling off.
- **Settings → Local logins** defaults to **Detect & ask**. It checks for changes periodically and can synchronize an identified, matching login. **Auto import** also saves new identified OAuth logins after two stable reads, excluding known expired and stale fallback data. **Off** stops periodic detection.
- **In use** is the last observed matching login, distinct from **Last selected**. Logout does not delete a profile. **Details** shows origin, expiry, usage, pinning and grouping. **Archived → Details → Restore** reverses an archive; permanent deletion has no undo.
- **Ctrl+K** searches commands, accounts and sessions. Left-click the tray for compact quotas and switching, double-click to open, right-click for the full menu. Privacy mode masks labels, not stored files.
- **Sessions** offers live, project and history views with conversation, timeline, usage and details. Favorites, aliases, tags and archives leave the transcript intact. Configure notifications and quiet hours in Settings. In **Statistics**, select a period, calendar cell or session link to drill down; see [calculation details](docs/STATISTICS.md).
- **Sessions → Details → Open with profile** launches a new Codex or Claude terminal for a trusted project. Optionally set its default profile. Each terminal uses a separate config directory under instances, not a security sandbox. One such terminal per profile can be open at a time. Close the terminal before quitting so login files can be cleaned up. Logs, CLI-created backups and files from interrupted runs may remain. Antigravity does not support this mode.

## Save and switch accounts

If already signed in, select the tool and save the current account. Review the suggested identity before importing. Otherwise:

| Tool | Sign in |
| --- | --- |
| Codex | Add an account using browser or device login, or run `codex login` and save the current account. File-based auth is required. If offered, use the backed-up conversion from `keyring`/`auto` to `file`, then sign in again if needed. |
| Claude Code | Add an account via `claude auth login`. If unavailable, follow the prompt to enter `/login` in the separate Claude console. |
| Antigravity | Save the previous account **before** signing in again. Run `agy login` in a terminal, complete browser sign-in, then click **Save current account**. This changes the CLI's current account. |

**If Antigravity cannot be saved:** The card checks the unified Windows Credential Manager store (when `antigravity-unified-session` exists), then the legacy Credential Manager entry, and finally local fallback token files. If an entry exists but cannot be parsed, it reports a read error rather than falling back to older local files. Check the full message in the save dialog. If an open session still shows the previous account, save your work and restart that session. A missing email alone does not indicate a failed sign-in.

The built-in Codex and Claude login flows use temporary configuration directories. Saving a new isolated login does not activate it. Use notes and color tags to distinguish profiles, then search, filter or sort by name, last use or remaining quota.

**API endpoints:** For Codex or Claude Code, save an existing endpoint configuration or add one manually. Verify the URL, model and key before switching. The CLI may send prompts and credentials to that server. Switching back to OAuth removes managed endpoint overrides; external environment variables may still take precedence.

Select **Switch** on a profile or use the tray menu. If activity is detected, cancel, switch and restart sessions yourself, or review the process list and confirm closure. Remaining processes may be forcibly stopped, losing unsaved work. If a PID cannot be verified, close the affected CLI yourself. Check the account in a **new** CLI session afterward.

## Monitor usage

- **Quota:** Check a profile or the selected scope (active or all eligible OAuth accounts). Scheduled checks are off by default. Choose a base interval of 5, 15, 30 or 60 minutes. Adaptive mode uses that interval with the CLI running, 5 minutes when low, at least 30 minutes when idle and at least 60 minutes for standby profiles. It rechecks after a reset. Turn adaptive mode off for a fixed interval. Errors slow that profile; HTTP 429 pauses manual and automatic checks for that provider for at least 30 minutes, longer if the server requests it. Failed checks retain the last successful values marked stale. Values are also stale after an hour or at reset.
  - **History:** Account details show up to 512 readings per profile from the last 30 days of checks. A depletion estimate needs at least three recent readings spanning ten minutes, a known reset and a measurable decrease during this cycle. It is not a guarantee.
  - **Switching:** Smart suggestion is the default. A profile must have a fresh successful check and enough capacity in every comparable window. Check alternatives too: active-only scheduling does not refresh standby profiles. The low-quota threshold controls suggestions independently of notifications. Same-group matching is enabled by default. Manual mode suppresses suggestions. Ask mode requests confirmation. Automatic mode changes the **local CLI login for future sessions** only for explicitly selected source and target profiles with verified identities; it skips Antigravity, busy sessions and failed process checks. Use only your authorized accounts under the provider's terms.
  - **Antigravity:** Only the active login is checked. Hidden `agy usage --json` (20 s timeout) uses the real login so Antigravity can renew it. AISwitching re-reads the unified/legacy store and saves changed credentials only for a verified match.
  - **Claude Code:** In Settings → Quota, `official_then_app` (default) uses credentials renewed by Claude Code first. The documented `auth status` only reports status. When no official refresh command is available and the active OAuth token is expired or has less than two minutes left, AISwitching can renew it during a manual or scheduled quota check. Inactive profiles and endpoint/API-key profiles are never renewed. Choose `official_only` to disable app renewal, or `off` to use only the saved snapshot. Explicitly saved settings are preserved.
  - Renewal backs up the credentials and account metadata with DPAPI. Use **Open backup folder** in Settings to find the backup. Claude Code does not share the app's lock, so concurrent renewal or a failed write can still require signing in again. If renewal fails, open Claude Code once; if prompted, sign in again before checking quota.
- **Tray:** Closing the window normally leaves the app running. Right-click the icon to inspect quota, switch profiles or exit. Configure startup, close behavior and notifications in Settings.
- **Sessions:** Filter by tool, status or text. Select a session to inspect the timeline, open its project, copy a supported resume command or export Markdown. Status is inferred, not proof of activity. Large logs may show only recent events; Antigravity without a transcript may show only metadata. See [session formats](docs/SESSION_FORMATS.md).
- **Statistics:** Filter by tool, profile, model, project and inclusive local dates. Weeks start Monday. Refresh to index new log records. CSV/JSON exports under `%APPDATA%\AISwitching\stats-*` include profile names and project paths, not conversations. In **Settings → API prices**, refresh LiteLLM prices manually or enable daily updates. Select a catalog row to override only that model. Delete the override to restore normal pricing. For custom rates (USD per million tokens), the longest matching prefix wins. Missing prices produce blank CSV costs or JSON `null`. Estimates are **not** a subscription bill or server quota.

## Remote access

Enable **Remote access** on the desktop. The default IPv4 listener is **0.0.0.0:8787**. Use the displayed **LAN** or **Tailscale** address, not 0.0.0.0. After Tailscale connects, the desktop refreshes its address list within about 30 seconds. Windows Firewall must allow the running executable on that network profile and Tailnet policy must permit TCP to the configured port. For local-only access bind to 127.0.0.1.

- **Pair:** select the address reachable from the phone, create a QR code, and scan it or enter the eight-digit code on the login page. QR, link and PIN share one use, five minutes and five attempts. A new code replaces the previous one. Token sign-in remains available. The browser cookie lasts 30 days; use Settings to sign out or regenerate the desktop token to invalidate all cookies.
- **Network:** a paired browser can run commands with desktop user privileges. HTTP does not encrypt LAN traffic. Prefer Tailscale or a trusted HTTPS reverse proxy preserving the Host header and streaming responses. Do not expose the port to the public Internet. Browser install and system notifications require HTTPS or localhost and browser support. In-page alerts work over HTTP; an open client is needed for events.
- **Chat:** Codex App Server, Claude Code stream-json and Antigravity ACP use the installed CLIs and their own session IDs. Reopening the same session resumes it, rather than selecting the newest file in a project. Use Live Terminal for interactive-only commands. Approval buttons answer the specific native request. Mid-turn steering is available on Codex when the current turn supports it. File input accepts up to four images or UTF-8 text files totaling 8 MiB.
- **Recovery:** a new run gets a reloadable link immediately. Closing the panel does not cancel the run. Sessions → Unlinked runs retains results without a native ID. An interrupted run is not replayed on restart. The desktop keeps a Windows DPAPI-protected recovery journal (remote-runs.dpapi, last 128 turns, bounded prompt and output excerpts, no attachment payloads); the provider's files remain the primary history. Browser drafts are tab-local, and pins and display preferences are local to that browser.

For verification run cargo test --locked. The optional cargo test --locked codex_real_cli_create_and_resume -- --ignored uses a local synthetic provider and an isolated CLI home. The three tests/remote_*.playwright.js files run through Playwright MCP from the repository root using fixture APIs, without submitting prompts to a real account.

## Security and privacy

Windows DPAPI protects saved snapshots and transaction backups under `%APPDATA%\AISwitching`. This does **not** encrypt every file. Profile metadata, settings, statistics, CLI files and exports may be readable locally. Redaction can miss secrets. Never share your data folder, credentials or raw transcripts.

To move profiles, use encrypted vault export/import in Settings (`.aiswitch`, AES-256-GCM with PBKDF2-HMAC-SHA256). Choose a strong unique passphrase and keep it separate. Only import files you trust. See [security and reporting](SECURITY.md).

## Known limitations

Windows only. Only the supported CLI storage formats are managed. Updates to a CLI can change its login or log formats. A switch affects future reads of the live configuration; it cannot migrate a running session. Quota and statistics are estimates from different sources and may disagree.

## Read-only diagnostics

In PowerShell, run `.\aiswitching.exe --diagnose | Out-Host` to wait for the report from the GUI executable. It exits with code 0 without opening the app. The report lists file names, sizes and UTC modification times for Codex, Claude and Antigravity, Antigravity Credential Manager entry presence/sizes, the selected source store, parse status, and redacted emails (`a***@domain.com`). It never prints tokens, contacts remote services, or modifies sign-ins.

An empty `antigravity-unified-session` file is a marker, not proof of an active account. Local fallback token files are only used when neither Credential Manager entry is present and may belong to a previous account.

## FAQ and troubleshooting

**Why is the old account still active?** Restart the CLI, check its configuration directory and environment overrides, and verify Codex uses file storage. If the app cannot find a CLI, check `PATH` and restart AISwitching from the tray.

**Why is quota missing?** Endpoint profiles do not provide OAuth quota. Reauthenticate expired accounts through the official CLI and refresh the saved profile. Scheduled checks pause on expiry until the profile changes. You can retry manually after signing in. A provider cooldown applies even to manual checks.

**Why are statistics incomplete?** Local logs may lack token counts. Profile attribution uses switch history; sessions started before tracking may be unknown. To rebuild a damaged index, fully exit and remove only `%APPDATA%\AISwitching\stats_index.json`.

**What if switching fails?** Stop competing CLI writes. Inspect the log and backup folder from the status bar. If rollback failed, preserve backups and verify the live login before retrying. Deleting a profile does not revoke credentials at the provider.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for Windows tests, translations, provider adapters and synthetic fixtures.

License: TBD by the maintainer
