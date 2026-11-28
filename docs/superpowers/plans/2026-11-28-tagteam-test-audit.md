# tagteam test audit Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status:** Implemented — https://github.com/michaelrigart/tagteam/pull/70. This plan has been run; do not run it again.

**Goal:** Fill the confirmed test gaps, replace the confirmed tests that cannot catch their bug,
and remove or merge the confirmed duplicates, with a revert check behind every change.

**Architecture:** Test code only. Each task owns a set of test files that no other task touches.
Tasks run one at a time: a revert check edits a production file for a moment, and a second task
building in the same checkout would test against that edit.

**Tech Stack:** Rust 1.100.1, cargo, the workspace's own test doubles (`FakeKeychain`,
`ScriptedHttp`, `Fx`), the `test-hooks` and `lock-log` features.

**Spec:** `docs/superpowers/specs/2026-11-28-tagteam-test-audit-design.md`. Every task reads its
sections there; the tables in §4 to §6 name each test, its survivor, what moves and the mutation.
Line numbers in the spec and here are those of commit `a0e77e95`; find a test by its line there
(`git show a0e77e95:<path>`) and then by its name.

## Global Constraints

- No production behaviour changes. After a task, `git diff` shows changes only inside test files
  and inside `#[cfg(test)]` modules of source files.
- These files are never changed in a commit, because two other open branches change them: `crates/tagteam-cc/src/{doctor,live,provider}.rs`,
  `crates/tagteam-cc/tests/{doctor,provider}.rs`, `crates/tagteam-engine/src/{lib,settings}.rs`,
  `crates/tagteam-engine/src/login/`, `crates/tagteam-engine/tests/{common/mod.rs,settings.rs}`,
  `crates/tagteam-engine/tests/login_*.rs`, `crates/tagteam-fake/src/provider.rs`,
  `crates/tagteam-fake/tests/provider.rs`,
  `crates/tagteam-provider/src/{cancel,flock,lib,process,provider}.rs`,
  `crates/tagteam/tests/config_cli.rs`, `crates/tagteam-core/src/autoswitch.rs`, `CHANGELOG.md`,
  `README.md`, `SECURITY.md`. A revert check does mutate two of them in the working tree
  (`tagteam-cc`'s `src/live.rs`, `tagteam-provider`'s `src/process.rs`) and restores them
  before anything is committed; that is the only edit they see.
- Every cargo command starts with
  `export PATH=$HOME/.rustup/toolchains/1.100.1-aarch64-apple-darwin/bin:$PATH; unset RUSTUP_TOOLCHAIN;`
  and names the manifest: `cargo test --manifest-path <checkout>/Cargo.toml -p <crate> …`. No
  `cd` chains. `cargo --version` must say 1.100.1.
- Engine tests run with `--features test-hooks` unless a step says otherwise. A new or replaced
  test that the spec calls unhooked is also run once without the feature.
- Tests that open a pty or bind a socket (`crates/tagteam/tests/tui_pty.rs`, the daemon's
  `tests/`, some `xtask` tests) fail in the sandbox with "Operation not permitted"; rerun that
  command outside it.
- No new dependency, no new feature, no new hook point, no `#[ignore]`, no `sleep` longer than
  the test it replaces used.
- New tests follow the file's own style: sentence names, the file's helpers, no comments that
  cite this plan or the audit.
- Commit messages are imperative and carry no attribution.

## The revert check

Used by every step that says "revert-check". The spec's rules 1 to 3 and 5 (§3) are its source.

1. Make the change to the tests (the new test, or the move into the survivor). Run the focused
   test: it passes.
2. Apply the mutation the spec names to the production file. One mutation at a time.
3. Run the same focused test. It must fail, and at the assertion the row is about: the new
   test's own assertion, or the moved one. Copy the failing assertion's file, line and message.
4. Undo the mutation by reversing that one edit. Never use `git checkout` or `git restore` on
   a file that also holds this task's test changes (a `mod tests` in the same source file): it
   would discard them. Then read `git diff -- <file>`: it shows nothing outside the test
   module, and nothing at all for a file the task does not own. Run the focused test again, by
   its exact name: the output must show that test ran and passed, not "0 passed".
