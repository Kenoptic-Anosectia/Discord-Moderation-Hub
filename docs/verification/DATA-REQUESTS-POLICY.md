Contract version: DSR-CONTRACT 33 (2026-12-18). Later code cards (B to I) cite this line.
Any change to a value below raises the version in this file and in
`DATA-REQUESTS-INVENTORY.md` together.

# Data requests: policy contract

This file and `DATA-REQUESTS-INVENTORY.md` are the policy contract for data requests: what a
member can ask for, how the bot checks who is asking, the clocks, per-store scope, the
deletion record, holds, and the private messages. `DATA-REQUESTS-INVENTORY.md` holds the
per-store tables. Implementation mechanics (concurrency, storage layout, crash recovery, and
retries) belong to the later code cards.

Status: contract only. Nothing here registers a command, sends a message, reads a real store,
or deletes anything. Today's code (`src/data_requests/{policy,inventory,preview}.rs`) is
unwired and ships OFF (`DSR_MODE=off`); `src/app_config/keys.rs` registers the five v1
`DSR_*` keys. Gaps between today's code and this contract are noted inline.

Sources: `design/w8/dsr-dm/DSR-DM-DESIGN.md`, the owner decisions for data requests,
profiles, and starboard controls (Corrections section applied), and the W8 owner decisions
(Q4 amendment). Those files live outside this repository.

## Not a legal claim

Nothing in this file claims the bot meets a legal requirement. Every number is an adjustable
setting with a proposed default. Legal judgements are marked **for the GDPR reviewer** and
collected at the end of this file. The privacy notice must not quote these values until that
review is done.

## In plain words

- A member, or a former member, can ask for a copy of their data and for their non-critical
  data to be deleted. They do not have to rejoin, appeal, or create a new account.
- Moderation cases and tickets are critical records. They are kept, and the member is told
  what was kept and why.
- The answer is due within one calendar month of receipt, not a fixed number of days.
- After a deletion, the bot keeps only a short record that a request arrived and completed:
  times and store names, never content.
- The bot sends at most one private message per event (join, bot kick or ban, honeypot kick,
  departure), each with a reference code. It never retries and never messages in bulk.

## 1. Request types and who may ask

| Request | Member for self | Owner for a member | Staff | Bot account |
| --- | --- | --- | --- | --- |
| Copy my data (`export`) | yes | yes, manual route | no | refused |
| Delete my non-critical data (`erasure`) | yes | yes, manual route | no | refused |
| Stats/levels opt-out | yes | yes | no | refused |
| Stats/levels opt-in | yes | yes today (open) | no | refused |
| Starboard opt-out | yes | yes, may record | no | refused |
| Starboard opt-in | yes | never | never | refused |
| Remove a specific starboard post | yes, if author | yes, manual route | no | refused |

- "Owner" means the configured server owner. Unknown owner status is refused.
- "Owner for a member" means recording a request the member or an authorised representative
  made through the manual route (section 2, route 3). The owner does not open a copy or
  erasure request on their own initiative.
- Staff receive no delegated data-request powers. Starboard moderation controls belong to the
  starboard cards, not data requests.
- Requests made on someone else's behalf use route 3; the owner checks authority to act.
  **For the GDPR reviewer:** what evidence of authority is needed.
- Starboard opt-out and opt-in are guild-only `/starboard` commands (starboard cards); nobody
  may opt a member in to the starboard on their behalf. Today's `policy.rs` allows the owner to
  record a stats/levels opt-in for a member; that remains unchanged until the owner decides
  (proposal: forbid it, matching starboard).
- Erasure flow: a member may open and confirm an erasure for themselves in private (today's
  `policy.rs` is owner-only; card B splits self-confirmation from owner release). Once
  identity and scope are confirmed, profile deletion runs at once (no hold can apply, and
  the profile design allows self-deletion via `/profile`). Every other destructive step waits for
  the owner to release the plan in the restricted operator surface after checking holds and scope.
  The owner cannot release deletion of critical records through this path.
- Request states stay as in `policy.rs`: `Received` -> `Verified` -> `InProgress` ->
  `Completed`; any open state may become `Refused`. `Completed` and `Refused` are final. One
  open request per account, home server, and kind; repeats join it and keep its receipt time.

## 2. Identity routes, in order

The bot uses the routes in this order. A later route is used only when earlier ones are not
available to the person.

