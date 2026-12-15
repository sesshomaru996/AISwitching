# Architecture

AISwitching is a per-user Windows application, not an authentication proxy. The official tools still perform login and consume the live credentials. The application keeps named snapshots and changes the tool's local state on request.

## Components and data flow

`--diagnose` exits before branding, single-instance handling, settings, vault and workers. It inspects environment-derived file metadata, agy Credential Manager entries (presence and size), selected credential store, parse status, and redacted email (`a***@domain.com`), without printing tokens or calling quota APIs. The unified marker alone is not evidence of a verified identity.

- `main.rs` hosts the Rust eframe/egui UI. `instance.rs` handles single-instance activation; `tray.rs` routes Win32 menu actions to the application. `autostart.rs` manages a per-user Run entry. Settings and translatable UI text are separate from persisted profile identities.
- `login.rs` launches official Codex or Claude login commands with temporary configuration roots. It captures the result as a profile rather than replacing the live login. agy uses manual `agy login`. The Windows provider distinguishes a missing primary entry from an unreadable one; neither establishes the CLI's actual sign-in state. The UI reports the read result separately from vault lookup and save failures. Running-process hints do not establish which account an open session uses.
- `providers/` defines provider IDs, typed snapshots, capture, identity and staged application. `store.rs` coordinates profiles, active IDs and switch history. `fsutil.rs` implements reversible operations and file replacement.
- `quota/` and `scheduler.rs` handle on-demand and optional scheduled usage checks. Codex and Claude use provider HTTPS requests, not custom endpoint balances. Backoff limits retries. A failed check retains the previous success and timestamp, marking it stale immediately. Cards, overview and tray derive messaging from current activity, including existing EN/VI cache entries. Expiry is a reminder when inactive and a warning when active, not an error. Network, parsing and 429 failures stay errors.
  - Active agy bypasses the scheduled expiry skip. Hidden `agy usage --json` runs with null stdin, 20 s timeout, headless mode and auto-update disabled. It inherits the real home, without file-storage overrides or API/ADC overrides. Only agy can renew its login. After exit, even on invalid output, recheck the live profile and capture unified/legacy credentials. Never use fallback files as a write-back source.
  - Claude Code 2.1.347 help describes `auth status` as authentication status (JSON/text), with no documented quota output or guarantee of free refresh. No status command, prompt or OAuth exchange runs. For active Claude OAuth profiles, `claude_refresh_mode` defaults to `official_only`: re-read `.credentials.json` and `oauthAccount` before usage. `official_then_app` is equivalent until a guarded fallback exists; `off` uses the snapshot only.
  - `Vault::sync_login` requires an unchanged saved snapshot and matching identity keys or, if keys are unavailable, an identical nonempty refresh token. No label-only authorization, active-profile changes or live writes. The test-only Claude transaction stages the vault before the live file, checks full credential equality (including refresh token) again at commit, and uses the existing encrypted backup and rollback mechanism.
- `sessions/` reads local logs and process evidence on a worker. `stats/` separately indexes log records, not the visible timeline. See [session formats](SESSION_FORMATS.md).

## Provider boundaries

| Adapter | Capture and application |
| --- | --- |
| Codex | Resolve `CODEX_HOME` or `%USERPROFILE%\.codex`. File auth uses `auth.json`. Changing the credential store is a separate backed-up edit to `config.toml`. Endpoint snapshots select model, provider, reasoning effort, base URL and the relevant provider table, with optional auth. Applying removes the previously selected custom provider settings as needed, preserving unrelated TOML. |
| Claude Code | Resolve `CLAUDE_CONFIG_DIR` or `%USERPROFILE%\.claude`. OAuth pairs `.credentials.json` with `oauthAccount` from the applicable account configuration (normally `%USERPROFILE%\.claude.json`). Merge account and onboarding fields rather than replacing unrelated preferences. Endpoint mode merges managed environment keys into `settings.json` and removes OAuth credentials and account metadata. OAuth restores credentials and clears managed endpoint keys. |
| agy | Capture in priority order: (a) `gemini:antigravity-unified` when `%USERPROFILE%\.gemini\antigravity-unified-session` exists, (b) legacy `gemini:antigravity`, (c) local fallback files (`jetski-standalone-oauth-token`, `antigravity-cli\antigravity-oauth-token`) only when neither credential entry exists (marked possibly stale). Support `go-keyring-base64:` payloads and record the source store in the snapshot. When applying a unified snapshot, merge `token` fields, `id_token`, and `id_token_email` into the live unified payload while preserving unrelated fields, write and verify `gemini:antigravity-unified`, ensure the unified marker exists, and atomically update existing backup files. Legacy snapshots preserve legacy write-back ordering with the primary credential staged last. |

agy can use claims, `id_token_email` or equivalent email fields, a matching local mirror, recent successful OAuth log evidence or saved labels to display an email and match the active profile. Display hints are not proof of identity. Do not use a friendly name to decide whether to write back credentials.

## Language selection

The executable embeds both JSON catalogs. An absent language field means English. The optional Auto mode resolves the Windows user locale with `GetUserDefaultLocaleName`; only `vi` selects Vietnamese. Settings persist the preference (`en`, `vi` or `auto`), not the resolved locale. An atomic flag shares the active language with background workers and the Win32 tray thread. The UI repaints and republishes the tray model on change. Interpolation substitutes named parameters once, so braces in a profile name cannot introduce another placeholder. Provider IDs, archive structure and wire formats do not depend on the UI language.

## Switching A → B

1. The window and tray check activity for the selected tool. A user may cancel, restart manually or confirm closure of verified processes. The closure path requests a graceful exit, may force termination and rescans before proceeding. This is not a lock on the CLI.
2. `Vault::switch` checks the destination provider, decrypts B and prepares a new index and transaction. If A is recorded, compare its saved identity to the live capture.
3. Only a **known matching identity key** allows write-back of the live snapshot to A. This preserves rotated tokens without overwriting A after an unrelated external login. When switching to A itself, use that fresh capture as the destination. A mismatch skips write-back; it does not save a third account automatically.
4. Stage provider changes, last-used time, active ID, switch history and `profiles.json`. Seal the transaction's backup before committing. Each affected file is replaced separately; credential writes check the prior value. On a failed step, attempt rollback of completed steps in reverse order.
5. Prune old backups (ten per backup group) and publish the new in-memory index on success. A process crash, concurrent writer, failed rollback or cleanup error can leave disk state different from what the UI reports. Verify the live login before retrying.

## Storage and trust

Under `%APPDATA%\AISwitching`, `profiles\<id>\snapshot.dpapi` and `backups\<group>\<timestamp-id>\backup.dpapi` use Windows user-scoped DPAPI. `profiles.json`, `settings.json`, `quota_cache.json` and `stats_index.json` contain local metadata outside that encryption boundary. CLI files remain in their native formats.

Portable export is a separate passphrase-based envelope implemented in `vault_crypto.rs`. Import decrypts and checks the bundle, reconciles identities and stages locally protected snapshots. It is not a backup of all CLI state. See [SECURITY.md](../SECURITY.md) for threats and reporting.
