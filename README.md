# AI Center

[Tiếng Việt](README.vi.md) · [Architecture](docs/ARCHITECTURE.md) · [Changelog](CHANGELOG.md)

![AI Center icon](assets/icon/aiswitching-128.png)

AI Center is a native Windows desktop app for switching between your **Codex CLI**, **Claude Code** and **Antigravity (CLI: `agy`)** accounts. Save a working login as a profile, then activate it from the window or system tray. You can also check quota, inspect local sessions and estimate usage costs.

**Before switching:** save your work. AI Center changes the credentials and configuration used by the CLI, not just a label in the app. Processes already running may keep the previous login. Profiles are not isolated workspaces.

```mermaid
flowchart LR
    A["Current CLI login"] --> C["Save as a profile"]
    B["Custom API endpoint"] --> C
    C --> D["Switch from the window or tray"]
    D --> E["Start a new CLI session"]
```

## Install on Windows

Use Windows 10/11 x64. Install the official CLIs you want to manage and make them available on `PATH`. AI Center does not install them. To build from source, install Git and [Rust via rustup](https://rustup.rs/), then run in PowerShell:

```powershell
git clone https://github.com/sesshomaru996/AISwitching.git
cd AISwitching
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --release --locked
.\target\release\ai-center.exe
```

Copy `ai-center.exe` to a stable location before enabling startup with Windows. Icons and translations are embedded. Run it as the Windows user who owns the CLI logins.

**Language:** The default is **English**. Under **Settings → General → Language**, choose **English**, **Tiếng Việt** or **Auto**. Auto selects Vietnamese for a Vietnamese Windows user locale and English otherwise. Changes take effect immediately, including the title and tray menu. The choice is saved in `settings.json`. Existing log entries and CLI output are not rewritten.

## Account and endpoint checks

- **Antigravity**: quota checks prefer the plan reported by the CLI. If usage omits the plan, AI Center reads the matched active CLI’s Antigravity tier from an empty ACP session without sending a prompt. The result is cached in memory for up to one hour. Cloud Code eligibility is not a Google AI subscription. Neither remaining quota nor eligible plans establish a subscription.
- **Codex / Claude → Check endpoint**: available in the endpoint form and on saved profiles outside privacy mode. Use only trusted URLs (HTTPS or loopback HTTP). The app sends the key to that URL to list models and compares with an anonymous request. No redirects or inference. A + indicates a partial list. Click a model to fill the form or change a saved profile. In-use profiles also update the local CLI settings. Use the copy button for the ID only. Quota checks the active endpoint’s model list without a key every five minutes while visible outside privacy mode. HTTP 401 indicates a responding server, not an invalid saved key.

**Provider health** in the Quota detail panel compares the latest quota result, last good reading, retry time, and separate anonymous and keyed catalog checks. The last 12 latency samples for each check type stay in memory. Only an explicit keyed check can verify catalog credentials. Remote shows the latest results, not keys. Settings → Data → MCP · Skills · Instructions lists user-level definitions, duplicate names and missing skill files without launching servers; Remote only shows counts. Project and plugin-specific definitions are not scanned.

## Desktop navigation

The left rail opens Quota, Sessions, Statistics, Remote access and Settings. Select an account in Quota to see details and the **More** menu. Use Alt+Left to go back. Settings → General includes privacy and compact spacing. Settings → Notifications controls alerts. Settings → Data opens the activity log, backups and API prices.

Statistics starts with seven days. Select total tokens, sessions or API equivalent to change the chart. The API value is an estimate, not a bill. Use Filter for account, model and project, and the menu beside Export CSV for JSON. The detail tab includes the previous-period chart, composition and insights.

## Start from Quota

**Quota** shows 5-hour and weekly allowances side by side. The seven-day axis marks weekly resets. For Antigravity, only enabled limits in the first group with buckets affect alerts, forecasts and switching. Other groups are shown for reference in account details. Check again to refresh older, ungrouped reports.

- **Quota → Import accounts on this PC** reads the current Codex, Claude Code and Antigravity logins once, without prompts. It adds or updates identified OAuth accounts, even if expired, and queues quota checks for added, updated and unchanged accounts, subject to provider pauses. Archived profiles stay archived. Stale fallback files and unknown identities are skipped. Use **Save current account** for API keys and endpoints.
- **Quota → Import accounts on this PC → Review local logins** checks the three configured CLI homes. Select new accounts to import. **Add account** offers supported CLI login, local capture, endpoints and backups. Explicitly saving OAuth logins can trigger a quota check even with scheduling off.
- **Settings → Accounts → Local logins** defaults to **Auto import** on new installations. Existing settings keep their detection choice (or **Detect & ask** if missing). Ignored or deleted logins stay skipped across restarts. Choose **Import anyway** to restore one. **Detect & ask** can synchronize a matching login without adding new accounts. **Auto import** also saves new identified OAuth logins after two stable reads, excluding known expired and stale fallback data. **Off** stops periodic detection.
- **In use** is the last observed matching login, distinct from **Last selected**. Logout does not delete a profile. **Details** shows origin, expiry, usage, pinning and grouping. **Archived → Details → Restore** reverses an archive; permanent deletion has no undo.
- **Ctrl+K** searches accounts, sessions, actions and pages. Use ↑/↓ to select, Enter to run or Esc to cancel. Left-click the tray for compact quotas and switching, double-click to open, right-click for the full menu. Privacy mode masks labels, not stored files.
- **Sessions** offers live, project and history views with conversation, timeline, usage and details. Favorites, aliases, tags and archives leave the transcript intact. Configure notifications and quiet hours in Settings. In **Statistics**, select a period, calendar cell or session link to drill down; see [calculation details](docs/STATISTICS.md).
- **Show WSL sessions** is off by default in Settings → General. Enable it to view and export recent conversations from running WSL distributions. Remote also lists these sessions. WSL sessions are read-only: no resume, project opening, prompts or terminals. Statistics does not index WSL logs.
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

Select **Switch** on a profile or use the tray menu. Switching is immediate by default. If your current OAuth login is unsaved, choose whether to save it first, switch without saving or cancel. The notice estimates how many open sessions still use the previous login. **Undo** restores the previous saved account for up to 60 seconds, unless you switch again for that tool or the live login changes.

Existing **Ask every time** settings move to immediate switching once. To restore the prompt, select **Settings → Accounts → Running processes when switching → Ask every time**. The close policy is unchanged. When prompted, you can cancel, restart sessions yourself or review and confirm closure. Remaining processes may be forcibly stopped, losing unsaved work. If a PID cannot be verified, close the affected CLI yourself. Check the account in a **new** CLI session afterward.

## Monitor usage

- **Quota:** Check one profile or use **Check all** for every eligible OAuth account. The active-only or all-OAuth scope applies to scheduled checks. Scheduled checks are off by default. Choose a base interval of 5, 15, 30 or 60 minutes. Adaptive mode uses that interval with the CLI running, 5 minutes when low, at least 30 minutes when idle and at least 60 minutes for standby profiles. It rechecks after a reset. Turn adaptive mode off for a fixed interval. Errors slow that profile; HTTP 429 pauses manual and automatic checks for that provider for at least 30 minutes, longer if the server requests it. Failed checks retain the last successful values marked stale. Values are also stale after an hour or at reset.
  - **History:** Account details show up to 512 readings per profile from the last 30 days of checks. A depletion estimate needs at least three recent readings spanning ten minutes, a known reset and a measurable decrease during this cycle. It is not a guarantee.
  - **Switching:** Smart suggestion is the default. A profile must have a fresh successful check and enough capacity in every comparable window. Check alternatives too: active-only scheduling does not refresh standby profiles. The low-quota threshold controls suggestions independently of notifications. Same-group matching is enabled by default. Manual mode suppresses suggestions. Ask mode requests confirmation. Automatic mode changes the **local CLI login for future sessions** only for explicitly selected source and target profiles with verified identities; it skips Antigravity, busy sessions and failed process checks. Use only your authorized accounts under the provider's terms.
  - **OAuth pool:** Open the provider’s switch suggestions in Quota or the selection preview in Remote Quota to see account eligibility, forecast risk when available, plan/window averages, upcoming resets in desktop time, and recent decisions since startup. Previewing does not switch accounts. Averages are percentages for comparable accounts, not combined capacity.
  - **Selection:** Balanced (default) ranks by the lowest remaining window, breaking ties by average. Smart reset prefers the earliest weekly reset, or the next enabled reset on profiles without a weekly window. Pace ranks by weekly percentage remaining per hour until reset. Missing timing data falls back to Balanced among unscored accounts. Priority uses the smallest rank first, Least used the highest average remaining, and Round robin the next eligible saved profile. Change the default strategy in Settings → Quota and schedule → Account routing rules or Remote Settings. On desktop, groups can override strategy, mode and threshold or mute low-quota notifications. Manual-only accounts stay out of routing; automatic switching still requires explicit desktop opt-in for both accounts.
  - **Antigravity:** The active login is checked with hidden `agy usage --json` (20 s timeout), so Antigravity can renew it. AI Center re-reads the unified/legacy store and saves changed credentials only for a verified match. Other saved accounts are checked the same way in a private temporary folder that is deleted afterwards, without touching the login in use. If a check ever changes the login in use, AI Center stops checking the other accounts and tells you.
  - **Claude Code:** In Settings → Accounts, `official_then_app` (default) uses credentials renewed by Claude Code first. The documented `auth status` only reports status. When no official refresh command is available and the active OAuth token is expired or has less than two minutes left, AI Center can renew it during a manual or scheduled quota check. The same expiry rule applies to inactive OAuth profiles, but renewal writes only to the vault. The app skips credentials shared with the live login, a CLI instance or another saved profile. Each profile gets one attempt per ten minutes, even after restart. After **Sign in again**, update that saved login before retrying. Endpoint/API-key profiles are never renewed. Choose `official_only` to disable app renewal, or `off` to use only the saved snapshot. Explicitly saved settings are preserved.
  - Renewal backs up the credentials and account metadata with DPAPI. Use **Open backup folder** in Settings → Data to find the backup. Claude Code does not share the app's lock, so concurrent renewal or a failed write can still require signing in again. If renewal fails, open Claude Code once; if prompted, sign in again before checking quota.
- **Tray:** Closing the window normally leaves the app running. Right-click the icon to inspect quota, switch profiles or exit. Configure startup, close behavior and notifications in Settings.
- **Sessions:** **Working** (default) shows running and unclear turns. **Needs you** separates approval and input requests. **Open** shows other idle sessions, **Done** includes finished and interrupted sessions, and **All sessions** combines them. Confirmed live sessions do not time out. Without direct evidence, active turns become unclear after 2 minutes and sessions finish after 30 minutes. A confirmed exit ends the session immediately. Filter by tool, status or text, inspect the timeline, open a project, copy a supported resume command or export Markdown. Status is inferred, not proof of activity. Large logs may show only recent events; Antigravity without a transcript may show only metadata. See [session formats](docs/SESSION_FORMATS.md).
  - **Reading a thread:** Desktop and Remote show prompts and replies as Markdown, including tables. Recognized setup instructions, task notifications, mentions and memory citations use compact views. Expand the original input for details. This affects display only; it does not rewrite your CLI logs, context or exports.
  - **Activity timeline:** Expand a tool group in Conversation for input, output and the recorded payload. Open Timeline on desktop or use the chart button in Remote to search the loaded history, filter errors and select a bar. Sequence shows order, Duration compresses idle gaps, and Actual retains them. Missing times are not estimated. Follow live returns to the newest activity.
  - **Monitoring:** Session cards distinguish an active tool from the last observed one. Open the agents menu for linked Codex child sessions in the same instance. Privacy mode suppresses these previews and links, not the Remote conversation itself.
  - **Sending a prompt:** Chat resumes the selected native session ID and submits your message and any explicit attachments, not the displayed transcript. A new session starts separately. The CLI can still load project instructions, use different model or permission settings, or compact long histories; resuming an ID does not guarantee an identical context window.
- **Statistics:** Filter by tool, profile, model, project and inclusive local dates. Weeks start Monday. Use **Filter → Refresh** to index new log records or **Filter → API prices** to edit rates. CSV/JSON exports under `%APPDATA%\AISwitching\stats-*` include profile names and project paths, not conversations. In **Settings → Data → API prices**, refresh LiteLLM prices manually or enable daily updates. Select a catalog row to override only that model. Delete the override to restore normal pricing. For custom rates (USD per million tokens), the longest matching prefix wins. Missing prices produce blank CSV costs or JSON `null`. Estimates are **not** a subscription bill or server quota.

- **Statistics → Budgets:** Track daily, weekly or monthly API-equivalent spend for all usage, attributed API endpoints, an account, a group or a project. Enter a monthly account fee to compare with API value. These are alerts, not hard limits. Full-access Remote clients can manage budgets. [Details and limitations](docs/STATISTICS.md#budgets).

### Session accounts and context

For ordinary sessions the composer and Resume dialog compare the observed CLI login with the historical account estimate and project preference. Use **Switch CLI first** to request a normal, global account switch; verify the result before sending. Opening a project never switches the shared account. In session details the isolated launch section lets you remember or forget a project preference and protect running/waiting projects from automatic switching. Isolated homes are distinct; history-based labels are not proof of identity. Remote warns about mismatches and offers confirmed switching to authorized devices.

Continuing a thread passes its session ID and the new prompt to the native adapter, not the rendered transcript. Explicit files are additional inputs. Provider context limits, compaction, agent instructions, permissions, model choices and availability of the original session can change the result. A new chat starts a different session.

## Remote access

**Stop server** disables web access until you enable it again, cancels queued and running remote tasks and closes web terminals. Desktop tasks and independently launched CLIs keep running.

Enable **Remote access** on the desktop. The default IPv4 listener is **0.0.0.0:8787**. Under **Advanced**, set the bind address, port, token, runner permissions, turn timeout and allowed roots. An empty root list allows all directories. Use the displayed **LAN** or **Tailscale** address, not 0.0.0.0. After Tailscale connects, the desktop refreshes its address list within about 30 seconds. Windows Firewall must allow the running executable on that network profile and Tailnet policy must permit TCP to the configured port. For local-only access bind to 127.0.0.1.

- **Pair:** choose a role on the desktop (default **Viewer**), then select **Pair device** for the address reachable from the phone. Scan it or enter its eight digits. QR, link and PIN share one use, five minutes and five attempts. A new code replaces the previous one. Changing the selector affects the next code, not a code already on screen. Browser sessions last 30 days. Browsers paired before per-device permissions must sign in again.
- **Access:** Viewer can read sessions, quota and statistics. Chat adds prompts in Codex read-only + Plan, Claude plan or Antigravity ACP plan mode. Operator also enables quota checks and switching. Full adds terminals, approvals, cancellation, steering and settings changes. The server enforces the role, not the page. Plan mode does **not** isolate files, provider tools or project hooks: even Chat is for trusted users. Privacy mode hides titles, project paths and account labels in session listings, not conversation text, tool output or approval details.
- **Revoke:** match the browser ID in web Settings to the desktop device list. Change the role or revoke there, use Settings in another Full browser to manage paired browsers, or sign out in that browser. This blocks new requests and disconnects streams, not existing jobs or terminals. Master-token sign-in, the desktop terminal link and bearer-token clients have full access; rotate a shared master token to prevent signing in again. Device IDs, browser type, role and last activity are kept in `remote-devices.json`, without cookies or credentials.
- **Network:** a paired browser can run commands with desktop user privileges. HTTP does not encrypt LAN traffic. Prefer Tailscale or a trusted HTTPS reverse proxy preserving the Host header and streaming responses. Do not expose the port to the public Internet. Browser install and system notifications require HTTPS or localhost and browser support. In-page alerts work over HTTP; an open client is needed for events.
- **Chat:** Codex App Server, Claude Code stream-json and Antigravity ACP use the installed CLIs and their own session IDs. Reopening the same session resumes it, rather than selecting the newest file in a project. Use Live Terminal for interactive-only commands. Approval buttons answer the specific native request. Mid-turn steering is available on Codex when the current turn supports it. File input accepts up to four images or UTF-8 text files totaling 8 MiB.
- **Recovery:** a new run gets a reloadable link immediately. Closing the panel does not cancel the run. Sessions → Unlinked runs retains results without a native ID. An interrupted run is not replayed on restart. The desktop keeps a Windows DPAPI-protected recovery journal (remote-runs.dpapi, last 128 turns, bounded prompt and output excerpts, no attachment payloads); the provider's files remain the primary history. Browser drafts are tab-local, and pins and display preferences are local to that browser.

For verification run cargo test --locked. The optional cargo test --locked codex_real_cli_create_and_resume -- --ignored uses a local synthetic provider and an isolated CLI home. Run `node tests/remote_run.playwright.js` with local Playwright and Chromium for the [Remote fixture tests and screenshots](docs/REMOTE_API.md#browser-fixtures). No live server or login is needed.

## Security and privacy

Windows DPAPI protects saved snapshots and transaction backups under `%APPDATA%\AISwitching`. This does **not** encrypt every file. Profile metadata, settings, statistics, CLI files and exports may be readable locally. Redaction can miss secrets. Never share your data folder, credentials or raw transcripts.

To move profiles, use encrypted vault export/import in Settings → Data (`.aiswitch`, AES-256-GCM with PBKDF2-HMAC-SHA256). Choose a strong unique passphrase and keep it separate. Only import files you trust. See [security and reporting](SECURITY.md).

### Local recovery

On startup a malformed settings file, profile index or quota cache is checked against its Windows DPAPI-protected mirror (`*.json.bak`). Recovery preserves the damaged bytes as `*.bad-<id>.dpapi`. The index must match readable snapshots of the correct provider; recovery never reinstalls an old credential. Settings recovery resets Remote, switching policies and automatic checks, and turns local login detection off. Review those settings before reuse. If recovery fails, do not overwrite the originals; inspect the files or use a trusted vault export. Missing files are not automatically recreated from backups.

## Known limitations

Windows only. Only the supported CLI storage formats are managed. Updates to a CLI can change its login or log formats. A switch affects future reads of the live configuration; it cannot migrate a running session. Quota and statistics are estimates from different sources and may disagree.

## Read-only diagnostics

In PowerShell, run `.\ai-center.exe --diagnose | Out-Host` to wait for the report from the GUI executable. It exits with code 0 without opening the app. The report lists file names, sizes and UTC modification times for Codex, Claude and Antigravity, Antigravity Credential Manager entry presence/sizes, the selected source store, parse status, and redacted emails (`a***@domain.com`). It never prints tokens, contacts remote services, or modifies sign-ins.

An empty `antigravity-unified-session` file is a marker, not proof of an active account. Local fallback token files are only used when neither Credential Manager entry is present and may belong to a previous account.

## FAQ and troubleshooting

**Why is the old account still active?** Restart the CLI, check its configuration directory and environment overrides, and verify Codex uses file storage. If the app cannot find a CLI, check `PATH`; a newly installed CLI is picked up without restarting AI Center. Claude Desktop alone shows its account and last recorded usage, but its sign-in cannot be saved or switched.

**Why is quota missing?** Endpoint profiles do not provide OAuth quota. Reauthenticate expired accounts through the official CLI and refresh the saved profile. Scheduled checks pause on expiry until the profile changes. You can retry manually after signing in. A provider cooldown applies even to manual checks.

**Why are statistics incomplete?** Local logs may lack token counts. Profile attribution uses switch history; sessions started before tracking may be unknown. To rebuild a damaged index, fully exit and remove only `%APPDATA%\AISwitching\stats_index.json`.

**What if switching fails?** Stop competing CLI writes. Inspect the log and backup folder from the status bar. If rollback failed, preserve backups and verify the live login before retrying. Deleting a profile does not revoke credentials at the provider.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for Windows tests, translations, provider adapters and synthetic fixtures.

License: TBD by the maintainer

## Fonts

AI Center embeds IBM Plex Sans and IBM Plex Mono under the [SIL Open Font License 1.1](assets/fonts/OFL.txt). See [font sources and checksums](assets/fonts/README.md).