1. **Reference code.** A valid code (issued, unexpired, unused) quoted either:
   - in a one-to-one bot DM: the interacting Discord account must match the code's account;
   - in an email to the owner mailbox: the code opens the request and starts the clock, but
     nothing is released or deleted on email alone. The same Discord account confirms in a
     bot DM or the appeals server (route 2), or the owner verifies manually (route 3).
     Nothing is ever sent to an email address merely because it quoted a code.
2. **Same Discord account.** The member uses the data commands from the same Discord account
   in the appeals server, or in a bot DM while a shared server exists. Discord authenticates
   the account; no code is needed. Joining the appeals server is not an appeal. If the
   appeals server is not configured, this adapter stays off.
3. **Owner's manual check (last resort).** The member emails the owner, who verifies identity
   manually before anything is released or deleted. The owner records the date, route, and
   outcome, never copies of evidence. Never ask for passwords, Discord tokens, or identity
   documents by ordinary email. **For the GDPR reviewer:** what evidence is proportionate.

Rules across all routes:

- Never require an appeal, rejoining the home server, a new account, a profile, or age
  verification to exercise a right.
- Bind every request to the configured home server and invoking account before any lookup.
  No target or server option; display names, message text, or email headers are not identity.
- Give the same generic reply whether or not records exist, and for invalid, expired, unknown,
  or reused codes. Never reveal another member's data or anyone's ban status.
- No Discord OAuth and no web path for data requests by default (minimal internet exposure).
- Reference codes: 128-bit cryptographic random values in base32, issued with every section 7
  notice and on demand privately. Stored only as a keyed digest (key kept apart) with
  account, home server, purpose, issued, expiry, and used times; no ban flag or reason.
  Opening a request consumes the code. Attempts are rate-limited.

## 3. Clocks

### 3.1 One calendar month from receipt

The answer is due within **one calendar month** of receipt. The fixed 30-day setting in
today's `policy.rs` (`DSR_DEADLINE_DAYS`, default 30, range 7 to 90) is retired by card B.

- Receipt is the first moment the request reaches the bot or owner mailbox on any route.
  Identity checks, confirmations, and route changes never restart the clock.
- All dates are UTC calendar dates.
- Due date: the same day number in the next month, clamped to the last day of that month if
  it is shorter. Due by 23:59:59 UTC on the due date; overdue from the next second. Weekends
  and public holidays do not move the due date.

| Received (UTC date) | Due by end of (UTC) |
| --- | --- |
| 15 March 2027 | 15 April 2027 |
| 30 January 2027 | 28 February 2027 |
| 31 January 2027 | 28 February 2027 |
| 31 January 2028 | 29 February 2028 (leap year) |
| 29 February 2028 | 29 March 2028 |
| 31 March 2027 | 30 April 2027 |
| 31 August 2027 | 30 September 2027 |
| 31 December 2027 | 31 January 2028 |

Rule: take receipt `(y, m, d)`, add `n` months carrying into the year, and clamp `d` to that
month's length (`n = 1` normally). Always count from receipt, never from an earlier due date
(so 31 January plus 3 months is 30 April, not 28 April).

Reminder and status: reminder starts at 00:00:00 UTC `DSR_REMINDER_DAYS_BEFORE` days before
the due date (range 1 to 27 so it always falls after receipt, even in February; today's
`policy.rs` allows 1 to 30). At the exact due second the request is still reminder-due; one
second later it is overdue. A future receipt time is blocked as a clock fault. `Completed`
and `Refused` requests are never overdue.

### 3.2 Extension (for the GDPR reviewer)

- Owner-only (never automatic), only when a request is complex or there are many requests.
- At most two further months (`n = 3` from receipt). The member is told within the first
  month, with the reason.
- **For the GDPR reviewer:** confirm the conditions, wording, and whether identity-proof
  delays pause or affect the clock.

### 3.3 Settings and short-lived lifetimes

All numbers are adjustable settings with proposed defaults. A bad value names the key only
and never echoes the value. An unknown mode reads `off`. Ranges are inclusive.