5. Only now delete the removed test, if the row has one.
6. Append one line to `.superpowers/sdd/test-audit/evidence.md` (untracked):
   `<row> | <mutation, file:line> | <test that failed> at <file:line>: <message> | acted`.

A replacement (spec §5) is added beside the test it replaces. The old test is deleted only
after the new one has passed steps 1 to 4. A replacement asserts what spec §5 and its step say,
not what the old test asserted: the old tests of §5 never reached their rule.

When step 3 stays green, or fails at an earlier assertion than the row's, look for another
mutation of the same rule that reaches it. If none does: for a removal, leave the removed test
in place, undo the move if it adds nothing, and record the row as `not acted: <why>`. For a new
gap test, stop and report: either the test does not reach its branch or production is wrong.

Before deleting a test under spec §6, compare it with its survivor assertion by assertion. Anything the
removed test asserts and the survivor does not is moved as well, with its own revert check, or
the row is recorded as `not acted`.

A new test that fails on unmutated production code is a possible production bug. Do not change
production code. Stop the task and report the test, the failure and the code path.

## Review Focus

- A revert check that fails for the wrong reason: at an earlier assertion, or because the
  mutation does not compile. Expected: the evidence line names the moved or new assertion.
- A production file left mutated after a task. Expected: `git status` clean outside the task's
  test files.
- A mutation hidden by a second guard (the two purge guards, the two lease guards). Expected:
  the mutation the spec names, which covers both.
- A new test that depends on timing (the config lock test, the pty tests). Expected: a bounded
  wait on an observed event, never a bare pause; ten consecutive green runs.
- An unhooked test folded into `mod hooks` or a hooked file. Expected: the replacements of spec
  §5 and the second `LiveMoved` test run under a plain `cargo test -p tagteam-engine`.

---

### Task 1: `tagteam-cc` live store

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-cc/tests/live_store.rs`
- Mutated and restored: `crates/tagteam-cc/src/live.rs`, `crates/tagteam-cc/src/locks.rs`

Focused run: `cargo test -p tagteam-cc --features test-hooks --test live_store`.

- [ ] **Step 1: Gap, spec §4.1.** Add `a_failing_fallback_hook_stops_an_oauth_write_before_the_item_is_removed`
  and `a_failing_fallback_hook_stops_a_managed_key_write_before_the_item_is_removed`. Shape: put
  `b"old"` in the item, `set_fail_write(&svc, true)`, write with
  `Fallback::Allow(&mut |_: &[u8]| Err(ProviderError::Invalid("no".into())))`. Assert the result
  is that `Invalid` error; the item still holds `old`; the credentials file does not exist (for
  the managed key: `primaryApiKey` is absent from the global config); `!s.file_mode_pinned()`.
  Revert-check each with `let _ = before_fallback(&bytes);` at `live.rs:672`.
- [ ] **Step 2: Gap, spec §4.2.** Add `a_restore_that_loses_its_lock_at_the_global_config_stops_there`
  and `a_restore_that_loses_its_lock_at_a_keychain_item_stops_there`, from the setup of the test
  at `:1356`. The fence is a closure over an `AtomicUsize` that returns
  `Err(ProviderError::Lock(LockError::Compromised(..)))` on its first call only. First test:
  the config differs from the snapshot, so the first fence call is the config step; assert
  `Err(ProviderError::Lock(_))` and that config, item and file still hold their changed values.
  Second test: the config matches the snapshot, so the first call is the OAuth item; assert the
  lock error and that item and file still hold their changed values. Revert-check each by
  making its `matches!(e, ProviderError::Lock(_))` false (`live.rs:1205`, `:1279`).
- [ ] **Step 3: Rows of spec §6.2,** in this order: `:249`; `:1495` (add
  `assert!(!s.file_mode_pinned())` after the failed fallback in the test at `:500`); `:2176`
  (loop the test at `:2141` over both lock spellings; the removed test's fence probe, which
  records at every call that both lock directories exist, moves into the loop with its
  assertion over every observation, and both locks are gone after each pass. Its revert check
  must fail at the held-during-the-write assertion: use a mutation that takes the second lock
  and lets it go before the write. That mutation also makes the write itself return an error,
  so the loop inspects the probe's observations before it unwraps the write's result); `:2224` (a second-spelling row in the test at `:2072`: the first lock absent after the
  timeout, `kc.items()` unchanged). Revert-check each as the spec's table says, then delete.
- [ ] **Step 4:** Run the focused suite and `cargo clippy -p tagteam-cc --all-targets --features test-hooks -- -D warnings`. Both clean.
- [ ] **Step 5:** Commit `crates/tagteam-cc/tests/live_store.rs`: "Test the live store's fallback-hook and restore aborts; merge four duplicates".

### Task 2: engine vault

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-engine/tests/vault.rs`
- Mutated and restored: `crates/tagteam-engine/src/vault.rs`

