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

## agy

Inspect `%USERPROFILE%\.gemini` under `antigravity-cli` and `antigravity`. Match the conversation ID across these sources:

| Relative path | Purpose |
| --- | --- |
| `history.jsonl` | Conversation metadata and workspace URI; decode escaped path components. |
| `brain/<id>/.system_generated/logs/transcript.jsonl` | Readable events for the timeline, when present. |
| `presence/<id>.lock` | Activity evidence, not conversation content. |
| `conversations/<id>.db` | Fallback discovery for conversations without a readable transcript. Do not interpret binary content as JSONL. |

The absence of a transcript does not imply an empty conversation. Model information may be unknown and missing usage can appear as zero.

## Reading and interpreting results

The viewer reads shared files without modifying them. Large-file summaries sample the beginning and end; the default timeline tail is 2 MiB. A partial first or last record and malformed lines can be skipped. Refreshing may reveal a record once the CLI finishes writing it. Status combines tool-specific evidence and timestamps; neither a stale lock nor a recent write guarantees that a user is working.

The statistics worker tracks offsets, file metadata, deduplication state and time buckets separately. A session counts once per active group; adding group counts can double-count it. Activity duration excludes gaps over ten minutes within a log, but concurrent logs can overlap. Attribution uses the most recent recorded switch for that tool at the event time. Earlier events may be unassigned and open sessions can outlive a switch. Local counts for quota windows require matching reset data and are not provider percentages.

Treat Markdown timelines as private even after automatic redaction. For parser changes, add a small invented example and exercise incomplete lines, missing fields, duplicate IDs and completed sessions. Never copy a real transcript into a fixture.
