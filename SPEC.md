# AISwitching — Spec v1

Native Windows GUI app (Rust + egui/eframe) that saves and switches local logins for
**Codex CLI**, **agy (Antigravity CLI)** and **Claude Code** by swapping their local auth stores.
Reference: https://github.com/jlcodes99/cockpit-tools (src-tauri/src/modules/*), studied 2026-12-14.

## Tech
- Rust stable, toolchain `x86_64-pc-windows-gnu` (no MSVC). Single crate, binary `aiswitching.exe`.
- GUI: `eframe`/`egui` (glow or wgpu backend; prefer glow for small size). Windows subsystem (`#![windows_subsystem = "windows"]` in release).
- Deps allowed: eframe, serde, serde_json, toml_edit (or toml), dirs, chrono, anyhow/thiserror, windows-sys or `windows` crate (Credential Manager: CredReadW/CredWriteW/CredDeleteW), sha2, uuid. Nothing network-related in v1.
- Code layout: `src/main.rs` (app/UI), `src/store.rs` (profile vault), `src/providers/{mod,codex,claude,agy}.rs`, `src/wincred.rs`, `src/fsutil.rs` (atomic write, backup).

## Core model
- A **Provider** trait: `id()`, `display_name()`, `detect() -> Status` (installed? logged in? current identity label),
  `capture() -> Snapshot` (read live auth into bytes/JSON), `apply(&Snapshot)` (write into live store), `identity(&Snapshot) -> Option<String>` (email/label derived from snapshot).
- **Vault**: `%APPDATA%\AISwitching\` with `profiles.json` (list of {id, provider, name, email/label, created_at, updated_at, last_used}) and `profiles\<id>\...` holding the snapshot files. Optionally encrypt snapshot files with DPAPI (`CryptProtectData`, current user) — do it in v1, it is ~40 lines and keeps tokens off disk in plaintext.
- **Active profile** per provider tracked in `profiles.json` (`active: {codex: id, ...}`).

## Switch algorithm (same for all providers) — IMPORTANT
OAuth tools rotate refresh tokens while running. A snapshot taken earlier can be stale/revoked.
1. Before applying profile B for provider P: if P has an active profile A **and** the live store's identity matches A, **re-capture** the live store into A (write-back). This is what keeps A usable later.
2. Make a timestamped backup of the live store to `%APPDATA%\AISwitching\backups\<provider>\<ts>\` (keep last 10).
3. Apply B atomically (write temp file in same dir + rename/replace; for Credential Manager just CredWriteW). If any step fails, restore from the backup and report the error.
4. Mark B active. Show a toast/status line: "Restart running Codex/Claude/agy sessions to use the new account."
5. Warn (non-blocking) if a process of that tool is running (codex.exe, claude.exe, agy.exe, node with claude) — enumerate via `tasklist`/ToolHelp.

## Providers

### Codex
- Home: `%CODEX_HOME%` else `%USERPROFILE%\.codex`.
- Store mode from `config.toml` key `cli_auth_credentials_store` (`file` | `keyring` | `auto`; absent = file). v1 supports **file** mode: snapshot = `auth.json` (whole file, keep bytes). Works for both `auth_mode: "chatgpt"` (tokens.id_token/access_token/refresh_token, account_id) and `auth_mode: "apikey"` (OPENAI_API_KEY).
- If mode is keyring/auto: show a warning in the Codex card with a button "Chuyển Codex sang lưu file" that sets `cli_auth_credentials_store = "file"` in config.toml (toml_edit, preserve formatting, back up config first) and tells the user to run `codex login` once. Do NOT touch `secrets/` or the `secrets|...` Credential Manager entries (those belong to MCP OAuth too).
- Identity: if tokens.id_token present, base64url-decode JWT payload → `email` (and `https://api.openai.com/auth`.chatgpt_plan_type if present). If apikey mode → label "API key ••••<last4>".
- Never touch any other file in .codex (sessions, sqlite, config except the explicit button).

### Claude Code
- Config dir: `%CLAUDE_CONFIG_DIR%` else `%USERPROFILE%\.claude`.
- Credentials: `<config dir>\.credentials.json` (whole file; contains `claudeAiOauth` {accessToken, refreshToken, expiresAt, scopes, subscriptionType...}).
- Global config: if `<config dir>\.config.json` exists use it; else if config dir is non-default use `<config dir>\.claude.json`; else `%USERPROFILE%\.claude.json`.
- Snapshot = `.credentials.json` bytes + the `oauthAccount` JSON value from global config.
- Apply = write `.credentials.json`; then read global config, **replace only** the `oauthAccount` key (and set `hasCompletedOnboarding: true`), write back preserving every other key (this file holds projects, mcpServers, caches). Use serde_json with `preserve_order` feature.
- Identity: `oauthAccount.emailAddress` (+ `organizationName`), plan from `claudeAiOauth.subscriptionType`.

