# AISwitching

[Tiếng Việt](README.vi.md) · [Architecture](docs/ARCHITECTURE.md) · [Changelog](CHANGELOG.md)

![AISwitching icon](assets/icon/aiswitching-128.png)

AISwitching is a native Windows desktop app for switching between your **Codex CLI**, **Claude Code** and **agy (Antigravity CLI)** accounts. Save a working login as a profile, then activate it from the window or system tray. You can also check quota, inspect local sessions and estimate usage costs.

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

## Save and switch accounts

If already signed in, select the tool and save the current account. Check the suggested name before saving. Otherwise:

| Tool | Sign in |
| --- | --- |
| Codex | Add an account using browser or device login, or run `codex login` and save the current account. File-based auth is required. If offered, use the backed-up conversion from `keyring`/`auto` to `file`, then sign in again if needed. |
| Claude Code | Add an account via `claude auth login`. If unavailable, follow the prompt to enter `/login` in the separate Claude console. |
| agy | Save the previous account **before** signing in again. Run `agy login` in a terminal, complete browser sign-in, then click **Save current account**. This changes the CLI's current account. |

**If agy cannot be saved:** The card checks the unified Windows Credential Manager store (when `antigravity-unified-session` exists), then the legacy Credential Manager entry, and finally local fallback token files. If an entry exists but cannot be parsed, it reports a read error rather than falling back to older local files. Check the full message in the save dialog. If an open session still shows the previous account, save your work and restart that session. A missing email alone does not indicate a failed sign-in.

The built-in Codex and Claude login flows use temporary configuration directories. Saving a new isolated login does not activate it. Use notes and color tags to distinguish profiles, then search, filter or sort by name, last use or remaining quota.

**API endpoints:** For Codex or Claude Code, save an existing endpoint configuration or add one manually. Verify the URL, model and key before switching. The CLI may send prompts and credentials to that server. Switching back to OAuth removes managed endpoint overrides; external environment variables may still take precedence.

Select **Switch** on a profile or use the tray menu. If activity is detected, cancel, switch and restart sessions yourself, or review the process list and confirm closure. Remaining processes may be forcibly stopped, losing unsaved work. If a PID cannot be verified, close the affected CLI yourself. Check the account in a **new** CLI session afterward.

## Monitor usage

- **Quota:** Check one profile or all eligible profiles. Scheduled checks are off by default; choose active accounts or all OAuth profiles every 5, 15, 30 or 60 minutes and set a low-quota alert. A failed check keeps the last good numbers and immediately marks them stale. Results also become stale after an hour or at reset. For an expired inactive profile, switch to it first. Yellow guidance means the active login needs attention; red indicates a check failure such as a network error, HTTP 429 or invalid output.
  - **agy:** Only the active login is checked. Hidden `agy usage --json` (20 s timeout) uses the real login so agy can renew it. AISwitching re-reads the unified/legacy store and saves changed credentials only for a verified match.
  - **Claude Code:** In Settings → Quota, `official_then_app` (default) uses credentials renewed by Claude Code first. The documented `auth status` only reports status. When no official refresh command is available and the active OAuth token is expired or has less than two minutes left, AISwitching can renew it during a manual or scheduled quota check. Inactive profiles and endpoint/API-key profiles are never renewed. Choose `official_only` to disable app renewal, or `off` to use only the saved snapshot. Explicitly saved settings are preserved.
  - Renewal backs up the credentials and account metadata with DPAPI. Use **Open backup folder** in Settings to find the backup. Claude Code does not share the app's lock, so concurrent renewal or a failed write can still require signing in again. If renewal fails, open Claude Code once; if prompted, sign in again before checking quota.
- **Tray:** Closing the window normally leaves the app running. Right-click the icon to inspect quota, switch profiles or exit. Configure startup, close behavior and notifications in Settings.
- **Sessions:** Filter by tool, status or text. Select a session to inspect the timeline, open its project, copy a supported resume command or export Markdown. Status is inferred, not proof of activity. Large logs may show only recent events; agy without a transcript may show only metadata. See [session formats](docs/SESSION_FORMATS.md).
- **Statistics:** Filter by tool, profile, model, project and inclusive local dates. Weeks start Monday. Refresh to index new log records. CSV/JSON exports under `%APPDATA%\AISwitching\stats-*` include profile names and project paths, not conversations. Edit API prices in Settings (USD per million tokens; longest model prefix wins). Missing prices produce blank CSV costs or JSON `null`. Estimates are **not** a subscription bill or server quota.

## Security and privacy

Windows DPAPI protects saved snapshots and transaction backups under `%APPDATA%\AISwitching`. This does **not** encrypt every file. Profile metadata, settings, statistics, CLI files and exports may be readable locally. Redaction can miss secrets. Never share your data folder, credentials or raw transcripts.

To move profiles, use encrypted vault export/import in Settings (`.aiswitch`, AES-256-GCM with PBKDF2-HMAC-SHA256). Choose a strong unique passphrase and keep it separate. Only import files you trust. See [security and reporting](SECURITY.md).

## Known limitations

Windows only. Only the supported CLI storage formats are managed. Updates to a CLI can change its login or log formats. A switch affects future reads of the live configuration; it cannot migrate a running session. Quota and statistics are estimates from different sources and may disagree.

## Read-only diagnostics

In PowerShell, run `.\aiswitching.exe --diagnose | Out-Host` to wait for the report from the GUI executable. It exits with code 0 without opening the app. The report lists file names, sizes and UTC modification times for Codex, Claude and agy, agy Credential Manager entry presence/sizes, the selected source store, parse status, and redacted emails (`a***@domain.com`). It never prints tokens, contacts remote services, or modifies sign-ins.

An empty `antigravity-unified-session` file is a marker, not proof of an active account. Local fallback token files are only used when neither Credential Manager entry is present and may belong to a previous account.

## FAQ and troubleshooting

**Why is the old account still active?** Restart the CLI, check its configuration directory and environment overrides, and verify Codex uses file storage. If the app cannot find a CLI, check `PATH` and restart AISwitching from the tray.

**Why is quota missing?** Endpoint profiles do not provide OAuth quota. Reauthenticate expired accounts through the official CLI. Allow backoff after rate limiting. AISwitching does not automatically switch when quota runs out.

**Why are statistics incomplete?** Local logs may lack token counts. Profile attribution uses switch history; sessions started before tracking may be unknown. To rebuild a damaged index, fully exit and remove only `%APPDATA%\AISwitching\stats_index.json`.

**What if switching fails?** Stop competing CLI writes. Inspect the log and backup folder from the status bar. If rollback failed, preserve backups and verify the live login before retrying. Deleting a profile does not revoke credentials at the provider.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for Windows tests, translations, provider adapters and synthetic fixtures.

License: TBD by the maintainer
