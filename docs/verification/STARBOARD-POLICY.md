# STARBOARD-POLICY — pure starboard decision core (SB1)

`src/starboard/policy.rs`: pure functions of plain data (no serenity type, I/O, clock, env or
randomness). Owner rules from `L-STARBOARD`: star emoji only (`STAR = "\u{2B50}"`, a constant),
one board, self-stars and staff stars count, bot stars do not, edits change nothing.

## Rules the code enforces
- `StarboardSettings::parse(lookup)`; errors are `SettingsError { key, kind }`, never a value.
- `eligible(ChannelFacts, &settings)` refuses: unknown facts (fail closed), zero id, DM, ticket,
  log-excluded, the board channel, and a configured excluded channel, category or (for a
  thread) parent channel.
- `count_stars(&[Reactor], author)`: distinct, non-bot, nonzero ids; the author counts. Memory
  grows with the number of distinct ids only.
- `decide(event, row, &settings, facts)`: `Off` => `Ignore(ModeOff)`; ineligible => `Ignore`.
  `Shadow` returns the same decisions as `Live` (the runtime must not act on them; not enforced
  here). No row or Pending: `Post` iff count >= threshold. Posted: `UpdateCount(n)` only when n
  differs from the row. A drop below the threshold updates the number and NEVER removes the
  post. Posted/Deleted/RemovedByStaff rows never yield `Post`, so staff removal is not reposted.
  `SourceEdited` => `NoAction`; `SourceDeleted` on Posted => `RemovePostAndRow`;
  `BoardPostDeleted` on Posted => `MarkRemovedByStaff`; those two on other rows => `NoAction`.
- `render_post(SourceFacts, count, jump_url) -> PostPlan { header, body, image_url, footer }`:
  header `"\u{2B50} <n>"`; every `@` gets a U+200B after it (covers `@everyone`, `@here`,
  `<@..>`, `<@!..>`, `<@&..>`), then the body is cut to 1,000 chars ending `...` (a cut never
  leaves a bare `@`); empty text and no image => `*No text content*`; at most one image (first
  `image/*` attachment with a printable-ASCII `https://` URL up to 2,048 bytes); the jump URL is
  kept only as `https://discord.com/channels/<digits>/<digits>[/<digits>]`, else
  `Footer::Omitted` with code `jump_url_rejected` (stricter than "starts with": `@me`, queries
  and control characters are refused).
- `StarboardSettings` has a hand-written `Debug` (mode, threshold, counts only; no ids).

## Config keys (read by the wiring card, not here; stage in `.env.example`)
| Key | Default | Safe failure |
|-----|---------|--------------|
| `STARBOARD_MODE` | `off` | `off\|shadow\|live`; anything else = off |
| `STARBOARD_CHANNEL_ID` | unset | nonzero decimal; `missing` if mode on; bad value = error |
| `STARBOARD_THRESHOLD` | `3` | `2..=50`, else `out_of_range`/`malformed` error |
| `STARBOARD_EXCLUDED_CHANNEL_IDS` | empty | comma ids, max 200; one bad entry fails the key |

A present but malformed value is an error even when the mode is off.

## Excluding channels (STAR-EXCL)
The owner keeps specific channels off the public board by listing their ids. Nothing else
excludes a channel: there is no automatic rule based on age restriction, channel visibility,
spoilers or message content.

How to exclude a channel:
- Set `STARBOARD_EXCLUDED_CHANNEL_IDS` to a comma-separated list of decimal Discord ids, for
  example `123456789012345678, 234567890123456789`. Spaces around entries are fine.
- An id may be a channel id or a category id. A category id excludes every channel in it.
  A thread is excluded when its own id, its parent channel id or its parent channel's
  category id is listed, so listing the parent channel or its category covers its threads.
- At most 200 entries (201 is an error). Duplicates are merged. Each entry must be a nonzero
  decimal number: `0`, empty entries (`100,,200`), signs, text and out-of-range numbers fail
  the whole key. A bad value is an error, never an empty list, even when the mode is off.
  An unset or blank value means nothing is excluded.
- The value is read when settings are parsed at startup, so the bot must be restarted after
  editing it (the wiring card owns the reading; this module only parses what it is given).

Facts the wiring card must supply per message (`ChannelFacts`): `channel_id` (the thread id
for a thread), `category_id` (the category of the channel; for a thread, of its parent
channel), and `parent_channel_id` (`Some(parent)` only for a thread, else `None`). All three
are checked against the list, and a zero in any of them is refused as `zero_id`. The older
single `category_id` slot held either a parent channel or a category, so a thread in a plain
channel inside an excluded category (or the reverse) could be admitted; the extra fact closes
that gap. A caller that cannot resolve the parent facts must set `is_unknown` (fail closed).

The wiring card must derive `is_log_excluded` from the specific channel's privacy scope,
never from a server-wide setting, because a server-wide value would block every post.

Already-tracked posts: cleanup for a post that was admitted earlier (source deleted, board
post removed by staff) deliberately ignores the exclusion list (`tracked_facts` in
`runtime.rs`), so adding a channel to the list later does not strand an existing board post.
A regression test covers `SourceDeleted` on a `Posted` row after the channel is listed.

Honest limits:
- Exclusion is by id only. Nothing inspects message content, images, spoilers or the age
  restriction of a channel.
- A sensitive image in a channel that is not on the list can still reach the board once
  enough members star it. Keeping it off requires the owner to add that channel id.
- Adding a channel does not remove posts that are already on the board (no retroactive purge).
- Changes take effect only after a restart.

Open items, owner decisions, tracked on the held design card STAR-CTRL and not part of this
change: per-member opt-out; a staff command to exclude a channel without editing config; a
staff command to remove a post and block that message (staff deletion of the board post is
already recorded as `RemovedByStaff` and never reposted); retroactive purge when a channel is
newly excluded.

Tests (STAR-EXCL): excluded by channel id; by category id; thread with an excluded parent
channel; thread in a plain channel inside an excluded category; thread with both excluded;
thread in plain surroundings admitted; zero parent id refused; empty list excludes nothing;
malformed list is an error in every mode; runtime cleanup after the channel is listed. RED
`48546cf` (2 of the new tests failed against the unchecked field), GREEN `9a14ca7`. Mutations,
each caught: channel check removed (5 tests), category check removed (4), parent check removed
(1), parent zero check removed (1), malformed entry skipped (5), runtime cleanup using the live
list (1).

## Tests (61 in the module) and RED evidence
Settings table, eligibility matrix, count_stars (incl. 1,000,000 hostile entries), a literal
(row x event) grid, 2->3->2->3 posts once, two seeded 5,000-sequence sweeps (naive model;
runtime-style model), render_post, sentinel tests for error, refusal and settings text.
RED: `8410119` (stubs, 22 of 25 failed); `9f04129` adds tests that failed 8 of 60 against
the first draft (loose URL checks, ids in settings `Debug`, `@` at the truncation cut).
Mutations, each caught by at least two tests (11): `>=` to `>`; Posted/Deleted/RemovedByStaff
repost; drop removes; always update; delete ignored; author excluded; bots counted; zero id
counted; mentions left live; parent category not matched.

## NOT done / limits
No command, no feature switched on, not called from `main.rs` (only `mod starboard;`), no
SQLite row or repository: the caller must persist the row before acting and keep it (with the
row deleted after `RemovePostAndRow`, `decide` alone would `Post` a later star event).
`ChannelFacts` privacy flags are caller-supplied; `src/privacy` is not in this tree.
`Debug` of `ChannelFacts` and `Row` still prints ids. Staff are not distinguished (they count).
