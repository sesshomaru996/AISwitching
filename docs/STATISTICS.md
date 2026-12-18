# Statistics

Open **Statistics** to explore local CLI activity. **Overview** shows tokens, distinct sessions, logged activity time and an estimated API equivalent. The second line compares each value with the immediately preceding period of the same number of local calendar days. A dash means the comparison or value is unavailable. Today includes only data recorded so far; yesterday may already contain a full day.

## Follow a spike

1. Select a date range. Custom dates are inclusive, in local time, in `YYYY-MM-DD` format.
2. Select the metric and group by hour, day, Monday-start week, month or year. The left bar is the earlier period aligned by calendar days; the right bar is the selected period. Only intervals with records in either period are shown. A yellow line marks a profile switch.
3. Select a current-period bar, a heatmap cell or a **Sessions ↗** link to open matching sessions. The match is by transcript path, not by title. Sessions opens the *full* matching transcripts, not just the events within the selected interval. Some nested agent logs and transcript variants indexed separately for statistics may not be visible in Sessions.
4. Select a model, project, profile or tool name to narrow the dashboard. **Back** restores earlier filters. **Clear filters** resets to 30 days. Opening statistics from a session sets its full indexed date range; opening from a profile defaults to 30 days.

The rankings sort by the chosen metric. Expand **Details** for exact counts. A session may contribute to several projects, models or days, so session shares can sum to more than 100%. **Activity** compares local weekday/hour combinations and calendar days. The calendar pages backward in blocks of 366 days. Select **Values by period** for a text alternative. **Insights** uses local arithmetic only; it does not upload prompts or call an AI service.

## Interpretation

- Token totals include uncached input, output, cache reads and cache writes. Reasoning is a subset of output when reported, not an extra charge. Missing counters cannot be reconstructed. The cache ratio is read tokens divided by all recorded tokens, not a cache hit rate.
- Activity is the sum of intervals between records in a transcript, excluding gaps longer than ten minutes. Concurrent sessions overlap, so activity can exceed elapsed wall-clock time. The busiest hour uses logged activity time, not token count.
- **Estimated** profile attribution is based on the latest recorded switch for that tool at event time. An isolated Codex/Claude home uses its launch profile instead of global switches. Neither source proves the identity used by every subsequent request. **Unknown** indicates no attribution. **Mixed** marks sessions crossing attribution boundaries, including unknown to known. No transcript format currently proves account identity for every request. A profile's current quota and log-derived usage are distinct; quota is not reconstructed from token totals.
- **Settings → API prices** supports manual refresh and opt-in daily refresh from [LiteLLM](https://github.com/BerriAI/litellm/blob/main/model_prices_and_context_window.json). The app caches validated OpenAI, Anthropic and Gemini prices in `stats_prices.json` and retains the last good data on failure. Catalog rows copied for editing match only that model, take precedence over prefixes and survive automatic refreshes. Remove the copy to restore normal pricing. Missing cache prices stay unknown unless explicitly set. Manual prices (USD per million tokens, longest matching prefix first) override exact catalog matches; bundled rates are the fallback. Estimates use current rates even for past usage. Coverage is the share of logged tokens with a price. Unpriced token usage makes the aggregate API amount unknown, not zero. Estimates do not represent subscriptions, provider bills or available quota.

The **input cache hit** metric divides reads by uncached input + reads + writes. It is a token share, not the percentage of requests served from cache. **Net cache savings** reprice the same reads and writes as normal input, then subtract estimated actual cost. A negative result means the write premium outweighed the read discount. Missing prices suppress the comparison.

## Budgets

Budgets use local calendar days, Monday-based weeks or calendar months through today, independently of report filters. Each rule tracks all logged usage, attributed API endpoints, a profile, a current account group or a project. Scope and period identify a rule: saving the same combination replaces it. The monthly fee option compares a profile's month-to-date API equivalent against a manually entered subscription fee, not cash savings. The period-end projection scales cost by total days divided by elapsed calendar days, counting today. Partial days and gaps in historical logs can skew results. Skipped files, no metered tokens or missing prices show a partial subtotal and suppress projections and fee ratios.

These are soft alerts, not provider limits. Enabled rules notify on desktop when spending reaches 50%, a user threshold or 100%, or when today's estimate exceeds twice the average for at least three days of positive estimated costs in the preceding seven days. Alerts are checked on index or price updates and may repeat after restarting. No request is intercepted or blocked.

Outside privacy mode, paired Remote clients see the same budget summaries. Only Full access can edit them. Local `stats_budgets.json` contains amounts and scope identifiers (including project paths for project rules), not credentials or transcripts; it is not encrypted.

## Index and exports

The background worker scans on startup, on manual refresh and when due after three minutes. It reads CLI logs and marked homes under `%APPDATA%\AISwitching\instances\<UUID>`. Metadata and numeric aggregates are stored in `stats_index.json`; this local file is not a transcript backup or an encrypted vault. Large active logs can change during a scan. The index checks file metadata and a digest of the last 512 indexed bytes on append; changes that preserve both metadata and the checked region can go unnoticed. To force a full rebuild, exit the app completely and move the index file aside.

CSV/JSON export includes the selected period, provider, profile, model, project, counts, estimated cost, total tokens and attribution, not conversation text. Missing costs are empty in CSV and null in JSON. Profile names and paths can be sensitive. Privacy mode masks labels and disables statistics export. It does not encrypt existing local files.

See [session formats](SESSION_FORMATS.md) for the supported input records.
