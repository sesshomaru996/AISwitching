# SPEC v3 addendum: Remote access (web UI)

Status: draft for implementation. Extends SPEC v1/v2 and the existing `sessions/` reader. Keep all existing tests green.

## Goal

The owner uses AISwitching alone and wants to manage Claude Code, Codex CLI and agy on their Windows PC while away from home, from a phone or laptop browser. The app opens a port and serves a web UI that can:

1. List past and running sessions of all three tools (same data as the Sessions workspace).
2. Show a session's transcript the way the official apps do: user prompts, AI replies and thinking are visible; tool calls and tool results are **collapsed by default** and expand on click.
3. Continue a session by sending a new prompt, start a new session in a chosen folder, resume an old one, and stop a running turn.
4. Optionally open a live terminal on a session started by the app (for permission prompts, slash commands and anything the headless mode cannot do).

Hard rule: the app **only drives the official CLIs** (`claude`, `codex`, `agy`) as local processes and reads their local session files. It never calls provider HTTP APIs, never reads or forwards OAuth tokens for this feature, and never impersonates a CLI.

Security is the owner's responsibility (they will put it behind Tailscale/VPN/reverse proxy). The app still requires a bearer token and is **off by default**.

## Non-goals (v3)

- No TLS termination in the app (document using Tailscale, Cloudflare Tunnel or a reverse proxy).
- No multi-user accounts, no roles.
- No injecting input into a CLI process the app did not start (e.g. a terminal the owner left open at home).
- No editing or deleting CLI session files.

## Architecture

New module tree `src/remote/`:

| File | Responsibility |
| --- | --- |
| `mod.rs` | `RemoteServer` start/stop, shared state (`Arc<RemoteState>`), routing, auth middleware. |
| `auth.rs` | Token generation (32 random bytes, hex), constant-time compare, cookie/header parsing. |
| `api.rs` | JSON handlers for sessions, transcript, runs, folders, PTY. |
| `transcript.rs` | Converts `Vec<SessionEvent>` into display blocks (see below). Pure, unit tested. |
| `runner.rs` | Headless turns: builds argv per provider, spawns, captures output, cancel, per-session queue. Pure argv builders are unit tested. |
| `pty.rs` | Live terminal via ConPTY (`portable-pty` crate). |
| `web/index.html`, `web/app.js`, `web/app.css` | Single-page UI embedded with `include_str!`. No build step, no framework. |

HTTP: use the synchronous `tiny_http` crate on its own thread pool (4 worker threads). Do not add tokio. Live updates use **Server-Sent Events** (plain HTTP, works through proxies) plus `POST` for input. No WebSocket needed.

Session data: reuse `sessions::scan_all_sessions` results. The desktop session worker already scans; publish the latest `Vec<SessionSummary>` into `RemoteState` (`RwLock`) whenever it scans. If the desktop Sessions view is not running a scan loop, the remote server triggers a scan itself at most every 3 s while a client is connected. Transcripts use `sessions::load_session_events` (already redacted, 2 MiB tail).

The server lives as long as the app process (including minimized to tray). Exiting the app stops the server and kills app-started CLI processes (Windows Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).

## Settings (`AppSettings.remote`)

```rust
pub struct RemoteSettings {
    pub enabled: bool,            // default false
    pub bind: String,             // default "0.0.0.0"
    pub port: u16,                // default 8787
    pub token: String,            // generated on first enable; never logged
    pub claude_permission_mode: String, // default "acceptEdits"; allowed: default, acceptEdits, plan, bypassPermissions
    pub codex_sandbox: String,    // default "workspace-write"; allowed: read-only, workspace-write, danger-full-access
    pub agy_mode: String,         // default "accept-edits"; allowed: accept-edits, auto, plan
    pub allowed_roots: Vec<String>, // folders where new sessions may start; empty = any existing folder
    pub turn_timeout_minutes: u32,  // default 60, 0 = none
}
```

Desktop UI: a new **Settings → Truy cập từ xa / Remote access** section (EN/VI strings in both catalogs): enable switch, bind, port, status line (listening / error with reason), the URLs to open (each local IPv4 + port), the token with Copy and Regenerate buttons, and the three permission selects. Changing bind/port restarts the server. Regenerating the token invalidates existing cookies.

## Auth

