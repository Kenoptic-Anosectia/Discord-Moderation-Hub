# Permission model (PM1)

Status: pure policy only, no serenity type, no clock, no I/O, no randomness. Nothing calls it.
Code: `src/permissions/policy.rs` (behind one temporary `allow(dead_code)`). `authorize(&Actor,
&ResolvedCommand, &PermSettings) -> Decision` decides one command, `is_exempt(&Actor,
ExemptType, &PermSettings) -> Exempt` one exemption. Ported onto current main from the old
branch (`974837d..b5de625`, read-only): four files, no cherry-pick, no merge, `main.rs` intact.

## DECLARATION OWNERSHIP: the caller declares, the model resolves

The caller owns the declaration list. A `Declaration` is the caller's own input (`name`,
`min_rank`, `destructive`); it carries no declaration status and cannot be handed to
`authorize` at all. The ONLY way to obtain a command the model decides on is
`resolve_command(name, &[Declaration]) -> ResolvedCommand`, which resolves the caller's list.
A `ResolvedCommand` is IMMUTABLE to its caller BY CONSTRUCTION, not by convention: every field
is private, every accessor hands back a COPY or an immutable borrow, there is no `&mut`
accessor and no `DerefMut`, and `resolve_command` is its only constructor. Round two gave it
PUBLIC fields, so `command.min_rank = Rank::Member; command.destructive = false;` turned a
destructive Owner-only command into one a plain member may run; the compiler rejects it now.

## Ranks and rules

`Owner > TrustedAdmin > Staff > Member > Bot`; a bot is its own lane, never above `Member`. The
rank table, the unknown-identity rule, the bot lane, the destructive floor, the exemption rules
and the stable codes are in `policy.rs` and in the 54 unit tests.

## Command identity: one closed alphabet, fail closed

A command name is `a-z 0-9 _ -` in ASCII, lowercased, and the request name is matched through
that closed alphabet, so a name that is NOT in it can never be a declared command.
- WHITESPACE: a request name is never trimmed. `" ban"`, `"ban "` and `"b an"` are not the
  command `ban`; they are UNDECLARED, Owner only, and no permit reaches them. A permit lookup
  for such a name finds nothing.
- HOMOGLYPH: a name that only LOOKS like a declared command is a different command. A Cyrillic
  `а`, a fullwidth `ｂ`, a zero-width space and a soft hyphen all resolve to UNDECLARED, Owner
  only, and the ASCII permit stays with the ASCII spelling. The ASCII fold is the one
  normalisation: `BAN` IS the command `ban`.

## WIRING OBLIGATION: the guild id may never enter a role list

This model has NO guild id, so it cannot tell the @everyone role from an ordinary role: it has
the guild id as its role id and every member holds it, so a permit naming that role id grants
the command to EVERY member. The wiring card MUST reject every role id equal to the guild id,
in EVERY role list and in EVERY permit, BEFORE it calls this model. This model TRUSTS the role
ids it is given: it does NOT prevent a mass grant.

## Config keys (read by the wiring card, not by this module)

No key is required: an empty configuration means the guild owner (facts) and the Discord
administrator permission are the only authorities. A bad value refuses the key. The id lists
(`PERM_OWNER_IDS` 1..=5, the admin and staff lists max 20, each `PERM_EXEMPT_<TYPE>_IDS` max
50) are comma lists of ids.
`PERM_COMMAND_PERMITS` permit list, max 50 commands, max 20 grants per command, max 4096 bytes,
command names 1..=32 bytes of `a-z 0-9 _ -` (lowercased). The 4096 byte bound is checked on the
RAW value: 4096 bytes are inside it, 4097 are `too_long`, and a blank value longer than the
bound is `too_long` too. The value may carry NO whitespace anywhere: `"ban =user:1"` and
`"ban=user:1, kick=user:2"` are `invalid`, not the trimmed permits they used to be.
Grammar: `command=user:ID|role:ID,...`, commands by a comma, grants by a pipe, a grant is
`user:ID` or `role:ID` with a non-zero id; anything else refuses the key.

## Tests, judgment calls and limits

54 unit tests on the real code, of which 8 are public-boundary tests: the literal rank table,
the destructive floor, the sentinel `Debug` test, and a seeded sweep of 20,000 random cases. RED
(round three): 1 of the 6 boundary tests failed (a permit value with whitespace was silently
trimmed) and the immutability tests did not compile (no `Declaration`, no copy-returning
accessor); both are green now. Judgment calls: an unknown identity denies everything; a bot
runs no command; an undeclared command is owner only; a permit value with whitespace is
refused rather than trimmed, which NARROWS the grammar and never widens a grant. Not done: no
wiring, no config reading, no Discord action, no persistence.
