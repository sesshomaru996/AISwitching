# Remote desktop REST API

All endpoints require `Authorization: Bearer <remote token>` (or the existing login cookie). Responses are JSON and use `Cache-Control: no-store`. The token, saved credentials and vault snapshot contents are not fields in these responses. State may be unavailable while the desktop is starting (`503`).

## GET /api/overview

No body. Response: `{"providers":{"codex":[],"claude":[],"agy":[]},"running":0,"attention":0}`. Provider arrays have the profile shape below.

## GET /api/profiles

No body. Response: `{"codex":[{"id":"uuid","label":"Account","active":true,"plan":"Pro","quota_buckets":[{"label":"5 hour","remaining_percent":75.0,"reset_at":"2026-12-17T12:00:00Z","disabled":false}],"checked_at":"2026-12-17T11:00:00Z","stale":false,"error":null}],"claude":[],"agy":[]}`. Dates can be null. An absent cache has empty buckets and `stale: true`. Archived profiles are omitted.

Each quota bucket includes a resolved `kind` (`FiveHour`, `Weekly` or `Other`) and may include a group name and a `counted` flag. Overview summaries skip buckets with `counted: false`; profile details still display them. Histories are separate per group.

## POST /api/quota/check

JSON body `{"provider":"codex","profile_id":"uuid"}`; both fields are optional, and provider is `codex`, `claude` or `agy`. `202 {"accepted":1}` reports selected OAuth profiles; with no filters, `{"accepted":"eligible profiles"}` uses the desktop check-all selection; the existing worker may decline a request due to cooldown or an existing job. `400` indicates invalid input, `404` an unavailable selected profile.

## POST /api/profiles/{id}/switch

JSON body `{"force":false}`. Returns `200 {"switched":true}` only after the existing switch path verifies the result. A running process requiring confirmation returns `409 {"reason":"running processes require confirmation","force_allowed":true}`; retry with `{"force":true}` when allowed. If desktop policy requires closing processes, `409` directs the user to the desktop. `404` means missing or archived profile.

## GET /api/stats

No body. `today_tokens` and `week` retain their original meaning; `week` is the last seven local calendar days, oldest first. Both are null until today's Statistics index is ready. `report` is null while the index is unavailable or the desktop's selected date range is invalid. Otherwise it contains:

- `range` (`start`, `end`, inclusive local dates), `group_by` (`hour`, `day`, `week`, `month`, or `year`), `privacy`, and `skipped_files`.
- `total` and `previous` summaries for the selected range and the immediately preceding equal-length range. The report uses the **current desktop Statistics filters** (including selected dimensions, account and session); the API does not change filters.
- `series` and `previous_series`, arrays of `{ "name": "period", "summary": ... }`; previous periods are aligned to the current range. Weekly names are local Mondays.
- `by_tool`, `by_account`, `by_model`, and `by_project`, arrays of `{ "name": "...", "summary": ... }`. Names match the desktop's localized attribution; they are not stable identifiers. When privacy is enabled the latter three fields are null.
- `days` contains `{ "date": "YYYY-MM-DD", "summary": ... }`; `heatmap` contains `{ "weekday": 0, "hour": 0, "summary": ... }`, with Monday = 0. `active_seconds_by_hour` has 24 entries.

A summary is `{ "sessions": 1, "metrics": { "turns": 1, "tools": 2, "input": 100, "output": 20, "read": 0, "write": 0, "reason": 0, "seconds": 30 }, "tokens": 120, "usd": 0.001, "priced_tokens": 120 }`. `tokens` sums input, output, cache read and cache write; reasoning is reported separately and is not added again. `usd` is an estimate using the same catalog and manual overrides as desktop, not billing; it is null when pricing is incomplete, no tokens are present, or the summary is empty. `priced_tokens` indicates coverage. Totals count distinct sessions within each group, so summing group session counts may double-count. Index refreshes and pricing changes appear after the desktop processes them; data can be incomplete when files were skipped.

## GET /api/settings

No body. Returns the editable non-secret settings as an object: `language`, `theme`, `privacy`, `compact`, `auto_check_quota`, `quota_interval_minutes`, `quota_check_scope`, `low_quota_alert_enabled`, `low_quota_threshold_percent`, `session_notifications_enabled`, `session_alerts`, `switch_policy`, and `remote` with only `claude_permission_mode`, `codex_sandbox`, and `agy_mode`.

## PUT /api/settings

A partial object in the GET shape, for example `{"theme":"Dark","remote":{"codex_sandbox":"workspace-write"}}`. Returns the updated public settings. Unknown fields, including `remote.token`, and invalid values return `400 {"error":"..."}`; no partial update is saved. Settings persistence failures return `500`.

Mutations are sent to the desktop thread. A `503` can mean the desktop did not respond in time; do not assume the operation was cancelled. GET the current state before retrying.

## Remote UI action inventory (before the desktop alignment)

- Login: show/hide token, pair by code or QR fragment, retry, terminal ticket and return links.
- Overview: refresh, check all, running/attention and account totals, live session links/new session, active quota history, provider health, pool decisions/history/resets/candidate switch, inventory.
- Accounts: filter by tool and search/clear, refresh, check all/tool/profile, plan/active/stale/error/reset details, confirm/cancel switch and resolve conflicts.
- Sessions: filters, search, pins, paging, refresh, transcript/Markdown, copy, tool details, timeline/inspector, stream and reconnect, live terminals and pending runs.
- Chat/new session: folder browser/recent paths, drafts, model/effort/permissions/plan, commands, uploads, send, steer, stop, approvals and conflict recovery.
- Terminal: open/resume, input and shortcut keys, resize, stream, end and return to chat.
- Statistics: refresh, period/group/metric/filters, comparisons, chart drill-down, pricing coverage, budget warnings and editing.
- Settings: desktop settings, validation/save/reset, device role/revoke, web language/theme, notifications, install, offline retry and sign out.

**After alignment:** All eight areas above remain. Overview and Accounts share one Quota page, one refresh and one bulk-check control. The selected tool scopes the bulk check; the per-tool buttons remain. The browser uses the profile data already in `/api/overview`. The separate `/api/profiles` endpoint remains available.

## Browser fixtures

`#quota` combines Overview and Accounts. `#overview` and `#accounts` still work. The provider filter also scopes the bulk check. Select an account name to inspect every group. The 5h and weekly columns use the lowest enabled limit of each kind in the primary group. A disabled or display-only limit never triggers a warning. The seven columns use local calendar days, starting today. The existing REST routes and permission checks still apply.

From the repository root with Node, an already available `playwright` module and Chromium:

```powershell
$env:REMOTE_SHOTS = "$PWD\target\remote-shots"
node tests/remote_run.playwright.js login
node tests/remote_run.playwright.js dashboard
node tests/remote_run.playwright.js chat
```

Omit the last argument to run all three. If Chromium is not in Playwright's default location, set `REMOTE_CHROMIUM` to its executable. Each fixture intercepts all requests and blocks service workers. No AI Center process, provider, credentials or external requests are required. Without `REMOTE_SHOTS` the same checks run without saving PNGs. Each named scene uses 360×800, 820×1180 and 1440×900 in light and dark:

- login: sign-in and pairing.
- dashboard: quota, account details, statistics and settings with paired devices.
- chat: sessions, chat with approval, timeline, new session and simulated terminal.

Service-worker installation, system notifications and live process control are not exercised by these fixtures.
