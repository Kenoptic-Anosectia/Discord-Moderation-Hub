Contract version: DSR-CONTRACT 32 (2026-12-18). Cards B to I cite this line. Any change to a
value below raises the version in this file and in `DATA-REQUESTS-INVENTORY.md` together.

# Data requests: policy contract

This file and `DATA-REQUESTS-INVENTORY.md` are the single contract for data requests: what a
member can ask for, how the bot checks who is asking, the clock, what is kept, the deletion
record and the private messages. The inventory file holds the per-store tables. Later code
cards build against this contract and do not choose these values themselves.

Status: contract only. Nothing here registers a command, sends a message, reads a real store
or deletes anything. The feature ships OFF (`DSR_MODE=off`). Today's code implements the older
version 1 rules; section 10 lists every gap and the card that closes it.

Sources: the data-request design (`design/w8/dsr-dm/DSR-DM-DESIGN.md`), the owner decisions
for data requests, profiles and starboard controls (the starboard Corrections section applies),
and the W8 owner decisions (Q4 amendment). Those files live outside this repository.

## Not a legal claim

Nothing in this file says the bot meets a legal requirement. Every number is a setting with a
proposed default. Legal judgements are marked **for the GDPR reviewer** and are collected in
section 11. The privacy notice must not quote these values until that review is done.

## 1. In plain words

- A member, or a former member, can ask for a copy of their data and for their non-critical
  data to be deleted. They do not have to come back, appeal, or make a new account.
- Moderation cases and tickets are critical records. They are kept, and the member is told
  what was kept and why.
- The answer is due within one calendar month of receipt, not a fixed number of days.
- After a deletion the bot keeps only a short record that a request arrived and was carried
  out: times and store names, never content.
- The bot sends at most one private message per event (join, bot kick or ban, honeypot kick,
  departure), each with a reference code. It never retries and never messages members in bulk.

## 2. Request types and who may ask

| Request | Member for self | Owner for a member | Staff | Bot account |
| --- | --- | --- | --- | --- |
| Copy my data | yes | yes, manual route (2.1 B) | no | refused |
| Delete my non-critical data | yes (2.1 A) | yes, manual route (2.1 B) | no | refused |
| Stats/levels opt-out | yes | yes | no | refused |
| Stats/levels opt-in | yes | unchanged today; open (2.2) | no | refused |
| Starboard opt-out | yes | yes, may record | no | refused |
| Starboard opt-in | yes | never | never | refused |
| Remove a specific starboard post | yes, if author | yes, manual route (2.1 B) | no | refused |

- "Owner" means the configured server owner. An unknown owner status is refused.
- "Owner for a member" means the owner records a request that the member, or a person with
  authority to act for them, made through the manual route (2.1 B). The owner does not open
  a copy or erasure request on their own initiative.
- Staff get no delegated data-request powers. Starboard staff controls (exclude, remove and
  block) are moderation tools in the starboard cards, not data requests.
- A request made for another person, for example by a representative, always uses the
  manual route (2.1 B). For the GDPR reviewer: what evidence of authority is needed.
- Starboard opt-out and opt-in stay guild-only `/starboard` commands. A departed member's
  starboard choices are handled through the erasure and per-post removal requests here.

### 2.1 Opening and confirming a request

Nothing is copied or deleted until two things are confirmed: who is asking (section 3) and
the exact scope, confirmed by the member or by a person with authority to act for them.
There are two ways to give those confirmations. Both keep the original receipt time.

**A. Self route (identity routes 1 and 2).** The member opens the request and confirms the
scope in a private interaction from the confirmed Discord account. The bot stores this as a
self-confirmation, separately; it is never turned into an owner event. For a request that
came by email, the account first authenticates for the request in a private interaction and
is verified as the response contact (8.8, basis `discord_identity`) as its own act; only
then is the scope shown to it and confirmed. Verifying the account confirms no scope.

**B. Manual route (identity route 3, or a representative).** For a person who cannot use
Discord or a reference code, and for every request made on someone else's behalf. No Discord
access is needed.

1. The owner checks identity by hand (section 3, route 3). For a representative, the owner
   also checks the authority to act. If either check fails, nothing is copied or deleted.
2. The owner records a **contact verification** in the restricted operator surface (8.8,
   basis `owner_identity_check`): the contact used for the identity check becomes the
   verified response contact, with the identity-check date and outcome, the evidence
   category (never copies of evidence) and, for a representative, the authority-check
   outcome. This act needs no scope confirmation and gives none: it says only where
   responses may go and authorises no copy or change. It is journaled and applied (8.8)
   before anything about the request is sent to that contact.
3. The owner then sends the requester, through that verified contact, a short scope
   summary: request kind, store categories affected, and what will be kept and why. It
   contains no data content and no case details.
4. The requester confirms that summary in writing. The owner does not act on their own
   reading of an earlier message.
5. The owner records a **manual attestation** in the restricted operator surface: route 3,
   the record version of the verified contact the summary went to, the scope summary
   version and the date of the written confirmation. It is stored as its own confirmation
   kind (`manual_attestation`), separate from the contact verification, from
   self-confirmations and from the later owner release. Only the owner can record either
   act; staff never can.
6. From here the manual attestation stands in for the private-interaction confirmation of
   route A. Every later check is the same. For the GDPR reviewer: the scope summary and
   written confirmation step, and copy delivery to a representative.

**Then, for both routes, by confirmed request kind.** The confirmed kind and scope decide
which steps may run. Nothing else does.

| Confirmed kind | May change stores? | Steps |
| --- | --- | --- |
| Copy | no | read and package only (inventory 3.3) |
| Erasure, profile in scope | yes | profile step at once, then released plan |
| Erasure, profile not in scope | yes | released plan only; profile untouched |
| Stats/levels opt-out | yes, scope only | flag, then activity and levels in scope (6) |
| Starboard post removal | yes, named posts only | released plan, named posts only |

An erasure row may also carry a confirmed list of named starboard posts (rule 2).

1. **Copy never changes anything.** A copy-only request reads and packages data. It deletes,
   hides, anonymises or edits nothing in any store, the profile store included. A member who
   wants both a copy and erasure opens two requests; the copy is built first.
2. **Named starboard posts.** Removing named posts is its own request kind and can be opened
   alone at any time; this is the easy per-post route. An erasure request may also list named
   posts. The confirmation then shows the erasure scope and the post list as separate scope
   items, and one confirmation (route A, or the manual attestation of route B) covers both.
   The plan gets a `starboard_posts_named` step that removes only the listed posts the member
   authored. Posts not listed stay `shared_history`. A listed post the member did not author
   is `out_of_scope`; a listed post that no longer exists is `none_found`. A copy request
   cannot carry a post list. Posts named after the erasure is confirmed form a separate
   post-removal request with its own receipt time.
3. **Profile step.** Runs only for a confirmed erasure whose confirmed scope includes the
   profile. It then runs as soon as identity and that scope are confirmed (route A or B),
   without owner release: no hold can apply to the profile store, and members can already
   delete a profile with `/profile` without staff. It is a local step (section 8.2): the
   journal intent is flushed first, then the delete and its in-database step entry commit
   in one transaction. If the intent cannot be written, nothing is deleted yet and the step
   is retried; the profile is never deleted without its journal entry.
4. **Every other destructive step** (any delete, removal or change in a store other than the
   profile) runs only for a confirmed erasure, opt-out or post removal (including a post list
   confirmed inside an erasure, rule 2) with that store in the confirmed scope, and only
   after the owner releases the plan in the restricted operator surface, having checked
   holds, scope and plan version. The release is a separate recorded act, even when the same
   owner recorded a manual attestation. The owner cannot release a deletion of critical
   records through this path. Recording the stats/levels opt-out flag itself follows today's
   opt-out behaviour; this contract does not change it.
5. At execution the bot checks the request kind, holds and identity again, works store by
   store, records a checkpoint per store, stops on conflicting facts and resumes without
   repeating finished steps. Local steps follow section 8.2; Discord and manual steps follow
   8.4, with a durable intent and reconciliation, never a cross-system transaction. A step
   whose kind or scope check fails is skipped and recorded as `out_of_scope`; it never falls
   back to deleting. These checks run before the step's intent is written: an intent is
   written only after they pass, immediately before the change, so a journaled intent is
   the durable proof that the step was authorised (8.2, replay versus new processing).
6. Status and completion follow section 6.1: partial work is never marked Completed.

Request states stay as today: Received, Verified, InProgress, Completed; any open state can
become Refused. Completed and Refused are final. One open request per account, home server and
kind; a repeat joins the open request and keeps its receipt time.

### 2.2 Opting in on someone else's behalf

- **Starboard: never.** Nobody can opt a member back in to the starboard on their behalf
  (starboard decision D5). Only the member can, with `/starboard`.
- **Stats/levels: unchanged, awaiting Ava's decision.** Today's code lets the owner record a
  stats/levels opt-in for a member. Cards B to I keep that behaviour exactly as it is: they do
  not extend it (no staff, no new route, no bulk use) and do not remove it until Ava decides
  (section 12; proposal: forbid it, as for starboard).

## 3. Identity routes, in order

The bot tries the routes in this order. A later route is used only when the earlier ones are
not available to the person.

1. **Reference code.** A valid code (issued, not expired, not used) quoted either
   - in a one-to-one bot DM: the interacting Discord account must be the code's account; or
   - in an email to the owner mailbox: the code opens the request and starts the clock.
     Nothing is released or deleted on an email alone. The same Discord account confirms in a
     bot DM or the appeals server (route 2), or the owner checks manually (route 3).
     Nothing is ever sent to an email address because it quoted a code: the sender's address
     is only an intake contact, never a response contact (8.8). If the code's account
     confirms in Discord, every response goes to that account. The address becomes a response
     contact only if the owner verifies it under route 3.
2. **Same Discord account.** The person uses the data commands from the same Discord account
   in the appeals server, or in a bot DM while a shared server still exists. Discord
   authenticates the account; no code is needed. Joining the appeals server is not an appeal.
3. **Owner's manual check (last resort).** The person emails the owner, who checks identity by
   hand before anything is released or deleted. The owner records the date, the route and the
   outcome, not copies of evidence. Scope is then confirmed as in section 2.1 B. Never ask
   for passwords, Discord tokens or identity documents by ordinary email. For the GDPR
   reviewer: what evidence is proportionate.

Rules for every route:

- Never require an appeal, rejoining the home server, a new account, a profile or age
  verification to use these rights.
- Bind the request to the configured home server and to the subject before any lookup. No
  target or server option; a display name, message text, reply or email sender is not identity.
- Reply the same way whether or not records exist. Invalid, expired, unknown and reused codes
  all get the same generic reply. Never reveal another member's data or anyone's ban status.
- Anything about a request (its id, dates, status, scope summary, progress, extension,
  refusal, final response or copy) goes only to the request's verified response contact
  (8.8): the Discord account that Discord authenticated at intake or for the request
  (2.1 A), or a contact the owner verified under route 3. Never to an unverified intake
  contact. An unverified email address may get at most one fixed generic text, the same for
  every email whatever it contains: how to use routes 1 to 3, with no request id, date,
  status or result, and nothing that shows whether the code was valid or records exist (for
  the GDPR reviewer).
- A copy goes only to the confirmed Discord account in a private interaction, or by private
  delivery the owner arranges after route 3. Never to a public channel or a staff channel.

### 3.1 Reference codes

- Issued with every notice in section 9 and on demand to a member who asks for one privately.
- 128 bits from a cryptographic random source, written in base32 so it can be copied by hand.
- Stored only as a keyed digest (key kept apart from the database) with account, home server,
  purpose, issued, expiry and used times. The code carries no ban flag and no reason.
- Lifetime `DSR_CODE_LIFETIME_DAYS`. Opening a request uses the code up. The owner may issue a
  new code after route 3. Attempts are limited per sender and in total.

## 4. Clocks

### 4.1 One calendar month from receipt

The answer is due within **one calendar month** of receipt. The older fixed 30-day setting is
retired (`DSR_DEADLINE_DAYS`, card B).

- Receipt is the first moment the request reaches the bot or the owner mailbox through any
  route in section 3: for the bot routes, the time Discord gives the member's message or
  interaction; for email, the time the email reached the mailbox. It is never the time the
  request was recorded. The clock is never restarted by identity checks, confirmations, a
  move to another route, or a failure to record the request (8.9).
- All dates are UTC calendar dates.
- Due date: the same day number in the next month. If that month is shorter, the last day of
  that month.
- The answer is due by 23:59:59 UTC on the due date and is overdue from the next second.
- A due date on a weekend or public holiday is not moved later.

| Received (UTC date) | Due by the end of |
| --- | --- |
| 15 March 2027 | 15 April 2027 |
| 30 January 2027 | 28 February 2027 |
| 31 January 2027 | 28 February 2027 |
| 31 January 2028 | 29 February 2028 (leap year) |
| 29 February 2028 | 29 March 2028 |
| 31 March 2027 | 30 April 2027 |
| 31 August 2027 | 30 September 2027 |
| 31 December 2027 | 31 January 2028 |

Computing it: take the receipt date (y, m, d). Add n months to (y, m), carrying into the year.
Clamp d to the number of days in the target month (28, 29, 30 or 31; February has 29 in leap
years). Ordinary answer: n = 1. Always count from the receipt date, never from an earlier due
date, so 31 January plus 3 months is 30 April, not 28 April.

Reminder and status: the reminder is due from 00:00:00 UTC on the date
`DSR_REMINDER_DAYS_BEFORE` days before the due date. Exactly at the due second the request is
still "reminder due"; one second later it is overdue. A receipt time in the future is blocked
as a clock fault.

**Answered** means the request is Completed or Refused and its final response has the
delivery outcome `delivered` or `not_deliverable` (8.2, 8.8). The outcome `delivery_unknown`
is final but is not "answered": it records that the bot does not know (8.2). Completed and
Refused are the final states of the work; on their own they do not mean answered. A request
not answered by the due second is overdue. That includes a closed request whose response is
`not_delivered`, `uncertain` or held (8.8). A progress response (6.1) does not answer a
request. Approaching
and overdue requests are raised to the owner.

### 4.2 Extension (for the GDPR reviewer)

- Only the owner can extend, never the bot on its own, and only where the request is complex
  or there are many requests.
- At most two further months: n = 3 in the rule above, counted from the receipt date.
- The member is told within the first month, with the reason.
- For the GDPR reviewer: confirm the conditions, the wording, and whether delays waiting for
  identity proof affect the clock.

### 4.3 Short-lived values

| What | Setting | Proposed default |
| --- | --- | --- |
| Reference code lifetime | `DSR_CODE_LIFETIME_DAYS` | 90 days |
| Confirmation step lifetime | `DSR_CONFIRM_LIFETIME_MINUTES` | 10 minutes |
| Failed confirmations allowed | `DSR_CONFIRM_MAX_FAILURES` | 5 per window |
| Window for failed confirmations | `DSR_CONFIRM_FAILURE_WINDOW_MINUTES` | 15 minutes |
| Rebuilding a copy | `DSR_COPY_REBUILD_COOLDOWN_HOURS` | once per 24 hours |
| Prepared copy kept for delivery | `DSR_EXPORT_STAGING_HOURS` | 24 hours |

A confirmation is single use and bound to account, home server, kind, request and expiry. An
expired confirmation can be renewed without changing the receipt time. Limits and cooldowns
never turn into a refusal of the request, and status and owner contact stay available.

## 5. Settings

A bad value names the key only and never echoes the value. An unknown mode reads `off`. Ranges
are inclusive. "Card" is the card that reads and registers the key.

| Key | Default | Range or values | Change | Card |
| --- | --- | --- | --- | --- |
| `DSR_MODE` | off | off, shadow, live | unchanged | B |
| `DSR_DEADLINE_DAYS` | removed | none | retired | B |
| `DSR_REMINDER_DAYS_BEFORE` | 7 | 1 to 27 | was 1 to 30 | B |
| `DSR_EXPORT_MAX_ROWS_PER_STORE` | 100,000 | 100 to 10,000,000 | unchanged | E |
| `DSR_OPT_OUT_DEFAULT_SCOPE` | both | stats, levels, both | unchanged | B |
| `DSR_CODE_LIFETIME_DAYS` | 90 | 7 to 365 | new | C |
| `DSR_CONFIRM_LIFETIME_MINUTES` | 10 | 2 to 60 | new | B |
| `DSR_CONFIRM_MAX_FAILURES` | 5 | 1 to 20 | new | B |
| `DSR_CONFIRM_FAILURE_WINDOW_MINUTES` | 15 | 5 to 1,440 | new | B |
| `DSR_COPY_REBUILD_COOLDOWN_HOURS` | 24 | 1 to 168 | new | E |
| `DSR_EXPORT_STAGING_HOURS` | 24 | 1 to 72 | new | E |
| `DSR_DELETION_RECORD_RETENTION_DAYS` | 365 | 30 to 1,095 | new | C |
| `DSR_JOURNAL_RETENTION_DAYS` | 365 | 30 to 1,095 | new | C |
| `DSR_DELETION_JOURNAL_DIR` | unset | [OWNER TO SUPPLY] | new | C |
| `DSR_DELETION_JOURNAL_MIRROR_DIR` | unset | [OWNER TO SUPPLY] | new | C |
| `DSR_JOURNAL_KEY_FILE` | unset | [OWNER TO SUPPLY] | new | C |
| `DSR_JOURNAL_WITNESS_FILE` | unset | [OWNER TO SUPPLY] | new | C |
| `DSR_ROUTE_KEY_FILE` | unset | [OWNER TO SUPPLY] | new | C |
| `DSR_ROUTE_RECORD_MAX_DAYS` | 90 | 30 to 365 | new | C |
| `DSR_EXTERNAL_STEP_MAX_ATTEMPTS` | 3 | 1 to 10 | new | F |
| `DSR_LOCK_WAIT_SECONDS` | 5 | 1 to 60 | new | C |
| `DSR_JOURNAL_APPEND_RETRIES` | 3 | 1 to 10 | new | C |
| `DSR_SEND_TIMEOUT_SECONDS` | 30 | 5 to 120 | new | C |
| `DSR_SEND_SETTLE_SECONDS` | 60 | 10 to 600 | new | C |
| `DSR_SEND_CUTOFF_HOURS` | 24 | 1 to 168 | new | C |
| `DSR_ROUTE_SWEEP_INTERVAL_MINUTES` | 60 | 5 to 720 | new | C |
| `DSR_DELETE_LOCK_HOLD_SECONDS` | 30 | 5 to 120 | new | C |
| `DSR_OWNER_MAILBOX` | unset | [OWNER TO SUPPLY] | new | H |
| `DSR_APPEALS_INVITE` | unset | [OWNER TO SUPPLY] | new | G, H |
| `DSR_APPEALS_GUILD_ID` | unset | [OWNER TO SUPPLY] | new | G |

- Mode `off`: no reads, sends or writes. `shadow`: plans on synthetic or offline data only, no
  sends and no changes. Only `live` acts. The owner mailbox works in every mode. The one
  exception is start-up reconciliation of the deletion journal (8.5), which runs in every
  mode because it only re-applies deletions that already happened.
- The reminder range ends at 27 so the reminder always starts after receipt, even in February.
- `DSR_DELETION_RECORD_RETENTION_DAYS` must not be shorter than the longest backup retention
  in use, so a restored backup can still have deletions applied again (8.5, inventory 5).
