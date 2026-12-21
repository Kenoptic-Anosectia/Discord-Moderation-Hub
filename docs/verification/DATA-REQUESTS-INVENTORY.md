Contract version: DSR-CONTRACT 33 (2026-12-18). Same version as `DATA-REQUESTS-POLICY.md`;
the two files change together.

# Data requests: store inventory and per-store scope

This file defines, store by store, what a copy contains, what an erasure deletes, what is
kept and why, and whether a hold can apply. Request types, identity routes, clocks, deletion
records, holds, and private messages are in `DATA-REQUESTS-POLICY.md`. Section 5 describes
the counts-only adapter in code today.

Not a legal claim. Items marked **for the GDPR reviewer** are open legal questions, not
conclusions.

## In plain words

- Non-critical data (activity, levels, remembered roles, safeword state, voice rooms,
  profiles, and the starboard opt-out record) is deleted on request.
- Moderation cases and tickets are critical records. They are kept on erasure and follow
  their own retention rules; the member is told what was kept and why.
- Existing starboard posts stay on the board as shared server history; specific posts are
  removed on request. **For the GDPR reviewer.**
- A profile is hidden at once on leave, deleted after 90 days, and deleted at once on
  request. No hold can apply to the profile store.
- A copy contains only the member's own data: never other members' ids, staff notes, or
  third-party messages.

## 1. Stores

"Today" marks codes counted by `src/data_requests/inventory.rs` (section 5). "Planned"
stores do not exist in code yet; card D adds their codes once their storage cards land.

| Store | Source (table.column) | Inventory code | State |
| --- | --- | --- | --- |
| Activity | `activity_daily.user` | `activity_daily` | today |
| Activity | `voice_sessions.user` | `voice_sessions` | today |
| Levels | `xp_members.user` | `levels` | today |
| Levels | `xp_left.user` | `xp_retention` | today |
| Role memory | `role_memory.user` | `role_memory` | today |
| Safeword | `safeword_state.user` | `safeword` | today |
| Voice rooms | `voice_rooms.owner` | `voice_rooms` | today |
| Voice rooms | `voice_room_deputies.user` | `voice_room_deputies` | today |
| Moderation cases | `mod_cases.target` | `moderation_cases` | today |
| Tickets | `tickets.opener` (ticket DB) | `tickets` | today |
| Ticket archives | none (files) | `ticket_archives`: `not_stored` | today |
| Verification | none | `verification`: `not_stored` | today |
| Audit queue | none (`log_outbox`) | `audit_log_queue`: `not_stored` | today |
| Starboard posts | `starboard_rows.author` | `starboard`: `not_stored` | planned |
| Starboard opt-out | `starboard_opt_outs.user` | named by card D | planned |
| Stats/levels opt-out | opt-out record (no table yet) | named by card D | planned |
| Profile | draft, published, notice record | named by card D | planned |
| Data-request records | codes, journal, deletion record | named by card C | planned |

`starboard` stays `not_stored` until the starboard storage change adds the author column.

## 2. Per-store scope

### 2.1 Erasure

| Store | On an erasure request | Hold possible |
| --- | --- | --- |
| Activity | delete daily rows and voice sessions | no |
| Levels | delete XP and left-retention rows; nothing restored on rejoin | no |
| Role memory | delete; roles are not restored on rejoin | no |
| Safeword | delete the member's state | no |
| Voice rooms | delete own deputy rows; owned rooms closed or handed over first | no |
| Moderation cases | kept: `critical_record` | yes |
| Tickets | kept: `critical_record` | yes |
| Ticket archives | kept: `critical_record` | yes |
| Verification | active ban: kept, `ban_evidence`; otherwise delete | yes |
| Audit queue | manual item: not bulk-wiped; entries drain or owner removes own | no |
| Starboard posts | kept: `shared_history`; specific named posts removed on request | no |
| Starboard opt-out | delete the opt-out record | no |
| Stats/levels opt-out | kept today (open for the owner whether erasure removes it) | no |
| Profile | delete draft, published copy, and notice record at once | no (never) |
| Data-request records | kept for their own retention settings | no |

Notes:

- Voice rooms: a room the member still owns is closed or handed over under voice-room rules
  before its owner row is removed. Other members' rows are never deleted by this request.
- Starboard posts: removing a named post removes the board message and marks its row removed
  so it is not reposted. Kept rows keep the author id; **for the GDPR reviewer** whether that
  id should be cleared on erasure. Named posts may be requested alone or alongside an erasure.
- Starboard opt-out: tell the member that once deleted, future messages may be starred again
  if they stay in or rejoin the server.
- Audit queue (`log_outbox`): has no member column; never wipe the shared queue. Undelivered
  entries are a manual owner check or drain on delivery; delivered entries become staff log
  posts in Discord (section 4).
- Missing or duplicated store facts are kept as `facts_missing`; nothing is guessed.

### 2.2 Kept as critical, and why

| Store | Why it is kept | Until |
| --- | --- | --- |
| Moderation cases | documents moderation decisions and appeals | not yet set (unknown) |
| Tickets | record of reports, decisions, and appeals | `TICKET-RETENTION-POLICY.md` |
| Ticket archives | closed ticket transcript and files | `TICKET-RETENTION-POLICY.md` |
| Verification (ban) | evidence while a ban is active | the ban ends |

Kept records are not anonymised by an erasure request. They remain in scope for a copy
(section 2.3), and the member is told the category, reason, and review point, never case
details before identity is confirmed. **For the GDPR reviewer:** whether keeping these
records on erasure is justified, and for how long.

