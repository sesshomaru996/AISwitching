# Khảo sát định dạng log phiên: Codex, Claude Code và agy (Windows)

Tài liệu kỹ thuật phục vụ xây dựng trình xem phiên (Session Viewer) trong **AISwitching** (`eframe` + `serde_json` + `chrono` + `windows-sys`). Mọi số liệu thống kê được khảo sát trực tiếp trên máy Windows này; toàn bộ ví dụ đã được tổng hợp và ẩn danh hoàn toàn.

---

## 1. Tổng quan so sánh

| Tiêu chí | Codex | Claude Code | agy (`antigravity-cli` / `antigravity`) |
| :--- | :--- | :--- | :--- |
| **Đường dẫn log chính** | `%USERPROFILE%\.codex\sessions\YYYY\MM\DD\rollout-*.jsonl` | `%USERPROFILE%\.claude\projects\<encoded-cwd>\<uuid>.jsonl` | `%USERPROFILE%\.gemini\antigravity-cli\brain\<uuid>\.system_generated\logs\transcript.jsonl` (và `.gemini\antigravity\...`) |
| **File index / metadata** | `session_index.jsonl`, `state_5.sqlite` | `.claude\sessions\<pid>.json` | `conversation_summaries.db` (SQLite WAL), `history.jsonl` |
| **Định dạng chính** | UTF-8 JSONL (`.zst` khi archive) | UTF-8 JSONL + JSON registry | JSONL (`transcript*.jsonl`) + SQLite 3 (`conversation_summaries.db`, `conversations\<uuid>.db` chứa Protobuf BLOB) |
| **Khả năng đọc văn bản** | **Đầy đủ** trừ `reasoning.encrypted_content` (chỉ đọc được `summary_text`) | **Đầy đủ** (100% JSON văn bản thuần) | **Đầy đủ** qua `transcript.jsonl`; **một phần** nếu chỉ có `conversations\<uuid>.db` (Protobuf BLOB không kèm `.proto`) |
| **Nhận biết phiên đang chạy** | Rollout mới ghi, lượt chưa kết thúc | Log mới ghi, chưa kết thúc lượt, registry không báo idle | Transcript mới ghi, bước còn hoạt động |
| **Nguồn xác định dự án (`cwd`)** | `session_meta.payload.cwd`, `turn_context.payload.cwd`, `state_5.sqlite` | Trường `cwd` trong JSONL hoặc `sessions\<pid>.json` (không decode tên thư mục!) | `conversation_summaries.workspace_uris` (`file:///...`), `history.jsonl` (`workspace`) |
| **Độ lớn file điển hình** | 152 KB – 19.9 MB (median ~672 KB; 1 dòng tới 1.29 MB) | 187 KB – **105.4 MB** (median ~1.98 MB; 1 dòng tới **2.41 MB**) | `transcript.jsonl`: 0.5 KB – 1.04 MB (median ~238 KB); `conversations/*.db`: tới 40.8 MB |
| **Rủi ro chính khi parse** | Lock file không đọc được; dòng `compacted`/`world_state` lớn; archive `.zst` | File >100 MB & dòng `api-request-blob` >2 MB làm treo UI nếu đọc hết | File `.lock` cũ vẫn tồn tại; SQLite WAL cần đọc RO; ~3% phiên cũ thiếu `transcript.jsonl` |

---

## 2. Codex (`%USERPROFILE%\.codex`)

### 2.1. Đường dẫn lưu trữ
- **Index nhẹ**: `%USERPROFILE%\.codex\session_index.jsonl` (~17 KB, 122 dòng).
- **Log phiên hoạt động / gần đây**: `%USERPROFILE%\.codex\sessions\YYYY\MM\DD\rollout-<YYYY-MM-DDTHH-MM-SS>-<uuidv7>.jsonl`.
- **Phiên đã lưu trữ (archived)**: `%USERPROFILE%\.codex\archived_sessions\rollout-*.jsonl.zst` (nén Zstandard).
- **SQLite bổ trợ (chế độ WAL)**:
  - `%USERPROFILE%\.codex\state_5.sqlite` (~2.4 MB): bảng `threads` (267 dòng) chứa `id`, `rollout_path`, `cwd`, `title`, `model`, `model_provider`, `tokens_used`, `created_at`, `updated_at`, `archived`, `git_branch`, `first_user_message`, `preview`, `originator`, `source`.
  - `%USERPROFILE%\.codex\thread_history_1.sqlite` (~481 MB): bảng `thread_turns` (807 dòng), `thread_items` (45,019 dòng), `thread_history_projection_state`.
- **Lock phiên đang mở**: `%USERPROFILE%\.codex\thread-writer-locks\<session_id>.lock` (kèm `.coordination.lock`).

### 2.2. Định dạng & Sơ đồ trường
Khảo sát 31 file `sessions\**\*.jsonl` (tổng 10,650 dòng, 0 dòng lỗi JSON).

1. **`session_index.jsonl`** — mỗi dòng là 1 JSON object:
   - `id` (`str`), `thread_name` (`str`), `updated_at` (`str`, ISO-8601 UTC).