- `DSR_ROUTE_RECORD_MAX_DAYS` must not be longer than `DSR_JOURNAL_RETENTION_DAYS`; a bad
  pair is a configuration error and the feature does not start (8.8).
- `DSR_SEND_CUTOFF_HOURS` in seconds must exceed `DSR_SEND_TIMEOUT_SECONDS` plus
  `DSR_SEND_SETTLE_SECONDS` and be shorter than `DSR_ROUTE_RECORD_MAX_DAYS`. The ranges
  above always meet this; a bad set is a configuration error (8.2 delivery attempts).
- Two times `DSR_ROUTE_SWEEP_INTERVAL_MINUTES` in seconds, plus `DSR_SEND_TIMEOUT_SECONDS`
  and `DSR_SEND_SETTLE_SECONDS`, must be below `DSR_SEND_CUTOFF_HOURS` in seconds, so the
  route sweep (8.8), which takes a record up to two intervals early, never removes a record
  that a send could still use. The ranges do not ensure this; a bad set is a configuration
  error. Defaults: 7,290 seconds against 86,400.
- `DSR_DELETE_LOCK_HOLD_SECONDS` plus twice the `delete.lock` wait (at most 10 seconds),
  two note-gate waits (at most 2 seconds each) and the wait to see a holder ended (at most
  5 seconds) must be below the sweep interval, so a stalled holder is ended within one
  pass (8.8). The ranges always meet this (at most 149 seconds against 300).
- The two journal directories must be on different storage, outside the database directory
  and every database backup set (8.6). The token key file is also outside the database
  directory and every backup set, and so is the route key file (8.8), kept apart from the
  token key. The tail witness file is on a third storage, apart from both journal copies,
  and is never restored from a backup. Never invent a path; they stay [OWNER TO SUPPLY].
- Without `DSR_OWNER_MAILBOX`, `live` sends no notices. Without the appeals invite or server
  id, the appeals route is off and its sentence is left out; a placeholder is never shown.
- Never invent an address, invite or server id. Profile retention after leaving (90 days) is
  a profile setting owned by the profile cards; this contract only relies on its value.

## 6. Erasure plan rules (order of checks)

The per-store outcome is in `DATA-REQUESTS-INVENTORY.md` section 3. Checks run in this order;
the first match decides each store.

1. Missing or duplicated facts for the store: keep, `facts_missing`. Nothing is guessed.
2. A hold on a holdable store (section 7): keep, `legal_hold`.
3. Not an erasure (copy, opt-in): keep, `not_erasure`.
4. Critical store (moderation cases, tickets, ticket archives): keep, `critical_record`
   (new code, card F). These records follow their own retention clocks.
5. Verification during an active ban: keep, `ban_evidence`.
6. Otherwise the store outcome from the inventory: delete, or for starboard posts, keep as
   shared history (`shared_history`, new code, card F) unless the post is in a confirmed post
   list (2.1 rule 2), which removes it.

- Opt-out requests change only activity and levels within the chosen scope; other stores are
  `out_of_scope`. The stats/levels opt-out flag is not deleted by erasure (see section 12).
- A store with no rows is still listed as a no-op (final outcome `none_found`). That is not
  proof no data ever existed.
- A manual item (the audit queue, Discord copies) is `unresolved` until the owner records
  the check (section 6.1).

### 6.1 Unresolved items and completion

One rule for copy and erasure alike:

- `unresolved` is never a final outcome. It means "not yet checked". It is never shown or
  counted as deleted, as copied, as empty or as zero.
- Each manual item ends only when the owner records one final outcome for it: `deleted`
  (removed by hand), `copied` (extract added), `none_found` (checked, nothing about the
  member), or `kept` with a reason code (for example `not_reachable` for a Discord copy the
  bot cannot remove, or a critical-record reason).
- `facts_missing` and a copy store marked truncated are not final either: the owner resolves
  them (facts fixed and the step rerun, or the rest of the copy sent) before Completed.
- A request becomes **Completed only when every in-scope store and manual item has a final
  outcome.** No reason, note or message to the member turns `unresolved` into Completed.
- If the due date comes while an item is `unresolved`, the member still gets a response by
  the due date: a **progress response**. It lists what was done, what was kept and why, and
  names each unresolved item as "not yet checked" with the expected date. The request stays
  InProgress, is raised to the owner, and counts as overdue from the usual second if it is
  still open; the progress response does not stop the clock.
- The **final response** is sent when the request becomes Completed. For an erasure it says
  per store whether data was deleted, kept (with the reason) or not found. "Your data was
  deleted" is used only when every in-scope store ended `deleted` or `none_found`; otherwise
  the response says exactly which stores were kept and why.
- A Discord step with outcome `failed` or `uncertain`, or an intent without an outcome, is
  not final either (section 8.4); it is reconciled or the owner records the final outcome.
- An erasure with voice rooms in scope is not Completed until its voice-room coverage step
  (8.4) has outcome `done`; a `complete` coverage needs the deputy step (`room_deputies`)
  first.
- The request record (section 8.1) is written only at Completed and lists final outcomes
  only. It is written to the journal first; the request becomes Completed in the request
  journal from that entry (8.2, request entries), so a crash cannot skip it. Receipt,
  refusal and the final response's delivery are journaled the same way; the response's
  contact is kept only in the sealed route record (8.8). Journal entries are written
  earlier, at each destructive step, so a deletion done while other items are still
  `unresolved` is durably recorded outside the database. They never mark the request or
  any other item as done.

## 7. Holds

A hold stops deletion of a store for one member until the owner lifts it.

- Only the owner places or lifts a hold. Placement records a reason code and a next review
  date; lifting records a reason code and names the placement it ends. The review date is
  not an expiry date. Neither expiry by clock nor a missing database row lifts a hold.
- A hold applies to the same home server, subject and store across requests. Both changes
  are journaled before they are applied (8.1, 8.2, 8.10). A lift is not permission to delete:
  placement invalidates outstanding releases covering the held store; after lifting, any
  further deletion needs a new plan check and a fresh owner release (2.1 rule 4). A final
  outcome already recorded for a closed request is never reopened by a lift.
- Holdable stores: moderation cases, tickets, ticket archives, verification.
- Not holdable: the profile store (owner decision: nothing in a profile is kept as evidence,
  so a profile deletion request always succeeds), and every other store in the inventory.
- Holds are checked when the plan is made and again just before each store is changed,
  before the step's intent is written. A step whose intent is already written is finished
  (8.2, replay versus new processing).
- The member is told which stores are held and the next review date, without case details.
- For the GDPR reviewer: confirm the holdable list and the review interval.

## 8. Deletion journal, deletion record and request journal

In plain words: every deletion is written down in two places, next to the change in the
database and in a separate deletion journal kept outside the database. A restored database
backup is cleaned again from that journal before it is used. If the journal cannot be
trusted, or the bot cannot tell whether a database has a history it cannot see, the bot
does not start. It never assumes that nothing needs replaying.

### 8.1 Journal entries (the deletion record)

All entries are content-free and append-only. A single writer appends them one at a time, so
sequence numbers are unique and ordered even when several steps run at once. An append and
the checks it depends on run together in the writer's critical section (8.10). Each entry has:
a random entry id, a sequence number (one higher than the entry before), a digest of the
previous entry, the entry kind, the installation id (8.5), the request id (none for a
`/profile` deletion), the home server id, the subject as a keyed one-way token of the Discord
user id (8.6), the database and store name, the step type (local or external), an outcome
code and the time (UTC). A local `intent` also holds its **replay selector** (8.6): exactly
which rows the step covers, so replay after a restore can act on those rows and no others.
The selector is `subject` (every row of the subject in that store) or a row selector: the post
id for a named starboard post, a voice room selector (`room_scope`, `room_deputies`,
`room_closed`, `room_handover` or `room_coverage`, 8.6), or the row id and a keyed row
digest for an
audit-queue entry (ids, keyed tokens and digests, never a Discord user id or content; for the
GDPR reviewer). Entry kinds:

- `genesis`: the first entry of a journal, with the installation id and how the journal
  began (`new_install` or `owner_first_enable`, 8.5).
- `intent`: written and flushed before a destructive step starts.
- `outcome`: the result of one intent, naming its sequence number. Final: `done`,
  `already_absent`, or `abandoned` with a reason code (for example `legal_hold`,
  `out_of_scope`). Not final: `failed`, `uncertain`. A later outcome for the same intent
  replaces an earlier non-final one. For a local step, `failed` is written only when the bot
  knows the change did not commit (its transaction returned an error and rolled back), and
  `abandoned` only ever follows `failed`. A commit whose result is not known is `uncertain`.
- `request_received`: written when any request is received, before the member is told it
  was received, or later from a fault row or a route record (8.9). It holds the stated kind,
  the route kind (bot DM, appeals server, email or manual) and the receipt time (UTC, 4.1),
  never the time it was written. It never holds the contact itself (8.8). The stated kind is
  what the member asked for at intake (copy, erasure, opt-out, post removal) or `unstated`
  when it is not known; it authorises nothing (8.9 rule 7). The home server id and subject
  token are those known at receipt, or `unknown` (an email before its code is checked, or a
  recovered intake); identity and scope come only from the confirmation (2.1). It also
  holds the response-contact state: `discord` for the bot routes (Discord authenticated the
  account) or `unverified` for email and manual intake (8.8).
- `response_contact_verified`: written when a response contact is verified after intake
  (8.8). It holds the request id, the route record version and a basis code
  (`discord_identity`, `owner_identity_check` or `discord_recontact`); for
  `owner_identity_check` also the identity-check date, an outcome code, an evidence category
  code and, for a representative, the authority-check outcome code. Never the contact, the
  kind, a scope or a confirmation: scope confirmations are not journaled (8.8).
- `request_completed` (the request record): written when an erasure, opt-out or post-removal
  request becomes Completed. It holds the received and completed times (UTC) and the names
  of the stores handled with one final outcome each (deleted, kept with reason code).
- `request_refused`: written when a request closes as Refused, with the times and a coarse
  reason code only. `withdrawn` is administrative closure, not a denial on the merits.
- `request_withdrawn`: a permanent stop on this request id, written after the same requester
  (or still-authorised representative) withdraws through a verified route. It holds the
  request id and evidenced receipt time, not the withdrawal message. It stops an open
  request or supersedes the disposition of a retained closed request (8.2, 8.10 rule 9).
- `hold_placed` / `hold_lifted`: owner-only, keyed by home server, subject token and holdable
  store, with time and a reason code. Placement carries the next review date. A lift names
  the active placement's sequence. These entries carry no evidence, contact or user id.
- `response_intent` and `response_outcome`: keyed by request id and disposition sequence
  (8.2) plus an attempt number, before and after each send attempt. The outcome is a code:
  `delivered`, `not_delivered`, `uncertain`, or, as the response's final result,
  `not_deliverable` or `delivery_unknown` with a coarse reason (recorded by the owner or
  by the bot under the supersession, send-cutoff or route-expiry rules, 8.2).
- `anchor`: left by pruning (8.6).
- `room_resolved`: the owner's offline resolution of a voice room that replay could not
  reconcile (8.4). It holds the channel id, the former owner token, the outcome code
  (`owner_set`, `still_owned` or `closed`) and, for `owner_set`, the keyed token of the
  owner entered, never a user id. Its target is the database holding `voice_rooms`; it is
  applied there in one transaction that also writes its in-database step entry, and is
  settled there only once that step entry exists (8.3).

The `request_*`, `response_*` and `hold_*` entries target the
request-journal database (named by card C); they are settled as in 8.3.

No entry holds content: no profile text, no messages, no counts, no free text, no reference
code, no contact or address. Entries stay valid if the request stays open or is later
Refused: the deletion happened.

### 8.2 Local steps (a store in a database the bot owns)

1. Write intent N to the journal: flush it to both copies, then update the tail witness
   (8.6). The change never starts before N is written. A lock timeout before the append
   leaves nothing and the step is tried again later; a write that fails part-way is
   retried with the same entry, or the bot stops and start-up finishes or cuts off N (8.10
   rules 7 and 8); nothing is deleted without its journal entry.
2. In one transaction on the database that holds the store: make the change and write an
   in-database step entry carrying N. Both commit or neither. The step entry is written even
   when no rows were found. This transaction does not change the high-water mark.
3. Write the outcome for N: `done`, or `already_absent` if no rows were found.
4. Raise the high-water mark if it can move (8.3).

The step entry is the proof that the change committed: it commits only with the change. A
change is idempotent, so applying it again finds no rows and does no harm. Crash points:

| Crash or restore point | Survives | Reconciliation (8.5) |
| --- | --- | --- |
| Intent not yet on both copies | one copy at most | complete copy: copy it over, row 2; else cut |
| Intent on both copies, witness old | intent N | move the witness to N; then row 3 |
| After intent, before commit | intent N | roll forward: run 2-3 (below) |
| After commit, before outcome | intent, step entry | write `done`; no second change |
| After outcome, before mark | all | raise the mark |
| Pre-commit backup restored | intent, outcome | apply again; write step entry |
| Intent, no outcome; pre-request backup | intent N only | roll forward: run 2-3 |
| Transaction rolled back (`failed`) | intent, `failed` | new processing (below) |

**Replay versus new processing.** These two are kept apart, because a restore can remove
the confirmation, plan and release that authorised a step (they are not journaled, 8.8)
while the journal keeps the step's intent.

- **Replay (no fresh consent needed).** A local intent with outcome `done` or
  `already_absent`, with outcome `uncertain`, or with no outcome is finished by applying
  the change, whatever the restored database says about the request. Kind, scope, holds and
  identity are not checked again: they were checked before the intent was written (2.1
  rule 5), and the change may already have committed in a database that was later
  replaced, so it cannot be treated as not done. This is **rolling forward**: the bot runs
  steps 2 and 3 and writes `done` or `already_absent`, never `abandoned`. An intent proves
  only that its own step was authorised; it authorises no other step.
- **New processing (fresh consent needed).** A step with no intent, and a step whose intent
  ended `failed` (the bot knew the change did not commit), runs only through the normal
  checks of 2.1 rule 5 against the request as it now stands. If the confirmation was lost,
  the request is held as `intake_incomplete` (8.9 rule 7) and the step waits. A `failed`
  step that can no longer pass its checks (a hold, a withdrawal, a refused request) is
  written `abandoned` with the reason. A `failed` intent holds the mark (8.3) until then.

A durable withdrawal blocks new destructive intents for that request; a durable hold blocks
new deletion intents for its subject and store. A stop awaiting verification or recording
also pauses new destructive processing (8.10 rules 3 and 9). Neither reverses an earlier
intent: existing local intents that must roll forward still do, open external intents are
reconciled under 8.4, and the owner is told. A known rollback (`failed` for a local intent)
is new processing, not roll-forward.

A withdrawn request cannot be resumed or reconfirmed under the same id. For an open request,
finish reconciliation and any `stopped` voice-room coverage, then close it with
`request_refused` (`withdrawn`). For a retained closed request, applying `request_withdrawn`
sets its disposition to Withdrawn without reopening work. Keep the original closing entry,
receipt and deadline, and all store outcomes as historical facts. Do not undo any action,
repeat any store step or write a second closing entry. Apply at most one withdrawal per
request id, ordered by J; duplicates create neither another stop nor another response.
The withdrawal response says the request was withdrawn and reports work already done.
It does not say work was undone or that an earlier reply was recalled. No new destructive
work starts, by hand or by bot. A later request needs a new id, receipt and confirmation;
any active hold still applies. For the GDPR reviewer: replay of earlier authorised work,
and this closure and response (items 56 and 58).

This covers the profile step, the other local stores, and the local half of an external step.
An owner's removal of audit-queue entries is made through the restricted operator surface and
is a local step too: one intent per entry the owner selected, each with that entry's row
selector (8.6). Each owned voice room is its own local step with that room's selector,
written only after that room's external outcome is known (8.4). Rolling forward
applies only the rows the intent's selector names (8.6). Same-transaction atomicity is claimed
only for changes inside one local database, never for anything outside it.

**An empty live set is still journaled.** A step with a `subject` selector, and the voice-room
scope checkpoint and deputy step (8.4), is run for every store in the confirmed erasure
scope even when the live database holds no row for the member: its intent is written, the
transaction writes the step entry, and the outcome is `already_absent`. A step is never
skipped because a lookup found nothing: a backup from before the request can still hold rows
the live database no longer has, and only a journaled intent lets replay find them.

The voice-room coverage step (8.4) is different: it selects and deletes no row, but records
that a set of checks passed. It is always run, and when its transaction commits its outcome
is `done`, whether or not any row ever named the member; it never has the outcome
`already_absent`. If its checks fail, the outcome is `failed` with a reason code (8.4).

**Request entries** follow the same pattern, with the journal as the authority. Each one is
written to the journal first (both copies and the tail witness, 8.6). Then one transaction on
the request-journal database applies it and stores its sequence N; that transaction does not
change the mark. Then the mark is raised if it can move (8.3).

| Entry | Written | Applied to the request journal as |
| --- | --- | --- |
| `request_received` | at receipt, before any reply (8.8) | open request: kind, route kind, time |
| `response_contact_verified` | a contact is verified (8.8) | verified: basis, version, codes |
| `request_completed` | every in-scope item is final (6.1) | Completed, times, per-store outcomes |
| `request_refused` | the request is closed as Refused | Refused, times, reason code |
| `request_withdrawn` | verified withdrawal | permanent stop; Withdrawn if already closed |
| `hold_placed` | owner places a hold | active hold and affected releases invalidated |
| `hold_lifted` | owner lifts that placement | hold ended; releases stay invalidated |
| `response_intent` | just before the final response is sent | delivery pending |
| `response_outcome` | after the send, or by the owner | the delivery result |
| `route_record_deleted` | a route record copy is removed (8.8) | copy, time or bounds, actor |

The final response uses this order: its disposition entry and transaction; `response_intent`;
one send through the verified response contact (8.8); `response_outcome`. Identify each
response by request id plus the disposition sequence (`request_completed`, `request_refused`,
or a superseding `request_withdrawn`). Put this key in both delivery entries and in the
private reply. An ordinary response intent needs rule 9 admission under J and no superseding
withdrawal. A verified withdrawal's own response does not require admission.

If a closure is superseded before its response intent, omit that ordinary response. If the
intent exists, admit the actual ordinary send separately under J through rule 9, including
any permitted owner retry. Check for supersession again. Once admitted, a live attempt may
finish, but a crash never authorises starting it again. Settle a superseded, unstarted send
as `not_deliverable` (`superseded`); if in flight or uncertain, settle it under "Delivery
attempts" below before the withdrawal response, without retrying the ordinary send. The
withdrawal response is owed even if the old reply was delivered. An old response's outcome
cannot settle the new one. With no usable verified response contact nothing is sent.
Section 8.8 still governs the route-record limit; no contact is guessed and a superseding
stop does not extend the limit.

**Outcome codes.** Per attempt: `delivered` (Discord or the mailbox confirmed the message),
`not_delivered` (refused, so known not to exist; for example DMs closed) or `uncertain`
(timeout, lost connection, unknown error, or no outcome after a crash). Per response, final:
`delivered`; `not_deliverable` (no attempt was started, or every attempt is
`not_delivered`); `delivery_unknown` (an attempt is `uncertain` and no check resolved it).
`not_delivered` and `uncertain` are not final and go to the owner; they cannot stay open past
the route-record limit (8.8, outstanding response). A response is never recorded as
`not_deliverable` while any of its attempts is `uncertain` or has no outcome.

