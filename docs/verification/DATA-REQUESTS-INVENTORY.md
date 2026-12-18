Contract version: DSR-CONTRACT 32 (2026-12-18). Same version as `DATA-REQUESTS-POLICY.md`;
the two files change together.

# Data requests: store inventory and per-store scope

This file says, store by store, what a copy contains, what an erasure deletes, what is kept and
why, and whether a hold can apply. The rules for who may ask, identity, clocks, holds and the
deletion record are in `DATA-REQUESTS-POLICY.md`. Section 6 describes the counts-only adapter
that exists in code today.

Not a legal claim. Lines marked **for the GDPR reviewer** are questions, not conclusions.

## 1. In plain words

- Non-critical data (activity, levels, remembered roles, safeword state, voice rooms,
  profiles, the starboard opt-out record) is deleted on request.
- Moderation cases and tickets are critical records. They are kept on request and deleted
  later by their own retention rules. The member is told what was kept and why.
- Starboard posts already on the board stay as shared server history. A member can ask for
  specific posts to be removed. For the GDPR reviewer.
- A profile is hidden at once when its member leaves, deleted after 90 days, and deleted at
  once on request. No hold can stop that.
- A copy contains the member's own data only: never other members' ids, staff notes or
  third-party messages.

## 2. Stores

"Today" is the inventory code counted by the adapter in section 6. "Planned" stores do not
exist in code yet; card D adds their codes once their storage cards land.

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
| Ticket archives | none (files) | `ticket_archives`: not_stored | today |
| Verification | none | `verification`: not_stored | today |
| Audit queue | none (`log_outbox`) | `audit_log_queue`: not_stored | today |
| Starboard posts | `starboard_rows.author` | `starboard`: not_stored | planned |
| Starboard opt-out | `starboard_opt_outs.user` | to be named by card D | planned |
| Stats/levels opt-out | opt-out record (no table yet) | to be named by card D | planned |
| Profile | draft, published, notice record | to be named by card D | planned |
| Data-request records | codes, journal, deletion record, intake fault rows | card C | planned |
| Deletion journal | two files outside the database (policy 8.6) | named by card C | planned |
| Sealed route records | one file per request, both journal copies (policy 8.8) | card C | planned |

`starboard` stays `not_stored` until the starboard storage change adds the author column.

## 3. Per-store scope (contract)

### 3.1 Erasure

| Store | On an erasure request | Hold possible |
| --- | --- | --- |
| Activity | delete daily rows and voice sessions | no |
| Levels | delete XP and left-retention rows; nothing restored on rejoin | no |
| Role memory | delete; roles are not restored on rejoin | no |
| Safeword | delete the member's state | no |
| Voice rooms | delete own deputy rows; owned rooms: external first (note) | no |
| Moderation cases | kept: `critical_record` | yes |
| Tickets | kept: `critical_record` | yes |
| Ticket archives | kept: `critical_record` | yes |
| Verification | active ban: kept, `ban_evidence`; otherwise delete | yes |
| Audit queue | manual item: owner check, see note; reported `unresolved` | no |
| Starboard posts | kept: `shared_history`; named posts removed, local first | no |
| Starboard opt-out | delete the opt-out record | no |
| Stats/levels opt-out | kept (policy section 12); scope unchanged | no |
| Profile | delete draft, published copy and notice record at once | no (never) |
| Data-request records | kept for their own retention settings | no |
| Sealed route records | kept until the response is final or the limit (policy 8.8) | no |

Notes:

- Audit queue (`log_outbox`): it has no member column and its payloads are not searched by
  the bot. It is a manual item in every erasure: the owner checks undelivered entries for the
  member and removes only entries about that member, or lets them drain on delivery and
  records which. Each removal is a local step of its own, one intent per entry, naming that
  entry by row id and keyed row digest (3.4), so a restore can remove exactly those entries
  again and no others. The shared queue is never wiped. Until the owner records the check the
  store is `unresolved`, never "no data" or zero. Delivered entries become staff log posts in
  Discord (section 5).