2. **`rollout-*.jsonl`** — mọi dòng đều có lớp vỏ chung:
   ```text
   { timestamp: str (RFC3339), ordinal: int, type: str, payload: object, metadata?: object }
   ```
   Các giá trị `type` và cấu trúc `payload` quan sát được:
   - **`session_meta`** (dòng đầu tiên, 31/31 file):
     - `payload.id`, `payload.session_id`, `payload.timestamp`, `payload.cwd`, `payload.cli_version`, `payload.model_provider`, `payload.originator` (`"Codex Desktop"` | `"codex_exec"`), `payload.source` (`"vscode"` | `"exec"`), `payload.thread_source`, `payload.history_mode`, `payload.account_scoped`.
     - `payload.git`: `{ branch, commit_hash, repository_url }`.
     - `payload.runtime_workspace_roots`: `list[str]`.
     - `payload.base_instructions`: `{ text, provenance }`, `payload.context_window`: `{ window_id }`.
   - **`turn_context`** (mỗi lượt chạy):
     - `payload.turn_id`, `payload.root_turn_id`, `payload.cwd`, `payload.model`, `payload.effort`, `payload.summary`, `payload.approval_policy`, `payload.approvals_reviewer`, `payload.collaboration_mode.{mode, settings}`, `payload.sandbox_policy`, `payload.file_system_sandbox_policy`, `payload.permission_profile`.
   - **`response_item`** (dữ liệu hội thoại & tool call, phân biệt qua `payload.type`):
     - `message`: `role` (`"developer"` | `"user"` | `"assistant"`), `phase`, `status`, `id`, `content: [{ type: "input_text" | "output_text" | "input_image", text? }]`.
     - `reasoning`: `id`, `summary: [{ type: "summary_text", text }]`, `encrypted_content: str` *(được mã hóa phía server, không đọc trực tiếp được văn bản reasoning gốc; chỉ hiển thị được `summary`)*.
     - `function_call`: `id`, `call_id`, `name`, `namespace`, `arguments` *(chuỗi JSON)*, `status`.
     - `function_call_output`: `id`, `call_id`, `output` *(`str` hoặc `list`)*.
     - `custom_tool_call`: `id`, `call_id`, `name`, `input`, `status`.
     - `custom_tool_call_output`: `id`, `call_id`, `output` *(`str` hoặc `list`)*.
     - `web_search_call`: `id`, `action`, `status`.
     - `additional_tools`: `id`, `role: "developer"`, `tools: list`.
   - **`event_msg`** (sự kiện vòng đời & thống kê, phân biệt qua `payload.type`):
     - `task_started`: `turn_id`, `root_turn_id`, `started_at`, `model_context_window`, `collaboration_mode_kind`, `turn_attribution`.
     - `task_complete`: `turn_id`, `root_turn_id`, `started_at`, `completed_at`, `duration_ms`, `time_to_first_token_ms`, `last_agent_message` (`str | null`), `error`.
     - `turn_aborted`: `turn_id`, `root_turn_id`, `started_at`, `completed_at`, `duration_ms`, `reason`.
     - `thread_settings_applied`: `thread_id`, `thread_settings`.
     - `item_completed`: `thread_id`, `turn_id`, `started_at_ms`, `completed_at_ms`, `content_token_count`, `item` (có `item.type` ∈ `UserMessage`, `AgentMessage`, `Reasoning`, `CommandExecution`, `McpToolCall`, `FileChange`, `WebSearch`, `ContextCompaction`, `ImageView`, `FunctionCallOutput`).
     - `token_count`:
       - `info` (`dict | null`): `model_context_window`, `last_usage_includes_reasoning`, `last_token_usage`, `total_token_usage` (mỗi object gồm: `input_tokens`, `cached_input_tokens`, `cache_write_input_tokens`, `output_tokens`, `reasoning_output_tokens`, `total_tokens`).
       - `rate_limits`: `limit_id`, `limit_name`, `plan_type`, `primary`, `secondary`, `credits`.
   - **`token_usage_record`**:
     - `payload`: `model`, `response_id`, `session_id`, `thread_id`, `turn_id`, `root_turn_id`, `usage` (cùng 6 trường token như trên), `turn_token_usage`, `thread_token_usage`.
   - **`world_state`** (`payload.{full, state}`) & **`compacted`** (`payload.{window_id, window_number, message, replacement_history, latest_token_usage_record}`).

### 2.3. Cách nhận biết dự án, thời điểm, mô hình
- **Thư mục dự án (`cwd`)**: Luôn có ở dòng đầu `session_meta.payload.cwd` (và lặp lại trong từng `turn_context.payload.cwd`); hoặc tra nhanh từ `state_5.sqlite` cột `threads.cwd`.
- **Thời điểm**: Trường `timestamp` (UTC) ở cấp top-level của mỗi dòng, hoặc `updated_at` trong `session_index.jsonl`, kết hợp `mtime` file.
- **Mô hình**: Lấy từ `turn_context.payload.model` (khi bắt đầu turn) và `token_usage_record.payload.model` (model thực tế phản hồi).