### agy (Antigravity CLI)
- Primary store on Windows: Credential Manager generic credential, target `gemini:antigravity`, user `antigravity`, persist LOCAL_MACHINE, blob = UTF-8 JSON
  `{"token":{"access_token","token_type":"Bearer","refresh_token","expiry":RFC3339},"auth_method":"consumer","id_token"?}`. Blob may be prefixed `go-keyring-base64:` + base64(JSON) — accept on read, write raw JSON (as cockpit does). Max blob 2560 bytes.
- File stores, update only if they already exist / their dir exists: `%USERPROFILE%\.gemini\jetski-standalone-oauth-token` and `%USERPROFILE%\.gemini\antigravity-cli\antigravity-oauth-token` (same JSON payload).
- If `%USERPROFILE%\.gemini\antigravity-unified-session` exists, there is also target `gemini:antigravity-unified` (user `antigravity-unified`); on apply, if that entry exists, replace its token.{access_token,refresh_token,token_type,expiry} and id_token, keep other fields.
- Snapshot = the Credential Manager JSON (+ unified entry if present). Write files first, Credential Manager last; on failure roll back files.
- Identity: decode id_token JWT → email; if no id_token, label "Google account (chưa rõ email)" and let the user name the profile.

## UI (egui, Vietnamese labels)
- Left: 3 tabs/cards Codex · Claude Code · agy, each showing status: installed?, current live identity, which saved profile is active (or "Chưa lưu").
- Main list per provider: saved profiles (name, email, plan, last used), buttons **Chuyển** (switch), **Đổi tên**, **Xoá** (confirm), **Cập nhật từ hiện tại** (re-capture).
- Top button **Lưu tài khoản hiện tại** (capture live → new profile; if same identity already saved, offer overwrite).
- Help text for adding a new account: "Đăng xuất / đăng nhập tài khoản mới bằng lệnh `codex login`, `claude` → /login, hoặc `agy` rồi bấm Lưu tài khoản hiện tại."
- Status bar with last action result. Button "Mở thư mục backup".
- Dark theme, window ~900x600, remember size.

## Safety rules
- Never log or display tokens (mask everything). No network calls.
- Every write: backup first, atomic replace, rollback on error.
- Read-only by default at startup (detect only).

## Done criteria
- `cargo build --release` succeeds on Windows (gnu target) with zero warnings treated leniently, `cargo test` passes.
- Unit tests: JWT email decoding, Claude oauthAccount merge preserves other keys, agy payload parse incl. `go-keyring-base64:` prefix, Codex store-mode detection, atomic write + rollback (use temp dirs; providers take base paths as parameters so tests never touch the real home).
- App starts, shows detected status for the 3 tools without modifying anything.

## Quota check (v1, read-only, opt-in button "Kiểm tra quota")
Safety rules: only HTTPS GET (or `agy usage --json`), never send tokens anywhere except the vendor host below, **never refresh/rotate tokens** (a refresh from a saved snapshot would invalidate the live login). If the access token is expired or the call returns 401/403, show "Token hết hạn — mở công cụ đó một lần để làm mới rồi bấm Cập nhật từ hiện tại". Timeout 15s, no auto-polling (manual button + optional manual "Kiểm tra tất cả"), results cached in memory only, tokens never logged.
- **Codex (ChatGPT login only; apikey mode → "không có quota")**: GET `https://chatgpt.com/backend-api/wham/usage`, headers `Authorization: Bearer <tokens.access_token>`, `ChatGPT-Account-Id: <tokens.account_id>`, `User-Agent: codex_cli_rs/0.0 (Windows)`. Response: `plan_type`, `rate_limit.primary_window` (5h) and `.secondary_window` (weekly) each with `used_percent`, `limit_window_seconds`, `reset_at` (unix s) / `reset_after_seconds`, plus `rate_limit.limit_reached`. Show remaining % = 100 - used_percent and reset time (local).
- **Claude Code**: GET `https://api.anthropic.com/api/oauth/usage`, headers `Authorization: Bearer <claudeAiOauth.accessToken>`, `anthropic-beta: oauth-2025-04-20`. Parse defensively (serde_json::Value): `five_hour`, `seven_day`, `seven_day_sonnet`/`seven_day_opus` objects with `utilization` (percent) and `resets_at` (ISO). Unknown shape → show raw "không đọc được quota".
- **agy**: only for the **currently logged-in** account: run `agy usage --json` (timeout 15s, hidden console window, env `AGY_CLI_NONINTERACTIVE_HEADLESS=1`, `AGY_CLI_DISABLE_AUTO_UPDATE=true`). JSON: `command.data.groups[].buckets[]` with `id`, `name`, `window`, `remaining_fraction` (0..1), `reset_time`, `disabled`. Show per-bucket remaining %. Saved-but-inactive agy profiles: "chuyển sang rồi kiểm tra" (no isolated-HOME trick in v1).
- UI: progress bars per window in each profile row (green >50, yellow 20–50, red <20), "cập nhật lúc HH:MM". Quota fetch runs on a worker thread; UI never blocks. Put fetch code in `src/quota/{codex,claude,agy}.rs` with pure parse functions + unit tests using fixture JSON; use `ureq` (rustls) for HTTP.