- Voice rooms, order **external first** (policy 8.4). First a content-free voice-room scope
  checkpoint (`room_scope`, 3.4) is journaled, even when the member owns no room and has no
  deputy row. The member's own deputy rows are one local step (`room_deputies`, 3.4), also
  journaled when empty, and while the erasure is open no one can add the member as a
  deputy. Each room the member still owns is handled on its own: the bot first
  closes that Discord channel under the voice-room rules (an external step with its own
  intent). A data request never picks a new owner; the room may instead pass to another
  member under the existing voice-room rules, but only before the checkpoint. The lookup
  then decides the
  local step for that room (3.4): **closed** (channel gone) deletes the room's row, and the
  schema trigger `voice_rooms_delete_deputies` deletes its deputy rows, correct only because
  the channel no longer exists; **handed over** (the live row names another owner) changes
  nothing and deletes no deputy row. No local intent exists for the room before then. While
  the call is `failed` or `uncertain`, the owner row stays, the room is not reported
  closed, and the step is reconciled by lookup; after the retry limit the owner records the
  outcome. No other member's row is deleted by this request.
- Voice rooms after restoring a backup from before a handover: the journal holds no user id,
  so replay cannot rebuild the new ownership and never deletes or rewrites that row or any
  of its deputy rows. A restored row that still names the former owner, or a restored row
  naming the member from a backup without the coverage step entry (3.4) that no later
  voice-room entry for its channel settles, stops the bot until the owner resolves it
  offline: `owner_set` (the current owner read by hand from the server and written to the
  database only), `still_owned` (the erasure has not yet closed it) or `closed`, recorded as
  `room_resolved` (policy 8.4, 8.5). The checkpoint triggers this even when the member had
  already passed every room on before the erasure, so that no per-room intent exists.
- Voice-room handling ends with a coverage step (`room_coverage`, 3.4), committed under the
  database write lock only when the deputy step's entry is in the database, no deputy row
  names the member (unless a withdrawal kept them) and no unsettled owner row names the
  member; a row that scan finds is raised to the owner, never closed automatically. Owner
  coverage alone never ends the erasure. A `stopped` coverage after a withdrawal before
  any deputy intent uses `deputies_kept`: it skips both deputy checks (live and on replay)
  once the journal shows no deputy intent for the checkpoint that could have deleted a
  row. Coverage records checks, not a deletion, so its success outcome is always `done`.
  The `deputies_kept` check and the coverage intent are one conditional journal append, and
  every deputy intent is refused once a live coverage intent exists, so whichever comes
  first wins and the other writes nothing (policy 8.10). A lock timeout never undoes what
  is already durable: after the checkpoint or a deputy intent is written, a timeout leaves
  that intent open under its own sequence, to be rolled forward, and the quarantine stays;
  after coverage commits, the scope stays closed to the member's rows until its close
  succeeds; a journal write that fails part-way is retried with the same entry, or the bot
  stops (policy 8.10 rule 8).
  Every restored database
  without its step entry is checked, including a backup taken after the checkpoint while
  a close was still racing the scan; only a database from after coverage is
  exempt. An erasure with voice rooms in scope is Completed only once coverage is done. The
  former owner never regains owner controls in the meantime, and other deputies (for
  example B) are kept.
- Voice rooms while the erasure is open (policy 8.4, open voice-room scope): from the
  checkpoint until the database holds the coverage step entry, every row naming the member
  (owner or deputy) is quarantined, worked out from the journal at every start before any
  handler runs, so a restore cannot lift it. Nobody can use, transfer, claim or clean up
  that room through the bot, and the member cannot create or claim a room. This holds even
  with no coverage intent yet, after a lost confirmation and after a withdrawal until a
  `stopped` coverage. A quarantined row present at start-up may be stale from a restore:
  it is closed automatically only if its channel is gone; otherwise the owner records
  `owner_set`, `still_owned` or `closed`. Nothing closes another member's room by guesswork.
  Voice-room writes and controls hold the home server's scope gate from their check to
  their commit, and the checkpoint is written with that gate held exclusive, so a transfer
  or deputy grant in flight finishes before the checkpoint or is refused (policy 8.10).
  The member's deputy rows stay quarantined until coverage, and coverage cannot complete
  before the deputy step: a crash or restore before that step, or a lost confirmation,
  leaves them quarantined (not usable, not grantable again) until the deletion runs with
  the confirmation; a deputy step already journaled is rolled forward first on restart. A
  withdrawal before the deputy step keeps the rows as the member's (`deputies_kept`).
  Other members' deputy rows are never touched.