| Setting | Proposed default | Range or values | State |
| --- | --- | --- | --- |
| `DSR_MODE` | `off` | `off`, `shadow`, `live` | today (v1) |
| `DSR_DEADLINE_DAYS` | removed | retired (calendar month) | retired (card B) |
| `DSR_REMINDER_DAYS_BEFORE` | 7 | 1 to 27 (was 1 to 30) | updated (card B) |
| `DSR_EXPORT_MAX_ROWS_PER_STORE` | 100,000 | 100 to 10,000,000 | today (v1) |
| `DSR_OPT_OUT_DEFAULT_SCOPE` | `both` | `stats`, `levels`, `both` | today (v1) |
| `DSR_CODE_LIFETIME_DAYS` | 90 | 7 to 365 | new (card C) |
| `DSR_CONFIRM_LIFETIME_MINUTES` | 10 | 2 to 60 | new (card B) |
| `DSR_CONFIRM_MAX_FAILURES` | 5 | 1 to 20 | new (card B) |
| `DSR_CONFIRM_FAILURE_WINDOW_MINUTES` | 15 | 5 to 1,440 | new (card B) |
| `DSR_COPY_REBUILD_COOLDOWN_HOURS` | 24 | 1 to 168 | new (card E) |
| `DSR_EXPORT_STAGING_HOURS` | 24 | 1 to 72 | new (card E) |
| `DSR_DELETION_RECORD_RETENTION_DAYS` | 365 | 30 to 1,095 | new (card C) |
| `DSR_JOURNAL_RETENTION_DAYS` | 365 | 30 to 1,095 | new (card C) |
| `DSR_OWNER_MAILBOX` | unset | `[OWNER TO SUPPLY]` | new (card H) |
| `DSR_APPEALS_INVITE` | unset | `[OWNER TO SUPPLY]` | new (cards G, H) |
| `DSR_APPEALS_GUILD_ID` | unset | `[OWNER TO SUPPLY]` | new (card G) |

Confirmations are single-use and bound to account, home server, kind, request, and expiry;
expired confirmations renew without resetting receipt. Cooldowns and attempt limits never
become a legal refusal. In `off` the bot does no reads, sends, or writes; in `shadow` it
plans offline only; only `live` acts. The owner mailbox remains available in every mode.

## 4. Per-store scope

The full per-store tables (erasure, critical retention, and copy) live in
`DATA-REQUESTS-INVENTORY.md` section 2. When building an erasure plan, checks run in this
order (first match wins per store):

1. Missing or duplicated facts for the store: keep (`facts_missing`). Never guess.
2. Active hold on a holdable store (section 6): keep (`legal_hold`).
3. Non-erasure request (copy or opt-in): keep (`not_erasure`).
4. Critical store (moderation cases, tickets, ticket archives): keep (`critical_record`).
   (Today's `policy.rs` anonymises these when no ban or open case applies; card F updates
   this to keep them under their own retention rules.)
5. Verification during an active ban: keep (`ban_evidence`).
6. Otherwise apply the store's inventory outcome: delete, or for starboard posts keep as
   `shared_history` (specific posts removed on request; opt-out record erased).

Opt-out requests touch only activity and levels in scope; other stores are `out_of_scope`.
Whether erasure also removes the stats/levels opt-out flag is open for the owner. A store with
zero rows is still listed as a no-op and is not proof no data ever existed.

## 5. Deletion record and retention

**Deletion record.** Written when an erasure completes, including a profile deletion through
`/profile`. Fields:

- random record id;
- subject as a keyed one-way token of the Discord user id (key kept apart);
- request received time and completed time (UTC);
- store names handled and one outcome code each (deleted, or kept with reason code).

It holds no content: no profile text, messages, counts, free text, or reference codes. It is
kept for `DSR_DELETION_RECORD_RETENTION_DAYS` (proposed 365 days; must not be shorter than
the longest backup retention in use) and then deleted. A later erasure request never deletes
it. **For the GDPR reviewer:** the retention period and whether a keyed token is enough.

**Request journal.** Restricted owner-only record of each request (id, route, timestamps,
confirmations, approving operator, plan version, per-store outcomes, delivery status, and any
extension). Kept while open and for `DSR_JOURNAL_RETENTION_DAYS` (proposed 365 days) after
closure. Reads are logged. **For the GDPR reviewer:** the retention period.

**Ordinary logs.** Coarse event names, stable outcome codes, and aggregate totals only. Never
log user ids, codes or digests, addresses, message text, per-member counts, private reasons,
confirmations, or export contents. No id, text, or per-member count appears in `Debug` or
`Display` output.

## 6. Holds

A hold pauses deletion of a store for one member until lifted by the owner.

- Only the owner places or lifts a hold, recording a reason code and a next review date.
- **Holdable stores:** moderation cases, tickets, ticket archives, verification.
- **Not holdable:** the profile store (owner decision: nothing in a profile is kept as
  evidence, so profile erasure always succeeds) and all other non-critical stores. (Today's
  `policy.rs` applies `legal_hold` to every store; card F narrows it to holdable stores.)
