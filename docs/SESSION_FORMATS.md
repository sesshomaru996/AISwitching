# Local session formats

These are reader assumptions, not provider API guarantees. Paths below are relative to each tool's configuration root. The [synthetic fixtures](../tests/fixtures/sessions) illustrate supported shapes without requiring a login.

## Codex

Under `CODEX_HOME` (default `%USERPROFILE%\.codex`), `sessions/**/rollout-*.jsonl` contains timestamped records with `type` and `payload`. `session_index.jsonl` provides thread titles. The reader uses session metadata for the ID and working directory, turn context for model information, response items for messages and tools, and event messages for turn state and usage.

```json
{"timestamp":"2026-01-01T00:00:00Z","type":"session_meta","payload":{"id":"demo","cwd":"example-project"}}
```

A writer lock under `thread-writer-locks` and turn completion evidence help distinguish active work from a recent but completed turn. A running background process alone is not evidence that every thread is active.

For statistics, use the final token count for a turn. Take cumulative deltas where available, otherwise last-token usage. Subtract cached reads from input and do not add reasoning tokens to output again. Compressed archives and databases are not part of this log index.

## Claude Code

Under `CLAUDE_CONFIG_DIR` (default `%USERPROFILE%\.claude`), `projects/<encoded-project>/*.jsonl` stores messages. Prefer record fields such as `sessionId`, `cwd`, `timestamp` and `message.model` over reconstructing a path from the directory name. `sessions/<pid>.json` provides a process-to-session hint; verify that the process is still alive.

```json
{"type":"user","sessionId":"demo","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":"Example question"}}
```

Content may be a string or typed blocks including text, thinking, tool use and tool results. A tool result inside a user record is not another human prompt. Usage can distinguish input, output, cache reads and cache creation. The statistics reader deduplicates IDs within a file and treats subagent logs separately.

## Antigravity

Inspect `%USERPROFILE%\.gemini` under `antigravity-cli` and `antigravity`. Match the conversation ID across these sources:

| Relative path | Purpose |
| --- | --- |
| `history.jsonl` | Conversation metadata and workspace URI; decode escaped path components. |
| `brain/<id>/.system_generated/logs/transcript.jsonl` | Readable events for the timeline, when present. |
| `presence/<id>.lock` | Activity evidence, not conversation content. |
| `conversations/<id>.db` | Fallback discovery for conversations without a readable transcript. Do not interpret binary content as JSONL. |

The absence of a transcript does not imply an empty conversation. Model information may be unknown and missing usage can appear as zero.

## Sessions workspace and isolated launches

**Working** includes Running and Waiting (the internal `Idle` status), not finished sessions with older alerts. Waiting here means a recently active session, not necessarily an explicit request for user input. Use **All sessions** to see finished sessions. Explicit session links and Statistics selections can open completed work.

Presentation is read-only. A Codex user block such as `# Files mentioned by the user: …` followed by `## My request:` displays the request first; its original text is expandable. Native task notifications show status and summary, and mentions show the triggering message. Setup context and memory citation metadata are collapsed. Search and exports use the underlying redacted text, not the shortened view.

Sessions also reads Codex `archived_sessions` and the CLI homes under `%APPDATA%\AISwitching\instances\<UUID>` with a valid `aiswitching.json` launch marker (`provider` and `profile_id`). The assigned profile describes the launch, not proof of later requests. Scoped sessions are keyed by instance as well as provider and session ID. Global resume and copy-resume are disabled for them. For ordinary sessions, Resume opens a **new terminal using the current CLI login** after confirmation; verify the directory and login first.

Pins, favorites, custom labels, tags and the local archive are stored in `%APPDATA%\AISwitching\session_workspace.json` as local, unencrypted metadata. These actions do not rename, move or delete CLI files. Statistics can still include archived sessions. Historical account labels in Sessions use the switch at session start; Statistics can assign individual events to different accounts. The two views may differ.

The worker caches parsed metadata, not conversations, by file size and modification time. The selected conversation reads up to 2 MiB, in pages of 50 events. Search and error filtering apply to loaded events only. The export preview lists the sessions to include, not the full text. Exports are limited to 64 MiB and retain paths and potentially sensitive conversation content. Notifications can hide titles, filter event types and apply local quiet hours. Waiting, approval and failure labels require explicit log/registry signals; a tool request is not proof a command is still running.

## Reading and interpreting results

The viewer reads shared files without modifying them. Large-file summaries sample the beginning and end; the default timeline tail is 2 MiB. A partial first or last record and malformed lines can be skipped. Refreshing may reveal a record once the CLI finishes writing it. Status combines tool-specific evidence and timestamps; neither a stale lock nor a recent write guarantees that a user is working.

The statistics worker tracks offsets, file metadata, deduplication state and time buckets separately. A session counts once per active group; adding group counts can double-count it. Activity duration excludes gaps over ten minutes within a log, but concurrent logs can overlap. Attribution uses the most recent recorded switch for that tool at the event time. Earlier events may be unassigned and open sessions can outlive a switch. Local counts for quota windows require matching reset data and are not provider percentages.

Treat Markdown timelines as private even after automatic redaction. For parser changes, add a small invented example and exercise incomplete lines, missing fields, duplicate IDs and completed sessions. Never copy a real transcript into a fixture.