Focused run: `cargo test -p tagteam-engine --features test-hooks --test vault`.

- [ ] **Step 1: Gap, spec §4.3.** Add `a_delete_that_cannot_verify_the_entry_is_gone_fails`:
  store a credential, `kc.set_unreadable(SERVICE, "<id>.prev", true)`, assert
  `Err(VaultError::Delete(VaultCause::Check(m)))` with `m` containing `could not verify` and the
  `.prev` key. Add `a_delete_that_leaves_the_entry_in_place_fails`: a `VaultBackend` in the test
  whose `delete` returns `Ok` and whose `read` returns `Read::Present`; assert the same variant
  with `m` containing `.prev is still present`. Revert-check each by making its arm at
  `vault.rs:291-302` fall through.
- [ ] **Step 2: Gap, spec §4.7 row 1.** Add `a_file_vault_entry_that_cannot_be_read_is_unreadable_and_is_never_overwritten`:
  a directory at `<vault>/<id>.json`; `read` is `Read::Unreadable(_)`; `store` returns
  `Err(VaultError::Unreadable(_))`. Revert-check with the non-NotFound arm of
  `FileVault::read` (`vault.rs:137`) returning `Read::Absent`.
- [ ] **Step 3: Rows `:104` and `:279`** of spec §6.1 (the 0600 assertion moves into `:118`).
  Revert-check, then delete.
- [ ] **Step 4:** Focused suite and `cargo clippy -p tagteam-engine --all-targets --features test-hooks -- -D warnings`. Clean.
- [ ] **Step 5:** Commit: "Test the vault's delete check and an unreadable file entry; merge two duplicates".

### Task 3: engine rescue

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-engine/src/rescue.rs` (its `mod tests` only),
  `crates/tagteam-engine/tests/rescue_switch.rs`
- Mutated and restored: `crates/tagteam-engine/src/rescue.rs` (outside `mod tests`)

Focused runs: `cargo test -p tagteam-engine --features test-hooks --lib rescue::` and
`--test rescue_switch`.

- [ ] **Step 1: Gap, spec §4.4.** In `mod tests`, add
  `an_unreadable_vault_with_a_rescue_pending_refuses_and_keeps_both`, from the setup of the
  failed-adoption test (`:577`) with `t.kc.set_unreadable(SERVICE, row.id.as_str(), true)` in
  place of the failed write. Assert `Err(EngineError::Unreadable(_))`; then, readable again, the
  rescue file exists and the vault still holds `rt-1`. Revert-check with
  `Read::Unreadable(_) => None` at `rescue.rs:268`.
- [ ] **Step 2: Rows `:441`, `:475`, `:497`, `:577`** of spec §6.1, with the moves it lists into
  `tests/rescue_switch.rs` (`:16`, `:64`, `:92`). For `:441`: the successor needs a
  `refreshTokenExpiresAt` different from its predecessor's, asserted on the stored account after
  the switch; if the file's fixture cannot build such a credential without editing
  `tests/common/mod.rs`, record `:441` as `not acted` and keep it. Revert-check, then delete.
- [ ] **Step 3:** Both focused runs and clippy as in Task 2. Clean.
- [ ] **Step 4:** Commit: "Test an unreadable vault with a rescue pending; move the rescue unit tests' pins into the switch tests".

### Task 4: engine active refresh

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-engine/tests/active.rs`
- Mutated and restored: `crates/tagteam-engine/src/active.rs`