### 2.4. Ví dụ rút gọn (dữ liệu tổng hợp)
`session_index.jsonl`:
```json
{"id":"00000000-0000-7000-8000-000000000001","thread_name":"Demo session summary","updated_at":"2026-12-14T10:05:12Z"}
```

`rollout-2026-12-14T10-00-00-00000000-0000-7000-8000-000000000001.jsonl`:
```json
{"timestamp":"2026-12-14T10:00:00.100Z","ordinal":0,"type":"session_meta","payload":{"id":"00000000-0000-7000-8000-000000000001","session_id":"00000000-0000-7000-8000-000000000001","cwd":"D:\\Projects\\demo-app","originator":"codex_exec","source":"exec","cli_version":"0.177.4","model_provider":"openai"}}
{"timestamp":"2026-12-14T10:00:00.150Z","ordinal":1,"type":"turn_context","payload":{"turn_id":"turn-001","cwd":"D:\\Projects\\demo-app","model":"gpt-6.2-sol","effort":"medium"}}
{"timestamp":"2026-12-14T10:00:00.200Z","ordinal":2,"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Check Cargo.toml dependencies."}]}}
{"timestamp":"2026-12-14T10:00:01.000Z","ordinal":3,"type":"response_item","payload":{"type":"reasoning","id":"rs_01","summary":[{"type":"summary_text","text":"Reading Cargo.toml to inspect crates."}],"encrypted_content":"<REDACTED_ENCRYPTED_REASONING>"}}
{"timestamp":"2026-12-14T10:00:01.200Z","ordinal":4,"type":"response_item","payload":{"type":"function_call","call_id":"call_01","name":"read_file","arguments":"{\"path\":\"Cargo.toml\"}","status":"completed"}}
{"timestamp":"2026-12-14T10:00:02.500Z","ordinal":5,"type":"event_msg","payload":{"type":"token_count","info":{"model_context_window":200000,"last_token_usage":{"input_tokens":1200,"cached_input_tokens":800,"cache_write_input_tokens":0,"output_tokens":150,"reasoning_output_tokens":40,"total_tokens":1350}}}}
```

### 2.5. Độ lớn file, rủi ro & đề xuất parse
- **Độ lớn (31 file)**: tổng **42.29 MB**; min **152 KB**, median **672 KB**, p90 **2.37 MB**, max **19.88 MB**; dòng lớn nhất **1.29 MB**. Ngoài ra `thread_history_1.sqlite` đạt **481 MB**.
- **Rủi ro**:
  - `.codex\thread-writer-locks\<id>.lock` bị khóa độc quyền ở mức OS (`ERROR_SHARING_VIOLATION`) cả khi lượt đã kết thúc — chỉ dùng để nhận biết phiên còn mở, không cố đọc nội dung.
  - Một số dòng `compacted`, `world_state`, `additional_tools` rất nặng (>1 MB/dòng).
  - `reasoning.encrypted_content` không giải mã được ở client.
  - Phiên cũ lưu dưới `archived_sessions\*.jsonl.zst` cần giải nén Zstandard.
