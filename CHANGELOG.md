# Changelog

The v1–v3 headings describe development milestones, not published package versions.

## Unreleased

- Find Codex, Claude Code and Antigravity CLIs installed while AI Center is running, and check Antigravity's install folder as well as PATH.
- When only Claude Desktop is installed, Quota says so and shows its account and last recorded usage. Switching accounts still needs a Claude Code login.
- Add several allowed folders at once in Settings → MCP. The new list shows each folder's name and path, and marks folders that are missing or already covered by another one.
- Browse now opens the Windows folder picker in front of AI Center, and says so if it cannot open.
- Skills page no longer flashes when switching. One switch now covers every copy in a tool, a new "All three" column covers all tools, and quick clicks are queued.
- MCP page no longer freezes or flashes: files are read and written in the background, with loading indicators, queued clicks and an "All three" switch.
- Queued switches on both pages keep running after leaving the page; Undo is hidden while a newer change runs.

- Group large numbers with commas on desktop, Remote and Markdown reports; show exact totals in Statistics and compact chart tooltips.
- Manage skills across Codex, Claude Code and Antigravity in Settings or Ctrl+K. Compare files before copying, with backups and 60-second undo.
- AI Center now serves cached quotas over local MCP and supports opt-in, supervised Codex and Antigravity jobs in allowed Git folders.

- Open a themed, keyboard-friendly tray panel for quota checks and account switching without opening the main window.
- Manage user MCP servers in Settings or Ctrl+K: toggle, compare, copy with confirmation and undo. Disabled Claude Code entries are encrypted locally.
- Compact Remote quota rows share a sticky calendar; history now opens with account details. Simplify mobile chat actions, terminal keys and page sections.

- Align Remote with the desktop theme, local IBM Plex fonts, navigation, dialogs and controls. Quota combines Overview and Accounts, with 5h/weekly meters, a seven-day reset axis and group details.
- Add offline Playwright fixtures for both themes and three viewport sizes, plus checks for Remote asset headers and theme parity.

- Verify saved API keys through a balance or protected catalog, not a public model list. Show check details separately from the table status.
- Compact status badges and account details, order limits consistently, and clarify quota history and switching rules.
- Group running processes in the switch dialog and keep actions visible while scrolling. Add API, routing and switch-list layout coverage.

- Remind once per weekly reset about unused quota, with configurable thresholds and grouped notifications.
- Count only enabled limits in the first nonempty Antigravity group for alerts, forecasts, switching and summaries. Keep group histories separate.
- Show 5-hour and weekly limits together on Quota, with reset times and a seven-day axis.
- Redesign account details and share keyboard-operated sections, meters and wrapping detail rows across desktop pages and dialogs.
- Scan Windows processes natively and confirm selected CLI and helper shutdowns. Desktop-managed work is opt-in; protected and unverifiable processes stay open.

- Redesign desktop Statistics with selectable seven-day metrics, tool and project rankings and period comparisons. Group Settings into five sections; move routing to a sub-page and activity and prices to dialogs.
- Group Ctrl+K results with keyboard navigation. Pair devices from Remote access and manage runner timeout and allowed roots.
- Fix session dividers, time-proportional activity segments, Markdown code panels and control alignment.

- Check each API profile with its saved key and show available relay balances without inference.
- Unify desktop colours, controls and dialogs across light and dark themes, with embedded IBM Plex fonts and compact spacing.

- Check all eligible OAuth profiles manually, independently of scheduling scope. Inactive Claude renewal now checks for shared logins, saves only to the vault, and stops on rejected credentials. Renewal cooldowns persist per profile.
- Check saved Antigravity accounts that are not in use from a private temporary folder. Checks stop if one ever changes the login in use.

- Import all three current local OAuth logins in one click with per-tool results and quota checks. New installations default to automatic detection. Ignored and deleted accounts stay skipped across restarts.
- Switch immediately by default, with an unsaved-login prompt, open-session count and 60-second Undo. Existing Ask settings migrate once; Close and subsequent choices are preserved.

- Add opt-in, read-only sessions from running WSL distributions on desktop and Remote. View recent transcripts and export Markdown without starting stopped distributions. Statistics excludes WSL logs.

- Track session liveness per instance and thread, including Remote runs. Separate Working, Needs you, Open, Done and All sessions across desktop and Remote counts. Show unclear and interrupted turns, retain live requests and avoid stall alerts during long tool calls.
- Correct Claude registry and interruption handling, recover oversized log tails and keep the last successful process scan on failure.

## 0.1.0 — 2026-12-16

- Redesigned the account overview, session views and statistics dashboard, including endpoint reachability checks.
- Read the active Antigravity subscription from the CLI and correct stale Claude login-expiry display.
- Added manual overrides based on the automatically fetched API price catalog and quick endpoint model selection.
- Improved encrypted vault migration controls, quota checks and account-switching feedback.

- Added English and Vietnamese UI catalogs and a Windows-based automatic language option.
- Added usage statistics, configurable API pricing and filtered CSV/JSON exports.
- Added process review before switching, including confirmed closure and manual restart options.
- Improved per-profile quota caching, tray consistency, small-window layout, agy account labels and Codex turn completion detection.
- Unified Windows icons and replaced the implementation specification with contributor documentation.

## v3 — Session viewer

- Added local timelines for Codex, Claude Code and agy, with metadata fallback when agy transcripts are unavailable.
- Added activity detection, session notifications, switch-history attribution, resume shortcuts and redacted Markdown exports.

## v2 — Profile management

- Added account discovery, isolated login flows for Codex and Claude Code, endpoint profiles, notes, tags and filtering.
- Added scheduled quota checks, low-quota alerts, system tray controls, Windows startup settings and encrypted vault transfer.

## v1 — Account switching

- Introduced Windows credential snapshots for Codex, Claude Code and agy.
- Added identity-checked write-back, DPAPI protection, backups, rollback and manual quota checks.