Focused run: `cargo test -p tagteam-engine --features test-hooks --test active`.

- [ ] **Step 1: Gap, spec §4.5, first test.** In `mod hooks`, add
  `a_live_login_that_moves_before_the_lock_is_live_moved`: accounts a and b, a live; the hook
  `before-mutation-lock` splices b's identity into the global config; assert
  `Err(EngineError::LiveMoved)`, no token request, both vault entries unchanged. Revert-check by
  deleting the `if &row.id != lock.id()` block at `active.rs:225-227`.
- [ ] **Step 2: Gap, spec §4.5, second test.** Outside `mod hooks`, attempt
  `two_rescues_in_a_row_end_the_refresh_as_live_moved`: generation A live and in the vault,
  rescues A to B and B to C planted with the file's or `Fx`'s rescue helper, B's and C's access
  tokens expired. Assert `Err(EngineError::LiveMoved)`, C live and in the vault, no token
  request. Revert-check by changing the final `Err(EngineError::LiveMoved)` (`active.rs:273`).
  If the route does not reach line 273 (confirm with a temporary `panic!` there, removed
  afterwards), add no test and record `not acted: <what happened instead>`. Run the test once
  without `--features test-hooks`.
- [ ] **Step 3:** Focused suite and clippy. Clean.
- [ ] **Step 4:** Commit: "Test LiveMoved on the active refresh path".

### Task 5: engine collection

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-engine/tests/collect_active.rs`, `crates/tagteam-engine/tests/collect.rs`
- Mutated and restored: `crates/tagteam-engine/src/collect.rs`, `crates/tagteam-engine/src/store/usage.rs`

Focused runs: `--test collect_active`, `--test collect`, each with and without `test-hooks`.

- [ ] **Step 1: Spec §5.1.** Outside `mod hooks` in `collect_active.rs`, add
  `a_signal_as_the_live_token_is_refused_starts_no_refresh_and_records_no_failure`. An `Http`
  double wraps the scripted port, holds a clone of the fixture's cancel token
  (`fx.env.cancel`), and calls `request(libc::SIGINT)` on it when the inner reply to the usage
  request is a 401; the engine comes from `fx.engine_with_http`. The live login is a setup
  token, valid locally. Assert `Interrupted(SIGINT)`; the scripted port saw exactly one
  request, the usage GET; `usage_requests(&fx) == 1`, so the slot stays charged; the rejected
  fingerprint stamped; no `http-401` failure and no backoff in the usage state; no token
  request. Revert-check by deleting `self.interruption()?` at `collect.rs:914`. Then delete the
  tests at `:844` and `:863`. If the double cannot be built from the existing helpers, change
  nothing and record `not acted`.
- [ ] **Step 2: Spec §5.3.** Beside `collect.rs:809`, unhooked, add
  `a_second_collector_finds_the_lease_taken_and_sends_nothing`: the test reserves through
  `fx.engine.store().unwrap().reserve_usage(..)` as `common`'s `record_reading` does, without
  recording; a second engine's collection returns `Collected::Ineligible(Ineligible::Leased)`
  for the account and `usage_bearers` is empty; after `fx.clock.advance_ms(91_000)` it records.
  Revert-check with a mutation under which the second holder really takes a held lease in
  `store/usage.rs`: the early return at `:447` removed and the takeover statement's condition
  (`TAKE_LEASE_SQL`, `:56`) changed from `leases.expires_at <= ?4` to `?4 IS NOT NULL`, which
  keeps its four parameters. Skipping the two returns alone is not enough:
  the second holder would hold no lease and its send would be dropped. Then delete `:809`.
- [ ] **Step 3: Row `collect.rs:1050`** of spec §6.1: add the `usage_bearers` assertion to the
  test at `:1140`. Its revert check needs a mutation that sends a token the round should skip
  while leaving `earliest_poll_at` as it is; if none is found, record `not acted` and keep
  `:1050`.
- [ ] **Step 4:** All four focused runs and clippy. Clean.
- [ ] **Step 5:** Commit: "Replace the collection tests that could not catch their bug".

### Task 6: engine settings lock

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-engine/tests/config.rs`
- Mutated and restored: `crates/tagteam-engine/src/config.rs`

