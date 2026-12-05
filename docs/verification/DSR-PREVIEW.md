# Offline DSR preview verification

`data_requests::preview` accepts only synthetic actor relationship/owner facts,
store counts and policy flags. It passes local placeholders to the existing pure
policy; no identifier or timestamp is accepted from or returned to the caller.
Off returns no counts. Shadow and live both require policy `open` and a separate
policy `Verify` event, and return the original `Refusal` on failure. Neither mode
can apply a plan.

Export reports stores by status and an exact `u128` total of observed rows
(not a capped export size; omitted from `Debug`). The retention preview counts
store outcomes and groups retained stores by the policy's reason codes. Neither
report contains per-store details, row contents, or opt-out state changes.

## Verification

Fresh worktree-local `CARGO_TARGET_DIR=target/dsr-preview-t_01a7329b`,
`CARGO_BUILD_JOBS=2`. All dependency-aware Cargo commands used `--locked --offline`.

- RED: `cargo test --locked --offline data_requests::preview::` exited 101 in
  three slices: off (1 failure), enabled export and authorization (3), and
  retention (2), each at the corresponding unimplemented behavior.
- GREEN: the same focused command exited 0 (six tests): off, submission
  denials, owner verification, shadow export with extreme and duplicate counts,
  erasure retention reasons, and opt-out scope / opt-in behavior.
- Exit 0: `cargo fmt --all -- --check`, `cargo check --locked --offline --all-targets`,
  `cargo test --locked --offline --quiet` (3,712 unit and 52 integration tests;
  zero failed), and `cargo clippy --locked --offline --all-targets -- -D warnings -D deprecated -D clippy::result_large_err -D clippy::type_complexity`.

Not run: live/runtime checks. No runtime callers, filesystem or SQLite reads in
the preview, export payloads, erasure execution, real data, or network access.