# SPEC v2 (additions; v1 code already exists in the repo — extend it, keep tests green)

## V2-1 Auto-fill profile info on "Lưu tài khoản hiện tại"
No manual typing. On capture, derive and store: email, display name, plan, organization/account id, auth kind (oauth | apikey | endpoint), token expiry. Default profile name = `<email>` (or `<label> · <host>` for API profiles); user can rename later. If an identical identity is already saved, ask "Cập nhật hồ sơ có sẵn?" instead of creating a duplicate. Sources: Codex id_token JWT (email, plan, account_id); Claude `oauthAccount` (emailAddress, displayName, organizationName) + `subscriptionType`; agy id_token JWT / Credential Manager payload.

## V2-2 API-endpoint profiles (no OAuth)
A profile has `kind`: `oauth` or `endpoint`. Detect on capture when the tool is not using OAuth:
- **Codex**: `auth.json` has `OPENAI_API_KEY` and/or `config.toml` has a non-default `model_provider` (read `[model_providers.<id>]` → `name`, `base_url`, `env_key`, `wire_api`) or top-level `openai_base_url`/`model`. Snapshot = auth.json + these config keys only (model_provider, model, openai_base_url, the one `[model_providers.<id>]` table, optional `model_reasoning_effort`).
- **Claude Code**: `settings.json` `env` block keys `ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_API_KEY`, `ANTHROPIC_MODEL`, `ANTHROPIC_DEFAULT_*_MODEL`, `API_TIMEOUT_MS`.
- **agy**: no endpoint mode in v1; skip.
Apply for endpoint profiles = merge only those keys (toml_edit / serde_json preserve_order), remove keys that belong to the previously active endpoint profile when switching to an OAuth profile (and vice-versa) so the two modes never mix. Backup + rollback as before. Mask API keys in UI (••••last4); show base_url, model. Add form "Thêm endpoint thủ công" (name, base_url, api key, model) for Codex and Claude. Quota for endpoint profiles: show "không áp dụng".

## V2-3 Quota: manual + scheduled
Settings page ("Cài đặt"): toggle "Tự kiểm tra quota", interval choices 5/15/30/60 phút (default off, 15), "chỉ kiểm tra tài khoản đang dùng" (default on) vs "tất cả hồ sơ OAuth", toggle "Cảnh báo khi còn dưới X%" (default 15). Scheduler on a background thread; same safety rules (read-only, never refresh tokens, skip profiles with expired token, backoff on errors, stop on 429 for that provider for 30 min). Persist settings in `%APPDATA%\AISwitching\settings.json`. Manual button remains.

## V2-4 Add account by logging in (no import needed)
Button "Thêm tài khoản" per provider. Use the **official CLI's own login** in an isolated temp config dir so the live login is never touched, then capture into the vault and delete the temp dir:
- Codex: spawn `codex login` with env `CODEX_HOME=<temp>` (find codex.exe: PATH, then `%LOCALAPPDATA%\OpenAI\Codex\bin\*\codex.exe`, then `%APPDATA%\npm\codex.cmd`); it opens the browser; wait for `<temp>\auth.json` (timeout 10 min, "Hủy" button); force `cli_auth_credentials_store="file"` by writing `<temp>\config.toml` first. Alternative button "Đăng nhập bằng mã thiết bị" → `codex login --device-auth` and show its output (code + URL) in the UI.
- Claude Code: spawn `claude auth login` with env `CLAUDE_CONFIG_DIR=<temp>` (detect `claude` in PATH, `%USERPROFILE%\.local\bin`, `%APPDATA%\npm`); if the subcommand is unsupported, open a new console window running `claude` with that env and instruct the user to type `/login`. Then read `<temp>\.credentials.json` + oauthAccount from `<temp>\.claude.json`.
- agy: spawn `agy` login flow with `USERPROFILE`/`HOME`/`GEMINI_HOME` pointing into the temp dir and `AGY_CLI_NONINTERACTIVE_HEADLESS` unset; since the token lands in Credential Manager (shared), v1 fallback = show instructions "đăng nhập trong agy, rồi bấm Lưu tài khoản hiện tại". Implement only if it can be done without touching the live store; otherwise keep the instruction fallback.
Never implement the OAuth client flow with embedded client ids; always delegate to the official CLI. Show progress/cancel; on success the new profile appears (not activated unless the user clicks Chuyển).