Focused run: `cargo test -p tagteam-engine --test config` with and without `test-hooks`.

- [ ] **Step 1: Spec §5.2.** Beside `:1174`, unhooked, add
  `a_writer_waits_for_the_settings_lock_and_reads_the_file_again_under_it`. For each of two
  engines' writers in turn (`autoswitch.threshold = 85.5`, `ui.color = never`): take
  `FlockGuard::try_lock` on `locks/config.lock` as the test at `:1140` does; count the entries
  for that path in the provider's lock log; start the writer on a thread; poll, for at most 5 s,
  until the count has grown; assert the thread has not finished; write a third setting into the
  file directly (a different one each turn); drop the guard; join. Each direct edit adds its one setting to the
  file as it stands and keeps the rest. After each turn, assert the writer's value and that
  turn's third setting; at the end, assert all four together: both writers' values and both
  directly written settings. Find the lock log's reader in
  `crates/tagteam-provider/src/flock.rs` (`#[cfg(feature = "lock-log")]`) and its use in the
  engine's tests.
- [ ] **Step 2:** Revert-check twice: the write made without taking the lock (the bounded wait
  fails), and the settings read moved before the lock is taken (the third setting is lost).
  Then delete `:1174`.
- [ ] **Step 3:** Run the new test ten times in a row; all green. Focused suite and clippy.
- [ ] **Step 4:** Commit: "Make the two-writers settings test depend on the lock".