- **Đề xuất parse**:
  - **Liệt kê phiên**: Đọc `session_index.jsonl` + đọc **chỉ dòng đầu tiên** (`session_meta`) của từng `sessions\**\*.jsonl` để lấy `cwd`, `id`, `timestamp` (tránh đọc hết file); kết hợp kiểm tra lock trong `thread-writer-locks\`.
  - **Xem phiên**: Mở file bằng `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`, đọc đoạn cuối (tail-read 512 KB, căn lề theo `\n`), lọc bỏ nhanh các dòng `"type":"world_state"` hoặc `"additional_tools"` trước khi deserialize đầy đủ, và theo dõi tăng dần theo `byte_offset` (bỏ qua dòng cuối chưa có `\n`).

---

## 3. Claude Code (`%USERPROFILE%\.claude`)

### 3.1. Đường dẫn lưu trữ
- **Log phiên chính**: `%USERPROFILE%\.claude\projects\<encoded-cwd>\<session-uuid>.jsonl`
  - Quy tắc `<encoded-cwd>`: thay ký tự `:` và `\` bằng `-` (ví dụ `D:\Projects\demo-app` → `D--Projects-demo-app`).
- **Log subagent & kết quả tool tràn kích thước**:
  - `%USERPROFILE%\.claude\projects\<encoded-cwd>\<session-uuid>\subagents\agent-<id>.jsonl` (kèm `.meta.json`, `.prefix.json`).
  - `%USERPROFILE%\.claude\projects\<encoded-cwd>\<session-uuid>\tool-results\<id>.txt`.
- **Registry phiên đang chạy**: `%USERPROFILE%\.claude\sessions\<pid>.json` (đi kèm `<pid>.<sha256>.key`).

### 3.2. Định dạng & Sơ đồ trường
Khảo sát 43 file `.jsonl` (tổng 34,871 dòng, 0 dòng lỗi JSON).

1. **Registry phiên đang chạy (`sessions\<pid>.json`)**:
   - `pid` (`int`), `sessionId` (`str`), `cwd` (`str`), `startedAt` (`int`, epoch ms), `updatedAt` (`int`), `status` (`str`), `statusUpdatedAt` (`int`), `procStart` (`str`), `procStartFt` (`str`, Windows FILETIME), `version` (`str`), `kind` (`"interactive"`), `entrypoint` (`"claude-desktop"` | CLI), `name` (`str`), `messagingSocketPath` (`str`), `hostSessionId` (`str`).
2. **Transcript (`projects\<encoded-cwd>\<uuid>.jsonl`)**:
   - **Trường chung trên bản ghi hội thoại**: `type`, `uuid`, `parentUuid` (`str | null`), `sessionId`, `cwd`, `gitBranch`, `version`, `timestamp` (ISO-8601 UTC), `isSidechain` (`bool`), `entrypoint`, `userType`.
   - **Các `type` chính cho trình xem phiên**:
     - `user` (6,835 dòng):
       - `message`: `{ role: "user", content: str | [{ type: "text", text } | { type: "tool_result", tool_use_id, content: str | list, is_error?: bool }] }`.
       - Metadata bổ trợ: `toolUseResult`, `sourceToolUseID`, `sourceToolAssistantUUID`, `promptId`, `permissionMode`, `isMeta`.
     - `assistant` (9,912 dòng):
       - `message`: `{ id, type: "message", role: "assistant", model, stop_reason ("end_turn" | "tool_use" | "stop_sequence"), content: [...], usage: {...} }`.
       - Block trong `message.content`:
         - `thinking`: `{ type: "thinking", thinking: str, signature: str }`
         - `tool_use`: `{ type: "tool_use", id: str, name: str, input: dict }`
         - `text`: `{ type: "text", text: str }`
       - `message.usage`: `input_tokens`, `output_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `cache_creation.{ephemeral_5m_input_tokens, ephemeral_1h_input_tokens}`, `output_tokens_details.thinking_tokens`, `server_tool_use.{web_fetch_requests, web_search_requests}`, `service_tier`, `speed`.
       - Ngoài ra ở top-level có `requestId`, `thinkingDurationMs`, `effort`, `isApiErrorMessage`, `error`.
     - `system` (482 dòng): `subtype` ∈ `"stop_hook_summary"`, `"compact_boundary"`, `"informational"`, kèm `content`, `level`, `hookCount`, `hookErrors`, `stopReason`.
     - `summary` *(xuất hiện khi compaction ở một số phiên bản Claude Code)*: `{ type: "summary", summary: str, leafUuid: str }`. *(Ghi chú: trên máy này Claude Code 2.1.x ghi `system` với `subtype: "compact_boundary"` + `last-prompt`; parser nên hỗ trợ cả `summary` lẫn `compact_boundary`.)*
     - `cost-state` (258 dòng): `totalCostUSD`, `modelUsage`, `totalDuration`, `totalAPIDuration`, `totalToolDuration`, `totalLinesAdded`, `totalLinesRemoved`.
     - `last-prompt` (2,179 dòng): `lastPrompt`, `leafUuid`, `sessionId`.
   - **Các `type` nội bộ / nhiễu (chiếm ~43% số dòng, nên bỏ qua mặc định)**:
     - `attachment` (3,765), `api-request` (3,028), `atis-latch` (2,100), `api-request-blob` (1,848 — kích thước rất lớn), `queue-operation` (1,570), `mode` (1,024), `data-flow-records` (502), `file-history-snapshot` (392), `pr-link` (251), `api-request-route` (226), `file-history-delta` (226), `tools-used` (199), `api-request-shape` (51), `derived-from` (9), `denial-counts` (6), `data-flow-incomplete` (5), `session-owner` (3).