- Starboard posts, order **local first** (policy 8.4): removing a named post first marks its
  row removed (a local step, policy 8.2), so it is never posted again, then deletes the
  board message (an external step, which can end `uncertain` and is reconciled). The row of
  a kept post keeps the author id; for the GDPR reviewer whether that id should be cleared
  on erasure. Named posts
  can be removed in two ways: a post-removal request on its own at any time, or a post list
  confirmed inside an erasure request (policy 2.1 rule 2). Only listed posts the member
  authored are removed; every other post stays `shared_history`.
- Starboard opt-out: the member is told that once the record is deleted, future messages may
  be starred again if they stay in or rejoin the server.
- The stats/levels opt-out flag is not deleted by erasure (policy section 12).
- A store with missing or duplicated facts is kept as `facts_missing`; nothing is guessed.

### 3.2 Kept as critical, and why

| Store | Why it is kept | Until |
| --- | --- | --- |
| Moderation cases | documents moderation decisions and appeals | not yet set (unknown) |
| Tickets | record of reports, decisions and appeals | `TICKET-RETENTION-POLICY.md` |
| Ticket archives | the closed ticket's transcript and files | `TICKET-RETENTION-POLICY.md` |
| Verification (ban) | evidence while a ban is active | the ban ends |

Kept records are not anonymised by the request. They are still part of the copy (section 3.3),
and the member is told the category, the reason and the review point, never case details
before identity is confirmed. For the GDPR reviewer: whether keeping these records on an
erasure request is justified, and for how long.

### 3.3 Copy

A copy is a versioned JSON package with a manifest (scope, snapshot date, status per store,
anything partial or withheld and why). Fields are allowlisted per store; an unknown field is
refused, not copied.

| Store | The copy contains | Left out |
| --- | --- | --- |
| Activity | own daily counts and voice-session totals with dates | other members |
| Levels | own XP, level, left-retention date | other members |
| Role memory | remembered roles and dates | staff actions |
| Safeword | own state and dates | alert text, other members |
| Voice rooms | rooms owned, own deputy roles, dates | other members' ids |
| Moderation cases | date, action, status, reason shown to the member | staff, reporters, notes |
| Tickets | opened and closed dates, category, status | transcript (see below) |
| Ticket archives | owner-reviewed extract on request | other members' messages |
| Verification | owner-reviewed explanation | verification evidence |
| Audit queue | manual item: owner-reviewed extract of own entries | other members, staff |
| Starboard posts | own tracked posts: date, state, board link | other members |
| Starboard opt-out | opt-out date | none |
| Stats/levels opt-out | current scope (stats, levels, both) and dates once stored | who set it |
| Profile | draft, published copy, notice versions seen | none |
| Data-request records | own requests: dates, routes, outcomes | codes, digests, keys |

- Mixed records (tickets, archives, verification) need an owner-reviewed extract. A count is
  never sent as the copy.
- Audit queue: the manifest lists it as a manual item. The owner adds an extract of the
  member's own data from undelivered entries, with other people's data removed, or records
  `none_found` after checking. Until then it is `unresolved` (policy 6.1) and the copy is not
  Completed. It is never reported as empty because nothing was searched.
- Stats/levels opt-out: the record is kept after an erasure, so a later copy still lists it.
  The copy says whether it is in force and its scope; it never names staff.
- A profile copy goes to that member only. The owner can look at data if truly needed but does
  not get a copy each time.
- Over `DSR_EXPORT_MAX_ROWS_PER_STORE` the store is marked truncated; the owner sends the rest
  by the original due date. Nothing is cut silently.

### 3.4 Replay selectors

Each local deletion step names its rows in its journal intent (policy 8.6), so replay after a
restore acts on exactly those rows. A store not listed has no bot deletion step.