### 2.3 Copy

A copy is a versioned JSON package with a manifest (scope, snapshot date, status per store,
and anything partial or withheld with reason). Fields are allowlisted per store; unknown
fields are refused, not copied.

| Store | The copy contains | Left out |
| --- | --- | --- |
| Activity | own daily counts and voice-session totals with dates | other members |
| Levels | own XP, level, left-retention date | other members |
| Role memory | remembered roles and dates | staff actions |
| Safeword | own state and dates | alert text, other members |
| Voice rooms | rooms owned, own deputy roles, dates | other members' ids |
| Moderation cases | date, action, status, reason shown to member | staff, reporters, notes |
| Tickets | opened and closed dates, category, status | transcript (see below) |
| Ticket archives | owner-reviewed extract on request | other members' messages |
| Verification | owner-reviewed explanation | verification evidence |
| Audit queue | manual item: owner-reviewed extract of own entries | other members, staff |
| Starboard posts | own tracked posts: date, state, board link | other members |
| Starboard opt-out | opt-out date | none |
| Stats/levels opt-out | current scope (`stats`, `levels`, `both`) and dates | who set it |
| Profile | draft, published copy, notice versions seen | none |
| Data-request records | own requests: dates, routes, outcomes | codes, digests, keys |

- Mixed records (tickets, archives, verification, audit queue) need an owner-reviewed
  extract. A row count is never sent as the copy.
- A profile copy goes to that member only. The owner can look at data if truly needed but
  does not receive a copy each time.
- Above `DSR_EXPORT_MAX_ROWS_PER_STORE`, the store is marked truncated and the owner sends
  the remainder by the original due date. Nothing is cut silently.

## 3. Profile store

- Leaving, removal, or ban: the profile is hidden from everyone at once (not viewable, not in
  any list, not exported to staff). It stays hidden for 90 days (a profile setting) so a
  returning member does not repeat onboarding, then a scheduled job purges it.
- A confirmed erasure deletes it at once, via `/profile` or this data-request path. A copy
  request never changes the profile.
- No hold can apply to the profile store. Profile deletion always succeeds.
- After deletion, only the deletion record remains (policy section 5).
- **For the GDPR reviewer:** 90 days after leaving, and whether a ban should shorten it.

## 4. Copies outside these stores

- **Backups.** A deletion leaves a backup only when that backup rotates out. Before a
  restored backup is used, deletions are reapplied from the deletion records, so deletion
  record retention must cover the longest backup retention. **For the GDPR reviewer:**
  whether this is enough.
- **Discord copies.** Board posts, staff log channel posts, and ticket channels live in
  Discord, not in these tables. They are manual items, never reported as zero. **For the
  GDPR reviewer.**
- **Unknown.** Enabled stores, external copies, backup age, and configured retention values
  must be confirmed by the owner before claiming full coverage.

## 5. Counts-only adapter (code today)

Status: unwired; ships OFF (`src/data_requests/inventory.rs`). The adapter stores nothing and
has no config keys of its own; the five v1 policy keys (`DSR_MODE`, `DSR_DEADLINE_DAYS`,
`DSR_REMINDER_DAYS_BEFORE`, `DSR_EXPORT_MAX_ROWS_PER_STORE`, `DSR_OPT_OUT_DEFAULT_SCOPE`) are
parsed by `src/data_requests/policy.rs` and registered in `src/app_config/keys.rs`
(`KNOWN_KEYS`). The adapter counts physical rows (not messages, XP, or durations) for the
"today" codes in section 1. Scope besides guild: `moderation_cases` counts `target` (not
staff actor); `tickets` counts `opener` across all statuses (not close actor);
`voice_room_deputies` resolves guild through `voice_rooms`.

Other SQLite tables are `not_stored` for this inventory (no subject-row entry):
`reaction_roles`, `role_menus`, `role_menu_options`, `managed_posts`, `bump_state`, `jobs`,
`schema_versions`, `xp_left_sequence`, `ticket_schema`, `ticket_panels`,
`ticket_interactions`, `ticket_history`, `ticket_audit`, `ticket_dm`, and SQLite bookkeeping.
This does not say their metadata, payloads, or files contain no personal data.

Boundaries:

- Reads only `main` on the provided connection; no file open, attach, write, migration,
  runtime call, clock, or Discord types. Temp or attached schemas never substitute for `main`.
- Both IDs are exact bound decimal TEXT (including above `i64::MAX`). Only static
  `SELECT COUNT` statements run; they never return row contents or raw SQLite errors.
- `count` covers `0..=100_000`; `100_001` or more returns `too_large` without the count.
- A missing counted table returns `store_absent`; an invalid object (such as a namesake view)
  or failed read returns `unreadable`. If `voice_room_deputies` exists but `voice_rooms`
  cannot be read, it returns `unreadable`.
- `Debug` exposes stable codes and counts only. Counts are still subject information; do not
  log them in general-purpose logs or public replies.

Later wiring:

- Authorise the request before reading, and supply a trusted schema and read-only snapshot.
- Ticket rows live in the ticket DB: run against each connection separately and use only the
  entries assigned to that DB. Absence on the wrong DB is not zero.
- Map physical sources to policy stores without treating `store_absent`, `unreadable`,
  `too_large`, or unassignable rows as zero.
- Fetch holds and evidence separately. Neither the adapter nor its status codes authorise a
  copy or an erasure.