### 3.3. Cách nhận biết dự án, thời điểm, mô hình
- **Dự án (`cwd`)**: Đọc trường `cwd` từ bản ghi `user`/`assistant` trong `.jsonl` hoặc từ `sessions\<pid>.json`. **Không** decode ngược tên thư mục `<encoded-cwd>` vì `-` vừa đại diện cho `\`, `:` và dấu `-` gốc trong tên thư mục.
- **Thời điểm**: Trường `timestamp` (ISO-8601 UTC) trên từng dòng `user`/`assistant`/`system`; hoặc `startedAt`/`updatedAt` trong `sessions\<pid>.json`.
- **Mô hình**: `message.model` trong bản ghi `assistant` (hoặc `requestedModel` ở top-level `assistant`).

### 3.4. Ví dụ rút gọn (dữ liệu tổng hợp)
`sessions\12345.json`:
```json
{"pid":12345,"sessionId":"11111111-1111-4111-8111-111111111111","cwd":"D:\\Projects\\demo-app","startedAt":1797240000000,"updatedAt":1797240300000,"status":"idle","entrypoint":"claude-cli","kind":"interactive","version":"2.1.345","name":"demo-task"}
```

`projects\D--Projects-demo-app\11111111-1111-4111-8111-111111111111.jsonl`:
```json
{"type":"user","uuid":"u-001","parentUuid":null,"sessionId":"11111111-1111-4111-8111-111111111111","cwd":"D:\\Projects\\demo-app","gitBranch":"main","version":"2.1.345","timestamp":"2026-12-14T10:00:00.000Z","message":{"role":"user","content":"Inspect src/main.rs"}}
{"type":"assistant","uuid":"a-001","parentUuid":"u-001","sessionId":"11111111-1111-4111-8111-111111111111","cwd":"D:\\Projects\\demo-app","timestamp":"2026-12-14T10:00:02.100Z","message":{"id":"msg_01","type":"message","role":"assistant","model":"claude-sonnet-5-5","stop_reason":"tool_use","content":[{"type":"thinking","thinking":"Need to read src/main.rs first.","signature":"<REDACTED>"},{"type":"tool_use","id":"toolu_01","name":"Read","input":{"file_path":"D:\\Projects\\demo-app\\src\\main.rs"}}],"usage":{"input_tokens":850,"cache_creation_input_tokens":200,"cache_read_input_tokens":400,"output_tokens":95,"output_tokens_details":{"thinking_tokens":30}}}}
{"type":"user","uuid":"u-002","parentUuid":"a-001","sessionId":"11111111-1111-4111-8111-111111111111","cwd":"D:\\Projects\\demo-app","timestamp":"2026-12-14T10:00:02.400Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_01","content":"fn main() {}","is_error":false}]}}
{"type":"system","subtype":"compact_boundary","uuid":"s-001","parentUuid":"u-002","sessionId":"11111111-1111-4111-8111-111111111111","cwd":"D:\\Projects\\demo-app","timestamp":"2026-12-14T10:01:00.000Z","content":"Conversation compacted"}
{"type":"cost-state","sessionId":"11111111-1111-4111-8111-111111111111","totalCostUSD":0.0124,"totalDuration":4200,"totalLinesAdded":10,"totalLinesRemoved":2}
```

### 3.5. Độ lớn file, rủi ro & đề xuất parse
- **Độ lớn (42 file chính)**: tổng **351.84 MB**; min **187 KB**, median **1.98 MB**, p90 **17.47 MB**, max **105.42 MB**; dòng đơn lớn nhất **2.41 MB**.
- **Rủi ro**:
  - File rất lớn (>100 MB) và dòng `api-request-blob` / ảnh base64 dài >2 MB có thể làm cạn bộ nhớ hoặc treo frame GUI nếu parse toàn bộ file.
  - Phiên có thể phân nhánh theo `parentUuid` hoặc tách ra `subagents\agent-*.jsonl` (`isSidechain: true`).
  - File `sessions\<pid>.json` có thể còn sót lại (stale) nếu process bị kill đột ngột → bắt buộc xác thực PID còn sống và khớp thời điểm tạo process (`procStartFt`).
- **Đề xuất parse**:
  - **Pre-filter trước khi parse JSON**: Quét theo dòng bằng byte slice, chỉ gọi `serde_json::from_slice` nếu dòng chứa `"type":"user"`, `"type":"assistant"`, `"type":"system"`, `"type":"summary"`, `"type":"cost-state"` hoặc `"type":"last-prompt"`. Cách này loại bỏ hoàn toàn gánh nặng từ `api-request-blob` và `atis-latch`.
  - **Tail-read + Incremental**: Đọc ngược từng block 512 KB từ cuối file để dựng ngay 50–100 tin nhắn cuối; khi file tăng kích thước, chỉ đọc phần byte mới từ `last_offset`.

---

## 4. agy — Antigravity CLI & Desktop (`%USERPROFILE%\.gemini\antigravity-cli` & `antigravity`)

### 4.1. Đường dẫn lưu trữ
Cả CLI (`antigravity-cli`) lẫn Desktop/IDE (`antigravity`) đều dùng chung kiến trúc dữ liệu:
- **SQLite tổng hợp phiên**:
  - `%USERPROFILE%\.gemini\antigravity-cli\conversation_summaries.db` (~1.51 MB, WAL mode; trên máy này chứa 88 dòng gồm cả `app_data_dir = 'antigravity-cli'` (70) và `'antigravity'` (18)).
  - `%USERPROFILE%\.gemini\antigravity\conversation_summaries.db` (~815 KB).
- **Transcript văn bản thuần (nguồn đọc chính)**:
  - `%USERPROFILE%\.gemini\antigravity-cli\brain\<uuid>\.system_generated\logs\transcript.jsonl` (68/70 phiên CLI) và `transcript_full.jsonl` (bản không cắt ngắn các trường dài), kèm thư mục `chunks\transcript\*.jsonl`.
  - Tương tự dưới `%USERPROFILE%\.gemini\antigravity\brain\<uuid>\.system_generated\logs\transcript.jsonl`.
- **SQLite chi tiết từng phiên (Protobuf BLOB)**:
  - `%USERPROFILE%\.gemini\antigravity-cli\conversations\<uuid>.db` (70 file, tổng 284.5 MB).
  - `%USERPROFILE%\.gemini\antigravity\conversations\<uuid>.db` (20 file).
- **Lịch sử prompt**: `%USERPROFILE%\.gemini\antigravity-cli\history.jsonl` (~49 KB, 217 dòng).
- **Lock phiên đang mở**: `%USERPROFILE%\.gemini\antigravity-cli\presence\<uuid>.lock` (70 file 0-byte) và `%USERPROFILE%\.gemini\antigravity\presence\<uuid>.lock`.
- **Log chẩn đoán & file nhị phân khác**:
  - `cli.log` (0 B) và `log\cli-YYYYMMDD_HHMMSS.log` (~16–42 KB): log kỹ thuật định dạng `glog` (`I1214 21:58:59.768711 ...`), **không chứa nội dung hội thoại**.
  - `jetbox_summaries_proto.pb` / `agyhub_summaries_proto.pb` (Protobuf nhị phân), `jetski_state.pbtxt` / `antigravity_state.pbtxt` (Protobuf text), `annotations\*.pbtxt`.
  - Riêng IDE có `daemon\hub_<port>.json` (`pid`, `httpsPort`, `httpPort`, `lsVersion`, `csrfToken` — **tuyệt đối không log hoặc hiển thị `csrfToken`**).

### 4.2. Định dạng & khả năng đọc văn bản
1. **`brain\<uuid>\.system_generated\logs\transcript.jsonl` & `transcript_full.jsonl`**: **UTF-8 JSONL đọc được đầy đủ 100%** (user input, suy nghĩ `thinking`, lời gọi tool `tool_calls`, phản hồi model, token usage, lỗi).
2. **`conversation_summaries.db`**: **SQLite 3 (WAL mode)** — đọc trực tiếp toàn bộ metadata (`title`, `preview`, `workspace_uris`, `status`, `step_count`, `last_modified_time`, `not_fully_idle`) và chỉ mục tìm kiếm `conversations_fts` (FTS5); riêng cột `raw_summary` là Protobuf BLOB.
3. **`conversations\<uuid>.db`**: **SQLite 3** gồm các bảng `trajectory_meta`, `steps`, `gen_metadata`, `executor_metadata`, `parent_references`, `trajectory_metadata_blob`, `battle_mode_infos`. Kiểm tra thực tế byte đầu (`0x0a...`, wire tags hợp lệ, tỷ lệ ký tự ASCII in được 63–90%) cho thấy cột `metadata`, `step_payload`, `data` là **Protobuf nhị phân không mã hóa**. Tuy nhiên do không có định nghĩa `.proto` công khai, khi thiếu `transcript.jsonl` chỉ đọc được **một phần** (metadata từ `conversation_summaries.db`, `trajectory_meta`, `step_type`/`status` của từng step, hoặc trích chuỗi thô).

### 4.3. Sơ đồ trường
1. **`transcript.jsonl`** (khảo sát 68 file CLI, >15,000 dòng):
   - Trường bắt buộc: `step_index` (`int`), `source` (`"USER_EXPLICIT"` | `"MODEL"` | `"SYSTEM"`), `type` (`"USER_INPUT"` | `"PLANNER_RESPONSE"` | `"GENERIC"` | `"SYSTEM_MESSAGE"` | `"CHECKPOINT"` | `"ERROR_MESSAGE"`), `status` (`"DONE"` | `"RUNNING"` | `"ERROR"` | `"INVALID"`), `created_at` (`str`, RFC3339).
   - Trường tùy chọn: `content` (`str`), `model` (`str`), `thinking` (`str`), `input_tokens` (`int`), `cache_read_tokens` (`int`), `output_tokens` (`int`), `tool_calls` (`list[{ name: str, args: dict }]`), `exit_code` (`int`), `truncated_fields` (`list[str]`), `media` (`list[{ mime_type: str, uri: str }]`), `error` (`str`).
2. **`conversation_summaries.db` → bảng `conversation_summaries`**:
   - `conversation_id`, `title`, `preview`, `step_count`, `last_modified_time`, `workspace_uris` *(JSON array URI dạng `["file:///d%3A/..."]`)*, `status` (`"CASCADE_RUN_STATUS_IDLE"` | `"CASCADE_RUN_STATUS_RUNNING"` | `""`), `not_fully_idle` (`0`/`1`), `killed` (`0`/`1`), `last_user_input_time`, `last_user_input_step_index`, `app_data_dir` (`"antigravity-cli"` | `"antigravity"`), `parent_conversation_id`, `nesting_depth`, `raw_summary` (`BLOB`).
3. **`history.jsonl`**:
   - `{ display: str, timestamp: int (ms), workspace: str, conversationId: str, type: str }`.

### 4.4. Cách nhận ra phiên đang hoạt động
1. **Kiểm tra file lock ở mức Windows** trên `presence\<uuid>.lock`:
   - Đã kiểm chứng thực tế: với phiên đang chạy, cố mở file bị từ chối với `ERROR_SHARING_VIOLATION` (`PermissionError`); với phiên cũ đã thoát, file `.lock` **không bị xóa** nhưng mở đọc được bình thường. Do đó **không được chỉ kiểm tra `Path::exists()`**.
2. **Truy vấn `conversation_summaries.db`**: kiểm tra `status = 'CASCADE_RUN_STATUS_RUNNING'` hoặc `not_fully_idle = 1`.
3. **File WAL & `mtime`**: sự hiện diện của `conversations\<uuid>.db-wal` / `.db-shm` kèm `mtime` mới của `transcript.jsonl`.
4. **Desktop/IDE**: kiểm tra PID sống trong `daemon\hub_<port>.json`.

### 4.5. Ví dụ rút gọn (dữ liệu tổng hợp)
`history.jsonl`:
```json
{"display":"Inspect session log formats","timestamp":1797240000000,"workspace":"D:\\Projects\\demo-app","conversationId":"22222222-2222-4222-8222-222222222222","type":"interactive"}
```

`brain\22222222-2222-4222-8222-222222222222\.system_generated\logs\transcript.jsonl`:
```json
{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-14T10:00:00.000Z","content":"Inspect session log formats"}
{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-14T10:00:03.200Z","model":"gemini-4-neon-high","thinking":"I will check Cargo.toml first.","tool_calls":[{"name":"read_file","args":{"Path":"D:\\Projects\\demo-app\\Cargo.toml"}}],"input_tokens":1400,"cache_read_tokens":600,"output_tokens":120}
{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-14T10:00:03.400Z","content":"Showing lines 1-20...","exit_code":0,"truncated_fields":["content"]}
```

### 4.6. Độ lớn file, rủi ro & đề xuất parse
- **Độ lớn**:
  - `transcript.jsonl` (68 file CLI): tổng **19.44 MB**; min **558 B**, median **238 KB**, p90 **784 KB**, max **1.04 MB** (`transcript_full.jsonl` max **1.30 MB**).
  - `conversations\*.db` (70 file CLI): tổng **284.5 MB**; median **3.51 MB**, p90 **10.66 MB**, max **14.39 MB** (IDE tới **40.85 MB**).
- **Rủi ro**:
  - Tranh chấp khóa SQLite WAL nếu giữ transaction đọc lâu trên `conversation_summaries.db` hoặc `conversations\<uuid>.db`.
  - Khoảng ~3% phiên cũ (2/70 CLI) không có `transcript.jsonl`, chỉ còn `.db` Protobuf.
  - Trường dài trong `transcript.jsonl` bị cắt kèm `"truncated_fields"` — cần tra dòng tương ứng ở `transcript_full.jsonl` khi người dùng bấm mở rộng.
- **Đề xuất parse**:
  - **Danh sách phiên**: Query read-only `conversation_summaries.db` (`?mode=ro`, `PRAGMA busy_timeout = 500`) lấy `conversation_id`, `title`, `preview`, `workspace_uris`, `status`, `step_count`, `last_modified_time` rồi kiểm tra lock trên `presence\<uuid>.lock`.
  - **Chi tiết phiên**: Đọc trực tiếp `transcript.jsonl` (nhẹ, không chạm SQLite của phiên đang ghi), dùng tail-read + incremental `byte_offset`; chỉ đọc dòng tương ứng trong `transcript_full.jsonl` theo yêu cầu. Fallback sang `conversation_summaries.db` (`preview`, `conversations_fts`) nếu thiếu `transcript.jsonl`.

---

## 5. Nhận diện tiến trình trên Windows & liên hệ với file log

### 5.1. Tiến trình cần nhận diện và tiến trình cần loại trừ

| Công cụ | Process Name & Đường dẫn thực thi | Command-line đặc trưng | Tiến trình nhiễu cần **loại trừ** |
| :--- | :--- | :--- | :--- |
| **Codex** | `codex.exe` tại `%LOCALAPPDATA%\OpenAI\Codex\bin\*\codex.exe`, `WindowsApps\OpenAI.Codex_*\app\resources\codex.exe`, hoặc `.codex\packages\app-server-daemon\*\codex.exe`; shell `ChatGPT.exe` (`OpenAI.Codex_*`) | Chạy `app-server` (`--analytics-default-enabled`), hoặc CLI trực tiếp (`codex exec ...`) | `ChatGPT.exe` có `--type=renderer\|gpu-process\|crashpad-handler\|utility`, `codex-windows-sandbox-service.exe`, `codex-computer-use-swift.exe`, `codex-code-mode-host.exe`, `codex.exe app-server daemon pid-update-loop`, `node_repl.exe` |
| **Claude Code** | `claude.exe` tại `%LOCALAPPDATA%\Claude-Data\*\claude-code\*\claude.exe` (Desktop backend) hoặc CLI `claude.exe` / `node.exe` | `--output-format stream-json --input-format stream-json` hoặc cờ CLI (`-p`, `--resume`, ...) | `Claude.exe` (Electron UI) có `--type=renderer\|gpu-process\|crashpad-handler\|utility` *(lưu ý Windows so sánh tên file không phân biệt hoa/thường)* |
| **agy** | `agy.EXE` tại `%LOCALAPPDATA%\agy\bin\agy.EXE`; IDE Antigravity qua PID trong `.gemini\antigravity\daemon\hub_<port>.json` | Cờ CLI (`-p`, `--dangerously-skip-permissions`, ...) | Các process con spawn bởi tool của agy (như `powershell.exe`, `python.exe` — lọc theo `PPID` không phải agy) |

### 5.2. Thuật toán liên hệ Tiến trình (PID) ↔ File log

**Quy tắc của tab Phiên:** Chỉ báo `Running` khi mtime log trong 2 phút và lượt còn hoạt động.
Với Codex, `task_complete`, `turn_aborted` hoặc câu trả lời cuối không còn tool chờ sẽ đóng lượt;
`token_count` và `token_usage_record` không mở lại lượt. Lock, PID và tiến trình CLI chỉ giúp
phân biệt `Idle` với `Finished`. Quá 30 phút không ghi log thì luôn là `Finished`.
Không dùng thời gian cập nhật index, registry hay history để làm mới mtime log.

1. **Claude Code (ưu tiên 1-1 chính xác nhất)**:
   - Đọc tất cả `.claude\sessions\*.json`.
   - Với mỗi file: kiểm tra `pid` có còn tồn tại trong snapshot tiến trình hay không và đối chiếu `GetProcessTimes` (`CreationTime` FILETIME) với `procStartFt` để loại bỏ file rác (stale).
   - Từ `sessionId` và `cwd` trong JSON → mở trực tiếp `.claude\projects\<encoded-cwd>\<sessionId>.jsonl`.
   - *Fallback*: nếu không có `sessions\<pid>.json`, lấy CWD của process `claude.exe` rồi chọn file `.jsonl` có `mtime` mới nhất trong thư mục project tương ứng.
2. **Codex**:
   - **Bước 1 (theo thread còn mở)**: Quét `.codex\thread-writer-locks\*.lock` (bỏ qua `.coordination.lock`), thử mở độc quyền (`FILE_SHARE_NONE`). File nào trả về `ERROR_SHARING_VIOLATION` (32) cho biết `session_id` còn mở → tìm file `rollout-*-<session_id>.jsonl` hoặc tra `rollout_path` trong `state_5.sqlite`.
   - **Bước 2 (gắn với PID)**: Đối với `codex.exe` CLI riêng lẻ, khớp CWD của tiến trình với `session_meta.payload.cwd` + `mtime` mới nhất; đối với `codex.exe app-server` dùng chung cho nhiều thread, không tính tiến trình nền là CLI của phiên.
3. **agy**:
   - **Bước 1 (chính xác theo lock)**: Thử mở độc quyền `presence\<uuid>.lock` (`FILE_SHARE_NONE`). File nào báo `ERROR_SHARING_VIOLATION` (32) → phiên `<uuid>` còn mở.
   - **Bước 2 (đối chiếu DB & CWD)**: Kết hợp `conversation_summaries.db` (`status = 'CASCADE_RUN_STATUS_RUNNING'` hoặc `not_fully_idle = 1`), giải mã `workspace_uris` (`file:///d%3A/...` → `D:\...`) để khớp với CWD của tiến trình `agy.EXE`, và xác nhận bằng `mtime` mới của `brain\<uuid>\.system_generated\logs\transcript.jsonl`.

### 5.3. Ghi chú triển khai trong Rust (`windows-sys`) cho AISwitching
Repo đã khai báo sẵn `Win32_System_Diagnostics_ToolHelp`, `Win32_System_Threading`, và `Win32_Storage_FileSystem` trong `Cargo.toml`:
- **Quét tiến trình chi phí thấp**: Dùng `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)` + `Process32FirstW`/`Process32NextW` (nhanh hơn gọi PowerShell/WMI ~100 lần). Với các PID thuộc `codex.exe`, `claude.exe`, `agy.exe`, dùng `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `QueryFullProcessImageNameW` + `GetProcessTimes`. Chỉ đọc CommandLine/CWD (qua `NtQueryInformationProcess` đọc PEB hoặc query WMI bất đồng bộ 1 lần) khi phát hiện **PID mới**.
- **Đọc log an toàn khi file đang được ghi**: Dùng `OpenOptionsExt::share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)` (giá trị `0x7`) để không bao giờ chặn tiến trình AI đang append log.
- **Kiểm tra `.lock` không phá hủy**: Mở với `GENERIC_READ` và `share_mode(0)` (`FILE_SHARE_NONE`, `OPEN_EXISTING`); nếu thất bại với `ERROR_SHARING_VIOLATION` (`32`), chỉ ghi nhận lock đang được giữ; nếu mở được thì đóng handle ngay.
- **Mô hình dữ liệu & vòng lặp cập nhật cho UI (`eframe`)**:
  - Chuẩn hóa về `SessionSummary { provider, session_id, cwd, title, model, updated_at, is_active, log_path, file_size }` và `Vec<SessionEvent>` (`User`, `Assistant`, `Thinking`, `ToolCall`, `ToolResult`, `TokenUsage`, `System`, `Error`).
  - Dùng nền tảng **tail-read (512 KB cuối)** để mở tức thì cả file Claude 105 MB, kết hợp **incremental byte-offset reader** chạy trên worker thread mỗi 500–1000 ms (chỉ gửi delta về UI khi `file_size` hoặc `mtime` thay đổi).
