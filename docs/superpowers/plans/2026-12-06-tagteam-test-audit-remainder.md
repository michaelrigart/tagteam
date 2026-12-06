# Test audit remainder, increment A: implementation plan

> **For agentic workers:** run under the `plan-run` skill. Steps use checkbox (`- [ ]`) syntax.
> Implementers do not commit; the controller commits each task on its own.

**Goal:** Increment A of the spec: the seven string enums on `str_enum!` (§3), the first audit
spec's deferred rows (§4), the empty passwd name (§5.1) and the remaining gaps (§5.2), without
changing tagteam's behaviour beyond §5.1 and the xtask guard.

**Architecture:** Test-code moves and merges, each proved by a revert check (a temporary
mutation of production code that the surviving test must fail at the moved assertion, then
restored). Production changes are the enum declarations, one private function in `naming.rs`
and one line in xtask's teardown guard.

**Tech stack:** Rust 1.100.1, cargo workspace (`crates/*`).

**Status:** Implemented — #77

**Spec:** `docs/superpowers/specs/2026-12-06-tagteam-test-audit-remainder-design.md` (signed at
`80bcdf4382eab92965e9bcb6608365a972422771`). Every task's implementer reads the spec section
named in it; the spec's tables hold each row's exact cases and mutations, and this plan does not
repeat them.

## Global constraints

- Production code changes only where the spec's `May touch` allows: the seven enum declarations,
  `tagteam-cc/src/naming.rs`, the guard in `crates/xtask/src/compat/run.rs`, `CHANGELOG.md`.
  Never `dist-workspace.toml`, `SECURITY.md`, `Cargo.toml`, `Cargo.lock` or `.github/`. A
  mutation for a revert check is applied, run and restored, never committed; `git diff` on the
  files the mutation touched shows only the task's intended change afterwards.
- Move before removing: a test is removed only after its survivor holds the moved case and fails
  under the named mutation at that case's assertion. A revert check that does not fail there
  means the row is not acted on: restore the removed test and report it (decision 1).
- Never fold a test that runs without `test-hooks` into one that needs it.
- No wording change to any production string; no new formatting function.
- Toolchain for every cargo call: `export PATH=$HOME/.rustup/toolchains/1.100.1-aarch64-apple-darwin/bin:$PATH; unset RUSTUP_TOOLCHAIN`.
- Implementers run the suites for what they changed and the linters, never the full suite:
  `cargo fmt --all --check` and `cargo clippy -p <crate> --all-targets --locked -- -D warnings`
  (for `tagteam`, add `--features tagteam/test-support`). Tests that need a pty or a socket
  fail in the sandbox with "Operation not permitted": rerun those unsandboxed.
- Each task reports one evidence line per row or gap, in this form, for the pull request:
  `<row or gap> — <mutation, file:line> — fails <test> at <file:line>: <assertion message>`.
- Line numbers are those of the spec at `9fc025c9`; after an earlier task edits a file, find a
  test by its name.

## Review focus

1. A stored spelling written by an older tagteam (an event log row, a `usage_state` window kind,
   a daemon status file) must still parse after the enum migration: each kept spelling pin
   compares its enum's variants with literal spellings, and a pin that misses a variant is
   reported (Tasks 1, 8).
2. `$USER` empty or unset with a valid passwd name must still give that name, and with an empty
   or missing passwd name must give `claude-code-user` (Task 5).
3. A teardown whose live generation is unknown (`null`, from a wiped live credential) must keep
   everything even when the vault's is unknown too (Task 9).
4. An export over an existing file keeps today's replace with mode 0600 and leaves no temporary
   file (Task 10).
5. A `--recipient-file` that cannot be read must leave nothing beside the target (Task 10).

## Batches