- Holds are checked when planning and again before changing each store.
- The member is told which stores are held and the next review date, without case details.
- **For the GDPR reviewer:** confirm the holdable store list and the review interval.

## 7. Private messages (DMs)

Each notice carries a fresh reference code and the configured contact details. At most one
attempt is made per event: no retry, no fallback channel, no alternate account, and no bulk
messaging of existing members at launch (members may request a code privately instead).

| Notice | When | Notes |
| --- | --- | --- |
| Join | once per join | warns that closing DMs and leaving may make requests harder |
| Action-time (mod) | bot kick or ban, after authorisation, before action | never delays action |
| Action-time (honeypot) | honeypot kick (future feature) | no rejoin instructions |
| Departure | voluntary leave or non-bot removal | after leave event |

- A bot kick or ban sends the action-time notice only (no second departure notice for the
  same removal). A generic leave event is never guessed to be a kick.
- **Honeypot kick (owner decision 2026-12-18):** still sends the data-rights DM with a
  reference code; includes no rejoin instructions; may include the appeals-server link only
  when configured.
- A failed DM (closed DMs, no mutual guild, rate limit, or error) is recorded with a coarse
  "not delivered" code and nothing else happens. It never fails or delays moderation and never
  claims why delivery failed.
- No notices in `off` or `shadow`. Never include case details, reasons, or verdicts.
- Contact values come from settings only. Until supplied, drafts use `[OWNER TO SUPPLY]` and
  runtime omits unconfigured optional clauses (never prints a placeholder or invented address).

### 7.1 Draft notice wording (for the owner and the GDPR reviewer; not approved)

Join:

> Welcome. You can ask for a copy of your data, or for non-critical data to be deleted, even
> after you leave. If you close DMs and later leave, I may not be able to message you again;
> you do not have to change your settings. Keep this reference: {code}.

Action-time, bot kick:

> A moderator is removing you from {server}. You can still ask about your data. This does not
> depend on returning or appealing. Your reference: {code}.

Action-time, bot ban:

> A moderator is applying a ban in {server}. You can still ask for a copy of your data or for
> non-critical data to be deleted. This is separate from any appeal. Your reference: {code}.

Action-time, honeypot kick (no rejoin wording; appeals link only if configured):

> You have been removed from {server} by an automatic check. You can still ask for a copy of
> your data or for non-critical data to be deleted. Your reference: {code}.

Departure:

> You are no longer in {server}. You can still ask about your data, and you do not need to
> rejoin. Your reference: {code}.

Appended to every notice (omit appeals clause when unset):

> To ask, use the data commands in a DM with this bot, or in the appeals server:
> [OWNER TO SUPPLY: appeals invite]. Or email [OWNER TO SUPPLY: owner mailbox] and quote your
> reference; do not send personal records. If you cannot use the reference, email the same
> address and the owner will verify your identity manually. Moderation cases and tickets are
> kept when needed to document decisions and handle appeals; we will tell you what we kept
> and why. A profile is hidden when you leave and deleted after 90 days, or sooner if you
> ask. Starboard copies stay on the board as server history unless you ask to remove specific
> posts.

## Values for the GDPR reviewer

1. Calendar-month rule: UTC dates, 23:59:59 UTC due time, no shift for weekends or holidays.
2. Clock start at receipt and whether waiting for identity proof affects the clock.
3. Extension rule: conditions, two-month cap counted from receipt, and member notice.
4. Route 1 email: code opens the request only and never releases or deletes data on its own.
5. Route 3 manual check: what identity evidence is proportionate.
6. Representative requests: what evidence of authority is required.
7. Keeping moderation cases, tickets, and ticket archives as critical records on erasure.
8. Keeping verification records during an active ban.
9. Starboard posts kept as `shared_history` on erasure (not a listed GDPR exception; check
   that per-post removal is easy and the notice is clear) and whether kept rows keep author id.
10. Erasing the starboard opt-out record and warning that future messages may be starred again.
11. Keeping or erasing the stats/levels opt-out flag on erasure (also open for the owner).
12. Profile retention of 90 days after leaving, and whether a ban should shorten it.
13. Holdable store list and hold review interval.
14. Deletion record fields, keyed one-way token, and 365-day retention.
15. Request journal retention of 365 days after closure.
16. Reference code lifetime (90 days), confirmation lifetime (10 minutes), and staging (24 h).
17. Deletions leaving backups on rotation, with deletion records reapplied after a restore.
18. Copies outside the database (Discord board posts, staff log posts, ticket channels).
19. Draft notice wording in section 7.1.