- Every `/api/*` request and the PTY/SSE endpoints require the token, given as `Authorization: Bearer <token>` or cookie `aisw_token`.
- `GET /login` serves a small form; `POST /login` with the right token sets `aisw_token` (HttpOnly, SameSite=Strict, Max-Age 30 days) and redirects to `/`. `GET /?token=...` also sets the cookie then redirects to strip the query (for a one-tap link the desktop can copy).
- Wrong token: 401, and a 1 s delay after 5 failures per IP within a minute.
- Static assets need no token; they contain no data.

## REST API

All JSON. Session key in URLs is `{tool}/{scoped_id}` where tool is `claude|codex|agy` and `scoped_id` is `SessionSummary::scoped_id()` URL-encoded.

| Method & path | Purpose |
| --- | --- |
| `GET /api/sessions?tool=&status=&q=&limit=200` | Summaries: tool, id, scoped_id, title, project_dir, status, last_activity, model, account_label, tokens.total, `owned_run` (app-started run state, if any), `can_send` + `send_block_reason`. |
| `GET /api/sessions/{tool}/{id}/transcript` | `{ blocks: [...], truncated, etag }`. Supports `If-None-Match` → 304. |
| `GET /api/sessions/{tool}/{id}/stream` | SSE: sends `transcript` event with new etag whenever the log file size/mtime changes (poll every 1 s server-side), and `run` events for the app-started run on this session. |
| `POST /api/sessions/{tool}/{id}/prompt` | Body `{ text, force?: bool }`. Queues a headless turn resuming the session. 409 if blocked (see Concurrency). Returns `run_id`. |
| `POST /api/sessions/new` | Body `{ tool, cwd, text }`. Starts a new session headlessly in `cwd`. Returns `run_id`; the new session id is filled in once the CLI writes its log. |
| `POST /api/runs/{run_id}/cancel` | Kills the run's process tree. |
| `GET /api/runs/{run_id}` and `GET /api/runs/{run_id}/stream` | Run state (`queued/running/done/failed/cancelled`), exit code, last 64 KiB of stdout/stderr (redacted), SSE stream of output chunks. |
| `GET /api/folders?path=` | Lists subfolders (names only) to pick `cwd` for a new session; restricted to `allowed_roots` when set. Also returns recent project dirs from sessions. |
| `POST /api/pty` | Body `{ tool, cwd, resume_id? }`. Starts an interactive CLI under ConPTY. Returns `pty_id`. |
| `GET /api/pty/{id}/stream` | SSE of raw terminal output (base64 chunks) with replay of the last 256 KiB on connect. |
| `POST /api/pty/{id}/input` | Body `{ data }` (UTF-8 keystrokes, may include escape sequences). |
| `POST /api/pty/{id}/resize` | Body `{ cols, rows }`. |
| `DELETE /api/pty/{id}` | Kill. |
| `GET /api/status` | App version, enabled providers found on PATH, active profile per provider (labels only). |

## Transcript display blocks (`transcript.rs`)

Input: the existing `SessionEvent { time, kind, text, tool_name }`. Output: ordered blocks:

- `user { text, time }` — a human prompt (tool results inside user records are already `ToolResult`, not `User`).
- `assistant { text, time }` — rendered as Markdown in the browser (safe renderer: escape HTML, support code fences, inline code, bold/italic, lists, links).
- `thinking { text, time }` — shown, visually dimmed, with its own collapse toggle that is **open** by default; long thinking (> 600 chars) starts clamped to 6 lines with "Show more".
- `tools { items: [{ name, input_preview, input, result, result_preview, is_error }], time }` — consecutive `ToolCall`/`ToolResult` events between two non-tool blocks are merged into one group. Pair each result with the preceding unmatched call in order. Rendered **collapsed**: one summary row such as `▸ 3 tool calls · Bash, Read, Edit`. Clicking expands to a list of rows `▸ Bash  git status`; clicking a row expands its full input and result (monospace, max-height with scroll). Results over 20 KB are cut with a "truncated" note.
- `system { text, time }` — small grey line.

`input_preview` = first line of the call text, max 120 chars. The block list must be stable for the same input (used for the etag).

## Running prompts (`runner.rs`)

### Headless turn (default for Send)