**Delivery attempts.** These rules apply to every send of a response: ordinary, owner retry
and withdrawal response. They are organizer-1 proposals for Ava and GDPR review item 59.

1. **One send slot per request**, held in memory. Under J the bot checks that the slot is
   free, that the send cutoff (rule 4) has not passed and, for an ordinary send, rule 9
   admission and no superseding withdrawal. It then appends `response_intent` with the next
   attempt number, marks the slot busy and releases J before the call.
2. **Hard send limit.** A bot send ends after at most `DSR_SEND_TIMEOUT_SECONDS` (proposed
   30). At that limit the call is cancelled and never retried. Under J the bot appends the
   attempt's outcome and only then frees the slot; a J timeout while doing so keeps the slot
   busy and retries only that append (8.10 rule 8e). A crash ends the call with the process,
   so after a restart no attempt is running; an intent with no outcome is `uncertain`.
   Nothing is resent automatically.
3. **Order before the withdrawal response.** The withdrawal response waits for the slot.
   If the superseded attempt is `uncertain`, the bot waits `DSR_SEND_SETTLE_SECONDS`
   (proposed 60) after that attempt ended, then runs the DM lookup below once. Found:
   `delivered`. Not found: it stays `uncertain` and goes to the owner. The withdrawal
   response is then sent anyway. It quotes the superseded delivery key and says that it
   replaces any earlier reply with that key. No ordinary attempt is started or still running
   once the withdrawal response is admitted. Whether Discord shows an `uncertain` message
   later is not known to the bot; the wording above keeps the member's view correct in
   either order. For an owner-sent (email) response the owner is the sender and records the
   ordinary attempt's outcome, `uncertain` if unknown, before sending the update.
4. **Send cutoff.** No send of any kind is admitted after the route-record limit minus
   `DSR_SEND_CUTOFF_HOURS` (proposed 24). The cutoff is far longer than the send limit plus
   the settle wait, so while the bot runs no attempt is in flight at the route-record limit.
   A response not yet sent at the cutoff is not attempted; a withdrawal response that misses
   the cutoff is raised to the owner. The DM lookup is a read, not a send, and may run while
   the record exists: until the limit, or until the route sweep removes it after the cutoff
   (8.8, expiry); after that the attempt stays `uncertain`.
5. **At the route-record limit** (8.8), under J, each owed response that is not final gets
   one final outcome: `not_deliverable` (`route_expired`) if no attempt started or every
   attempt is `not_delivered`; otherwise `delivery_unknown` (`route_expired`). An attempt
   whose slot is still busy then is already cancelled (rule 2) and counts as `uncertain`.
   The route record is deleted after that append. The contact limit never waits for J: if
   the append cannot be made by the limit, the record is deleted anyway and the outcome is
   appended as soon as J is free or at the next start. It can be computed from the journal
   alone, and no send is possible meanwhile (no contact, cutoff passed). If the bot was
   stopped at the limit, start-up reconciliation (8.5) writes the same outcomes before any
   handler runs and before connecting, without a lookup, then deletes the record if the
   route sweep has not already removed it. The record's removal never waits for the bot
   (8.8, expiry when the bot is not running); these outcomes are still written at the limit
   or at the next start, from the journal alone. A final
   outcome is never changed later and never triggers a send; an attempt outcome appended
   after it is kept as history only.

| Crash or restore point | Survives | Reconciliation (8.5) |
| --- | --- | --- |
| After a request entry, before its transaction | the entry | apply it from the entry |
| After the transaction, before the mark | entry and row | raise the mark |
| After `response_intent`, before the outcome | the intent | `uncertain`; lookup, else owner |
| Backup from before the request restored | every entry | rebuild the row from them |
| Backup from before the delivery result restored | `response_outcome` | write it; never resend |
| Backup with old consent but before a stop | withdrawal or placement | apply; no new intent |
| Backup before a lift | placement and lift | apply in order; no old release revived |

Apply stop and hold entries in sequence order, idempotently. Each transaction writes the
new state and its application sequence together. Placement invalidates existing releases
covering that subject and store in the same transaction; a lift never restores them. A
withdrawal invalidates the request's authorization permanently, even if its confirmation
still exists in the backup. No hold entry itself grants authority or changes a store.

Replay never decides receipt, completion, withdrawal, hold state or delivery again: it
writes what the entries say.
If the restored database predates the request, replay rebuilds a content-free request row
from its entries, with its original receipt time, so the clock and overdue status are
unchanged. A rebuilt request that is still open is raised to the owner: details the journal
does not hold (confirmations, plan) are asked for again under the same receipt time (8.9
rule 7), and steps the journal shows as done are not run again. The contact for any
response still owed is only the verified response contact in the sealed route record (8.8),
never the journal and never an intake contact.

A final response with `response_intent` but no final outcome is never sent again
automatically. In `live` the bot first looks in its own DM channel with the recipient for a
message quoting the delivery key; if found it writes `delivered`. Otherwise, and for every
response not sent by bot DM, it is listed for the owner, who checks (for example the mailbox's
sent items) and records the outcome as an attestation. The owner sends again only after
that check shows it was not delivered and the disposition has not been superseded, and
only through the send slot before the cutoff (delivery attempts rules 1 and 4).

### 8.3 What the high-water mark means

Each database stores its installation id and its high-water mark M: the highest sequence
number such that every journal entry up to and including it is **settled** for that database.
An entry is settled for a database when either:

- it is not a local intent or request entry for that database (an entry for another
  database, an external intent, an intent's `outcome`, `genesis` or `anchor`); or
- it is a local intent for that database with a final outcome in the journal, and, unless the
  outcome is `abandoned`, the database holds its step entry; or
- it is a request entry (8.1) and the request-journal database records its application
  at sequence N. This includes superseded facts, such as a hold placement later lifted.
  A request entry is never settled there merely by existing.

So M only moves forward over a contiguous run of settled entries. If intent 7 is still open
while intents 8 and 9 for the same database are done, M stays at 6 until 7 settles. Every
entry at or below M is settled; everything that still needs work is above M. M is raised in
its own small transaction after the outcome is written, and at start-up, never by the step
or completion transaction itself. The same small transaction also stores the journal head
the database last saw (sequence and digest of the journal's last entry), used in 8.5.

External intents do not hold back any mark. Open external intents (no final outcome) are
found by scanning the whole retained journal, not only the part above a mark. Pruning never
removes an open intent or any entry of a request that is still open or whose final response
has no final outcome.

### 8.4 External and manual steps

No transaction spans a database and Discord or a person, and this contract claims none. Each
external step has a fixed order, named per store in inventory section 3.1:

- **Local first** (starboard posts). The local half runs first as a local step (8.2): the row
  is marked removed, so the post is never posted again even if the Discord call fails. Then
  the external intent is written and flushed, and the board message is deleted.
- **Voice-room scope checkpoint.** Before any other voice-room step of a confirmed erasure
  with voice rooms in scope, the bot writes one local intent with a `room_scope` selector
  (8.6) on the database holding `voice_rooms`: the subject token and home server id,
  nothing else. Like every intent it is written only after the checks of 2.1 rule 5 pass.
  It deletes and changes no row; its transaction only writes the step entry. Its outcome is
  `done`, or `already_absent` when the member owns no room at that moment, and it is
  written even then (8.2, empty live set). It authorises no deletion: it
  records, apart from every database, that this member's room ownership was in an erasure
  scope from that sequence number on, so that a restored database can be checked against it.
  It is settled like any local intent (8.3).
- **Deputy step (the member's own deputy rows).** After the checkpoint, and before the
  coverage step below, the bot writes one local intent with a `room_deputies` selector
  (8.6) on the same database: the subject token, the home server id and the `room_scope`
  sequence number; no channel id and no user id. Like every intent it is written only after
  the checks of 2.1 rule 5 pass, so it is new processing and needs the confirmation; it is
  then the durable proof that this one deletion was authorised. Its transaction deletes
  every `voice_room_deputies` row whose member token matches the subject, in rooms owned by
  anyone, and no other row: other members' deputy rows and every owner row stay. Its
  outcome is `done`, or `already_absent` when the member is no one's deputy, and it is
  written even then (8.2, empty live set). Deputy rows of a room the member owns are also
  removed by that room's `room_closed` step (trigger, below); the two never conflict,
  because each deletes only rows it names.
- **External first** (voice rooms the member still owns). The external intent is written and
  flushed, and the bot closes the room channel under the voice-room rules. The bot never
  picks a new owner in a data request; the room may instead pass to another member under
  the existing voice-room rules (`/vc transfer` or a claim), but only before the erasure's
  `room_scope` checkpoint; after it the quarantine below refuses that. Each
  room is handled on its own, and the lookup decides which local step (8.2) follows:
  - **Closed** (the channel no longer exists in Discord): a local step with a `room_closed`
    selector (8.6) deletes that room's row. The existing schema trigger
    `voice_rooms_delete_deputies` also deletes that room's deputy rows. That is correct
    only because the channel is gone, and Discord never reuses a channel id.
  - **Handed over** (the channel exists and the live row names another owner): a local step
    with a `room_handover` selector (8.6) checks the row and changes nothing. The live
    handover already removed the member from the row (the existing trigger
    `voice_rooms_owner_not_deputy` removed only the new owner's own deputy row), and this
    step deletes no row and no deputy row.
  - Until one of these is known, no local intent exists for that room. While the outcome is
    `failed` or `uncertain`, the owner row stays: ownership is not dropped and the room is
    not reported closed. A member with two rooms, one closed and one uncertain, has one
    local intent (the closed room) and none for the other, so no replay can touch the
    uncertain room's row.
- **Voice-room coverage step (the end boundary).** The `room_scope` checkpoint marks where
  voice-room handling starts, not where it ends: the live set can still change after it (a
  channel deleted in Discord, a close by this erasure, or a restore), even though the
  quarantine below refuses transfers, claims, new rooms and deputy grants for the member. So
  voice-room handling of an erasure ends with one more local intent with a `room_coverage`
  selector (8.6): the subject token, the home server id, the `room_scope` sequence number,
  the deputy reference (the sequence number of this erasure's `room_deputies` intent, or
  `deputies_kept` for a `stopped` end with no deputy intent), an end code (`complete`, or
  `stopped` when a withdrawal or refusal ends voice-room handling early) and, for `stopped`
  only, the channel ids of the rooms the member still owns and keeps. It is written only
  after every per-room intent of this erasure on that database has a final outcome and its
  step entry, after the `room_deputies` intent (when there is one) has a final outcome and
  its step entry in that database, and after a scan finds no other row naming the member; a
  row that scan finds is raised to the owner as below, never closed automatically. A
  `complete` coverage always names a `room_deputies` intent: owner coverage alone never
  ends the scope.
  - **The deputy reference has two forms, each with its own checks.**
    - *A `room_deputies` sequence.* Valid only if it names a `room_deputies` intent of the
      same checkpoint and the latest one written for it. Both `complete` and `stopped`
      coverage may use it; a `complete` coverage must.
    - *`deputies_kept`.* Valid only with end code `stopped`, and only when the journal holds
      no `room_deputies` intent of the same checkpoint except ones whose outcome is
      `abandoned` after `failed` (the transaction is known to have rolled back, so nothing
      was deleted). An intent with no outcome, `uncertain`, `done` or `already_absent` is
      rolled forward (8.2) and must be referenced instead; a `failed` one is first written
      `abandoned` (reason `withdrawn` or `refused`). The journal writer makes this check and
      appends the coverage intent in one critical section, and makes the matching fence
      check (no coverage intent of the checkpoint not ended `abandoned`) before every
      `room_deputies` intent in that same section (8.10). Whichever is appended first wins;
      the other is refused and writes nothing, so no deputy intent can appear between the
      check and the coverage intent. A `room_deputies` reference is checked to name the
      latest deputy intent in that section too. A `deputies_kept`
      coverage does neither deputy check in its transaction (below): the member's deputy
      rows stay unchanged as theirs. No intent is invented, and no deputy row of any member
      is deleted for it.
  - Its transaction takes the database's write lock before it reads (SQLite
    `BEGIN IMMEDIATE`), so no transfer, claim, close, new room or deputy grant can commit
    while it runs. With a `room_deputies` reference, the bot first checks inside it that the
    database holds that intent's step entry; if not, it writes nothing, rolls back and the
    outcome is `failed` (`deputies_pending`). It then computes the member token of every
    `voice_room_deputies` row of the home server: a row
    naming the member makes it write nothing and roll back with `failed`
    (`deputy_rows_found`). Such a row cannot appear under the fence below except through a
    change outside the bot's rules or a replay that did not run; the coverage intent is
    then written `abandoned` (8.2), and the bot writes a new `room_deputies` intent after
    the 2.1 rule 5 checks (with a lost confirmation it waits, and the scope stays open),
    then a new `room_coverage` intent that references it. Finally it computes the owner
    token of every `voice_rooms` row of
    the home server. If a row names the member and is neither settled by a per-room entry
    after the
    checkpoint (`room_closed`, `room_handover`, or a `room_resolved` of `owner_set` or
    `closed`; `still_owned` does not settle a row here) nor listed as kept, the
    transaction writes nothing and rolls back, the
    outcome is `failed` (`rows_found`), and that room is raised to the owner before anything
    is closed: the row may be stale from a restore while the live room now belongs to
    someone else. The owner records a `room_resolved` entry (`owner_set`, `closed`, or
    `still_owned`, after which the normal per-room steps above close it; until then a
    restart stops the bot, 8.5), and the same intent is then run again. Otherwise the
    transaction changes no row and writes only the step entry; the outcome is `done`,
    also when no row ever named the member (never `already_absent`, 8.2). Its intent is
    settled (8.3) when the outcome is `done` and the database holds its step entry.
  - The step entry is therefore proof that, when it committed, the database held the
    deputy step's entry and no deputy row naming the member (or, for `deputies_kept`, that
    the journal held no deputy intent that could have deleted one) and no unsettled
    owner row naming the member. A row naming the member in a later state of that
    database was created after voice-room handling ended (for example a new room or a new
    deputy grant) and is not part of this erasure.
  - A `stopped` coverage records the rooms kept after a withdrawal or refusal, and its
    deputy reference follows the two forms above. Example: A is B's deputy; A's erasure
    writes `room_scope`; A withdraws before any `room_deputies` intent. The bot checks that
    the journal holds no deputy intent for the checkpoint, writes a `stopped` coverage
    with `deputies_kept`, and its transaction does only the owner check; it commits with
    `done`, the scope closes and A's deputy row in B's room is usable again as A's. On a
    restore, replay does the same journal check and the same owner check (8.6). The rest
    of the request follows section 6.1. An erasure with voice rooms in scope is not
    Completed (6.1) until its coverage step has outcome `done` with end code `complete`.
- **Open voice-room scope (quarantine).** A member's voice-room scope is *open* on a
  database from the moment its `room_scope` intent is flushed until that database holds the
  erasure's `room_coverage` step entry. This holds whatever state the request is in:
  confirmed, `intake_incomplete` after a lost confirmation (8.9 rule 7), or withdrawn or
  refused before coverage. The open scopes are worked out from the journal at every start
  (8.5) and kept in memory, never stored in a database, so no restore can remove one. While
  a scope is open:
  - Every `voice_rooms` row whose owner token matches the subject, and every deputy row
    whose member token matches, is quarantined. The voice-room module does not read it as
    ownership or deputyship for anyone: no owner or deputy command, transfer, claim or panel
    for it, and no empty-room cleanup or reconcile that deletes its channel or row
    (`VOICE-ROOMS-RUNTIME.md`, Cleanup and Reconcile). The row and its deputy rows stay
    unchanged; other deputies (B in the example below) are kept. Only the data-request steps
    of this section and the owner's `room_resolved` act on it.
  - The member cannot create or claim a room in that home server, and no one can add the
    member as a deputy there (`/vc` deputy add or any other path to `voice_room_deputies`).
  - Every voice-room write that changes ownership or adds a deputy row, and every command
    that reads ownership or deputyship to allow an action, holds the home server's scope
    gate shared from its check of the open scopes to its commit (8.10). The `room_scope`
    intent is appended, and the subject added to the open scopes, with that gate held
    exclusive. So a transfer or deputy grant in flight either commits before the intent is
    appended (the row exists and is covered by the per-room or `room_deputies` step) or
    starts after the subject is in the set and is refused; no check can pass while the
    intent is being written. Removing a deputy row is not fenced: it only removes data.
  - **Rows found at start-up.** At every start, after replay and before any handler, the
    bot lists the quarantined owner rows (channel ids, in memory only). Such a row may be
    stale from a restore while the live room belongs to someone else, and the bot cannot
    tell, so the erasure never closes it automatically while the channel exists. If the
    lookup finds the channel gone, `room_closed` applies as usual, because Discord never
    reuses a channel id. Otherwise the room is raised to the owner, who records
    `room_resolved`: `owner_set` (the row then names someone else and leaves quarantine),
    `closed`, or `still_owned` (the per-room close above then goes on). A row whose latest
    journal entry is already `still_owned` needs no new resolution. A restart during an open
    erasure therefore needs the owner for each room the member still owns; that is the cost
    of not knowing whether a restore happened.
  - A lost confirmation leaves the scope open: new per-room closes wait for the fresh
    confirmation, and the quarantine stays. The owner can resolve a start-up row at any
    time without it, because `room_resolved` records a fact about the room and deletes none
    of the member's data. A withdrawal or refusal ends the scope only through a `stopped`
    coverage (above); a start-up row can be listed as kept only after `still_owned`. An
    uncertain transfer is settled by the row the database holds: a row that still names the
    member stays quarantined and is handled as above.
  - When the coverage step entry commits, the scope closes and the quarantine of that
    subject ends for that database (the subject leaves the open scopes under the scope gate
    once the transaction is done, 8.10 rule 6). Because a `complete` coverage needs the
    `room_deputies` step entry in that database (above), the quarantine of the member's
    deputy rows never ends before they are deleted, and a `stopped` coverage ends it only
    with the rows kept as the member's after a withdrawal or refusal. Example: A is deputy
    of B's room and owns no room; A's erasure is confirmed and `room_scope` is flushed; the
    bot crashes before the `room_deputies` intent, and the database is restored or the
    confirmation is lost. No coverage intent can exist yet, so the scope is rebuilt as open
    at start and A's deputy row is quarantined: A cannot use it, nobody can grant A a new
    one, and B's room and B's other deputies are untouched. The deletion waits for the
    confirmation (fresh if lost); it is never authorised by the quarantine. Had the
    `room_deputies` intent been flushed before the crash, replay rolls it forward first
    (8.5), deleting only A's deputy rows, and coverage follows.

**Voice rooms after a restore.** The journal never holds a user id, so replay cannot rebuild
a new owner's ownership. Replay therefore never deletes or rewrites the row of a handed-over
room and never removes a deputy row for it. Two cases stop the bot before it connects
(8.5, code `dsr_room_owner_unresolved`), because only a person can settle them:

- a `room_handover` intent whose restored row still names the former owner (a backup from
  before the handover: room R owned by A with deputy B, while live R was handed to C);
- a restored owner row that names the subject of a `room_scope` checkpoint, on a database
  that lacks the checkpoint's step entry (a backup from before it), or, once the
  checkpoint's `room_coverage` intent exists in the journal, on a database that lacks the
  coverage step entry (a backup from any moment between the checkpoint and the end of
  coverage), when no later voice-room entry of the journal for that channel settles the
  row: a `room_closed` or `room_handover` intent, a `room_resolved` entry, or a `stopped`
  coverage that lists that channel as kept. This covers a room that passed to someone
  else, or closed, before or while the erasure was processed, so that no per-room intent
  names it, including when the member then owned no room and had no deputy row at all.

The second check does not depend on any per-room intent or deputy row, and it does not
trust the checkpoint's own step entry: the `room_scope` entry starts the check, and only the
`room_coverage` step entry ends it for a database. Example: A owns room R; the checkpoint
commits; a backup is taken; the erasure closes R (a `room_closed` entry for R) and coverage
commits. Restoring that backup replays `room_closed` for R and the check passes. Had a row
naming A in that backup no later entry for its channel (for example a row the live
database lost through a change outside the bot's rules), restoring it would stop the bot;
nothing is deleted by guesswork and other deputies are kept until the owner resolves that
room. Both entries are in the journal whatever
the backup holds. A database that holds the coverage step entry is from after it; a row
naming the member there was created after voice-room handling ended, and the check does not
apply to it. A backup restored while the erasure is still open (checkpoint step entry
present, no coverage intent yet) does not stop the bot, but the open-scope quarantine
(above) applies before any handler runs: a restored row naming the member is never read as
ownership, nothing closes it automatically while its channel exists, and it is raised to
the owner. Example: A owns R; the checkpoint commits; a backup is taken; the bot crashes
before the coverage intent; the backup is restored. A transfer of R to C after the
checkpoint is refused (above), but the live room may still not match the restored row (for
example a room changed by hand in Discord, or a transfer whose Discord result was
uncertain). At
start R/A is quarantined, so neither A nor anyone else can use R's controls and no cleanup
deletes it, until the owner records `owner_set` (C), `still_owned` or `closed`. That a
restore also
reverts ordinary voice-room changes of other members is ordinary restore staleness (below).

Nothing is deleted by guesswork in either case. While the bot is stopped nothing reads the
restored row, so the former owner does not regain owner controls. The owner resolves the
room offline with an operator command on the host (not a Discord command) and an
attestation, recorded as a `room_resolved` journal entry holding the channel id and one
outcome code, and no user id:

- `owner_set`: the owner enters the current owner's id, read by hand from the server. The
  bot updates the owner column; the existing trigger `voice_rooms_owner_not_deputy` removes
  only the new owner's own deputy row, as in a live transfer, and every other deputy row
  (B in the example) is kept. The id goes into the database only, never into the journal.
- `still_owned`: the member still owns the room in the live server, because the erasure has
  not yet closed it (its external step is open, or its coverage step is not yet `done`).
  Nothing changes; the row is accepted for that channel until a later voice-room entry for
  it exists, and the close and the coverage step go on (8.4).
- `closed`: the channel no longer exists; the row is deleted as for `room_closed`.

For each channel the latest voice-room entry in the journal decides. A `closed` resolution
is replayed like `room_closed`. An `owner_set` resolution cannot be
replayed, because the journal does not hold the id. On a database without its step entry,
replay settles it (writes the step entry) when the row is missing or names anyone other
than the former owner; if the row still names the former owner, the bot stops again, so
restoring an even older backup needs the owner to resolve the room again. A restored row
that names a third member (neither the former nor the new owner) is ordinary restore
staleness: it is not touched by replay and is left to the existing voice-room reconcile
(`VOICE-ROOMS-RUNTIME.md`), which drops a row whose channel is missing. A restore reverting
ordinary voice-room changes in general is outside this contract; this rule only ensures
that the erased member's ownership does not come back and that no other member's row is
deleted. For Ava and the GDPR reviewer: stopping the bot rather than journaling the new
owner's id.

The result of a call is recorded as `done` (confirmed), `already_absent` (Discord reports it
gone), `failed` (clearly refused, nothing changed) or `uncertain` (timeout, unknown reply, or
a crash before the result was written). Reconciliation of `failed`, `uncertain` and an intent
without an outcome looks up the remote state first: if the object is gone (or the room was
handed over), it records `already_absent` and which of the two applies; the call is repeated
only if the object still exists unchanged. At most `DSR_EXTERNAL_STEP_MAX_ATTEMPTS` calls
per step; then the step is raised to the owner, who records the final outcome. For an
external-first step, the owner's outcome decides the local half: `room_closed` only if the
owner records the channel gone, `room_handover` only if the owner records another owner;
otherwise the owner row is kept with a reason code. A step with a local and an external
half is final only when both halves have final outcomes.

Manual steps (the owner acting by hand in Discord or outside the bot) have no bot intent.
The owner records the outcome as an attestation in the operator surface; it is never
inferred. `failed`, `uncertain` and an intent without an outcome are not final (6.1).

### 8.5 Start-up reconciliation (fail closed)

At every start, in every mode, before any handler, job or command runs, the bot checks the
journal and every database. It does not need to know whether a restore happened.

**Installation binding.** The bot must be able to tell a genuinely new installation from a
restored database whose history is missing, even when that database's mark is zero.

- When a journal is created, its `genesis` entry gets a random installation id. In the same
  start, before any deletion can run, every database is bound: the installation id is stored
  in it with M. From then on every backup of that database carries the binding.
- A journal is created automatically (`new_install`) only when no journal exists, no
  database is bound and every database was created empty at this start.
- If no journal exists, no database is bound and some database holds data (first enablement
  on an existing installation), the bot stops until the owner runs an authenticated
  first-enable step: an offline operator command on the host, not a Discord command, with
  the owner's attestation that no deletion journal has existed for this installation. It is
  recorded as `owner_first_enable` in `genesis`. For the GDPR reviewer and Ava.
- A database that holds data but has no binding (for example a backup from before
  first enablement) is treated as M = 0 and replayed from the first entry, then bound. A
  database created empty at this start is bound with M equal to the last sequence number.

**Replay, when the journal is valid** (installation id matches, sequence numbers continuous
from `genesis` or the anchor, digests chain, the two copies agree or one is a prefix of the
other, which is then repaired from the longer). Validate the journal's stop, hold and
conditional-append history (8.10 rule 7) before applying any entry. For each database,
apply every entry above M, in order:

- a local intent for it whose step entry is present: write `done` if its outcome is missing;
- a local intent with outcome `done` or `already_absent` but no step entry (restored from an
  older backup): apply the change again and write the step entry;
- a local intent with no outcome or with outcome `uncertain`, and no step entry: roll
  forward (8.2): apply the change, write the step entry and the outcome, with no re-check
  and no fresh confirmation;
- a local intent with outcome `failed`: nothing to apply at start-up; it is new processing
  (8.2) and waits for its checks;
- a local intent with outcome `abandoned`: nothing to apply;
- a voice-room intent (`room_scope`, `room_deputies`, `room_closed`, `room_handover`,
  `room_coverage`) or a
  `room_resolved` entry: as in 8.4 and 8.6; a row the journal cannot reconcile stops the
  bot (below), and nothing is deleted or rewritten for it. Entries are applied in sequence
  order, so a `room_deputies` intent is rolled forward before the `room_coverage` intent
  that references it. The `room_scope` check runs for
  every checkpoint in the whole retained journal whose `room_coverage` intent exists and
  whose coverage step entry the database lacks, not only for entries above M;
- for the database holding `voice_rooms`, after the entries above: the open voice-room
  scopes (8.4) are built from the whole retained journal, one for every `room_scope`
  intent whose `room_coverage` step entry that database still lacks, and the quarantined
  rows found at start-up are listed; nothing is deleted or changed for them;
- for the request-journal database, any unapplied request entry: apply it by sequence
  (8.2). Rebuild and check the stop and hold index against the reconciled database before
  accepting any new intent. Apply withdrawals and hold placements and lifts even if an
  old confirmation or release survived. Even a verified journal with no stop is not
  proof that all stops were recorded: start with new destructive work paused under 8.10
  rule 9. A `response_intent` with no outcome is `uncertain` and goes to the lookup or the
  owner (8.2); the response is never resent. A response whose route-record limit has passed
  gets its final outcome now (8.2 delivery attempts rule 5) and its record is deleted if
  still present. Before any handler runs, the sweep's and the bot's route log files are
  imported, a marker with no record is journaled with the evidence it has, and only then
  are missing markers rewritten from the journal (8.8, expiry when the bot is not running,
  items 1, 4).

Then M is raised (8.3). Every replayed or rolled-forward change acts only on the rows its
intent's selector names (8.6), never on a wider set. Replay and rolling forward finish before
any handler, job or command runs and before the bot connects to Discord, so restored data
that a journaled step removed is never read, shown, copied or delivered (for example a
restored audit-queue entry) first. If a replay or roll-forward cannot be applied
(for example a write fails), the bot stops (below). A request rebuilt as `intake_incomplete`
(8.9 rule 7) does not delay replay: replay finishes journaled steps, and only steps with no
intent wait for the fresh confirmation. Open external intents found in the whole journal go
to the lookup in 8.4, but only in `live`; in `off` and `shadow` they are listed for the owner
and no Discord call is made. External calls are never repeated because an old database was
restored; only their local halves are replayed, from their own intents.

**Fail closed.** The bot stops before connecting to Discord, with a coarse code, when:

- the journal is missing or unreadable and any database is bound, whatever its mark,
  including zero;
- no journal exists, no database is bound, some database holds data, and the owner has not
  run the first-enable step;
- a database is bound to a different installation id;
- a sequence number is missing, a digest does not chain, or the two copies disagree and
  neither is a prefix of the other;
- a database's mark, or any step entry in it, is above the journal's last sequence number;
- a database's mark (zero if unbound) is below the anchor: entries it never saw were pruned;
- the token key (8.6) is missing or unreadable while the journal has entries;
- a replay or roll-forward of a local intent (above) cannot be applied;
- withdrawal or hold history is inconsistent or cannot be applied, for example a lift
  does not name the active placement (`dsr_stop_state_unresolved`). Do not fall back to
  the confirmation or hold flag in the backup. Before first enabling destructive data
  requests on an existing installation, the owner must reconcile and journal all active
  legacy holds from authoritative records; legacy confirmations and releases never
  authorize work under this contract. If the baseline cannot be established, destructive
  data requests stay disabled; a later restore cannot rerun first enablement.
- a local intent has no selector, a selector of the wrong kind for its store (8.6), or a
  `subject` selector for a store that needs a row selector (the member's deputy rows need
  `room_deputies`);
- a `room_coverage` intent whose deputy reference (8.6) is not valid in the journal: it
  names no `room_deputies` intent of the same checkpoint, or not the latest one; it is
  `deputies_kept` with end code `complete`; it is `deputies_kept` while the journal holds a
  `room_deputies` intent of that checkpoint not ended `abandoned` after `failed`; or a
  `room_deputies` intent of that checkpoint was written after a coverage intent not ended
  `abandoned` (`dsr_room_deputy_unresolved`);
- two `room_coverage` intents of one checkpoint, neither ended `abandoned`, or a coverage
  intent written before its referenced `room_deputies` intent had outcome `done` or
  `already_absent` (8.10 rule 1; `dsr_room_deputy_unresolved`);
- a `room_coverage` intent with outcome `already_absent` (its only success outcome is
  `done`, 8.2);
- a restored voice-room owner row cannot be reconciled from the journal (8.4) and no
  `room_resolved` entry for that room is applied (`dsr_room_owner_unresolved`);
- a `room_coverage` intent being replayed with a `room_deputies` reference finds that
  intent's step entry missing or a deputy row naming the subject
  (`dsr_room_deputy_unresolved`); a `deputies_kept` coverage does neither check (8.4).
  Nothing is deleted for it by guesswork;
- the open voice-room scopes (8.4) cannot be built, or the voice-room feature is on and
  cannot apply their quarantine (`dsr_room_scope_unenforced`);
- the route key (8.8) is missing or unreadable while any sealed route record exists;
- the tail witness (8.6) is missing or unreadable while any database is bound or the
  journal holds any entry after `genesis`, or it names a different installation id;
- the witness's sequence is above the journal's last sequence, or the journal entry at that
  sequence has a different digest: the end of the journal has been lost from both copies;
- the journal is more than one entry ahead of the witness (the witness was rolled back);
- a database's stored journal head (8.3) is above the journal's last sequence, or the journal
  entry at that sequence has a different digest.

The witness and stored-head checks do not depend on any mark, so they also cover a restored
database whose mark is zero. Example: a bound backup with M = 0 is restored after a profile
deletion was journaled, and both journal copies have lost the same trailing entries, leaving
a valid `genesis`-only prefix. The chain and the copies agree, but the witness still names
the lost deletion's sequence, so the bot stops.

No setting, flag or mode skips this check. The owner fixes it by supplying a valid journal
copy (one that reaches the witness's sequence with the same digest), the key, or a newer
backup. No command lowers the witness to match a shorter journal. Recovering when both
journal copies have lost entries is an open decision for Ava (section 12); until then the
bot stays stopped. Reconciliation in `off` and `shadow` is the one exception to "no writes"
in those modes: it applies existing journal entries and does not authorise new work.

### 8.6 Where the journal lives, finding rows, and retention

- Two copies: `DSR_DELETION_JOURNAL_DIR` and `DSR_DELETION_JOURNAL_MIRROR_DIR`, both
  [OWNER TO SUPPLY], on different storage, outside the database files' directory and outside
  every database backup set. A database restore never overwrites them.
- An entry counts as written only when it is flushed to both copies and the tail witness has
  been updated to it. Until then the step's change does not start. A write that fails
  part-way is retried with the same entry and the same sequence, never replaced by another;
  if it still fails the bot stops, and start-up finishes or cuts off the entry (8.10 rules 7
  and 8).
- **Tail witness.** A hash chain proves the order of the entries present, not that none are
  missing from the end. So a third, small file, `DSR_JOURNAL_WITNESS_FILE` [OWNER TO SUPPLY],
  holds only the installation id and the last entry's sequence and digest. It is on storage
  separate from both journal copies, outside the database directory and every database
  backup set, and is never restored from a backup. For every entry N: (1) append N and flush
  it to both copies; (2) replace the witness atomically (write a temporary file, flush it,
  rename it over the old one, flush the directory) with N and its digest; (3) only then is N
  written. The single writer appends nothing more until (2) succeeds, so after a crash the
  journal is at most one entry ahead of the witness; start-up checks that entry's chain and
  moves the witness forward. The witness is created right after `genesis`, before any
  database is bound; a crash between the two leaves a `genesis`-only journal with no bound
  database, and only then is a missing witness created again.
- **Limit (for the GDPR reviewer and Ava).** The bot cannot detect the same trailing entries
  being lost from both copies and the witness together, for example when one snapshot of a
  single host rolls all three back. The three locations must therefore not share one disk,
  volume or snapshot. Each database's stored journal head (8.3) is a further check that
  catches the loss while any database that saw the newer entries is still in place.
- The token key is read from `DSR_JOURNAL_KEY_FILE` [OWNER TO SUPPLY], kept outside the
  database directory and every database backup set, apart from the reference-code key. It is
  not rotated while retained entries use it; rotation needs its own card.
- **Finding rows during replay (selectors).** The journal holds no Discord user id and no
  table maps tokens back to ids. Each local intent names its rows with a selector, fixed when
  the intent is written (before the change) and kept in the journal, so it survives any
  restore of a database. The selector for each store is fixed in inventory 3.4:
  - `subject`: only for a store whose confirmed scope is every row of the subject in it (for
    example activity, levels, profile). Replay computes the keyed token of each
    distinct id in the store's subject column, within the entry's home server, and acts on
    the rows whose token matches. It needs only the key and the restored rows, never a
    mapping that an erasure has removed. It reaches only rows from before the step: replay
    runs only on a database without step entry N, which is a state from before that commit,
    and before any handler can add rows.
  - `post`: the starboard post id, matched together with the author token.
  - `room_closed`: one voice room's channel id and the owner token, in the entry's home
    server, written only when the channel is gone (8.4). Replay deletes the row with that
    channel id only if its owner token matches; the schema trigger then removes that room's
    deputy rows, correct because the channel no longer exists. A missing row, or a row
    naming a third member, is not deleted and gives `already_absent` (8.4).
  - `room_handover`: one voice room's channel id, the former owner token and the new owner
    token (keyed tokens, never a user id), written when the live row already names the new
    owner (8.4). Replay never deletes or updates the row. A missing row, or one naming the
    new owner or a third member, gives `already_absent`; a row naming the former owner stops
    the bot until a `room_resolved` entry for that room is applied (8.4, 8.5).
  - `room_scope`: the subject token and the home server id, one per erasure with voice
    rooms in scope (8.4); no channel id. Replay changes no row for it. On a database that
    lacks its step entry, or that lacks the step entry of an existing `room_coverage`
    intent for it, replay computes the owner token of each restored `voice_rooms` row of
    that home server, only as a check and never to select rows for deletion, reads the
    whole journal (entries after the checkpoint included), and stops the bot for a row
    naming the subject that no later voice-room entry for its channel settles (8.4). Until
    the database holds the matching `room_coverage` step entry, the scope is open there and
    the rows naming the subject are quarantined (8.4). The
    member's deputy rows are covered by the `room_deputies` step.
  - `room_deputies`: the subject token, the home server id and the `room_scope` sequence
    number (8.4); no channel id and no user id. Replay deletes every `voice_room_deputies`
    row of that home server whose member token matches the subject, as a `subject` step
    does, and no owner row and no other member's deputy row. It is the only selector
    allowed for the member's deputy rows, so a `room_coverage` intent can name it.
  - `room_coverage`: the subject token, the home server id, the `room_scope` sequence
    number, the deputy reference, the end code and, for `stopped`, the kept channel ids
    (8.4); no user id. On a database without its step entry, replay first checks that the
    deputy reference is valid in the journal (8.4: the latest `room_deputies` intent of
    the checkpoint, or `deputies_kept` only for `stopped` with no such intent except ones
    `abandoned` after `failed`). It then runs the `room_scope` check above and, for a
    `room_deputies` reference only, the deputy check of 8.4 (that intent's step entry
    present, already applied earlier in sequence order, and no deputy row naming the
    subject); a `deputies_kept` coverage keeps the member's deputy rows and checks neither.
    It writes the coverage step entry and outcome `done` only when every check passes;
    otherwise the bot stops (`dsr_room_owner_unresolved` or
    `dsr_room_deputy_unresolved`). Replay never deletes or rewrites a row for it.
  - `queue_entry`: one audit-queue entry's row id (`log_outbox.id`) and a keyed row digest:
    a keyed one-way digest, under the token key, of the entry's id, server, channel, creation
    time and payload. Replay deletes the row with that id only if its digest matches. A row
    that is missing, or whose digest differs (another entry has that id, for example after
    an older backup was restored and new entries were added), is not deleted, and the
    outcome is `already_absent` for that entry. Payloads are never searched and never
    copied into the journal; there is no subject column to scan, and none is assumed.
  A selector that matches nothing gives `already_absent` (except `room_coverage`, whose
  only success outcome is `done`, 8.2); replay never widens a selector,
  never falls back to `subject` and never deletes rows the selector does not name. A step
  whose rows cannot be named by one of these selectors is not run as a bot step; the bot
  writes no intent for it (it stays a manual item, 6.1, or needs its own card).
- A feature that deletes a journaled store (data requests in `live`, profile deletion) is
  not enabled while any of these settings is unset: the two journal directories, the token
  key, the tail witness and, for data requests, the route key (8.8). A configuration gap
  stops the feature, not one member's request; the request waits and its clock keeps
  running.
- Entries are kept for `DSR_DELETION_RECORD_RETENTION_DAYS` (proposed 365), counted from the
  later of their write and the request closing, and then pruned. Pruning never removes an
  open intent or an entry of a request that is open or still owes a final delivery outcome
  (8.3), and leaves an anchor entry (last pruned sequence and digest) so the chain still
  checks. The value must not be shorter than the longest backup retention in use. A later
  erasure request never deletes journal entries.
  - Withdrawals follow the request's retention clock. Do not prune one until the
    request is closed, its response outcome is final, and its entry is settled.
  - A hold placement is retained while active, even if the related request closes.
    After a lift, retain both entries for `DSR_DELETION_RECORD_RETENTION_DAYS` from the
    lift. Prune them only in the same anchor advance, after both have been applied and
    all database marks have passed them. No backup missing either application can start
    after that advance (8.5). If the pair cannot be pruned together, keep both.
  - Pruning removes a contiguous prefix. A protected entry can therefore delay pruning
    later unrelated entries. Report that delay to the owner; never drop an active hold or
    a withdrawal early to make room. For the GDPR reviewer: this retention trade-off.
  For the GDPR reviewer: the period, the selectors (post id, room channel id with owner
  tokens, the `room_scope`, `room_deputies` and `room_coverage` entries with any kept
  channel ids, queue row
  id and keyed row digest), and whether a keyed token is enough. A `room_scope` entry is
  pruned with its request's other entries;
  until then every restored database older than it is checked against it, and a backup
  older than the anchor does not start (8.5).

### 8.7 Request journal and logs

**Request journal.** The restricted, owner-only record of each request: request id, route
kind (the contact itself is only in the sealed route record, 8.8), receipt, due, reminder
and decision times, confirmations, approving operator, plan version,
per-store outcomes, delivery results and any extension. Kept while open or while any
response outcome is still owed, and for `DSR_JOURNAL_RETENTION_DAYS` (proposed 365) after
original closure. Removal also requires the stop gate in 8.10 rule 9. Reads are logged.
For the GDPR reviewer: the period.

Ordinary logs hold only coarse event names, stable outcome codes and service totals. They
never hold ids, codes or digests, addresses, message text, per-member counts, reasons,
attachment names, confirmations or copies. No id, text or per-member count appears in any
`Debug` or `Display` output.

### 8.8 Sealed route record (how a response reaches the member)

Journal entries never hold a contact, so a restored database could otherwise leave a request
with no way to answer it. For each request the bot therefore keeps a **sealed route record**:
the request id, the route kind, the receipt time (4.1), the home server id, the stated kind
(8.1; `unstated` if not known), a record version, and two separate contacts. It holds nothing
else: no message text, no scope, no reason, no reference code.

- **Intake contact:** where the request came from. For the bot routes this is the Discord
  user id; for email, the sender's address; for the manual route, the contact the request
  came from. An intake contact is never used to send anything about the request (section 3),
  except the fixed generic text for an email.
- **Verified response contact:** the only contact anything about the request is sent to,
  with its basis. For the bot routes it is set at intake to the same Discord user id (basis
  `discord`: Discord authenticated the account). For email and manual intake it is empty
  until verified by one of:
  - `discord_identity`: the code's Discord account (or the account bound to the request)
    authenticates for the request in a private interaction with the bot (route 1 or 2);
    the contact is that user id, never the email address;
  - `owner_identity_check`: the owner checks identity by hand under route 3 (2.1 B step 2)
    and verifies a contact, for example the sender's address;
  - `discord_recontact`: the member contacts the bot again by route 1 or 2 and the keyed token
    of their user id matches the request's subject token (below).
  Once a Discord response contact is set, an email intake address is removed from the record.

Verifying a contact establishes only where responses may go. It never confirms a kind or a
scope and never authorises a copy or a change. Those need the separate scope confirmation of
2.1 (a self-confirmation under A or a manual attestation under B), which comes after the
contact is usable, because the scope summary may only be sent to a usable contact.

**Verifying a response contact durably.** This is its own act and needs no scope
confirmation. In this order: (1) rewrite the record on both copies with the new contact, its
basis and the next record version (temporary file, flush, rename, flush the directory);
(2) write `response_contact_verified` with that version, the basis and any check codes to
the journal (8.1, 8.6); (3) one transaction on the request-journal database applies that
entry: verified state, basis, version, check codes and its sequence N. Everything step 3
stores is in the entry, so replay can restore all of it. A contact is **usable** only when
both hold: the request-journal database holds the verified state with the sequence of the
latest `response_contact_verified` entry for that request (step 3 done, at run time or by
replay, 8.5), and the record's version equals that entry's version. For the bot routes the
intake contact is usable once `request_received` with state `discord` is settled (8.3).

**Scope confirmation, after that.** Only a usable contact receives the scope summary (2.1 B
step 3) or the private interaction showing the scope (2.1 A). The confirmation is then
stored in the request-journal database: a self-confirmation, or a manual attestation naming
the record version the summary went to. Scope confirmations, plans and releases are not
journaled (the journal holds no scope), so replay never restores them. A request whose
confirmation is lost (a crash before it is stored, or a restored backup from before it) is
held as `intake_incomplete` (8.9 rule 7): nothing is copied or changed, and the confirmation
is asked for again under the same receipt time. For route B the owner may record the
attestation again from the requester's written reply if it confirms the same summary
version; for route A the member confirms again. The hold covers new processing only (8.2):
steps the journal shows as done are not run again, and a journaled intent with no final
outcome, or `uncertain`, is rolled forward at start-up without the lost confirmation (8.5).
Only steps with no intent, or ended `failed`, wait for the fresh confirmation. Crash
points:

| Crash or restore point | What exists | Result |
| --- | --- | --- |
| Record rewritten, entry not written | record ahead of the journal | not usable; verify again |
| Entry written, transaction not | entry and record | replay applies it; then usable |
| Verified, scope summary not sent | verified state | usable; send the summary |
| Summary sent, confirmation not stored | verified state | record from reply (B) or ask again |
| Backup from before the verification | entry and record | replay sets the state; usable |
| Backup from before the confirmation | entry and record | usable; confirmation asked again |
| Same, after a deletion was journaled | entry, record, intent | intent rolled forward first |
| Record older than the latest entry | a fault | missing record (below) |

A record ahead of the journal is never trusted: the verification it came from did not count,
and the contact is verified again (the member's next route 1 or 2 contact, or route 3). It is
never promoted to verified on start-up. No crash point lets a contact verification stand in
for a scope confirmation, or a scope confirmation exist without a usable contact.

- **Sealed.** Authenticated encryption under `DSR_ROUTE_KEY_FILE` [OWNER TO SUPPLY], a key
  apart from the token key and the reference-code key, outside the database directory and
  every backup set. Only the bot process and the owner on the host can open it. Each opening
  is logged in the request journal by request id and a coarse reason. The contact never
  appears in logs, `Debug` or `Display`.
- **Where.** One file per request in a `routes` subdirectory of both journal directories
  (8.6), so a database restore never removes or rolls it back. It counts as written only
  when flushed to both copies.
- **Order at receipt.** Sealed route record on both copies, then `request_received` (with
  the receipt time of 4.1), then the request row (8.2), then the reply to the member: for
  the bot routes the receipt reply with the request id; for email at most the generic text. If
  either of the first two writes fails, section 8.9 applies: the request has still been
  received. A route record with no `request_received` entry (a crash between the two) is
  never discarded: at the next start the bot writes `request_received` from the record
  (receipt time, route kind, home server id and stated kind it holds; subject token from the
  user id for the bot routes, else `unknown`), and raises the request to the owner because
  no reply was sent. The request then follows 8.9 rule 7.
- **Request id.** Every response quotes the request id (random, not the reference code).
  Final responses also quote the disposition sequence so delivery checks cannot confuse
  an earlier closing reply with a withdrawal update (8.2).
- **Deleted.** From both copies once the request is closed and all owed delivery outcomes
  are final (`delivered`, `not_deliverable` or `delivery_unknown`) and settled (8.3). A
  later withdrawal can
  create an update after removal of the record; use fresh contact verification as
  below if within the original limit, or record `route_expired` without sending. A restore
  does not reconstruct a deleted contact. An erasure request does not delete its own
  route record before its owed responses are final, except at the route-record limit.
  The limit is `DSR_ROUTE_RECORD_MAX_DAYS` from the original closure (proposed 90; never
  more than `DSR_JOURNAL_RETENTION_DAYS`). How it is enforced, including while the bot is
  stopped, and its stated outage exception are under "Expiry when the bot is not running"
  below. For the GDPR reviewer: keeping a contact outside the database until the response
  is final.
- **No verified response contact.** A response (receipt reply, scope summary, progress,
  refusal or final response) for a request with no usable verified response contact is held
  as `contact_unverified` and raised to the owner. It is never sent to the intake contact.
  It is released when a contact is verified as above; otherwise it is an outstanding
  response (next bullet). An email request that is never confirmed in Discord or checked
  under route 3 is therefore not answered by email; the owner resolves it under route 3.
- **Outstanding response.** A closed request whose response is `not_delivered`,
  `uncertain` or held (here or below) is not answered (4.1). It is raised to the owner at once and
  again `DSR_REMINDER_DAYS_BEFORE` days before the route-record limit. The owner resolves
  it by a check (8.2) or by recording a final outcome with a reason code; `not_deliverable`
  only when no attempt is `uncertain`. No send starts after the send cutoff (8.2 delivery
  attempts rule 4). If it is still not final at the limit, the bot writes the final outcome
  of rule 5 (`not_deliverable` or `delivery_unknown`, reason `route_expired`), raises it to
  the owner, and then deletes the route record if the route sweep has not already removed
  it (timing and the outage exception: expiry rules below). It is never
  recorded as `delivered`, and an unknown attempt is never recorded as not delivered. The
  request keeps its disposition (Completed, Refused or Withdrawn) and its journal shows the
  outcome. The member can still ask for status by route 1 or 2, or open a new request.
- **Expiry when the bot is not running.** The bot deletes nothing while it is stopped, so
  the limit is enforced by the marker and the sweep below. These rules are organizer-1
  proposals for Ava and GDPR review item 60.
  1. **Expiry marker.** Before a request's first disposition entry is appended (8.2), the
     bot fixes its closure time T and writes a plain marker file beside the record on both
     copies. It holds the request id and the deadline (T plus `DSR_ROUTE_RECORD_MAX_DAYS`)
     and nothing else: no contact, kind or subject token. The disposition is appended only
     after both markers are flushed, and carries the same T. If it is then not appended
     (8.10 rule 8a), the bot removes the markers again while the records are present. A
     marker is also the evidence that a copy is due: it is deleted only after a durable
     removal line or entry names that copy (item 4), never before. At every start, before
     any handler and after the evidence check of item 4, the bot rewrites a missing marker
     only for a closed request whose record is present on that copy and whose removal is
     not journaled (the first disposition's deadline), and removes the marker of an open
     request only while its record is present. A superseding withdrawal never moves the
     deadline. A record written again for a closed request (missing record, later
     withdrawal) gets a marker with the original deadline before it is used, and none is
     written again after the send cutoff. A record with no `request_received` entry (order
     at receipt) has no marker. If the bot stops between the markers and the append and
     stays stopped past that deadline, the sweep removes the record of a request that is
     still open; at start that is journaled (item 4) and is the missing-record fault below,
     never a reason to guess a contact.
  2. **Route sweep.** A separate small program that the host's task scheduler starts every
     `DSR_ROUTE_SWEEP_INTERVAL_MINUTES` (proposed 60), whether or not the bot runs. Its
     only inputs are the two `routes` directories; it uses no key, database, journal or
     witness, and none of the locks S, J or D (8.10). Runs never overlap: a run takes an
     exclusive file lock `sweep.lock` on each copy and exits if another run holds it; the
     bot never takes it. A run that holds `sweep.lock` keeps a holder note `sweep.holder`
     under a note gate `sweep.gate`, by the same rules as item 4, and has an outer time
     limit. A new run that finds the
     lock held by a run past that limit ends it under item 4's rule for ending a holder,
     then takes the lock; if it cannot, it exits, and the old heartbeat raises
     `dsr_route_sweep_stale` (item 5). The only lock it shares with the bot is the per-copy
     `delete.lock` of item 4. For each marker whose deadline falls before now plus two
     intervals it
     removes that copy in the order of item 4, so each record is due at a run at least one
     interval before its deadline and one missed or stalled pass still leaves a spare run.
     Each run writes its own log file on each copy and rewrites a `sweep-heartbeat` file
     holding the run time and, per copy, the number of markers past their deadline whose
     record is still present (no request id). It never opens a record. The scheduler entry
     is [OWNER TO SUPPLY]; card C builds the program and its tests (item 8).
  3. **With the bot running.** The bot keeps its own removal at the limit (8.2 delivery
     attempts rule 5). By the settings constraint (section 5) the sweep removes a record
     only after its send cutoff, when no send can use it. A record gone after its cutoff
     is an expected removal, not a fault; rule 5 outcomes are still written at the limit.
     The bot and the sweep never remove the same copy at the same time: each removal runs
     under that copy's `delete.lock` (item 4). A record found already gone is recorded as
     `found_absent`, never as a removal by the actor that found it.
  4. **Evidence, made durable before the marker goes.** Each removal is journaled as
     `route_record_deleted`: request id, copy, generation, removal time or bounds, actor
     (`bot`, `sweep` or `unknown`) and lateness; no contact. The time and actor are never
     stated more precisely than the lines below prove.
     - *Generation.* Each write of a record (at receipt, or again before the send cutoff,
       item 1) raises a generation number held in its marker. Every line names it, and
       only lines of the same request, copy and generation are used together.
     - *One remover at a time.* Each copy has a file lock `delete.lock`. The bot and the
       sweep take it for one record at a time and hold it only for steps (a) to (c)
       below. The bot process itself never takes it: it runs steps (a) to (c) for one
       copy in a short-lived removal helper process that it starts while holding none of
       S, J or D, and it waits for the helper without holding them. The sweep takes it
       inside `sweep.lock`. The wait is bounded (a card C constant of at most 10 seconds);
       an actor that does not get it removes nothing on that pass, applies the stalled
       holder rules below and retries (item 6). The operating system releases it when
       its holder process ends, and only then: the lock is never broken, bypassed or
       ignored while its holder lives, so the actor and bounds below stay true. A holder
       ended part-way is the crash case of item 6. Only these two actors delete route
       files; a removal outside this protocol (by hand, lost storage) is not supported
       and can only be journaled as `evidence_lost` or with the bounds the lines allow.
     - *A stalled holder.* A holder that stays alive but stops making progress (a hung
       file operation or log flush) would otherwise block that copy for every later pass,
       even with the sweep running on time. The hold is bounded by
       `DSR_DELETE_LOCK_HOLD_SECONDS` (proposed 30):
       1. *Holder note and note gate.* Each lock has one note file, `delete.holder`, and
          a second short file lock, the note gate `delete.gate`, beside it. The note
          holds actor, process id, process start time, a new acquisition id and the time
          the lock was taken, with a checksum; no request id, contact or record name.
          Only the holder writes or removes the note, and only while it holds both the
          lock and the gate; a waiter never writes one. Gate waits are bounded (a card C
          constant of at most 2 seconds), and no process waits for `delete.lock` while
          holding the gate.
          - *Publish.* After taking the lock, the holder takes the gate, writes a
            temporary file, renames it over the note and releases the gate. If it cannot
            take the gate or write the note, it goes on without a note; rule 3 then never
            ends it, and rule 4 applies if it hangs.
          - *Release.* The holder takes the gate, removes its note, releases the lock and
            then releases the gate. If it cannot take the gate or remove the note, it
            does **not** release the lock: it takes no further lock and exits, and the
            operating system releases the lock only when the process has ended.
          - *What a note proves.* While any process holds the gate, a complete note whose
            live process matches its process id and start time names the process that
            holds the lock now, under that acquisition id. A former holder that is still
            alive has either removed its note or still holds the lock, so it cannot leave
            a note naming itself while another process holds the lock. A note whose
            process has ended is stale and proves nothing. A holder that dies before
            writing its note leaves none, and the operating system releases its lock.
          A note that cannot be written or removed never stops the removal; it only
          means rule 3 cannot end that holder, or that the lock is held until it ends.
       2. *Watchdog.* Each holder's own lifetime is bounded. The bot ends its removal
          helper if the helper has not exited within the wait plus the hold limit. A
          sweep run ends itself by an internal timer if steps (a) to (c) for one copy take
          longer than the hold limit, and the scheduler entry gives each run an outer time
          limit as well [OWNER TO SUPPLY]. The bot is never ended for this; it holds no
          `delete.lock`.
       3. *Ending another actor's holder.* An actor whose wait for the lock times out
          takes the gate (it holds no `delete.lock` of that copy) and, while holding the
          gate, reads the note. It asks the operating system to end the named process
          only when all of these hold: the note is complete (checksum); the lock was
          taken more than the hold limit plus the wait ago; a live process matches both
          the process id and the start time (so a reused id is never ended); and that
          process is a removal helper or a sweep run, never the bot. By rule 1 that
          process holds the lock now, and it can neither release the lock nor take it
          again while the gate is held, since both need the gate. The actor keeps the
          gate until it sees the process ended (bounded, a card C constant of at most 5
          seconds), then releases the gate and retries that copy once in the same pass.
          A stale note causes no end, and no process other than the one named is ended.
       4. *Cannot end it.* The lock is never broken. If the gate cannot be taken within
          its wait, no valid note names a live holder (for example the holder hung after
          taking the lock and before writing its note, or the note is stale while the
          lock is still held), the process is not seen ended in time (for example stuck
          in the storage driver), or ending it is refused, nothing more is ended and
          that copy is not removed on that pass. The actor appends a `lock_stalled`
          line (copy, holder note if any, time; no request id) and, if it is the
          bot, raises `dsr_route_delete_lock_stalled` to the owner, who ends the process
          or restarts the host [OWNER TO SUPPLY]. The sweep's line is imported and raised
          by the bot; the heartbeat's overdue count (item 2) shows it even while the bot
          is stopped. The other copy has its own lock and is removed regardless. Ending
          is possible only if the bot and the sweep run under one service account
          [OWNER TO SUPPLY]. A gate held past its wait by a hung waiter only stops
          ending and note removal; a holder that cannot release then exits, and the
          lock is freed when it ends.
       Ending a holder never changes the evidence rules: a record it deleted with no
       `removed` line is journaled with actor `unknown` and bounds, and a removal after
       the deadline is journaled late or `possibly_late` as below.
     - *Removal order, the same for both actors, per copy, under `delete.lock`:* (a) check
       that the record is present and keep that UTC time in memory as the presence time;
       if it is present, append a `removing` line (request id, copy, generation, deadline,
       actor, run, boot or helper id, acquisition id, presence time) to the actor's own
       log and flush it. The line proves the record was present at that time. (b) Delete
       the record, flush the directory and check it is gone. (c) Append a `removed` line
       with the same identifiers, the same presence time, the time it was seen gone and
       `pre=ok` or `pre=failed` (whether the (a) write and flush both reported success),
       flush it, and release the lock. A failed (c) write may be retried with the same
       content while the hold limit allows. (d) Once its helper
       has exited, the bot appends its entry under J (8.10); the marker is deleted only
       once a durable `removed` or
       `found_absent` line, or the entry, names that copy. If the record is already
       absent at (a), the actor appends a `found_absent` line (time found) instead,
       deletes nothing and releases the lock.
     - *Line format and partial writes.* Each line is one newline-ended record with its
       own checksum. A line that is torn, cut short, has a bad checksum or has no final
       newline is not evidence and is ignored; reading resumes after the next newline.
       After any failed write the writer starts its next line with a newline, so a torn
       line never joins a later valid one. Torn lines are counted as `log_torn` at import
       and raise `dsr_route_log_unwritable`. A line is never repaired or completed from
       another line.
     - *Actor and bounds.* A valid `removed` line is complete evidence on its own: that
       actor saw the record present at its presence time and its own delete succeeded
       while it held the lock. It names the actor (`bot` or `sweep`), and its bounds are
       its presence time and its seen-gone time, whether or not a valid `removing` line
       with the same acquisition id survives (`pre=failed`, or a torn or missing (a)
       line). The presence time is the actor's own clock reading at (a), carried in
       memory to (c); it is not taken from another line and is not invented. If a valid
       `removing` line with the same acquisition id is also held, its presence time must
       be equal; if it is not, neither line names an actor, the copy is treated as having
       no `removed` line, and the mismatch raises `dsr_route_evidence_incomplete`.
       Every entry without a valid `removed` line has actor
       `unknown`; its latest time is the earliest `found_absent` time, and its earliest
       time is the latest `removing` time of that copy and generation held from either
       actor (the record was present then, and nobody else could delete it before that
       holder released the lock), otherwise unknown. A `found_absent` time is never used
       as an earliest time, and a line of one actor is never read as proof of the
       other's removal.
     - *Log files.* The sweep appends to `sweep-log/<run id>.part` and each bot removal
       helper to `bot-log/<boot id>-<helper id>.part` on each copy. Neither needs J, so a
       stalled journal never holds a removal (8.2 delivery attempts rule 5). If an actor
       cannot write its log at (a), a due record is still deleted at that pass (the limit
       comes first) without a `removing` line and its marker is kept. A record is due in
       the sweep's two-interval window (item 2) and at the bot's limit; a log that cannot
       be written never moves a due removal to a later pass, so a persistent log failure
       does not make a removal late. If the log is writable again by (c), the `removed`
       line (`pre=failed`) is the evidence as above and the marker is then deleted. Only
       when no valid `removed` line survives either does the removal lack evidence of
       its own: its entry has
       actor `unknown`, no earliest time, and a latest time from the first later
       `found_absent` line or start-up check. Each actor counts every failed or
       unconfirmed write as `log_unwritable`, also when a later line succeeded
       (the sweep in its heartbeat, a helper in its exit status to the bot), which raises
       `dsr_route_log_unwritable` (item 5). Each file ends with an `end` line and is
       renamed to `.log` when its writer closes it. The bot renames the file of a helper
       that exited or was ended, and at start (only one bot process runs) its own leftover
       `.part` files, to `.log` unchanged; a sweep run, holding `sweep.lock`, does the same
       for leftover sweep files. A `.part` file whose writer is still alive is never
       renamed.
     - *Partial-log results, per copy.* The result depends only on the valid lines held
       at import, so each row also holds after a crash, restart and repeated import.

       | (a) `removing` line | (c) `removed` line | Actor | Earliest | Latest |
       |---|---|---|---|---|
       | valid | valid | that actor | presence time | seen-gone time |
       | failed or torn | valid, `pre=failed` | that actor | presence time | seen-gone time |
       | valid | failed, torn, or crash | `unknown` | latest `removing` | first `found_absent` |
       | failed or torn | failed, torn, or crash | `unknown` | unknown | first `found_absent` |

       In the first two rows the marker is deleted after (c); in the last two it is kept
       until the `found_absent` line or the entry is durable.
     - *Example, the bot and the sweep racing:* the bot deletes a record and crashes
       before its entry; its `removing` line is durable. The sweep then finds the record
       absent and writes `found_absent`. The entry has actor `unknown`, earliest time the
       bot's `removing` time and latest time the sweep's `found_absent` time, so an
       on-time bot removal is at worst `possibly_late`, never `late`. If the bot crashed
       after (c) instead, its `removed` line names it and gives exact bounds.
     - *Nothing left:* a closed request with no entry for a copy whose record, marker and
       log lines are all gone (for example lost storage) gets an entry with time and actor
       `unknown`, reason `evidence_lost`.
     - *Lateness:* bounds give `late` when the earliest time is after the deadline, on
       time when the latest time is not, and `possibly_late` otherwise. `late`,
       `possibly_late` and every unknown time raise `dsr_route_evidence_incomplete` or the
       lateness to the owner. Bounds assume the host clock was not set back (item 6).
     - *Import.* The bot reads only `.log` files, so a file it reads is never written
       again. Under J it appends the entries, flushes them to both journal copies and the
       witness (8.10 rule 1), and only then deletes a `.log` file, once every line in it is
       reflected in an entry (a `removing` line counts once its copy's entry exists). A
       crash between the append and the file deletion imports the file again; entries are
       de-duplicated by request id, copy, generation, actor, run or boot id and line. An
       entry is computed from all lines held for that copy and generation; lines that
       arrive later (for example a renamed `.part` file) give a new entry for the same
       request and copy; the latest is the record and earlier ones stay as history.
       Import runs when the bot next holds J and at every start, before any handler.
       An `unknown` entry is followed by one with the actor and exact bounds only when a
       valid `removed` line for that copy and generation turns up later (for example in
       a renamed `.part` file); a torn line never changes an entry.
  5. **Sweep health.** At start and once per interval while running, the bot checks both
     heartbeats. One older than two intervals, or missing, raises `dsr_route_sweep_stale`
     to the owner. A fresh heartbeat is not proof of progress: an overdue count above
     zero, or a `lock_stalled` line, raises `dsr_route_delete_failed` or
     `dsr_route_delete_lock_stalled`, and a `log_unwritable` count above zero raises
     `dsr_route_log_unwritable`. A heartbeat that cannot be written goes stale and raises
     `dsr_route_sweep_stale`. While the bot is stopped these show only in the
     heartbeat and logs; an outside monitor that reads them is [OWNER TO SUPPLY].
     Proposal: `DSR_MODE=live` does not start without a fresh heartbeat on both copies.
     Start-up reconciliation (8.5) runs in every mode and removes expired records itself.
  6. **Failures.** A copy that cannot be reached or written is retried at every sweep run
     and every bot start; the other copy is removed regardless. Neither the bot nor the
     sweep opens a record after its deadline. A copy still present after its deadline
     raises `dsr_route_delete_failed` to the owner. A crash at any step of item 4 is
     repaired by the next run or start: the record is removed if present, and the marker
     stays until evidence of that copy's removal is durable. Host time is UTC: a clock set
     back delays removal and can make the bounds of item 4 wrong; a clock set forward
     removes early, and the response is closed under rule 5. For the GDPR reviewer.
  7. **What is and is not guaranteed.** Each copy is removed no later than its deadline,
     whether or not the bot runs, only while all of these hold: the sweep runs at least
     once per interval; the copy's storage can be written; and every holder of
     `delete.lock` or `sweep.lock` either finishes or can be ended within its limit (item
     4). The spare run of item 2 absorbs one missed or stalled pass. A failure to write a
     log line, a holder note or the heartbeat does not delay removal (item 4); it weakens
     the evidence (actor `unknown`, wider bounds) and is raised to the owner, but it is
     not a cause of lateness. Running on schedule alone is not enough. Otherwise removal
     can be late: the host is down; the sweep and the bot are both stopped or failing; a
     copy's storage cannot be written; or a holder stays alive and cannot be ended (a
     stalled lock, item 4). The record is then removed at the first run of the sweep or the
     bot that can reach that copy and get its lock.
     The removal is journaled
     with its exact time when the evidence survived, and otherwise with bounds or as
     unknown, raised to the owner (item 4); it is never stated more precisely than the
     evidence allows. Markers and run logs hold no contact and are kept past the limit only
     until the evidence is journaled. This outage exception, including stalled locks, is
     stated, not hidden: for Ava
     and the GDPR reviewer (item 60). The route key is shared by all records and is not
     deleted per request; removal means deleting the file on both copies. A storage
     snapshot or file backup of the `routes` directories kept past the limit keeps a
     readable copy while the key exists; the owner excludes them or keeps them no longer
     than the limit [OWNER TO SUPPLY]. Ordinary deletion may leave encrypted blocks on
     disk until overwritten; for the GDPR reviewer.
  8. **Tests card C must include** (synthetic files and processes only): a crash at every
     step of item 4; a bot removal racing a sweep run; a holder that stays alive and hangs
     at (a), (b) and (c), for a removal helper and for a sweep run, ended by its watchdog
     and, with the watchdog disabled, by the other actor; a holder that cannot be ended
     (the copy is kept, `lock_stalled` is written, the other copy is removed, and a later
     removal is journaled with bounds and its lateness); a holder note whose process id
     now belongs to another process (never ended); a hung sweep run holding `sweep.lock`;
     a deadline that passes while the lock is stalled; several waiters timing out on the
     same holder (no waiter writes a note, so none is ended; the waiters take the gate
     one at a time); a stale note of an ended holder while a new holder runs (nothing is
     ended for it); a holder that crashes before writing its note (the lock is released
     and the next actor proceeds); a holder that hangs before writing its note
     (`lock_stalled`, nothing ended); a former holder A that cannot remove its note and
     hangs while exiting (A still holds the lock, so no holder B can take it, and A is the
     process ended); a former holder that removed its note and stays alive while a new
     holder B hangs before writing its note (`lock_stalled`, the former holder is not
     ended); a holder that tries to release the lock or take it again while a waiter
     holds the gate (it waits, and only that holder is ended); a waiter that hangs while
     holding the gate (other waiters write `lock_stalled`; a holder that cannot release
     exits and the lock is freed when it ends); each of these for `delete.lock` and for
     `sweep.lock`; and a log that cannot be written on any run across a
     deadline (with an hourly interval and a deadline one minute after a run, the record
     is deleted at the first run that finds it due, before the deadline; its marker is
     kept, `dsr_route_log_unwritable` is raised, and the entry later has actor `unknown`
     and no earliest time); and partial log recovery: a failed (a) write then a
     successful (c) (the entry names the actor with the presence time from the `removed`
     line, the marker is deleted, `log_unwritable` is counted); a torn (a) line then a
     valid (c) line in the same file (the torn line is skipped and the next is read); a
     (c) write that fails and then succeeds on retry; a crash after a failed (a) and a
     successful (c), then restart and import twice (one entry, de-duplicated); a
     `removing` line whose presence time differs from its `removed` line (no actor,
     mismatch raised); and a torn last line with no newline.
- **Missing or unreadable record** (a fault: it must exist from receipt to the final
  delivery outcome, or until its removal under the expiry rules above; checked at start-up
  and before each send). The response for that
  request is held as `route_unavailable` and raised to the owner; it is an outstanding
  response (above) and the request is overdue after its due date (4.1). The response is
  never sent to a guessed, remembered or reconstructed contact, and the bot does not reach
  out to anyone to find the member. It is released only when a new record (with the next
  record version) is written and verified as above: (1) the owner verifies a contact
  through the route 3 checks (section 3) and records a contact verification (an address
  taken from the original email is not verified by being there; the route 3 check is what
  verifies it); or (2) the member
  contacts the bot again, passes route 1 or 2, and the keyed token of their user id matches
  the request's subject token. With subject token `unknown`, only (1) applies.

### 8.9 A request the bot could not record

A request that reached the bot has been received, even if the bot could not record it. A
recording failure never moves the receipt time later, is never described to the member as
"not received", and never asks the member to send the request again.

Rules 1 to 3 cover the bot routes (bot DM and appeals server). Email and manual requests are
recorded by the owner from the original message, which keeps their evidence (rule 6).

1. **Fault row.** If the sealed route record or `request_received` cannot be written, the
   bot writes an intake fault row in the request-journal database: a request id, the route
   kind, the receipt time, the home server id, the stated kind (8.1; `unstated` if not
   known) and the Discord user id needed to answer. Nothing else: no scope, no text. The
   member gets one reply: the request arrived on {date} UTC, its request id, recording is
   delayed, the date is kept and there is no need to send it again. The fault is raised to
   the owner with a coarse code.
2. **Moving it.** When the journal can be written again, the bot writes the sealed route
   record (intake and verified response contact: the user id in the row, basis `discord`,
   as at intake on the bot routes) and `request_received` (subject token from that
   user id) with the original receipt time and stated kind, then stores the request row and
   deletes the fault row in one transaction. The clock has run from the original receipt
   the whole time. A fault row is kept no longer than that and reaches backups only until
   they rotate out (for the GDPR reviewer). The request then follows rule 7.
3. **Nothing writable.** If the fault row cannot be written either, nothing durable exists.
   The reply still states the arrival date and a request id and asks the member to keep it.
   The bot logs a coarse `intake_unrecorded` event with its time and no id (8.7).
4. **Recovering a lost intake.** This covers rule 3, a crash before anything was written,
   and a restore that removed a fault row. When the member contacts again and says an
   earlier attempt reached the bot, or the bot finds its own earlier reply to that member,
   the new request is marked `receipt_unsettled`. The owner checks the evidence: the bot's
   earlier reply quoting the request id in its DM channel (looked up by the bot in `live`),
   the request id or date the member quotes, and the times of `intake_unrecorded` events,
   intake faults or a crash in the logs. The owner records one outcome as an attestation:
   - **Supported.** The evidence supports a time or a range: the earliest time, or the
     start of the range, is the receipt.
   - **Ruled out.** Only positive evidence rules an earlier attempt out: the member
     withdraws the claim in writing, or the records show that attempt is another request
     already handled. Then the new contact is the receipt.
   - **Neither.** The member's claim can be neither established nor ruled out (for example
     the logs have rotated): the receipt is 00:00:00 UTC on the earliest date the member
     states. Absence of evidence never makes the receipt later than the member's claim.
     If the member gives no date, the owner asks once; until a date or evidence exists the
     receipt stays unsettled.
   An attempt that the member never mentions and that no evidence shows cannot be found;
   then the new contact is the receipt (a stated limit, for the GDPR reviewer).
5. **Completion gate.** While a request is `receipt_unsettled` it cannot become Completed.
   Its due date is provisional, computed from the earliest date the member states; with no
   stated date it is treated as overdue and raised to the owner. Work on the request goes on
   as usual meanwhile.
6. **Email and manual.** The owner mailbox, or the owner's record of the manual contact,
   already holds the evidence, the intake contact and what was asked. The owner records the
   request with the time the email reached the mailbox (or the manual contact was made),
   whatever happened to recording; a failed write is retried from that original message. The
   response contact stays unverified until 8.8 verifies one; the address in the mailbox is
   an intake contact only.
7. **Kind and scope after recovery.** A request rebuilt from a route record (8.8), a fault
   row (rule 2) or a lost intake (rule 4), or whose scope confirmation was lost (8.8),
   carries at most its stated kind, never a scope,
   and the stated kind authorises nothing. It is held as `intake_incomplete`: no new
   processing is done (no step without an intent copies or changes anything, 8.2) and it
   is raised to the owner. Replay and rolling forward of steps already journaled still run
   at start-up (8.5); they need no confirmation and are not new processing. It goes on
   only after a fresh
   confirmation under 2.1 (A, private interaction; or B, owner attestation) that shows the
   kind and scope; the confirmation alone sets them. The member is asked once, by a reply
   quoting the request id through the verified response contact (8.8), or at their next
   contact. With no verified response contact (an email or manual intake), nobody is
   contacted: the request waits for the member's route 1 or 2 contact or the owner's
   route 3 check. The
   original receipt time stays with the request when the confirmed kind matches the stated
   kind or the stated kind is `unstated`; a different kind is a new request with its own
   receipt (as for posts named later, 2.1 rule 2). Kind, scope, subject or contact are never
   guessed or taken from other data. The clock keeps running while the request is held.

| Crash or failure point | What exists | Receipt time and kind kept by |
| --- | --- | --- |
| Before any write, no reply | nothing (the member may see an error) | rules 4 and 7 |
| Route record written, `request_received` not | route record | next start (8.8), rule 7 |
| `request_received` written, row not | the entry | replay applies it (8.2), rule 7 |
| Row written, reply not sent | entry and row | open request; the member can ask status |
| Journal write fails | fault row | rules 2 and 7 |
| Journal and fault-row writes fail | the reply and the log time | rules 4 and 7 |
| Backup restored before the fault row moved | the reply and the log time | rules 4 and 7 |
| Evidence lost, member states a date | the member's statement | rule 4, Neither |

For the GDPR reviewer: the fault row holding a Discord user id inside the database for a
short time, the evidence the owner relies on in rule 4, taking the member's stated date when
a claim can be neither established nor ruled out, and the undetectable unmentioned attempt.

### 8.10 Locks: checks and the writes that depend on them

In plain words: a check and the write that depends on it happen under one lock, so no other
step can slip in between them. Locks are always taken in one fixed order, so two steps can
never wait for each other forever.

The bot runs as one process and is the only writer while it runs; the offline operator
commands (8.4, 8.5) run only while the bot is stopped. The route sweep (8.8) is not an
operator command: it takes none of the locks below (only its own `sweep.lock`, which the bot
never takes, and the per-copy `delete.lock` of 8.8, never held with S, J or D), touches
only expired route files, their markers and its own log files, and
may run while the bot runs. The bot's route removal helper (8.8) is part of the bot: it
takes only `delete.lock`, touches only route files, markers and its log, and writes no
database or journal. Three kinds of lock are used:

| Lock | What it is | What it guards |
| --- | --- | --- |
| S, scope gate | in memory, one per home server, shared or exclusive | the open scopes (8.4) |
| J, journal lock | in memory, the single writer's critical section | every journal append |
| D, write lock | SQLite's lock from `BEGIN IMMEDIATE`, one per database | that database |

**Lock order.** Locks are taken only in the order S, then J, then D, and never in reverse: a
holder of D never waits for J or S, a holder of J never waits for S, and no step holds two
D locks at once. A cycle of waits therefore cannot form. Every lock wait has a timeout, but
what a timeout means depends on what the step has already made durable: rule 8 gives the
result phase by phase, and a timeout never undoes or hides an entry or a commit. In 8.2 an
intent is appended before its step transaction takes D and its outcome after that
transaction has ended, so no step holds D while it appends.

1. **Conditional append.** Inside J the writer checks the entry's journal preconditions
   against the journal as it stands (an in-memory index of the entries, rebuilt at start
   from the verified journal), then appends and flushes the entry to both copies and the
   witness (8.6), and only then releases J. If a precondition fails, nothing is appended
   and the caller gets a refusal code (not journaled). Preconditions in this contract:
   - a `room_deputies` intent: its checkpoint has no `room_coverage` intent whose outcome
     is not `abandoned`;
   - a `room_coverage` intent: no other coverage intent of the checkpoint whose outcome is
     not `abandoned`; with a `room_deputies` reference, it names the latest deputy intent
     of the checkpoint and that intent has outcome `done` or `already_absent`; with
     `deputies_kept`, the end code is `stopped` and the checkpoint has no deputy intent
     except ones `abandoned` after `failed` (8.4);
   - every intent that is new processing: the checks of rule 3;
   - every intent: no intent for the same step (the same request, store and selector, or for
     `room_scope` the same subject and home server) already exists without a final outcome
     (`intent_open`). An open intent is finished under its own sequence (rule 8), never
     replaced by a second one.
2. **The loser of a race.** Whichever of two conflicting entries reaches J first is appended;
   the second is refused. A deputy intent refused because a coverage intent exists deletes
   nothing, and the member's deputy rows stay as they are (kept as the member's after a
   `stopped` coverage). A coverage intent refused because a deputy intent came first, or
   because its reference is no longer the latest, writes nothing: the scope stays open and
   the quarantine stays; the bot waits for that deputy intent's final outcome (it is rolled
   forward, 8.2, or written `abandoned` after `failed`) and then appends a coverage intent
   with the right reference. A refused entry is never retried blindly with the same values.
3. **Authorisation and stops in one section.** Inside J, before opening `room_scope`,
   writing `complete` coverage or appending any new destructive intent, check 2.1 rule 5
   against both the request database and the journal index. After these checks and
   immediately before the append, obtain admission under rule 9. Owner release issuance
   also requires admission and the stop and hold checks, but no prior release. An owner
   performing a manual destructive item must use the same admission and intent boundary;
   an item without that boundary stays unresolved.
   - `request_withdrawn` and `request_refused` block new destructive intents for their
     request as soon as written. Under J, an earlier withdrawal blocks ordinary closure;
     a verified withdrawal after ordinary closure supersedes the disposition (8.2). A
     closing entry alone never makes a stop inapplicable. Reconciliation and
     non-destructive `stopped` coverage remain allowed.
   - A `hold_placed` entry blocks deletion for its key as soon as written. A lift must
     reference the current, applied placement; while the lift is unapplied, the key stays
     blocked. Once the lift is applied, only a fresh release for that store, issued after
     application, can pass. Issue releases under J as well, using the same stop and hold
     checks. A duplicate placement cannot replace an active hold; a stale lift does nothing.
   - Append these entries under J and publish them to the index before releasing J. Apply
     their database transactions in sequence order, with each application's result published
     under J before any writer can rely on it; when that takes D, take it after J. A timeout
     or crash cannot remove a durable stop (rule 8). The database cannot override the index;
     if the required state cannot be proved, refuse new processing until reconciled.
   - An intent that won J before the stop was written keeps its own sequence and scope
     (8.2). An intent that loses the race is refused without an append. No retry of a
     known-rolled-back local intent bypasses these checks.
4. **Opening a scope.** The `room_scope` intent is appended with S held exclusive for its
   home server: take S exclusive, take J, run rule 3 and append the intent, release J, add
   the subject to the open scopes, release S. Only then does the checkpoint's own step
   transaction take D.
5. **Voice-room writers and controls.** Every voice-room write that changes ownership or adds
   a deputy row (new room, claim, transfer, deputy add, or any other path) holds S shared
   for its home server from its check of the open scopes to its commit: take S shared,
   `BEGIN IMMEDIATE`, check, write, commit, release D, release S. Every command that reads
   ownership or deputyship to allow an action holds S shared from that check until its
   action, including any Discord call, has finished or timed out. A writer or command in
   flight when a scope opens therefore finishes before the `room_scope` intent is appended
   (S exclusive waits for it), or starts after the subject is in the set and is refused.
   No interval exists in which the intent is in the journal and a check can still pass.
6. **Closing a scope.** After the coverage step entry commits and D is released, the bot
   takes S exclusive and removes the subject from the open scopes. Between the commit and
   the removal, writers and commands are still refused, which only delays them. The close
   and the coverage outcome are separate actions, each retried on its own (rule 8).
7. **Crash and restart.** A crash releases every lock; none is held across a restart. An
   entry counts as written only once it is on both copies and the witness (8.6). At start a
   partial append is finished, not discarded, whenever one copy holds the entry complete
   with a valid chain: it is copied to the other copy and the witness is moved to it (8.2
   table). Only an entry that is complete on neither copy is cut off as never written; no
   step ran for it, because nothing after the append starts before the entry is written.
   Cutting a stop entry off does not prove there was no stop: rule 9 still holds new work.
   An appended entry is valid at its sequence because it was appended under J after its
   checks. An uncommitted writer transaction rolls back. At
   start the index and the open scopes are rebuilt from the verified journal, after replay
   and before any handler, job or command runs (8.5), so no writer is in flight while they
   are built. Replay checks journal preconditions in sequence order: in addition to rule 1,
   it rejects a new destructive intent after withdrawal or refusal, a deletion intent
   between placement and lift of its hold, or a lift without the matching active placement
   (`dsr_stop_state_unresolved`). It does not recheck old confirmations or releases for
   already authorised intents (8.2). Histories that break the deputy rules also stop the
   bot (`dsr_room_deputy_unresolved`).
8. **Timeouts and write failures, by phase.** A lock wait gives up after
   `DSR_LOCK_WAIT_SECONDS` (5). A lock timeout and a failed write are different: a timeout
   means a lock was not obtained, and the action behind it did not start; a failed write
   means an entry may be partly on storage. Neither ever makes an entry or a commit that is
   already durable count as absent, and neither ever gives the same step a second intent
   (rule 1, `intent_open`). The step keeps its sequence N and its selector from the moment
   N is written.

   | Phase | What fails | Already durable | Result |
   | --- | --- | --- | --- |
   | a. Before the append | S or J wait | no new entry | ordinary retry; stops use rule 9 |
   | b. During the append | copy or witness write | N on 0 to 2 copies | retry or stop; rule 9 |
   | c. After the append | D wait, step | intent N | no outcome; N rolled forward later |
   | d. In the step transaction | commit | N, maybe the change | `uncertain` or `failed` (8.1) |
   | e. After the commit | J wait, outcome | N and its step entry | outcome retried; no rerun |
   | f. After coverage commits | S wait, close | coverage step entry | open; close retried |
   | g. Apply stop or lift | D wait under J | withdrawal, refusal, hold event | keep blocked |

   - **a.** No new journal entry or sequence exists. Ordinary work releases its locks and
     is tried again later with the current checks of rules 1 and 3. A stop retains its
     admission block even without a sequence (rule 9).
   - **b.** Not a timeout. The writer keeps J (and S, if the append is a `room_scope` intent
     under rule 4) and retries the remaining writes of the same entry, with the same bytes
     and the same sequence, up to `DSR_JOURNAL_APPEND_RETRIES` (3) times; it never writes a
     different entry at N. If they succeed, N is written and the step goes on. If not, the
     bot stops (`dsr_journal_append_incomplete`) still holding J and S, so no other append
     and no voice-room write or control runs before the process ends; at start, rule 7
     finishes N or cuts it off. The caller never runs its D phase for an unwritten N. For a
     `room_scope` intent the subject is added to the open scopes before this stop, so the
     member's rows are refused in either case.
   - **c.** No transaction began, so the outcome is not `failed` (which would make the step
     new processing, 8.2): no outcome is written. N stays open with its selector, holds the
     mark (8.3) and is rolled forward by running steps 2 and 3 of 8.2 again for N; the same
     applies to a request entry waiting for its transaction (8.2, request entries). For
     `room_scope` the scope is already open from the append and stays open, so the
     quarantine holds. An intent still open after `DSR_JOURNAL_APPEND_RETRIES` lock timeouts
     in a row is also listed for the owner as unresolved (6.1); it is retried, never
     `abandoned`, and a restart rolls it forward before any handler runs (8.5), when no
     other writer holds D.
   - **d.** A commit whose result is not known is `uncertain` and is rolled forward; `failed`
     is written only when the transaction is known to have rolled back (8.1, 8.2).
   - **e.** The change committed with its step entry. The change is not run again; only the
     outcome for N is appended again (`done` or `already_absent` from the step entry; for
     `room_coverage` always `done`). Until it is appended N holds the mark, and a restart
     writes it (8.2 table, after commit, before outcome). A D timeout while raising the
     mark (8.3) leaves the mark where it was, which only holds it back; it is retried.
   - **f.** The coverage step entry is in the database, so the scope is over on that
     database, but the subject stays in the in-memory open scopes until the close succeeds:
     writers and commands stay refused, which only delays them, and the close is retried.
     It does not depend on the coverage outcome having been appended. A restart rebuilds the
     open scopes from the journal and the databases (8.5) and does not reopen this scope.
   - **g.** Once a withdrawal, refusal, placement or lift is written, the index keeps the
     affected request or store blocked despite a D timeout or unknown commit result. Retry
     application by the same sequence, not by appending a second entry. No success reply
     is sent before application. After a crash, even with a backup containing an older
     confirmation, replay applies the entries before any handler or new intent runs (8.5).
     If the append itself did not finish, use phase b and rule 9. Do not acknowledge an
     unapplied stop. A fully applied lift removes the hold, not the release checks.

9. **Pause before a stop can be lost.** A stop here is a candidate withdrawal on a supported
   route or a candidate hold placement from the owner. A hold lift is not a stop: losing a
   lift leaves the placement active. The pause applies to new destructive data-request
   work on this installation, not routine store retention, and is not a legal hold.
   - **While running.** At intake, before verification or any wait for S, J or D, publish a
     pending stop in memory. This is the first action on dispatch to stop intake; do not
     send the event to a worker that can time out before publishing it. For a withdrawal
     received outside the bot, the owner submits it to the same gate upon discovery;
     owner hold commands enter through that gate too. If the gate cannot be reached,
     stop destructive processing rather than continuing on an unchecked queue.
   - Publish and admit using one atomic gate state (paused flag, pending stops, and a
     revision changed whenever a stop enters). Publishing waits on no database or journal
     lock. Admission under J checks that the pause is off and there is no pending stop.
     If admission wins the race, it permits only the single append or release already in
     flight under J, not a batch or a future retry. If publication wins, no new such work
     is admitted. J still orders durable stops and intents, and a stop can be written while
     the gate is paused. Ordinary closure and its first response intent require admission
     too. Admission is not a finality boundary: if closure was admitted, then a withdrawal
     publishes before the append, closure may still be journaled. After verification, append
     and apply `request_withdrawn` against the same id even if closure won J. Apply in journal
     order; no clock comparison or lost in-memory order can disqualify a verified withdrawal
     of a retained request. A verified withdrawal received after actual closure is treated
     the same, without reversing work (proposal for Ava, section 12).
     Applying an existing closure during replay is not admission, nor authority to send.
   - **Timeout or failed write.** Keep each pending stop until verified and durably
     recorded and applied, or positively shown invalid or inapplicable. A canceled task,
     timeout, inaccessible proof or failed verification service does not clear it. If J
     times out before append, report `dsr_stop_state_unresolved` to the owner and retry
     the stop, not the blocked work. If a partial append exhausts phase b retries, stop
     the bot. Neither a clean log nor an unsent success reply clears this gate.
   - **Every start and restore.** Default to a global pause on new destructive data-request
     work, including new owner releases, before exposing any path that can start it. No
     persisted enable flag, previous clearance, healthy journal or apparently clean
     shutdown bypasses this. Reconcile earlier intents under 8.2 and 8.5 as usual. This
     also covers a crash before intake publishes anything and a torn stop in neither
     copy; in these cases there may be no evidence in the bot that a stop arrived.
   - **Owner recovery.** In the paused process, after replay, the owner checks independent
     source records for each enabled stop route (retrievable Discord messages, mailbox
     receipt records and the owner's hold records as applicable). The check must cover
     the interval since the last proven reconciliation (or first enablement if none is
     provable) through the recovery intake cut, including downtime, and show continuity,
     not just an empty search of partial logs. The cut is a per-source point through
     which the owner has accounted for all arrivals. After the cut, stop ingress must
     use the live gate before it can accept another stop; keep the global pause on
     if this handoff cannot be guaranteed.
     A verified stop is re-entered for its original request or hold key and applied via
     rule 3, using its evidenced receipt time; never guess a request id, store or time.
     If closure survived but the withdrawal did not, replay closure as history, hold
     new ordinary response attempts, then record and apply the recovered withdrawal.
     If both survived, replay in sequence and do not record the stop twice. Neither
     path undoes a store action (8.2).
   - While paused or a stop is pending, do not prune journal entries or request rows.
     Serialize their removal under J with admission under this gate; an admitted removal
     may finish only for entries already eligible under 8.6 or 8.7. A stop found during
     recovery with missing target evidence is unresolved, not inapplicable, unless the
     owner can prove the target was outside retention before the stop arrived.
   - **Clearance conditions.**
     If a source is missing, incomplete or cannot prove coverage, or a known stop cannot
     be resolved, global pause stays on. A missing interaction receipt or a request for
     members to resend is not evidence that no stop arrived. Fresh consent does not
     clear this pause or an unresolved hold.
   - Reopen only after the owner explicitly confirms the checks for the current process,
     under J, the stop index agrees with the database, and no pending or in-flight stop
     remains. Snapshot the gate revision at the recovery intake cut; compare it and clear
     the pause atomically. A new stop invalidates clearance; extend the evidence review
     through a new cut. If continuity cannot be established, leave destructive processing
     disabled and escalate to Ava; there is no override based on a restored confirmation.
     After reopening, open work needs fresh confirmation and any required fresh release
     for this run. None can revive a withdrawn request or override an active hold.
   - The pause does not move receipt dates or deadlines, or prevent an otherwise safe
     status response or required replay. Persist no new message content, contacts or
     identifiers for the pause; discard the in-memory stop after resolution and use only
     the existing content-free journal entries for verified stops (8.6). Review sources
     in place rather than copying them. See GDPR review item 57 for the availability and
     evidence-retention trade-off.

For the GDPR reviewer: durable stops order against new intents under rule 3. The pre-append
pause and restart rule deliberately prefer delaying work to acting on possibly withdrawn
authority. They and the shutdown on journal write failure need Ava's approval (section 12).

## 9. Private messages (DMs)

Three kinds of notice. Each carries a reference code and the contact details. Each is sent
at most once: no retry, no other channel tried, no message to another account, and no notice to
existing members in bulk at launch (they can ask for a code privately instead).

| Notice | When | Notes |
| --- | --- | --- |
| Join | once per join | warns that closing DMs and leaving can make requests harder |
| Action-time | bot kick or ban, after authorisation, before the action | never delays it |
| Action-time | honeypot kick (future feature) | no rejoin wording |
| Departure | voluntary leave, or a removal not made by the bot | after the leave event |

- A bot kick or ban gets the action-time notice only; no second departure notice is sent for
  the same removal. A removal is never guessed to be a kick.
- Honeypot kick (a future feature; owner decision 2026-12-18): the automatic kick sends the
  same data-rights notice with a reference code, as its action-time notice. It contains no
  instructions for rejoining the main server. The appeals-server link is optional: included
  only when configured. The feature's own card must use this notice; it adds no other DM.
- A failed send (closed DMs, no shared server, rate limit, any error) is recorded as "not
  delivered" with a coarse code and nothing else happens. It is not a failed moderation action
  and says nothing about why it failed.
- No notices in `off` or `shadow`. No reason, case detail or verdict in any notice.
- Contact details come from settings only. Until the owner supplies them they are written as
  [OWNER TO SUPPLY] in drafts and left out at runtime.

### 9.1 Draft wording (for Ava and the GDPR reviewer; not approved)

Join:

> Welcome. You can ask for a copy of your data, or for your non-critical data to be deleted,
> even after you leave. If you close your DMs and later leave, I may not be able to message
> you again; you do not have to change your settings. Keep this reference: {code}.

Action-time, bot kick:

> A moderator is removing you from {server}. You can still ask about your data. This does not
> depend on returning or appealing. Your reference: {code}.

Action-time, bot ban:

> A moderator is applying a ban in {server}. You can still ask for a copy of your data or for
> non-critical data to be deleted. This is separate from any appeal. Your reference: {code}.

Action-time, honeypot kick (no rejoin wording; appeals clause only when configured):

> You have been removed from {server} by an automatic check. You can still ask for a copy of
> your data or for non-critical data to be deleted. Your reference: {code}.

Departure:

> You are no longer in {server}. You can still ask about your data, and you do not need to
> rejoin. Your reference: {code}.

Appended to every notice:

> To ask, use the data commands in a DM with this bot, or in the appeals server:
> [OWNER TO SUPPLY: appeals invite]. Or email [OWNER TO SUPPLY: owner mailbox] and quote your
> reference; do not send personal records. If you cannot use the reference, email the same
> address and the owner will check who you are by hand. Moderation cases and tickets are kept
> when needed to document decisions and handle appeals; we will tell you what we kept and why.
> A profile is hidden at once when you leave and deleted after 90 days, or sooner if you ask.
> Starboard copies of your messages stay on the board as server history unless you ask us to
> remove specific posts.

## 10. Gaps between today's code and this contract

| Gap | Card |
| --- | --- |
| Fixed-day clock (`DSR_DEADLINE_DAYS`) becomes the calendar-month rule; reminder 1 to 27 | B |
| A member may open and confirm their own erasure; owner release stays separate | B |
| Steps gated by confirmed kind and scope; copy changes nothing (2.1); 6.1 statuses | B, D |
| Manual attestation as its own confirmation kind (2.1 B); stats/levels opt-in unchanged | B |
| Reference codes, request journal and deletion record do not exist | C |
| Deletion journal outside the database, two copies, start-up reconciliation (8) | C |
| High-water mark per database, installation binding, owner first-enable step (8.3, 8.5) | C |
| Discord steps with intent, lookup-before-retry and `uncertain` outcome (8.4) | F |
| Voice-room quarantine of an open scope: no use, cleanup or transfer of those rows (8.4) | F |
| Deputy step `room_deputies`, deputy-grant fence, deputy check in coverage (8.4) | F |
| Conditional journal appends and the lock order S, J, D (8.10) | C |
| Durable stops and pre-append pause/recovery (7, 8.2, 8.10) | C, F |
| Timeouts and partial journal writes by phase (8.10 rule 8) | C |
| Scope gate held by voice-room writers and controls (8.10 rules 4 to 6) | F |
| Request entries in the journal and the sealed route record (8.2, 8.8) | C |
| Intake fault row, `receipt_unsettled`, route-record limit (8.8, 8.9) | C, G |
| Expiry markers, route sweep, sweep health, `route_record_deleted` (8.8) | C |
| Intake and verified response contacts, `contact_unverified` hold (8.8) | C, G |
| Typed per-store scope and hold facts, including profile and starboard stores | D |
| Copy package with reviewed fields per store | E |
| Holds apply to every store today; only holdable stores from now on | F |
| Critical stores are anonymised today when no ban or open case; kept from now on | F |
| Starboard is a plain delete today; posts kept, opt-out record deleted, per-post removal | F |
| Private intake routes (bot DM, appeals server, owner queue) | G |
| The notices, including the honeypot-kick variant for that future feature | H |
| Registration and wiring, only after Directorate names the files | I |

The profile and starboard steps can only be built after their own storage cards land.

## 11. Values for the GDPR reviewer to check

Every row of the tables in sections 4.3 and 5 is part of this review, with its default and
range. The list below names each of them and every other judgement in this contract.

1. Calendar-month rule: UTC dates, end-of-day due time, no move for weekends or holidays.
2. Clock start at receipt and its relation to identity-proof delays.
3. Extension conditions, the two-month limit counted from receipt, and the member message.
4. Route 1 by email: that a code alone never releases or deletes anything, and that the
   sender's address is never a response contact unless verified under route 3 (8.8).
5. Route 3: what evidence is proportionate for a manual identity check.
6. Requests made on another person's behalf: evidence of authority, and copy delivery to a
   representative.
7. The manual route (2.1 B): scope summary sent to the verified contact, written
   confirmation, and the manual attestation record.
8. Owner opt-in on a member's behalf for stats/levels, kept unchanged until Ava decides (2.2).
9. Reminder `DSR_REMINDER_DAYS_BEFORE`: 7 days before the due date (range 1 to 27).
10. Confirmation limits: 5 failed confirmations (range 1 to 20) per 15-minute window (range 5
    to 1,440 minutes), and a confirmation lifetime of 10 minutes (range 2 to 60).
11. Copy rebuild cooldown `DSR_COPY_REBUILD_COOLDOWN_HOURS`: 24 hours (range 1 to 168).
12. Prepared copy staging `DSR_EXPORT_STAGING_HOURS`: 24 hours (range 1 to 72).
13. Copy cap `DSR_EXPORT_MAX_ROWS_PER_STORE`: 100,000 rows per store (range 100 to
    10,000,000); a truncated store is completed by the owner by the original due date.
14. Opt-out default scope `DSR_OPT_OUT_DEFAULT_SCOPE`: both (stats and levels).
15. The audit queue as a manual item for copy and erasure (inventory section 3).
16. Keeping moderation cases, tickets and ticket archives as critical records on erasure.
17. Keeping verification records during an active ban.
18. Starboard posts kept as shared history on erasure. "Shared history" is not one of the
    listed erasure exceptions; check that per-post removal is easy and the notice is clear.
19. Erasing the starboard opt-out record, and telling the member future messages may be
    starred again if they stay in or rejoin the server.
20. Keeping the stats/levels opt-out flag after erasure, and what its copy contains.
21. Profile retention of 90 days after leaving, and whether a ban should shorten it.
22. The holdable store list and the hold review interval.
23. Deletion record fields, the keyed token, and `DSR_DELETION_RECORD_RETENTION_DAYS` of 365
    days (range 30 to 1,095).
24. Request journal retention `DSR_JOURNAL_RETENTION_DAYS` of 365 days after closing (range
    30 to 1,095).
25. Code lifetime `DSR_CODE_LIFETIME_DAYS` of 90 days (range 7 to 365).
26. Deletions reaching backups only when they rotate out, with replay from the deletion
    journal before a restored database is used (8.5).
27. Copies of data outside the database (board posts, staff log posts, ticket channels).
28. The draft notice wording in section 9.1.
29. The progress response (6.1): a response by the due date that names unresolved items,
    while the request stays open and overdue until every item has a final outcome.
30. Named starboard posts confirmed inside an erasure request (2.1 rule 2), next to the
    separate post-removal request, and keeping the removed post's id in a journal entry (8.1).
31. Journal entries written at each destructive step (8.2, 8.4), kept even if the request
    stays open or is Refused, and replayed after a backup restore (8.5).
32. The deletion journal kept in two copies outside the database and its backups (8.6),
    under the same retention as the deletion record.
33. Fail-closed start-up (8.5): the bot does not start while the journal is missing for a
    bound database (whatever its mark, including zero), broken, behind a database, or
    pruned past a restored backup.
34. Discord step retries `DSR_EXTERNAL_STEP_MAX_ATTEMPTS`: 3 (range 1 to 10), then the
    owner records the outcome (8.4).
35. Installation binding (8.5): a database that holds data with no journal and no binding
    stops the bot until the owner's offline first-enable attestation; what makes that
    attestation trustworthy.
36. The keyed token of the user id in journal entries, the key file kept outside the
    database and its backups, and replay finding rows by recomputing the token (8.6).
37. Voice rooms: the owner row is kept until a lookup shows the room closed or handed over,
    and the owner records the outcome after the retry limit (8.4, inventory 3.1); a data
    request never picks a new owner.
38. The tail witness `DSR_JOURNAL_WITNESS_FILE` on a third storage (8.6), the fail-closed
    checks that use it (8.5), and the stated limit: loss of the same trailing entries from
    both copies and the witness together cannot be detected.
39. Receipt, completion, refusal and delivery written to the journal before the request
    journal (8.2); a final response with no final delivery result is checked, not resent.
40. The sealed route record (8.8): a contact kept, encrypted, outside the database and its
    backups from receipt until the final response is delivered or found undeliverable, at
    most `DSR_ROUTE_RECORD_MAX_DAYS` (proposed 90, range 30 to 365) after closing, enforced
    as in item 60; who may open it; and `DSR_ROUTE_KEY_FILE`.
41. A response held as `route_unavailable`, released only through route 3 or a new contact
    from the member, never to a guessed contact (8.8).
42. A request the bot could not record (8.9): receipt kept from Discord's or the mailbox's
    time, the intake fault row holding a Discord user id in the database for a short time,
    the owner's evidence check for a lost intake, and the `receipt_unsettled` gate.
43. "Answered" (4.1): a closed request whose response is not delivered stays overdue; at
    the route-record limit the response is closed as `not_deliverable` or, if an attempt's
    result is unknown, `delivery_unknown` (`route_expired`, 8.2).
44. A recovered intake (8.9 rules 4 and 7): the stated kind and home server id kept in the
    route record and fault row; the request held as `intake_incomplete` until a fresh
    confirmation; the member's stated date used as receipt when a claimed earlier attempt
    can be neither established nor ruled out; and the limit that an unmentioned attempt
    with no evidence cannot be found.
45. Separate intake and verified response contacts (section 3, 8.8): nothing about a request
    goes to an unverified email address; the fixed generic text it may get; the durable
    verification order (record, `response_contact_verified`, its transaction), kept apart
    from and before the scope confirmation, which is not journaled and is asked for again
    if a restore loses it; removal of the email intake address once a Discord contact is
    verified; and the `contact_unverified` hold, which leaves an email request never
    confirmed or checked unanswered by email.
46. Replay versus new processing (8.2, 8.5): a step whose intent was journaled is finished
    after a restore (rolled forward) without asking again for the lost confirmation, even
    when it is not known whether the old change committed, and a hold or withdrawal
    recorded while such an intent is open does not stop it; every step without an intent
    needs the usual checks and, after a lost confirmation, a fresh one.
47. Replay selectors (8.6, inventory 3.4): each journaled local step names exactly its rows
    (`subject`, a post id, a voice room selector, or an audit-queue row id with a keyed
    digest of that entry), kept in the journal for the deletion record retention; replay
    never acts on rows outside the selector, and a step that no selector can describe is
    left as a manual item.
48. Voice rooms after a restore (8.4, 8.6, inventory 3.4): a closed room's row and its
    deputy rows are deleted again; a handed-over room is never deleted or rewritten by
    replay; a restored row that still names the former owner, or a restored row naming the
    member on a database without the `room_coverage` step entry (items 49, 50) that no
    later entry settles,
    stops the bot until the owner's offline `room_resolved` attestation (`owner_set`,
    `still_owned` or `closed`);
    the current owner's id is entered by hand into the database and never journaled.
49. Voice-room scope checkpoint (8.4, 8.6, inventory 3.4): every erasure with voice rooms in
    scope journals one `room_scope` entry (subject token, no channel id), even when the
    member then owns no room, so a backup from before the erasure that still shows the
    member as an owner stops the bot until the owner resolves the room; it is kept for the
    deletion record retention.
50. Voice-room coverage step (8.4, 8.6, inventory 3.4): voice-room handling ends with one
    `room_coverage` entry (subject token, checkpoint sequence, end code and, for `stopped`,
    the kept channel ids), committed under the database write lock only when no unsettled
    row names the member; a row found by that scan is raised to the owner, never closed
    automatically; any restored database without its step entry, including a backup taken
    after the checkpoint, is checked and stops the bot for an unsettled row; the erasure is
    Completed only once coverage is `done`; it is kept for the deletion record retention.
51. Open voice-room scope quarantine (8.4, 8.5, inventory 3.1): from the `room_scope`
    intent until coverage, the member's owner and deputy rows are not used by anyone, not
    cleaned up and not transferred, and the member cannot create or claim a room, whatever
    the request's state (including a lost confirmation or a withdrawal before coverage);
    rows found at start-up are closed automatically only if the channel is gone, otherwise
    the owner resolves them; another member's room can stay frozen until then.
52. Deputy coverage (8.4, 8.6, inventory 3.1, 3.4): the member's deputy rows are deleted by
    one journaled `room_deputies` step (subject token, checkpoint sequence; written even
    when empty), no one can add the member as a deputy while the scope is open, and a
    `complete` coverage needs that step's entry and no deputy row naming the member, so the
    deputy quarantine never ends before the deletion; a withdrawal before the deputy step
    keeps the rows (`deputies_kept`); it is kept for the deletion record retention.
53. Coverage reference and outcome (8.2, 8.4, 8.5, 8.6, inventory 3.1, 3.4): a `stopped`
    coverage may use `deputies_kept` only when the journal holds no deputy intent of the
    checkpoint except one `abandoned` after `failed`; it then checks only owner rows, live
    and on replay, and the member's deputy rows stay theirs. Coverage succeeds only with
    `done`, also when no row ever named the member; `already_absent` is never used for it.
54. Ordering of checks and writes (8.10, inventory 3.1): a withdrawal, refusal or hold and
    each new intent are ordered inside one journal critical section, so a step is either
    authorised before a withdrawal or never runs; `deputies_kept` and the deputy fence are
    decided in that section too; voice-room controls wait while a scope opens and are
    refused once it is open.
55. Timeouts and write failures by phase (8.10 rule 8, 8.2, 8.6, settings): a lock timeout
    before an append leaves nothing; after an intent is written it keeps its sequence and
    selector, gets no `failed` and is rolled forward; after a commit only the outcome is
    appended again; a scope stays open until its close succeeds; a journal write that
    fails part-way is retried with the same entry up to `DSR_JOURNAL_APPEND_RETRIES` (3),
    else the bot stops; lock waits use `DSR_LOCK_WAIT_SECONDS` (5).
56. Durable stops (7, 8.1–8.3, 8.5, 8.6, 8.10): verified withdrawal and owner hold
    placement/lift are content-free, independently retained and replayed before new work.
    Review the fields, closure and response for withdrawal, which holds carry across
    requests, no automatic expiry, release invalidation and the fresh-release rule after
    a lift, legacy hold reconciliation, and retention (active placements, paired pruning
    after lift, and delayed pruning of unrelated entries).
57. Unrecorded stops (8.10 rule 9, inventory 5): review the global pause at stop intake
    and every restart, owner evidence coverage and source retention, how long new erasure
    can remain paused, and fresh confirmation/release after recovery. Review the risk of
    an unusable stop route and the decision not to persist new content or identifiers.
    The response clock keeps running and the pause does not make profile data holdable.
58. Withdrawal at or after closure (8.2, 8.10 rule 9): review superseding a retained
    closure without reversing work, the separate delivery key and possible update,
    retained history, the pruning pause and the unchanged contact limit.
59. Delivery attempts (8.2, 8.8): one send at a time per request with a hard limit
    `DSR_SEND_TIMEOUT_SECONDS` (30), a settle wait `DSR_SEND_SETTLE_SECONDS` (60) and a send
    cutoff `DSR_SEND_CUTOFF_HOURS` (24) before the route-record limit; the final outcome
    `delivery_unknown` for an unresolved attempt; sending a withdrawal update while an
    earlier reply's delivery is unknown, with wording that names the replaced reply; and
    that a response not sent by the cutoff is not attempted. The contact limit is unchanged.
60. Route-record expiry outside the bot (8.8): the content-free expiry marker; a separate
    route sweep every `DSR_ROUTE_SWEEP_INTERVAL_MINUTES` (60) that removes each record by
    its deadline whether or not the bot runs; the `route_record_deleted` evidence; `live`
    needing a fresh sweep heartbeat; and the stated outage exception: when neither the
    sweep nor the bot can run, a copy cannot be written, or a lock holder stays alive and
    cannot be ended, removal is late and the delay is journaled. Also: the hold limit
    `DSR_DELETE_LOCK_HOLD_SECONDS` (30), the bot's removal helper, the watchdogs, ending a
    stalled helper or sweep run (process id and start time must match; never the bot),
    the `lock_stalled` alert, the overdue count in the heartbeat and the spare run (a
    record is taken up to two intervals early); the holder note written and removed
    only by the holder under a note gate that an ending actor also holds, so only the
    proven current holder is ended and a waiter or a former holder never is; and a due
    removal that a
    log write failure does not delay (the `dsr_route_log_unwritable` alert and the
    weaker evidence); a valid `removed` line that carries its own presence time and
    names the actor even when its `removing` line failed or is torn (`pre=failed`); and
    torn lines skipped, never used as evidence. The bot and the sweep remove a copy only
    under its `delete.lock`, each
    writing a `removing` line first; only a `removed` line names the actor, and other
    removals are journaled with actor `unknown` and bounds from those lines (bounds
    assume the host clock was not set back). Evidence is made durable before a marker is
    deleted; when it is lost
    (a crash or failed log write after deletion, lost storage) the entry records bounds or
    an unknown time and actor and the owner is told, rather than a guessed time; a due
    record is deleted even when its evidence cannot be written; content-free markers and
    sweep logs are kept past the limit until journaled. Also storage snapshots of the
    `routes` directories, the shared route key and encrypted blocks left on disk after
    deletion.

## 12. Open decisions for Ava

- Owner opt-in on a member's behalf for stats/levels: today's code allows it and cards B to I
  keep it unchanged (2.2); starboard forbids it. Proposal: forbid it for stats/levels too.
- Whether erasure should also delete the stats/levels opt-out flag, as it does for starboard.
- Confirm that the owner acts for a member only on a request from the member or a person with
  authority, through the manual route (2.1 B), and the scope summary step it uses.
- Confirm the holdable store list (section 7) and that profile deletion runs without owner
  release (section 2.1).
- Supply the owner mailbox, appeals invite and appeals server id when ready.
- Confirm the proposed defaults in sections 4.3 and 5.
- Confirm that copy and erasure are separate requests (2.1) and the unresolved-item rule
  with its progress response (6.1).
- Confirm that an erasure request may carry a list of named starboard posts (2.1 rule 2).
- Confirm the deletion journal design (section 8): two copies outside the database, supply
  the two locations, and accept that the bot does not start while the journal is missing or
  broken (8.5). Decide the recovery step if both copies are ever lost; until then the only
  fix is a valid journal copy or a newer backup.
- Supply the token key file location, and confirm the offline first-enable step (8.5) that
  starts the journal on an installation that already holds data.
- Supply the tail witness location on storage that shares no disk, volume or snapshot with
  either journal copy (8.6), and decide the recovery step if the witness shows that entries
  were lost from both copies; until then the bot stays stopped.
- Supply the route key file location, and confirm the sealed route record (8.8): a contact
  kept outside the database until the final response is handled or the route-record limit,
  and the hold of a response whose record is missing.
- Confirm the handling of a request the bot could not record (8.9): the fault row, the
  owner's evidence check, and that completion waits for the receipt time to be settled.
- Confirm that a claimed earlier attempt that can be neither established nor ruled out takes
  the member's stated date as receipt, and that a recovered request is held as
  `intake_incomplete` until it is confirmed again (8.9 rules 4 and 7).
- Confirm that a response still undelivered at the route-record limit is closed as
  `not_deliverable`, or `delivery_unknown` if an attempt's result is unknown
  (`route_expired`), and its contact deleted (8.8).
- Confirm that an email sender's address is an intake contact only, that responses go to the
  Discord account that authenticates for the request or to a contact verified under
  route 3, and approve the fixed generic text for unverified emails (section 3, 8.8).
- Confirm that the manual route records the contact verification (identity check) and the
  later scope attestation as two separate owner acts (2.1 B, 8.8).
- Confirm that a journaled step is rolled forward after a restore without fresh consent,
  while steps with no intent wait for a fresh confirmation (8.2, 8.5).
- Confirm the replay selectors (8.6, inventory 3.4): one intent per selected audit-queue
  entry and per owned voice room, and the keyed row digest kept for audit-queue entries.
- Confirm the voice-room restore rule (8.4): a data request closes rooms and never picks a
  new owner, and a restored row the journal cannot reconcile stops the bot until the owner
  resolves the room offline (`owner_set` or `closed`), rather than the journal keeping the
  new owner's id.
- Confirm the voice-room scope checkpoint (8.4): one content-free `room_scope` entry per
  erasure with voice rooms in scope, written even when nothing is found, and the offline
  `still_owned` resolution for a room the erasure has not yet closed.
- Confirm the voice-room coverage step (8.4): the end boundary committed under the database
  write lock, rows found by its scan raised to the owner rather than closed, the kept
  channel ids journaled for a `stopped` coverage, and that an erasure with voice rooms in
  scope is not Completed until coverage is `done`.
- Confirm the open-scope quarantine (8.4): the member loses voice-room controls and cannot
  create a room from the checkpoint until coverage, and a restart during an open erasure
  raises each room the member still owns to the owner (`still_owned`, `owner_set` or
  `closed`) unless its channel is gone.
- Confirm the deputy step (8.4): the member's deputy rows are deleted by one journaled
  `room_deputies` step, deputy grants to the member are refused while the scope is open,
  and coverage cannot complete before that step; a withdrawal before it keeps the rows.
- Confirm the lock rules (8.10): the bot runs as one process, offline commands only while it
  is stopped, voice-room controls wait briefly while a member's scope opens, and the fixed
  lock order S, J, D.
- Confirm the timeout and write-failure rules (8.10 rule 8): the defaults of
  `DSR_LOCK_WAIT_SECONDS` and `DSR_JOURNAL_APPEND_RETRIES`, and that a journal write that
  still fails after its retries stops the bot rather than letting it run without a
  complete journal.
- Confirm the durable withdrawal and hold rules (GDPR review item 56), including the
  legacy hold baseline and that active or not-yet-prunable stops can delay journal pruning.
- Confirm the recovery pause (8.10 rule 9, GDPR review item 57). Choose which stop routes
  can prove continuity without storing message content, and approve leaving destructive
  processing disabled when the owner cannot establish that a stop was not lost.
- Approve the proposed withdrawal policy for retained closed requests (GDPR review item 58):
  the verified stop supersedes the disposition even if closure was already appended, and an
  already delivered reply may be followed by one withdrawal update. No completed work is
  undone. Do not enable this closure policy without Ava's decision.
- Confirm the delivery-attempt rules (8.2, GDPR review item 59): the three send settings,
  that a withdrawal update is sent even when an earlier reply's delivery is unknown, and
  that no send starts in the last `DSR_SEND_CUTOFF_HOURS` before the route-record limit.
- Confirm the route-record expiry rules (8.8, GDPR review item 60): a separate scheduled
  route sweep (supply the scheduler entry), its interval, that `live` needs a fresh sweep
  heartbeat, the outage exception when neither the sweep nor the bot can run or a lock
  holder cannot be ended, the hold limit and ending a stalled helper or sweep run (supply
  the service account, the outer run time limit and an outside monitor), that a log
  failure never delays a due removal but leaves weaker evidence, and that a
  removal whose evidence was lost, or that the other actor may have made, is journaled
  with actor `unknown` and bounds or as unknown. Confirm
  that no storage snapshot keeps the `routes` directories longer than the limit.

## 13. Out of scope

A web service or web link, Discord OAuth, commands in other people's DMs or group DMs, any
bulk or repeated messaging, registration or activation, and any code change. Each needs its own
card and owner approval.
