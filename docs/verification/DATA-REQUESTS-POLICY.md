# DSR1 data-subject request policy (pure core)

Status: decision logic only, ships OFF (`DSR_MODE=off`). A later runtime card does
the real reads and deletes. Source: LATER.md "DSR1 DATA-SUBJECT REQUEST TOOLS".

## Not a legal claim

Every number below is a SETTING with a default. None is a legal position. The lawyer
review (A3) is pending and the privacy notice must not quote these until it lands.
GDPR gives one month; 30 days is a default to be confirmed by the lawyer.

## Settings (`DSR_*`, bad value names the KEY only, unknown mode reads off)

- `DSR_MODE` off|shadow|live, default off. Off plans nothing (inert); shadow builds
  the plan but `applies()` is false; only live applies.
- `DSR_DEADLINE_DAYS` default 30, 7..=90.
- `DSR_REMINDER_DAYS_BEFORE` default 7, 1..=30, and not above the deadline.
- `DSR_EXPORT_MAX_ROWS_PER_STORE` default 100_000, 100..=10_000_000.
- `DSR_OPT_OUT_DEFAULT_SCOPE` stats|levels|both, default both.

## Requests

Received -> Verified -> InProgress -> Completed; any open state -> Refused. Completed
and Refused are terminal. `due_at = received_at + deadline` (saturating). Timing:
at or after the reminder start = ReminderDue, exactly at due still ReminderDue, one
second later Overdue. Completed/refused never Overdue; a future `received_at` is
Blocked(clock).

Authorisation: the owner may act for anyone. A member may open or verify an export,
opt-out or opt-in for THEMSELVES only. Erasure is owner-only to open and to verify
(explicit owner event, two-step). Unknown owner status is refused. A bot subject is
refused.

## Erasure plan (one step per store, fixed order)

Order of rules: missing or duplicated facts -> `Retain(facts_missing)`; legal hold ->
`Retain(legal_hold)` for every store; export/opt-in -> `Retain(not_erasure)`; then:

- Moderation cases, tickets, ticket archives: active ban or ban lifted within its
  tail -> `Retain(ban_evidence)`; open case -> `Retain(open_case)`; else Anonymize.
- Verification: active ban -> `Retain(ban_evidence)`, else Delete.
- Activity, levels, role memory, safeword, starboard, voice rooms, audit queue: Delete.
- Opt-out: only activity/levels in scope are Anonymized; the rest `out_of_scope`.
  The opt-out flag is never a store and is never deleted (`record_opt_out`).
- Zero rows: a Delete no-op, still listed.

## Judgment calls

Live tickets follow the ticket-archive rule (the card did not list them). A member
cannot open an erasure; the owner opens it. The facts are plain inputs: nothing here
reads TR1 or any store. No id, text or per-member count is in any Debug or Display.