Each prompt is one official CLI process in print/exec mode that resumes the session and exits when the turn ends. The CLI itself appends to its own session log, so the transcript view updates by re-reading the log.

| Tool | Continue existing session | New session |
| --- | --- | --- |
| Claude | `claude -p --resume <id> --permission-mode <mode>` (prompt on stdin) | `claude -p --permission-mode <mode>` (prompt on stdin) |
| Codex | `codex exec resume <id> -s <sandbox> --skip-git-repo-check -` (prompt on stdin) | `codex exec -s <sandbox> --skip-git-repo-check -C <cwd> -` |
| agy | `agy -p --conversation <id> --mode <mode> <prompt>` | `agy -p --mode <mode> <prompt>` |

Rules:
- Working directory = the session's `project_dir` (must exist; otherwise 409 with a clear reason). New sessions use the requested `cwd`, which must exist and be inside `allowed_roots` when set.
- Session ids must pass the existing `resume_command` id validation. Never build a shell string. Spawn with an argv vector. Resolve the executable from PATH; if it resolves to a `.cmd`/`.bat` shim (Codex via npm), invoke `cmd.exe /d /c <shim>` with only fixed, validated arguments and pass the prompt **only via stdin**, never as an argument. agy is a native `.exe`, so the prompt can be an argument; still reject prompts containing NUL.
- Scoped sessions (`instance` is Some) run with the same environment the launch code uses for that instance (`CODEX_HOME` / `CLAUDE_CONFIG_DIR` pointing at `%APPDATA%\AISwitching\instances\<uuid>`). Reuse helpers from `launch.rs`.
- Hide the console window (`CREATE_NO_WINDOW`), stdin piped then closed after writing the prompt, stdout/stderr captured into the run buffer (ring buffer 1 MiB, last 64 KiB exposed), assign to the app Job Object.
- Timeout: `turn_timeout_minutes`; on timeout kill the tree and mark `failed` with reason `timeout`.
- For a new session, detect the new session id by scanning for a log created after spawn time in the cwd (Claude: `projects/*/*.jsonl` with matching `cwd`; Codex: newest rollout with matching `cwd`; agy: newest history entry). Expose it on the run as soon as found so the UI can switch to the transcript.

### Concurrency

- At most one app-started run per session; further prompts queue FIFO (max 5) and run in order.
- If the session's status is `Running` (or `Idle` with a live CLI process) and the app did not start that process, Send is blocked with reason "đang chạy ở terminal khác" unless the request has `force: true`. The UI shows the reason and a "Gửi vẫn gửi" (send anyway) confirm. Rationale: two writers on one session can corrupt or fork it.
- Global limit: 4 concurrent runs.

### Live terminal (PTY)

For the cases headless mode cannot cover (interactive permission prompts, slash commands, TUI pickers):
- Spawn the interactive CLI (`claude --resume <id>`, `codex resume <id>`, `agy --conversation <id>`, or no resume for a new one) inside ConPTY via `portable-pty`, cwd as above, 120x32 default.
- Keep a 256 KiB output ring buffer for replay. The browser renders with xterm.js loaded from `cdn.jsdelivr.net` (pinned version, SRI hash) and sends keystrokes via `POST input` (batch every 30 ms).
- A PTY counts as the app-owned process for that session, so headless Send to the same session is blocked while the PTY lives (the UI offers "type in terminal" instead).
- PTY sessions are listed in the UI and auto-killed after 30 min with no output and no client attached.

## Web UI

Mobile first, dark theme matching the desktop palette, Vietnamese labels with English fallback following the app language setting (served via `/api/status`).

- **Sessions list**: filter chips (All / Claude / Codex / agy, Running / Recent), search box, rows with tool icon, title, project folder name, relative time, status dot, model. Pull to refresh; auto refresh every 5 s while visible. "+ Phiên mới" button.
- **Session view**: header (title, tool, folder, status, account label), transcript blocks as above, sticky composer at the bottom (multiline textarea, Send, and Stop while a run is active). Shows run state inline ("Đang chạy…", queued count, failure with the last stderr lines). Auto scrolls when already at the bottom. "Mở terminal" button opens the PTY view.
- **New session**: pick tool, pick folder (recent project dirs first, then browse), first prompt, Start.
- **Terminal view**: full-screen xterm with an extra key bar for mobile (Esc, Tab, Ctrl+C, arrows, Enter, 1/2/3).
- No external fonts; only xterm.js from CDN on the terminal page.