| Batch | Tasks | Why together, or alone |
|---|---|---|
| 1 | 1 | every crate builds on `tagteam-core` |
| 2 | 2 | same file as Task 1 |
| 3 | 3 | `tagteam-cc` |
| 4 | 4 | its revert check mutates `tagteam-provider`, which every crate but core loads |
| 5 | 5 | `tagteam-cc` again (Task 3's test binaries) |
| 6 | 6, 9 | xtask loads `tagteam-cc` and `tagteam-provider`, not the engine; Task 6 mutates only the engine, Task 9 only xtask |
| 7 | 7 | the engine again: Task 6's revert checks mutate the engine lib its tests load |
| 8 | 8 | the daemon loads the engine |
| 9 | 10 | the CLI loads every crate |

---

### Task 1: The core enums on `str_enum!`

**Depends on:** none.

**Files:**
- Modify: `crates/tagteam-core/src/autoswitch.rs` (`Trigger` at :22, `NoSwitchReason` at :156,
  and their tests)
- Modify: `crates/tagteam-core/src/usage.rs` (`WindowKind` at :10)

**Interfaces:**
- Produces: `Trigger`, `NoSwitchReason`, `WindowKind` with the same variants, order, spellings,
  `as_str(self) -> &'static str` and `parse(&str) -> Option<Self>` as today; `WindowKind::ALL`
  is new. `Trigger::must_move`, `NoSwitchReason::outcome` and `WindowKind::has_pace` keep their
  signatures in their own `impl` blocks.

- [ ] **Step 1:** Replace each of the three declarations with a `crate::str_enum!` invocation
  (as `autoswitch.rs:11` already does for another enum): the enum's doc comment above `pub enum`,
  each variant's doc comment above the variant, `Variant => "spelling"` in today's order with
  today's `as_str` spelling. `WindowKind` keeps `Hash` with `#[derive(Hash)]` on the invocation.
  Delete the hand-written `as_str`, `parse` and `ALL`; keep the other methods in an `impl` block.
- [ ] **Step 2:** Delete the four tests the spec's §3 lists for `autoswitch.rs`:
  `every_no_switch_reason_parses_from_its_own_spelling`,
  `every_trigger_parses_from_its_own_spelling`, `every_no_switch_reason_is_listed_in_all`,
  `every_trigger_is_listed_in_all`. Keep `triggers_spell_their_event_names_and_parse_back`,
  `every_no_switch_reason_is_spelled_in_kebab_case` and `usage.rs`'s
  `kind_names_round_trip_and_unknown_names_parse_to_none`. If a kept pin's literal list is
  shorter than the enum, report it; do not extend it in this task.
- [ ] **Step 3:** Run `cargo test -p tagteam-core --locked`. Expected: pass.
- [ ] **Step 4: Revert checks.** For each of the three enums, change one variant's spelling in
  the invocation (for example `"no-candidates"` to `"no-candidate"`), run its kept pin, see it
  fail, restore. Three evidence lines.
- [ ] **Step 5:** `cargo clippy -p tagteam-core --all-targets --locked -- -D warnings` and
  `cargo clippy --workspace --locked -- -D warnings` (every crate uses these enums). Expected:
  clean.
- [ ] **Commit:** `Declare the core string enums with str_enum!`

### Task 2: Core `autoswitch.rs`: merge the private-helper tests into `decide()` tests

**Depends on:** Task 1 (same file).

**Files:**
- Modify: `crates/tagteam-core/src/autoswitch.rs` (test module only)

**Interfaces:** none produced.

Spec §4.3 holds the nine rows: each row's helper test, its survivors, the cases that move and
the mutations. Today's names:

| Helper test (removed) | Survivors |
|---|---|
| `below_the_threshold_means_usage_strictly_under_it` | `a_proactive_landing_is_below_the_threshold_while_any_account_is` |
| `at_the_limit_is_headroom_zero_or_less` | `a_hard_move_takes_room_wherever_it_is`, `every_candidate_exhausted_is_all_exhausted_with_the_earliest_recovery` |
| `a_landing_is_below_the_threshold_unless_every_account_is_above_it` | the first survivor, `with_every_account_above_spent_accounts_move_only_for_a_recovery_300_s_sooner`, `with_every_account_above_the_soonest_recovery_ranks_first_and_an_unknown_one_last` |
| `hysteresis_is_the_candidate_minus_the_active_account_at_least_the_setting` | `best_skips_unknown_exhausted_and_short_of_hysteresis_candidates` |
| `every_account_above_counts_the_active_account_and_every_known_candidate` | `consume_first_finding_nothing_is_never_blocked` |
| `the_recovery_axis_needs_a_recovery_300_s_sooner_and_unknown_sorts_last` | `with_every_account_above_spent_accounts_move_only_for_a_recovery_300_s_sooner` |
| `the_headroom_axis_needs_twice_the_active_headroom_and_dominance_three_more` | `with_every_account_above_and_recoveries_far_off_a_candidate_needs_twice_the_headroom`, `dominance_over_the_active_account_lifts_the_bar` |
| `consume_first_needs_a_strictly_sooner_known_long_reset` | `consume_first_finding_nothing_is_never_blocked`, `consume_first_moves_only_to_a_sooner_long_reset_soonest_first` |
| `a_rechecked_reading_is_fresh_for_180_s` | `after_a_recheck_a_consume_first_target_must_have_been_read_within_180_s` |

`the_recovery_axis_is_useful_when_both_are_spent_or_either_recovers_within_4_h` and
`the_cooldown_reports_the_seconds_it_has_left` stay.

For each row, in table order:

- [ ] **Step 1:** Add the spec's moved cases to the survivor, as `decide()` calls in the
  survivor's own style (its fixtures and helpers), each with its own assertion message naming the
  case. Rows whose "Moves" is "nothing" add none.
- [ ] **Step 2:** Run the survivor. Expected: pass.
- [ ] **Step 3: Revert check.** Apply each mutation the spec names for the row, run the survivor,
  see it fail at the new case's assertion (or, where nothing moves, at the survivor the spec
  names), restore. One evidence line per mutation. A mutation that does not fail there: stop the
  row, keep its helper test, report it.
