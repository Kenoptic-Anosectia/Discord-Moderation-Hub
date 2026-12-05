# Log routing event mapper (LG-A)

Status: pure mapper only. Nothing calls it yet. No serenity types, no I/O, no clock read, no
randomness, no writer, no cache, and no runtime wiring. Removable by deleting
`src/log_routing/events.rs` and the single `pub mod events;` line in `src/log_routing/mod.rs`.
Files: `src/log_routing/events.rs` — `EventKind`, `EventProof`, `EventFacts`, `SkipCode`,
`MapOutcome`, `map`, and the unit tests. `src/log_routing/mod.rs` — adds `pub mod events;`
beside the existing `pub mod policy;`.

`map(&EventFacts) -> MapOutcome` turns plain, synthetic facts about one event into the pair
`policy::decide` needs: a `policy::LogEvent` kind and a `policy::Context`.

- `EventKind` is the **observed shape** (21 variants, `Unknown` included): what was seen.
- `EventProof` is **what the facts prove** (21 variants, `None` included). A kind is produced
  only when the shape and the proof agree; the shape alone never decides.
- `EventFacts` carries ids, counts and flags only. There is no message text, embed, user name,
  channel name or title field anywhere, so no user content can enter or leave the mapper.
- `MapOutcome::Mapped { event, context }` or `MapOutcome::Skipped(SkipCode)`. A skip carries no
  kind and no context, so a skipped event can never be routed.
- Skip codes (stable): `unknown_shape` (the shape is `EventKind::Unknown`), `unprovable_kind`
  (there is no proof), `conflicting_evidence` (the shape and the proof or the message count
  disagree). A kind is never invented: an unsupported or unprovable classification is skipped
  with one of these codes, not guessed.

## The 20 kinds

Each pair below is `shape->kind`; the proof code of each kind equals its kind code, so the proof
each kind needs is its own code. The three message shapes also need `message_count` to agree
with the proof: one message for `message_delete` and `message_edit`, more for `bulk_delete`.

```
message_deleted->message_delete    messages_bulk_deleted->message_bulk_delete
message_edited->message_edit      member_joined->member_join      member_left->member_leave
member_banned->member_ban        member_unbanned->member_unban    member_timed_out->member_timeout
nickname_changed->nickname_change  roles_changed->role_change      channel_created->channel_create
channel_deleted->channel_delete  channel_updated->channel_update  voice_joined->voice_join
voice_left->voice_leave  voice_moved->voice_move  invite_created->invite_create
invite_deleted->invite_delete  emoji_changed->emoji_change  moderation_action->mod_action
```

## Unknowns

The mapper never resolves an unknown into a known. An unknown home guild and an unknown private
scope are carried into the `Context` as `Tri::Unknown`, unchanged; `policy::decide` then drops
them (`foreign_guild`, `private_source`), so an unknown home or private scope means no send.
Every other unknown (unknown bot flag, unknown channel, unknown actor) is left to
`policy::decide` as it is: the mapper never drops them itself.

## Verification

- A table test drives all 20 kinds: each shape with its proof maps to its kind, and the same
  shape without a proof is skipped with `unprovable_kind`. The 20 rows are asserted to reach
  every `LogEvent::ALL` kind exactly once.
- Contradictions are covered: a proof that does not match the shape, and a message count that
  does not match the proof, are skipped with `conflicting_evidence`.
- Unknown home and unknown private scope are driven into `policy::decide` and asserted to
  drop; every other unknown is asserted to reach `policy::decide` unchanged.
- A sentinel test asserts that `Debug` and `Display` contain no channel id, actor id, role id
  or message text. Determinism and totality are checked over every shape, proven and
  unprovable.
