# STARBOARD-POLICY — pure starboard decision core (SB1)

`src/starboard/policy.rs`: pure functions of plain data (no serenity type, I/O, clock, env or
randomness). Owner rules from `L-STARBOARD`: star emoji only (`STAR = "\u{2B50}"`, a constant),
one board, self-stars and staff stars count, bot stars do not, edits change nothing.

## Rules the code enforces
- `StarboardSettings::parse(lookup)`; errors are `SettingsError { key, kind }`, never a value.
- `eligible(ChannelFacts, &settings)` refuses: unknown facts (fail closed), zero id, DM, ticket,
  log-excluded, the board channel, and a configured excluded channel or parent category.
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