- [ ] **Step 4:** Delete the helper test. The test helper `rated` (`:2010`) goes with the last
  test that calls it (`every_account_above_counts_the_active_account_and_every_known_candidate`).

Then:

- [ ] **Step 5:** `cargo test -p tagteam-core --locked` and
  `cargo clippy -p tagteam-core --all-targets --locked -- -D warnings`. Expected: pass, clean.
- [ ] **Commit:** `Move the autoswitch helper boundaries into decide() tests`

### Task 3: `tagteam-cc` rows

**Depends on:** Task 2 (core settled).

**Files:**
- Modify: `crates/tagteam-cc/src/provider.rs` (test module: `fresh_live_object_refuses_an_empty_entry`,
  `fresh_live_object_refuses_a_degraded_read`)
- Modify: `crates/tagteam-cc/tests/provider.rs` (`claude_code_has_every_capability_and_the_kind_table`,
  `the_stages_are_taken_separately_and_released_config_first`)
- Modify: `crates/tagteam-cc/tests/doctor.rs` (`the_unreadable_item_fixes_do_not_claim_an_attributes_probe_shows_why`)

**Interfaces:** none produced.

Spec §4.2, the first four rows.

- [ ] **Step 1:** `fresh_live_object_refuses_an_empty_entry` and
  `fresh_live_object_refuses_a_degraded_read` assert the refusal is the `LIVE_NOT_FRESH` one
  (compare with the constant, not a copy of its text). `an_empty_live_entry_refuses_to_compose_and_writes_nothing`
  stays as it is. Revert check: the guard at `src/provider.rs:153`
  (`Some(fresh) if !fresh.credential().is_empty()`) reduced to `Some(fresh)`: the empty-entry
  unit test fails at the new assertion.
- [ ] **Step 2:** In `claude_code_has_every_capability_and_the_kind_table`, replace the loop
  that compares `kind_traits` with the function it calls by the literal traits of
  `setup_token` and an assertion that the provider's `credential_kinds()` equals the literal
  `["oauth", "setup_token", "api_key"]`; the capability, `api_key` and `oauth` assertions stay.
  Revert checks: `src/shape.rs:19` `KINDS` without `KIND_SETUP_TOKEN` (the loop passes today):
  fails at the `credential_kinds()` assertion; `src/provider.rs:329` returning other traits for
  `setup_token`: fails at the new literal.
- [ ] **Step 3:** Rename `the_stages_are_taken_separately_and_released_config_first` to
  `the_credential_stage_skips_the_config_lock_and_dropping_the_live_locks_releases_all_three`;
  its doc comment, if any, claims no release order. Revert check: `lock_credentials`
  (`src/provider.rs:461`) also takes the config lock: fails at `!config_lock.exists()`.
- [ ] **Step 4:** In the doctor test, first assert that the checks it loops over have exactly
  the ids `cc.former-item` and `cc.managed-key`, then loop as today. Revert check:
  `src/doctor.rs:319` `warn` to `info`, which today passes: fails at the new assertion.