| Store (table) | Selector | Replay acts on |
| --- | --- | --- |
| Activity, levels, role memory, safeword | `subject` | the subject's rows |
| Voice room scope (`voice_rooms`) | `room_scope`: subject token | nothing; stop if unsettled row |
| Voice room deputies (`voice_room_deputies`) | `room_deputies`: token | member's own deputy rows |
| Voice room owner, closed | `room_closed`: channel id | that row and its deputies, if member's |
| Voice room owner, handed over | `room_handover`: channel id | nothing; stop if former owner |
| Voice room coverage | `room_coverage`: token, deputy ref | nothing; stop if unsettled |
| Audit queue (`log_outbox`) | `queue_entry`: row id, keyed digest | that entry, if digest matches |
| Starboard posts (`starboard_rows`) | `post`: post id | that post, if the member's |
| Starboard opt-out, verification, profile | `subject` | the subject's rows |

- `subject` is used only where the confirmed scope is every row of the subject in the store.
  It is never used for the voice room owner, the member's deputy rows (`room_deputies`
  only, so coverage can reference it), the audit queue or starboard posts; an intent
  that does so stops the bot at start-up (policy 8.5).
- A selector that matches nothing is `already_absent` (`room_coverage` excepted: `done`).
  Replay never widens a selector.
- One intent per audit-queue entry and per owned room, so an uncertain room or an entry the
  owner did not select is never covered by another step's intent.
- The voice-room selectors hold keyed owner tokens, never a user id. On a database without
  the step entry of the `room_coverage` step that ends a `room_scope` checkpoint, replay
  checks the owner token of every restored
  `voice_rooms` row, never to delete by it, and stops the bot when a row naming the member
  is not settled by a later entry for its channel (policy 8.4, 8.6). Until that coverage
  step entry is in the database, rows naming the member are quarantined (3.1).
- Every `subject` step, the `room_scope` checkpoint and the `room_deputies` step are
  journaled even when the live set is empty (`already_absent`), so a backup from before the
  request is still covered. The `room_coverage` step is always journaled too, and its
  success outcome is `done` even when no row ever named the member (policy 8.2).
- For the GDPR reviewer: keeping these ids and the keyed digest for the deletion record
  retention.

## 4. Profile store

- Leaving, removal or ban: the profile is hidden from everyone at once (not viewable, not in
  any list, not exported to staff). It is kept hidden for 90 days (a profile setting) so a
  returning member does not start again, then deleted by a scheduled job.
- A confirmed erasure with the profile in scope deletes it at once, through `/profile` or
  through this data-request path (policy 2.1). A copy request never changes the profile.
  The journal intent is flushed outside the database first, then the delete and its
  in-database step entry commit in one transaction (policy 8.2), even while other stores in
  the request are still `unresolved`.
- No hold applies to the profile store. A profile deletion request always succeeds.
- What remains is the deletion record only: the journal entries, then the request record
  when the request is Completed (policy 8.1).
- For the GDPR reviewer: 90 days after leaving, and whether a ban should shorten it.

## 5. Copies outside these stores

