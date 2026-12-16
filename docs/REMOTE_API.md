# Remote desktop REST API

All endpoints require `Authorization: Bearer <remote token>` (or the existing login cookie). Responses are JSON and use `Cache-Control: no-store`. The token, saved credentials and vault snapshot contents are not fields in these responses. State may be unavailable while the desktop is starting (`503`).

## GET /api/overview

No body. Response: `{"providers":{"codex":[],"claude":[],"agy":[]},"running":0,"attention":0}`. Provider arrays have the profile shape below.

## GET /api/profiles

No body. Response: `{"codex":[{"id":"uuid","label":"Account","active":true,"plan":"Pro","quota_buckets":[{"label":"5 hour","remaining_percent":75.0,"reset_at":"2026-12-17T12:00:00Z","disabled":false}],"checked_at":"2026-12-17T11:00:00Z","stale":false,"error":null}],"claude":[],"agy":[]}`. Dates can be null. An absent cache has empty buckets and `stale: true`. Archived profiles are omitted.

## POST /api/quota/check

JSON body `{"provider":"codex","profile_id":"uuid"}`; both fields are optional, and provider is `codex`, `claude` or `agy`. `202 {"accepted":1}` reports selected OAuth profiles; with no filters, `{"accepted":"eligible profiles"}` uses the desktop check-all selection; the existing worker may decline a request due to cooldown or an existing job. `400` indicates invalid input, `404` an unavailable selected profile.

## POST /api/profiles/{id}/switch

JSON body `{"force":false}`. Returns `200 {"switched":true}` only after the existing switch path verifies the result. A running process requiring confirmation returns `409 {"reason":"running processes require confirmation","force_allowed":true}`; retry with `{"force":true}` when allowed. If desktop policy requires closing processes, `409` directs the user to the desktop. `404` means missing or archived profile.

## GET /api/stats

No body. Response: `{"today_tokens":123,"week":[1,2,3,4,5,6,7]}`. Either value is null until the desktop Statistics index is ready. **Incomplete:** the Statistics page's full aggregates, filters, dimensions and cost breakdown are not yet exposed; these values do not represent the full Statistics report.

## GET /api/settings

No body. Returns the editable non-secret settings as an object: `language`, `theme`, `privacy`, `compact`, `auto_check_quota`, `quota_interval_minutes`, `quota_check_scope`, `low_quota_alert_enabled`, `low_quota_threshold_percent`, `session_notifications_enabled`, `session_alerts`, `switch_policy`, and `remote` with only `claude_permission_mode`, `codex_sandbox`, and `agy_mode`.

## PUT /api/settings

A partial object in the GET shape, for example `{"theme":"Dark","remote":{"codex_sandbox":"workspace-write"}}`. Returns the updated public settings. Unknown fields, including `remote.token`, and invalid values return `400 {"error":"..."}`; no partial update is saved. Settings persistence failures return `500`.

Mutations are sent to the desktop thread. A `503` can mean the desktop did not respond in time; do not assume the operation was cancelled. GET the current state before retrying.
