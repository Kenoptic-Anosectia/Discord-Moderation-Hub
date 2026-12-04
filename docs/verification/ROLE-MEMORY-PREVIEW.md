# Offline role-memory restore preview (RJ3-SH)

`src/role_memory/preview.rs` is an unwired, pure boundary for one saved record. It
accepts the caller's configured home guild, parsed settings (or a parse failure),
and explicit current facts. It does not load settings, fetch facts, read a clock,
or call the role-memory repository.

- The nonzero home guild must match both the record and the current facts; the
  facts must also identify the record's member. Unknown or absent membership
  blocks. When verification is required, an unknown result blocks at the
  boundary and a known failed/pending result is passed to the policy. Verification
  refers to the current membership's CAPTCHA pass, not age verification.
- Supply complete current member facts (bot, safeword, ban), the full list of
  explicitly held role IDs, and a consistent role snapshot covering both the
  saved roles and all held roles (including unsaved roles that occupy exclusive
  groups). Report a known deleted saved role explicitly with `exists: false`.
  A missing or contradictory role fact blocks the entire preview; do not fill in
  unknown safety facts with defaults. The boundary can check consistency and
  coverage but cannot establish how current or authoritative the supplied facts are.
- Invalid settings and off mode block; unknown mode strings still select off per
  the settings parser. With complete facts, `restore_plan` owns TTL, verification,
  member exclusions, role safety and group precedence. In particular, the exact
  TTL edge is still current, and privileged and active safeword restrictions
  cannot be bypassed by the allow or always-restore lists.
- Shadow and live both return only a hypothetical eligible count and counts by
  skip reason code, or a single block reason code (no counts). No grant list,
  identifiers, setting values, or timestamps leave the boundary.

Nothing calls this preview in production. No handlers, role updates, DB reads or
migrations, Discord traffic, or RJ0 activation are part of this change. Tests use
only synthetic role-memory inputs; they do not exercise runtime integration.