- **Backups.** A deletion leaves a database backup only when that backup rotates out. The
  deletion journal is kept in two copies outside the database and outside every backup set
  (policy 8.6), so a restore does not roll it back. Each database carries the installation
  id and a high-water mark below which every entry is settled for it (policy 8.3). At every
  start, before any handler runs or the bot connects, it replays every entry above the
  mark and applies again every local deletion the database has not seen. A journaled
  deletion whose outcome is missing or uncertain is rolled forward without asking for the
  confirmation again, because it may already have committed. A step without an intent, or
  with a known rollback, must pass the current authorization checks (policy 8.2, 8.5).
  Withdrawal blocks new destructive intents for that request; a legal hold blocks deletion
  for its server, member and holdable store. The verified withdrawal and owner hold/lift
  entries are written outside database backups before application. Their order against new
  intents is decided under the journal lock; a pending application cannot unblock work.
  Replay cannot revive consent on a withdrawn request or an old release on a lifted hold.
  A lift must name the active hold, and a fresh owner release is required after application.
  Active holds are retained; a placement and its lift are retained and pruned together
  under policy 8.6. No hold can apply to profile data. For the GDPR reviewer: policy item 56.
  **Unrecorded stops.** A candidate withdrawal or hold placement pauses new destructive
  data-request work before it waits for the journal lock. A timeout does not clear it.
  Every start or restore begins with that work paused, even with a healthy journal, since
  a crash can lose a stop before the first write or on both copies. A verified withdrawal
  of a retained request still applies if an admitted closure was written first, live or
  after recovery. Keep the closure and store outcomes as history; do not undo work. Hold
  new ordinary final sends during recovery. The withdrawal response replaces an unsent
  ordinary response or updates a delivered reply, with separate delivery keys (policy 8.2).
  It is sent only after any ordinary attempt has ended and been checked, and it names the
  reply it replaces in case that reply's delivery is unknown.
  Do not prune request or journal rows during the pause or while a stop is pending. Reconcile
  earlier intents as above. Resume only after the owner reconciles the source records without
  gaps and applies all verified stops; if evidence is missing, stay paused. Resumed work
  needs fresh confirmation and any required fresh release. The response clock keeps
  running; no new contact or message data is retained for the pause. See policy 8.10
  rule 9 and GDPR review item 57. This pause is not a legal hold on a store.
  Each replayed step acts only on the rows its selector names (3.4): a closed room by channel id
  (a handed-over room is never deleted by replay; an older backup that still shows the
  member as a room owner, from before voice-room coverage ended, stops the bot through
  the `room_scope` and `room_coverage` entries; while that erasure is still open, its rows
  are quarantined instead, 3.1; the member's deputy rows by the `room_deputies` step, which
  coverage waits for), an
  audit-queue entry by row id and keyed digest, never by scanning for the member.
  Discord calls are not repeated because of a restore; only their local half is. If the
  journal is missing for a bound database (even with mark zero), broken, behind the
  database, or already pruned past the restored backup, the bot does not start. It also
  does not start while a database holds data with no journal and no binding, until the
  owner's first-enable step (policy 8.5). A separate tail witness on a third storage
  records the journal's last entry, so losing the same trailing entries from both copies
  also stops the bot, even for a restored database with mark zero; losing them from all
  three locations together cannot be detected (policy 8.6). Receipt, completion, refusal
  and the final response's delivery are journaled first and written into the request
  journal from those entries, so a crash or a restore cannot skip them, and a restored
  backup that predates the request or its delivery result is rebuilt from them without
  sending the response twice (policy 8.2). The journal holds no contact; the contact needed
  to answer is kept, encrypted, in a sealed route record beside the journal copies until the
  response is final. That record keeps the intake contact (for example an email sender)
  apart from the verified response contact: a Discord account that authenticates for the
  request, or a contact the owner verifies under route 3; responses go only to the verified
  one, recorded in the journal and applied before use. Verifying a contact is a separate act
  before the scope confirmation and never stands in for it; a scope confirmation lost in a
  restore is asked for again. An unverified email address is never answered with request
  details (policy section 3, 8.8). The record is due for removal `DSR_ROUTE_RECORD_MAX_DAYS`
  after the request closes; a response still undelivered then is closed as
  `not_deliverable`, or `delivery_unknown` when an attempt's result is unknown (never
  claimed as not delivered), and the owner is told. One send runs at a time per request,
  each with a hard time limit, and none starts in the last `DSR_SEND_CUTOFF_HOURS` before
  that limit, so no send is in flight when the contact is deleted (policy 8.2). The limit
  does not depend on the bot running: a separate scheduled route sweep removes each record
  by its deadline, read from a content-free expiry marker, without the key or the journal.
  If neither the sweep nor the bot can run, a copy cannot be written, or a process holding
  the removal lock stays alive and cannot be ended, removal is late. A lock holder is held
  to a short limit and then ended by its watchdog or by the other actor; one that cannot be
  ended is raised to the owner. Only the process holding the lock names itself as its
  holder, under a short note gate that the ending process also holds; a holder that
  cannot remove its note keeps the lock until it ends. A process is ended only when it is
  proven to hold the lock now, so a waiter or a former holder is never ended. A record
  is taken up
  to two sweep intervals early, so one missed or stalled pass still meets the deadline,
  and a sweep that runs on time but makes no progress is reported, not counted as
  healthy. A log that cannot be written never
  delays a due removal: the record is still deleted on time and the owner is told. If
  the line written after deleting survives, it carries the time the record was seen
  present and names the actor; if not, the actor and earliest time are unknown. A torn
  log line is skipped and is never evidence.
  The bot and the sweep remove a copy one at a time, under a shared per-copy lock, each
  writing a line before deleting; only a line proving its own deletion names the actor,
  otherwise the actor is unknown. Each removal is journaled with its time or bounds; the
  marker is deleted only after that evidence is durable, so a crash or failed log write
  after deletion still leaves a trace,
  journaled with time bounds or as unknown (never a guessed time) and raised to the owner,
  as is any late removal. For the GDPR reviewer (policy 8.8, review item 60), including
  storage snapshots of the route files. If
  that record is missing, the response is held and never sent to a guessed contact (policy
  8.8). A request the bot could not record keeps its original receipt time through an
  intake fault row or the owner's evidence check; when a claimed earlier attempt can be
  neither established nor ruled out, the member's stated date is the receipt. A recovered
  request carries only its stated kind and starts no new step until it is confirmed again;
  journaled steps are still replayed (policy 8.9). The deletion record retention must cover
  the longest backup retention. For the GDPR reviewer: whether this is enough.
