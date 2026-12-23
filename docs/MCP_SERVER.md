# AI Center as a local MCP server

AI Center can show another AI your **cached** quotas without opening a window or signing in. If you allow it, that AI can also ask Codex or Antigravity to work on a local Git project. That uses your quota. There is no account-switching or settings tool.

## Connect a client

1. In **Settings → MCP → AI Center as MCP server**, turn on Claude Code, Codex or Antigravity under **Add to tools**. If there is already a different entry named `ai-center`, check it before agreeing to replace it. The app backs up the configuration and offers Undo.
2. Start a new session in that client. Ask “What quota is left?” The data is only as recent as the last check in AI Center.
3. Optional: **Let AI tools hand over work** is off by default. To use it, enable it and choose **Add folders…** under **Allowed folders**. You can select several folders at once; subfolders are included. Only add folders you trust, and prefer single projects to a broad parent directory. Choose the maximum number of simultaneous jobs (default 2, range 1–4). Only allow clients you trust: they can request writes, not just reviews.

For scripts, use one of the following in place of those switches. Setup prints one line and fails rather than replacing a conflicting entry.

~~~powershell
.\ai-center.exe mcp-setup claude
.\ai-center.exe mcp-setup codex
.\ai-center.exe mcp-setup agy
~~~

The client launches the private copy at **%USERPROFILE%\.ai-center\bin\ai-center.exe** with the single argument **mcp**. It uses JSON-RPC over standard input/output, not a network port. You can update the main app while a client is running. On startup the app refreshes a different copy unless it has a newer file version. Existing sessions keep using their running version.

## Four tools

| Tool | What to ask for |
| --- | --- |
| quota | All tools, or filter by **tool**: codex, claude or agy. An asterisk marks the active profile. Shows counted five-hour and weekly balances, reset times in UTC, cache age in minutes, stale data, error class and recent cooldowns when known. Email addresses are masked. |
| delegate | Provide **agent** (codex or agy), **folder** (absolute path) and **task** (up to 32 KiB). Optional **label**, **mode** (read by default, or write), **timeout_minutes** (1–240, default 40). Returns an ID immediately. |
| job | Without **id**, lists the last ten jobs. With **id**, shows status and activity. Set **wait_seconds** to 0–50 to wait for a change. Finished jobs include the reason, up to 4,000 characters of the final message, and up to 20 paths plus the total from Git status. This can include changes already present before the job. |
| stop_job | Give the job **id**. Stops only a job started by AI Center, not a normal interactive session. It does not undo edits. |

Privacy mode shows account aliases and hides job labels. It also hides folders and results in the AI Center window. The client that asks for a job by ID still gets its answer and changed paths, because it cannot use the work otherwise.

## What can run

The folder must be in a local Git work tree inside an allowed folder. AI Center checks resolved paths twice, including junctions. Drive roots, the home folder, private AI and SSH directories, AI Center data, UNC and WSL paths are not valid targets. Only one writer can run in a work tree across all clients. A delegated job cannot delegate again.

The agent must be installed and ready to use. Codex runs with read-only or workspace-write sandboxing. Antigravity uses sandboxed print mode with plan or accept-edits. AI Center does not grant trust, bypass approvals or enable network access. If approval or login is required, resolve it yourself in the original tool. Quota and login failures indicate a cooldown and whether the other CLI is installed and not cooling down; AI Center does not probe it, retry or switch agents automatically.

Closing the client does not cancel a job. Use **Settings → MCP → Jobs** to stop it or read its result. Ten minutes without output or file changes counts as stalled. If a supervisor dies, Windows closes its job object and the job is reported lost.

## Local files and removal

Each job gets a folder under **%USERPROFILE%\.ai-center\jobs**. It contains status, a Windows-protected task, a short masked local log (at most 5 MB) and, during Codex execution, its output file. Treat project content and results as private. Don't include credentials in tasks. On startup the desktop app removes finished jobs older than 14 days or beyond the most recent 100. The MCP process does not perform that cleanup.

Turn off delegation to prevent new jobs. Stop any work still running, then turn off each client under **Add to tools** or append **--remove** to the corresponding setup command. Restart those clients. Removing the configuration does not erase history. After closing clients and stopping jobs you can delete the private bin and jobs folders if you no longer need them.