## V2-5 System tray
Use `tray-icon` + `muda` (or egui-compatible equivalent). Closing the window minimizes to tray (setting "Đóng cửa sổ = thu xuống khay", default on). Tray menu: header "AISwitching"; per provider a submenu "<Provider>: <active profile>" listing all saved profiles (checkmark on active; click = quick switch with the same backup/rollback logic, then balloon "Đã chuyển … Hãy khởi động lại phiên đang chạy"); an item per provider showing quick quota "5h: 72% còn · reset 14:30 (đã kiểm tra HH:MM)" from the last cached result (click = refresh now); "Mở cửa sổ", "Kiểm tra quota ngay", "Thoát". Tooltip shows active accounts. Rebuild the menu after any change. Single-instance (named mutex); second launch brings the first to front. Optional setting "Chạy cùng Windows" (HKCU\...\Run) default off; "Khởi động thu nhỏ trong khay".

## V2-6 Extra improvements (include)
- Notification when quota <X% or when a switch finishes (Windows toast via tray balloon).
- "Xuất/Nhập" vault as an encrypted file (passphrase, age-style or AES-GCM with argon2/pbkdf2) for moving between PCs; mask everything by default.
- Warn when a tool process is running at switch time and offer "Chuyển vẫn tiếp tục".
- Per-profile note + color tag; search/filter box; sort by last used / quota remaining.
- "Tự chuyển khi hết quota" is OUT of scope for now (risky); mention only in README as future idea.
- Log panel (last 200 lines, tokens masked) and "Mở thư mục backup".
- Keep all earlier safety rules: backup before write, atomic replace, rollback, no token logging, never refresh tokens.

## V2 done criteria
`cargo test` passes with new unit tests (endpoint capture/apply merge for codex toml + claude settings env, no cross-mode leakage, settings persistence, tray menu model building as pure function, isolated login env construction as pure function, JWT info extraction). `cargo build --release` OK with no warnings. Never touch real %USERPROFILE% auth in tests.

# SPEC v3 (Session Viewer — Tab "Phiên")

- **Session parsers & model (`src/sessions/{mod,codex,claude,agy,process}.rs`)**: Pure byte/line parsers mapping Codex (`rollout-*.jsonl`, `session_index.jsonl`), Claude Code (`projects/*/*.jsonl`, `sessions/<pid>.json`), and agy (`brain/*/.system_generated/logs/transcript.jsonl`, `history.jsonl`, fallback `conversations/*.db`) into unified `SessionEvent { time, kind, text, tool_name }` and `SessionSummary { tool, id, project_dir, started, last_activity, status, account_label, title, ... }`. Reads logs in shared read-only mode (`FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`), tail-reads last 2 MB for large files aligned on newlines, and skips corrupt/noise lines.
- **Live detection & redaction**: Combines hidden-window Win32 process snapshot + exclusive `.lock` check (`ERROR_SHARING_VIOLATION`) + log mtime (`<= 2m` `Running`, `<= 30m` `Idle`, else `Finished`). `redact()` masks tokens, API keys, `Bearer`/`Basic`, `sk-...`, and JWTs before rendering or Markdown export.
- **Account attribution (`src/store.rs`)**: Records `switch_history` (`provider`, `profile_id`, `from`, `profile_name`) in `profiles.json` on each switch/activation and resolves active profile name for each session timestamp.
- **UI, stats, alerts & switch warning (`src/main.rs`, `src/settings.rs`, `src/process.rs`)**: Tab **Phiên** with 3s worker-thread refresh, top summary & token stats by tool/profile, search/tool/status filters, color-coded timeline with collapsible `Thinking`/`ToolResult`, auto-scroll + **Dừng cuộn**, **Mở thư mục dự án**, **Sao chép lệnh tiếp tục**, **Xuất Markdown** (redacted), tray alerts on `Running -> Finished` and stalled `Running` (`>= 10m` unchanged, toggleable in **Cài đặt**), combined pre-switch warning when processes or `Running` sessions exist, and explicit `"agy: chỉ xem được trạng thái/nhật ký"` notice for partial agy sessions.