- **Discord copies.** Board posts, staff log channel posts and ticket channels live in Discord,
  not in these tables. They are a manual item in the request, never reported as zero. For the
  GDPR reviewer.
- **Unknown.** Which stores are enabled, external copies, backup age and configured retention
  values must be confirmed by the owner before full coverage is claimed.

## 6. Counts-only adapter (code today)

Status: unwired; ships OFF. The adapter stores nothing and has no config keys. `DSR_MODE` and
`DSR_EXPORT_MAX_ROWS_PER_STORE` are parsed by the policy, not here. Nothing is registered in
`KNOWN_KEYS`. It counts physical rows (not messages, XP or durations) for the "today" codes in
section 2, using the migration DDL at base `2b33e4695`, not a live database scan. Scope besides
guild: `moderation_cases` counts the target, not the staff actor; `tickets` counts the opener
in all statuses, not the closer; `voice_room_deputies` finds its guild through the owning room.

Other SQLite tables are `not_stored` for this inventory (no subject-row entry):
`reaction_roles`, `role_menus`, `role_menu_options`, `managed_posts`, `bump_state`,
`jobs`, `schema_versions`, `xp_left_sequence`, `ticket_schema`, `ticket_panels`,
`ticket_interactions`, `ticket_history`, `ticket_audit`, `ticket_dm`, and SQLite
bookkeeping. This does not say their metadata, payloads or files contain no personal data.

Boundaries:

- Reads only the provided connection's `main`; no file open, attach, write, migration,
  runtime call, clock, or Discord types. Temp/attached names never substitute for `main`.
- Both IDs are exact bound decimal TEXT, including above `i64::MAX`. Only static
  `SELECT COUNT` statements run; they never return row contents or raw SQLite errors.
- `count` includes zero and exactly 100,000. At 100,001 or more, return `too_large`
  without the count. The matching-row limit is not a bound on nonmatching rows scanned.
- A missing counted table is `store_absent`; an invalid object (e.g. a namesake view)
  or failed read is `unreadable`. If the deputy table exists but its parent cannot be
  read, report `unreadable`; rows with no owning room cannot be attributed to a guild.
- `Debug` exposes the stable codes and counts only. Counts are still subject information:
  do not put this inventory into general-purpose logs or public replies.

Later wiring:

- Authorize the request before reading. Supply a trusted schema and a read-only snapshot.
- Ticket rows live in the ticket DB: run against each intended connection separately and use
  only the entries assigned to that DB. Absence on the wrong DB is not zero.
- Map physical sources to policy stores as in section 2 without treating unknown statuses as
  successful counts. `store_absent`, `unreadable`, `too_large` and unassignable rows are not
  zero.
- Fetch holds and evidence separately. Neither the adapter nor its status codes authorize a
  copy or an erasure. Do not silently default missing facts, archive contents, or actor
  metadata to zero.