### Task 7: engine safety merges

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-engine/tests/purge.rs`, `tests/unquarantine.rs`,
  `tests/switch_rollback.rs`, `tests/store.rs`, `crates/tagteam-engine/src/error.rs` (its
  `mod tests` only)
- Mutated and restored: `src/live_guard.rs`, `src/engine.rs`, `src/quarantine.rs`,
  `src/store/mod.rs`, `src/error.rs`

- [ ] **Step 1: `tests/purge.rs:1880` and `:1853`** (spec §6.1; one mutation at
  `live_guard.rs:57` serves both; `:2118` gains the second account's vault, row and marker
  assertions first).
- [ ] **Step 2: `tests/unquarantine.rs:91` and `:157`:** `:74` becomes a loop over
  `[EventSource::Cli, EventSource::Daemon]`, `:141` over `[Cli, Auto]`, each with a fresh `Fx`
  and `fx.engine_as(source)`. Mutations: `engine.rs:733` for the first, `quarantine.rs:94` for
  the second.
- [ ] **Step 3: `tests/switch_rollback.rs:540` and `:558`:** one table test,
  `a_config_broken_after_a_refused_switch_still_refuses`, rows
  (`"x = = 1\n"`, reload, asserting the reload reports one problem) and
  (the unclosed `[keychain` text, no reload). The rows start differently, as the two tests do:
  the first turns the fallback off with the file's helper that writes and reloads, as `:544`
  does; the second writes the setting directly with no reload, as `:562` does, so the engine's
  snapshot is stale. Each row builds its own `Fx`. Revert-check each row on its own: with the
  other row commented out for that run, so the first failure cannot hide the second. `:505` is
  not touched.
- [ ] **Step 4: `tests/store.rs:1670` and `:1704`:** `:444` becomes a table over the four
  `prior` texts, the text in each assertion's message.
- [ ] **Step 5: `src/error.rs:1203`.**
- [ ] **Step 6:** Revert-check every row as the spec's table says before its deletion. Focused
  runs: `--test purge`, `--test unquarantine`, `--test switch_rollback`, `--test store`,
  `--lib error::`; clippy. Clean.
- [ ] **Step 7:** Commit: "Merge duplicate purge, quarantine, rollback, journal and lock-kind tests".

### Task 8: engine unit duplicates

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-engine/src/failure.rs`, `src/tokens/reader.rs`, `src/words.rs` (their
  `mod tests` only), `crates/tagteam-engine/tests/tokens_refresh.rs`
- Mutated and restored: the same three source files outside `mod tests`

- [ ] **Step 1: `failure.rs:185`:** the test at `:122` gains an exhaustive `match` on each kind
  whose named arm asserts `NAMED.contains(&kind)`. Mutation: `Http401` in `NAMED` replaced by a
  copy of another variant.
- [ ] **Step 2: `reader.rs:479` and `:512`,** with the two moves of spec §6.1.
- [ ] **Step 3: `words.rs:1991`,** the 50% case moved into `:1839`.
- [ ] **Step 4:** Revert-check each, delete, run `--lib failure::`, `--lib tokens::reader::`,
  `--lib words::` and `--test tokens_refresh`, one invocation each; clippy. Clean.
- [ ] **Step 5:** Commit: "Remove four engine unit tests their neighbours cover".

### Task 9: provider and core

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-provider/src/security.rs`, `crates/tagteam-core/src/pace.rs`,
  `src/trust.rs`, `src/backoff.rs` (their `mod tests` only)
- Mutated and restored: the same files outside `mod tests`, and
  `crates/tagteam-provider/src/process.rs`

- [ ] **Step 1: Gap, spec §4.7, `security.rs:501`:** the tests at `:1424` and `:1431` loop over
  both positions (service, account) and over `"`, `\` and a control character, asserting an
  error and no spawn. The runner double gets one scripted non-zero reply (`rc(36)`) per case, so
  that a name that slips through does not panic on an empty script; a zero reply would lead to
  a second call. Capture the result, assert the call log is empty first, then the error. Revert-check twice: line 501 deleted; `|| c == '\\'` dropped at `:337`.
- [ ] **Step 2: Rows `security.rs:1483` and `:1571`** (spec §6.3). `:1508` and `:1810` are not
  touched, and neither is `process.rs` beyond the momentary mutation.
- [ ] **Step 3: Gap, `pace.rs:107`:** the test at `:442` gains periods `Some(0)` and
  `Some(-WEEK)`, both giving `Pace::default()`. Mutation: the guard deleted (a panic counts as
  the failure).
- [ ] **Step 4: Rows `trust.rs:93` and `backoff.rs:247`** (spec §6.5).
- [ ] **Step 5:** Run `cargo test -p tagteam-provider --features test-doubles --lib security::`
  (outside the sandbox if it reports "Operation not permitted") and
  `cargo test -p tagteam-core --lib`; clippy for both crates with `--all-targets`. Clean.
- [ ] **Step 6:** Commit: "Test name checks and a zero period; remove four covered tests".

### Task 10: daemon and xtask

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-daemon/src/daemon.rs`, `src/protocol.rs`,
  `crates/xtask/src/compat/run.rs` (their `mod tests` only)
- Mutated and restored: the same files outside `mod tests`

- [ ] **Step 1: Gap, spec §4.6.** Beside the upgrade test (`daemon.rs:668`), add
  `a_store_migrated_past_this_build_stops_the_daemon_for_a_restart`: after `Daemon::start`, raise
  `user_version` above the build's schema version through a second `rusqlite::Connection`; assert
  `serve` returns `DaemonExit::Restart` and the last event is
  `Stopping { reason: StopReason::Schema }`. Revert-check with `Schema => DaemonExit::Signal`.
- [ ] **Step 2: Row `protocol.rs:1021`** (spec §6.5): the empty-`detail` `no-switch` row joins
  `auto_lines()`, byte for byte. Revert-check: `detail` left out when empty at `protocol.rs:69`
  must fail the test at `:1252` on that row. Then delete `:1021`.
- [ ] **Step 3: Gap, spec §4.7, xtask teardown.** In `run.rs`'s tests, add
  `teardown_keeps_everything_unless_the_vault_holds_the_live_generation` with the two cases the
  spec's table describes, on `Ctx::offline`, holding `sys::serial()`. Revert-check by deleting
  the guard at `run.rs:719-725`.
- [ ] **Step 4: Spec §5.4.** Rename `a_signal_ends_the_children_then_locks_the_vault_then_lets_go_of_the_lock`
  to `a_cancelled_child_a_dropped_vault_and_a_released_run_lock_each_do_their_part`, and make its
  comment say the order is the test's own and that `run()` is not exercised.
- [ ] **Step 5:** Run `cargo test -p tagteam-daemon --features test-hooks --lib` and
  `cargo test -p xtask` (outside the sandbox where the sandbox refuses); clippy for both. Clean.
- [ ] **Step 6:** Commit: "Test the schema stop's exit and the compat teardown guard".

### Task 11: TUI

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-tui/src/update.rs`, `src/chrome.rs`, `src/screens/accounts.rs` (their
  `mod tests` only), `crates/tagteam-tui/tests/source.rs`,
  `crates/tagteam-engine/tests/tokens_view.rs`, `crates/tagteam/tests/tui_pty.rs`
- Mutated and restored: `crates/tagteam-tui/src/{update,chrome,replies,detect,input}.rs`,
  `src/daemon/words.rs`, `src/screens/accounts.rs`, `src/screens/accounts/card.rs`, `crates/tagteam-engine/src/tokens/view/mod.rs`

- [ ] **Step 1: Gap, spec §4.7, `update.rs:160-163`,** in the test at `:566`. Revert-check:
  with line 162 deleted, the "false after a refusal with an action" assertion fails.
- [ ] **Step 2: `chrome.rs:648` and `:785`** (spec §6.5): the rows named there stay, the rest
  go; remove a helper that becomes unused.
- [ ] **Step 3: `accounts.rs:2247` and `:1919`.** For `:1919` the mutation is in the TUI: the
  remedy row dropped where the card renders it, `src/screens/accounts/card.rs:214`. The
  engine's `words.rs` is not this task's to mutate.
- [ ] **Step 4: `tests/source.rs:756`,** with the unattributed drill added to engine
  `tests/tokens_view.rs:1187`.
- [ ] **Step 5: `tui_pty.rs:554`, `:683`, `:721`, `:756`.** The first two are deleted only with
  a mutation in `detect.rs` or `input.rs` that their named unit test catches; the last two
  become rows of a table in the test at `:700`. This file runs outside the sandbox:
  `cargo test -p tagteam --features tagteam/test-support --test tui_pty`.
- [ ] **Step 6:** Revert-check every row before its deletion. Run `cargo test -p tagteam-tui`,
  `cargo test -p tagteam-engine --features test-hooks --test tokens_view`, the pty file; clippy
  for `tagteam-tui` and `tagteam` with `--all-targets --features tagteam/test-support`. Clean.
- [ ] **Step 7:** Commit: "Trim the TUI's repeated header, selection and reply-filter tests".

### Task 12: finish

**Depends on:** Tasks 1 to 11.

- [ ] **Step 1:** `git diff a0e77e95 --stat`: only the files this plan names, the spec and the
  plan. Read the diff of every `src/` file: all of it inside `mod tests`.
- [ ] **Step 2:** Outside the sandbox, on Rust 1.100.1: `cargo fmt --all --check`; the three
  clippy invocations of `CONTRIBUTING.md`;
  `cargo test --workspace --locked --no-fail-fast --features tagteam/test-support`;
  `cargo test -p tagteam-engine --locked`. Record passed/total and the test count beside the
  baseline (4,808 of 4,814, 6 ignored).
- [ ] **Step 3:** `change-facts a0e77e95...HEAD`, recorded as it is. The tool counts by path, so
  test modules inside `src/` files count as code there; step 1's reading of the hunks is what
  shows that no production line changed.
- [ ] **Step 4:** The final whole-branch review, then Codex's pre-merge review, then the Draft
  pull request with the evidence table from `.superpowers/sdd/test-audit/evidence.md`.
- [ ] **Step 5:** CI on the pull request's head: the macOS and the Linux test jobs, clippy, fmt,
  `deny` and `feature-graph` all green. A red job is fixed and reviewed again.
