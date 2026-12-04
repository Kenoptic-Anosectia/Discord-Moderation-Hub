# MOD-TOOLS-POLICY (MO3a)

`src/mod_tools/policy.rs`: the PURE decision core for the moderation tools. Facts in, a decision
out. No Discord, no database, no clock (time is an injected `i64` `now`), no command, no log
write, no wiring. Debug/Display/errors never show a reason text, user id or message id.

Discord numbers (14-day bulk-delete age, 2..=100 bulk range, 100 count) are PLANNING values:
re-check them against Discord before any wiring card relies on them.

## What each function decides
- `plan_purge(req, messages, now)`: count outside 1..=100 -> `count_out_of_range`; then
  `channel_protected` (caller-supplied ticket/excluded channel) refuses all. Else sort newest
  first by `(created_at, id)` desc, apply the filter (Anyone/User/Bots), drop duplicate ids,
  take the newest `count`, then classify each: more than 60 s in the future = `clock_anomaly`;
  strictly older than 14 days = `too_old` (exactly 14 days is planned); pinned = skipped unless
  `include_pinned`. A skipped one still used a place of `count`. Mode: 1 id = `Single`, 2..=100
  = `Bulk` (bulk delete needs at least two ids), none = `Nothing`. `summary` is counts only.
- `page_cases`: guild 0 `invalid_id`, `per_page` 0 `per_page_zero`, over 25 capped to 25, newest
  first by `(created_at, case_no)`. Pages are 0-based; a page past the end is
  `page_out_of_range` (page 0 of an empty list is fine). Other guilds never appear; the empty
  kind set matches nothing.
- `edit_reason`: first failure wins: id 0 `invalid_id`, other guild `wrong_guild`, not the
  case's moderator and not admin `not_allowed`, case older than `EDIT_WINDOW_DAYS` (30, exactly
  30 is allowed) and not admin `admin_required`. Then control characters are stripped, the text
  trimmed, 1..=512 chars (`reason_empty`/`reason_too_long`), `@everyone`/`@here`/`<@id>`
  `<@!id>` `<@&id>` `<#id>` neutralised (as in suggestions). Same as now = `NoChange`. The
  history entry holds old length, FNV-1a hash, actor id and `now`, never the old text.
- `shape_export`: id 0 `invalid_id`; not staff/admin `not_staff`; requester == subject
  `own_record` (that is the data-request path, a different policy); over 1,000 rows
  `export_too_large` (never truncated). Rows: case number, kind, reason, created_at, moderator
  id, expires_at, only for that guild and subject, `Note` cases (private notes) excluded,
  ordered by `(created_at, case_no)` ascending. No message content.
- `moderator_summary`: `[from, to)` half-open; `from >= to` `invalid_range`; `top` outside
  1..=25 `invalid_top`; per moderator per kind, saturating, most cases first, ties by id asc.
  It has no guild input: the caller scopes the cases.

## Codes (pinned by a test)
count_out_of_range, channel_protected, invalid_id, per_page_zero, page_out_of_range,
reason_empty, reason_too_long, not_allowed, wrong_guild, admin_required, not_staff, own_record,
export_too_large, invalid_range, invalid_top.

## Not here (later cards)
`/purge` wiring and the channel-protection lookup, storage and history persistence, the export
file format and delivery, settings keys and the mode switch (no setting is read here).
Tests: 46 unit tests in the module (boundaries, tie-breaks, sentinels, seeded sweeps).