## Desktop app parity (owner request 2026-12-16)

The same session management must work **directly in the desktop app** when the owner sits at the PC; the web UI is the remote twin. Both front ends use one backend: `remote::runner` (headless turns, queue, cancel), `remote::transcript` (display blocks) and `remote::pty` live in a shared service object owned by the app (`SessionControl`), which exists even when the HTTP server is disabled. The server only adds HTTP on top.

In the desktop Sessions view (`session_ui.rs`):
- The timeline renders the same display blocks: user and assistant text and thinking visible; consecutive tool calls/results grouped and **collapsed by default** (`egui::CollapsingHeader`), each call expandable to input and result.
- A composer under the timeline (multiline text, Send, Stop while running, queued count, run state and last error lines), with the same concurrency rule and "send anyway" confirm.
- "New session" action: tool, folder picker (recent project dirs + native folder dialog), first prompt.
- Resume keeps the existing "open in a new terminal" action and adds "continue here" (headless) and "open live terminal" (PTY). The desktop PTY view can be a simple monospace terminal widget, or open the same session in the web terminal page served locally; the backend PTY is shared so a session started at the desk can be continued from the phone and vice versa.
- Runs started from either front end appear in both (run list with state; web sees desktop runs and the reverse).

## Logging and privacy

- Never log prompt text, transcript text, tokens or cookies. Log only method, path template, status and duration.
- Run output and transcripts pass through `sessions::redact` before leaving the process.

## Tests

- `transcript.rs`: grouping of consecutive tool events, pairing call/result, previews, stable output.
- `runner.rs`: argv builders for each tool × (resume, new) × settings; rejects bad ids, NUL, `.cmd` path keeps prompt off argv; cwd validation against `allowed_roots`.
- `auth.rs`: header and cookie parsing, constant-time compare, failure throttle.
- `api.rs`: a test that starts the server on `127.0.0.1:0`, checks 401 without token, 200 with token on `/api/sessions` using fixture sessions, and `/login` cookie flow.
- Settings serde: old `settings.json` without `remote` still loads.

## Done criteria

1. `cargo build --release` and `cargo test` pass.
2. With Remote access enabled, opening `http://<pc-ip>:8787/?token=...` from a phone on the same network lists sessions of all three tools and shows transcripts with collapsed tool calls.
3. Sending a prompt to a finished Claude, Codex and agy session continues the same session id (verified in its log) and the reply appears in the web view without reload.
4. Starting a new session from the web creates a session that also appears in the desktop Sessions view.
5. Stop kills the run. Closing the app kills app-started runs and PTYs.
6. Disabled by default; with it disabled no port is open.

## Addendum 2 (owner request 2026-12-16, after resume)

### Desktop: "Remote" tab
A new top-level page next to Overview/Sessions/Statistics/Settings (replaces the earlier "Settings section" idea): start/stop switch, state and error reason, bind/port, LAN URLs with copy, one-tap link with token, token copy/regenerate, permission selects, connected clients count and last request time.

### Web UI = the app in a browser
Web navigation has the same pages as the desktop app: Overview, AI accounts (profiles per provider), Sessions, Statistics, Settings.
- Overview / AI accounts: profiles with active marker, plan, quota bars with reset times, "Check quota" (one or all, through the existing quota worker and its cooldowns), switch active profile (same `Vault::switch` path and running-process rules as desktop, with confirm).
- Statistics: same aggregates as the desktop Statistics page.
- Settings: the non-secret app settings (language, theme, quota schedule, alerts, remote permission modes). No credential values, tokens or snapshot contents are ever sent to the browser.
- Out of scope on web: adding accounts by logging in (needs a browser on the PC), import/export of the vault.

### Slash commands
- Native support comes from the live terminal (PTY): the real CLI TUI, so every command (`/new`, `/skills`, `/model`, pickers, permission prompts) behaves as at the desk. Web and desktop composers offer "open in terminal" for this.
- Composer conveniences: `/new` opens the new-session dialog for the same tool and folder. Claude custom commands and skills are passed through to `claude -p`. Any other input starting with `/` shows a hint with a button that opens the terminal and types it there, instead of sending it as plain prompt text.