- [ ] **Step 5:** `cargo test -p tagteam-cc --locked` and
  `cargo clippy -p tagteam-cc --all-targets --locked -- -D warnings`.
- [ ] **Commit:** `Make the cc provider and doctor tests fail where they claim to`

### Task 4: `tagteam-fake`'s usage verdicts

**Depends on:** Task 3 (its revert check mutates `tagteam-provider`, which `tagteam-cc`'s tests load).

**Files:**
- Modify: `crates/tagteam-fake/tests/provider.rs` (`fake_agent_usage_verdicts`)

**Interfaces:** none produced.

- [ ] **Step 1:** Reduce `fake_agent_usage_verdicts` to three cases: `{"meters":"none"}` is a
  bad response, `{"meters":[]}` is no windows, and one 401 reply shows the fake goes through
  `UsageResult::from_reply`. Rename it `the_fake_reads_its_meters_and_hands_replies_to_the_shared_verdicts`.
- [ ] **Step 2: Revert checks.** `tagteam-provider/src/provider.rs:610`, the 401 arm deleted:
  its unit tests (`:1314-1398`) fail (name which one); fake `src/usage.rs:47` reads a non-array
  `meters` as empty: the renamed test fails at the `meters` case.
- [ ] **Step 3:** `cargo test -p tagteam-fake --locked`, `cargo test -p tagteam-provider --lib --locked`,
  `cargo clippy -p tagteam-fake --all-targets --locked -- -D warnings`.
- [ ] **Commit:** `Reduce the fake's usage test to what only it checks`

### Task 5: `keychain_account` refuses an empty passwd name

**Depends on:** Task 4 (Task 3's test binaries, and Task 4's mutation of a crate they load).

**Files:**
- Modify: `crates/tagteam-cc/src/naming.rs` (`keychain_account` at :44, tests beside
  `the_account_falls_back_to_claude_code_user`)
- Modify: `CHANGELOG.md` (`## [Unreleased]`)

**Interfaces:**
- Produces (private): `fn account_from(user: Option<String>, passwd: impl FnOnce() -> Option<String>) -> String`.
  `keychain_account(env)` becomes `account_from(env.user.clone(), tagteam_provider::passwd::user_name)`.

- [ ] **Step 1: Failing test.** `an_empty_passwd_name_falls_back_to_claude_code_user`:
  `account_from(None, || Some(String::new()))` and `account_from(Some(String::new()), || Some(String::new()))`
  each equal `"claude-code-user"`. Add to the same test, as review-focus cases:
  `account_from(Some(String::new()), || Some("alice".into()))` is `"alice"`;
  `account_from(None, || None)` is `"claude-code-user"`; `account_from(Some("bob".into()), || panic!())`
  is `"bob"` (the passwd lookup is not called when `$USER` is set).
- [ ] **Step 2:** Introduce `account_from` with today's logic and run the test. Expected: FAIL at
  the empty passwd name (`""` instead of `"claude-code-user"`).
- [ ] **Step 3:** Require a non-empty name in the guard. Run `cargo test -p tagteam-cc --lib naming --locked`.
  Expected: pass, with `the_account_falls_back_to_claude_code_user` unchanged.
- [ ] **Step 4: Revert check.** Drop the non-empty check: the new test fails at the empty passwd
  case. Restore.
- [ ] **Step 5:** Add under `## [Unreleased]` a `### Fixed` section with one line, in the file's
  style: an empty passwd name for the current user now gives the Keychain account
  `claude-code-user`, as for any other name outside `[a-zA-Z0-9._-]`, instead of an empty
  account name.
- [ ] **Step 6:** `cargo test -p tagteam-cc --locked`, `cargo clippy -p tagteam-cc --all-targets --locked -- -D warnings`.
- [ ] **Commit:** `Refuse an empty passwd name as a Keychain account`, the test, the fix and the
  changelog line together (Step 2's failing run is the test-first evidence). The commit carries
  `Bug-introduced-by: <commit>`, found with `git log -S 'is_ascii_alphanumeric' -- crates/tagteam-cc/src/naming.rs`
  (the oldest hit; or `unknown` with that search named).

### Task 6: Engine settings rows

**Depends on:** Task 5 (the engine's tests load `tagteam-cc`).

**Files:**
- Modify: `crates/tagteam-engine/tests/settings.rs`
- Modify: `crates/tagteam-engine/src/settings.rs` (test module only: `each_key_applies_the_value_it_shows`)

**Interfaces:** none produced.

Spec §4.1. Rows in order:

- [ ] **Step 1:** Move into `every_key_reads_back_its_default_from_the_settings` the assertions
  that the default settings have empty `prices` and `default_provider == None`. Revert checks:
  `src/settings.rs:1043` a non-empty `prices`; `:1027` `default_provider: Some(ProviderId::new(""))`.
  Each fails at its moved line. Then delete `the_defaults_are_the_specs_table`.
- [ ] **Step 2:** Add to `a_providers_autoswitch_table_comes_first_for_every_key` a third fixture:
  a provider table that sets three of the six keys, the other three read from the global table,
  and no warnings. Revert check: `src/settings.rs:1420-1422`, `continue` to `return None`: fails
  at the new fixture. Then delete `the_auto_switch_keys_are_read_from_the_provider_s_table_first`.
- [ ] **Step 3:** `every_refusal_says_what_the_value_must_be` stays; no change.
- [ ] **Step 4:** Delete `retention_days_reads_and_clamps_like_every_key` after the spec's three
  revert checks pass on its survivors: `src/settings.rs:315` `per_provider: true` fails
  `the_registry_is_section_six_four_s_table_in_order`; `:1134` writing the history key fails
  `every_key_s_written_value_is_stored_in_the_settings_it_loads_into`; `Int` accepting a float
  (`:446`, `item.as_integer()?` also taking a float) fails `an_invalid_history_retention_falls_back_to_one_eighty_with_a_warning`. The other
  survivors (`every_numeric_key_reads_its_bounds_and_defaults_just_outside_them`,
  `each_key_says_what_a_valid_value_is`, `every_key_reads_back_its_default_from_the_settings`,
  `inspect_lists_the_keys_the_registry_does_not_know_sorted`) need no check of their own.
- [ ] **Step 5:** In `every_key_s_written_value_is_stored_in_the_settings_it_loads_into`, make
  `SAMPLES`' `run.share_extra` entry a non-empty list, and assert, before the loop's read-back,
  that every sample differs from its key's default. Revert check: `src/settings.rs:1136`, the
  `ShareExtra` arm does nothing: fails at the read-back. Then delete
  `each_key_applies_the_value_it_shows` from `src/settings.rs`.
- [ ] **Step 6:** `cargo test -p tagteam-engine --locked --test settings`,
  `cargo test -p tagteam-engine --locked --lib settings`,
  `cargo clippy -p tagteam-engine --all-targets --locked -- -D warnings`.
- [ ] **Commit:** `Merge the deferred settings tests into their survivors`

### Task 7: Engine gap tests: export and the oracle

**Depends on:** Task 6 (Task 6's revert checks mutate the engine lib these tests load).

**Files:**
- Modify: `crates/tagteam-engine/tests/export.rs`
- Modify: `crates/tagteam-engine/tests/engine_basics.rs` (`oracle_verdicts_need_a_positive_uuid_match`)

**Interfaces:** none produced.

Spec §5.2, the first three gaps. Each test runs against its mutation before it is kept; one that
shows a real bug in what tagteam ships is left out and reported with its output (decision 2).

- [ ] **Step 1:** `an_account_whose_live_login_cannot_be_told_apart_is_not_exported`: two
  accounts, a torn global config; both are skipped with a reason starting
  `the live login cannot be told apart (`, and nothing is exported. Revert check: the guarded arm
  at `src/export.rs:359-361` deleted, so `:362` lets the vault path export the account.
- [ ] **Step 2:** `an_account_whose_stored_credential_cannot_be_read_is_not_exported`: the idle
  account's vault entry unreadable; its reason starts `its stored credential cannot be read (`.
  Revert check: the arm at `:398-400` returns no tokens instead.
- [ ] **Step 3:** Extend `oracle_verdicts_need_a_positive_uuid_match` with an identity whose email
  matches and whose org differs, against `row_for(None)` (the org is compared only when the row
  has no stored uuid): `OtherIdentity`. Revert check: the org comparison at
  `src/oracle.rs:96` dropped.
- [ ] **Step 4:** `cargo test -p tagteam-engine --locked --test export --test engine_basics`,
  `cargo clippy -p tagteam-engine --all-targets --locked -- -D warnings`.
- [ ] **Commit:** `Test the export refusals and the oracle's org check`

### Task 8: The daemon enums on `str_enum!`

**Depends on:** Task 7 (the daemon loads the engine).

**Files:**
- Modify: `crates/tagteam-daemon/src/events.rs` (`Mode` :15, `WaitingFor` :41, `StopReason` :72)
- Modify: `crates/tagteam-daemon/src/status.rs` (`OutcomeKind` :68)

**Interfaces:** same variants, order, spellings, `ALL`, `as_str` and `parse` as today.

- [ ] **Step 1:** As Task 1 Step 1, with `tagteam_core::str_enum!` (or a `use` of it, as
  `tagteam-engine/src/event.rs` does).
- [ ] **Step 2:** Delete the eight tests the spec's §3 lists for `events.rs` and `status.rs` (report a kept pin that misses a variant, as Task 1). Keep
  `modes_waits_and_stop_reasons_are_spelled_as_d5_spells_them` and
  `outcome_kinds_are_spelled_as_status_spells_them`.
- [ ] **Step 3:** `cargo test -p tagteam-daemon --locked --lib`. Expected: pass.
- [ ] **Step 4: Revert checks.** One spelling changed per enum (four), each failing its kept pin.
- [ ] **Step 5:** `cargo clippy -p tagteam-daemon --all-targets --locked -- -D warnings`.
- [ ] **Commit:** `Declare the daemon string enums with str_enum!`

### Task 9: xtask teardown refuses a null live generation

**Depends on:** Task 5 (xtask loads `tagteam-cc`).

**Files:**
- Modify: `crates/xtask/src/compat/run.rs` (`teardown` at :792; test
  `teardown_keeps_everything_unless_the_vault_holds_the_live_generation` at :908)

**Interfaces:** none produced.

- [ ] **Step 1: Failing case.** A third case in the test: its fake `add` succeeds, the live
  credential and the vault entry are both overwritten with a wiped credential (no token), and
  `keep` is set. Expected: teardown refuses with the lineage refusal and deletes nothing.
- [ ] **Step 2:** Run it. Expected: FAIL (`null == null` passes the guard today).
- [ ] **Step 3:** Refuse also when `lineage["live"]` is null, in the guard's condition.
- [ ] **Step 4:** Run `cargo test -p xtask --locked teardown`. Expected: pass. Revert check:
  the null check removed: the third case fails.
- [ ] **Step 5:** `cargo clippy -p xtask --all-targets --locked -- -D warnings`.
- [ ] **Commit:** `Keep the compat scratch home when no live generation is known`, the test and
  the fix together, with `Bug-introduced-by: <commit>` from
  `git log -S 'lineage["live"] != lineage["vault"]' -- crates/xtask/src/compat/run.rs` (the oldest
  hit; or `unknown` with that search named).

### Task 10: CLI gap tests

**Depends on:** Task 8 (the CLI loads every crate).

**Files:**
- Modify: `crates/tagteam/src/transfer_cmd.rs` (test module at :234)
- Modify: `crates/tagteam/tests/transfer_cli.rs`
- Create: `crates/tagteam/tests/feature_graph.rs`

**Interfaces:** none produced.

- [ ] **Step 1:** `transfer_cmd.rs` unit test `publish_replaces_an_existing_file_with_a_private_one`:
  an existing 0644 file at the target; after `ExportFile` publishes, the target holds the new
  bytes with mode 0600 and the directory holds no other file. Its doc comment says it pins
  today's behaviour and does not decide whether `export` should refuse an existing file. Revert
  check: `publish` refuses an existing target before the rename.
- [ ] **Step 2:** `transfer_cli.rs`, `an_export_to_a_recipient_file_opens_with_its_key`: a file
  with a comment line, a blank line and `SSH_PK` passed as `--recipient-file`; the export opens
  with `ssh_sk()` (use `opened` and `holds`). And
  `a_recipient_file_without_a_key_or_missing_is_a_usage_error_that_leaves_nothing`: a file with
  only comments, then a missing path; each exits 2 and `left_beside` is empty. Revert check: the
  loop over `--recipient-file` paths (`src/app/commands/transfer.rs:42-48`) deleted.
- [ ] **Step 3:** `tests/feature_graph.rs`, `the_shipped_binary_is_built_without_test_features`:
  runs `env!("CARGO")` `tree --workspace -e normal,features --locked --offline` from the
  workspace root (`CARGO_MANIFEST_DIR/../..`), without `--features`, because `dist` builds the
  whole workspace and unifies its features (`tagteam-provider/Cargo.toml:20-22`), and asserts the
  output names none of the features `test-support`, `test-hooks`, `file-keychain`,
  `mock-server`, `test-doubles`, `lock-log`, `real_keychain` (match `feature "<name>"`). Revert
  check: `default = ["test-support"]` in
  `crates/tagteam/Cargo.toml`, restored before anything else runs; `git diff crates/tagteam/Cargo.toml`
  is empty afterwards. If the test cannot run reliably inside `cargo test` (a lock wait, or a
  failure offline in the sandbox that is not the sandbox), leave it out and report why
  (decision 3).
- [ ] **Step 4:** `cargo test -p tagteam --locked --features tagteam/test-support --test transfer_cli --test feature_graph`,
  `cargo test -p tagteam --locked --lib transfer_cmd`, and
  `cargo clippy -p tagteam --all-targets --locked --features tagteam/test-support -- -D warnings`.
- [ ] **Commit:** `Test export's replace, --recipient-file and the shipped feature set`

---

## After the last task (controller)

1. Full suite once, unsandboxed, redirected to a file: `cargo test --workspace --locked --no-fail-fast --features tagteam/test-support`
   and `cargo test -p tagteam-engine --locked`; sum the `test result` lines: 144 targets (143
   if decision 3 leaves `feature_graph.rs` out). Before, measured on `be8d8da6` (main after
   #76) with the branch holding only its records: 4,936 passed of 4,936, 6 ignored, 143
   targets. `cargo fmt --all --check` and the three clippy runs of `CONTRIBUTING.md`. A red run
   is fixed before the final review.
2. Run the change the way its user will: `cargo run -p tagteam -- export` with
   `--recipient-file` against a scratch home, and `tagteam doctor` there. Record the command and
   what it showed in the ledger.
3. `change-facts origin/main...test/audit-remainder`: the non-test figure against the estimate
   (about 290; above 435 the increment is split by crate, decision 6).
4. Any of decisions 1, 2, 3 or 6 met during the run is written into the spec's
   `## Decisions made without you` and committed before code is built on it; one that changes
   what gets built goes to a `spec` checkpoint review first.
5. The final `sp-architect` whole-branch review and its fix wave. This plan stays
   `In progress` until step 7.
6. The pre-merge dispatch, `xreview -C <checkout> dispatch --checkpoint pre-merge --diff origin/main...test/audit-remainder <absolute body file>`,
   then `xreview -C <checkout> collect <nonce>` in its own call; on collect's exit 7, the
   `[no Codex review]` route: `merge-state` with the stand-in review, the branch
   published to origin, and `gh pr create --draft --assignee @me --head test/audit-remainder --base main --title "[no Codex review] …" --body-file …`.
7. After the PR is open: a Status-only commit setting this plan's Status to
   `Implemented — #<PR>` and putting the PR reference on the spec's (which stays `In progress`:
   increment B remains), a whole-range `sp-architect` re-review, the branch published again,
   `merge-state` again.
8. CI on macOS and Linux polled on a background timer for at most an hour; a failure is fixed
   with a fresh review. A failure that fails the same way on `origin/main` at the same time is
   listed, not fixed (decision 8).
9. The pre-merge dispatch retried first after 2026-12-10 13:07, then hourly for at most 24
   hours; on an approval of the head, the title marker comes off and `merge-state` runs again
   (decision 7).
10. The pull request carries: every task's evidence lines; the removed-test count (25: §3's
    twelve, §4.1's four, §4.3's nine); the kept rows with their reasons
    (`every_refusal_says_what_the_value_must_be`, the only test of every key's command-line
    refusal; `the_recovery_axis_is_useful_when_both_are_spent_or_either_recovers_within_4_h` and
    `the_cooldown_reports_the_seconds_it_has_left`, as the audit said); the three untested gaps
    with their reasons (spec §5.2); and any row not acted on under decision 1.
11. Ask the driver to open increment B's line, stacked on this branch, with the wording
    inventory (`.superpowers/research/audit-remainder/wording-inventory.md`) copied in.
