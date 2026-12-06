# tagteam — finishing the November 2026 test audit

**Status:** Implemented — #77 (increment A), #78 (increment B)
**Sign-off:** Michaël Rigart, 2026-12-06: "looks good, I follow your recommendations"
**Date:** 2026-12-06
**Builds on:** [`2026-11-28-tagteam-test-audit-design.md`](2026-11-28-tagteam-test-audit-design.md)
(cited as "the first audit spec"), which acted on the spot-checked part of the audit and deferred
the rest.
**Size:** about 320 lines of non-test code in two increments (§9): about 290 in increment A (the
seven enums, about 200 lines deleted and 70 added; `naming.rs`, about 15; the xtask teardown
guard, 1) and about 30 in increment B (sentences made reachable, §6.3). About 1,100 lines of test
code change. The estimate rests on reading the seven enum declarations and their tests at
`9fc025c9`, and on a read-only inventory of every sentence the tests pin as exact text (§6.1).

## Mandate

- **Goal.** Finish the November 2026 test audit without changing tagteam's behaviour: act on the
  rows the first audit spec deferred, declare the seven hand-written string enums with
  `str_enum!`, close the audit's remaining known gaps, and pin each user-facing sentence's exact
  text at one level only.
- **Done when.**
  1. Every row of the first audit spec's §7 is acted on, with its revert check in the pull
     request, or ruled on with a reason (§4).
  2. `Mode`, `WaitingFor`, `StopReason`, `OutcomeKind`, `Trigger`, `NoSwitchReason` and
     `WindowKind` are declared with `str_enum!`; none has a hand-written `as_str`, `parse` or
     `ALL`; their parse round-trip and "listed in ALL" tests are gone, and each enum keeps one test
     of its stored spelling (§3).
  3. Each user-facing sentence that tests pin at several levels has its exact text asserted only
     by its owner's tests; every other level asserts the kind, the exit code, the stream and the
     load-bearing tokens. The check of §6.4 finds no sentence of the inventory asserted in a test
     outside its owner, apart from the sites the pull request names under decisions 4 and 5 and
     the test inputs it lists.
  4. `keychain_account` refuses an empty passwd name, test-first (§5.1).
  5. Every gap of §5 has a test that fails under its mutation, or a recorded reason why not.
  6. On each increment's final commit: the full suite, `cargo fmt --all --check` and the three
     `cargo clippy` runs of `CONTRIBUTING.md` pass, totals reported as passed/total; CI is green on
     macOS and Linux. A failure that fails the same way on `origin/main` at the same time is not
     this change's (decision 8).
- **May touch.** The repository `michaelrigart/tagteam` only. Test code anywhere under
  `crates/**`. Production code only for: the seven enum declarations (`tagteam-core`
  `src/autoswitch.rs`, `src/usage.rs`; `tagteam-daemon` `src/events.rs`, `src/status.rs`);
  `tagteam-cc` `src/naming.rs`; the teardown guard in `crates/xtask/src/compat/run.rs` (§5.2);
  and making an existing sentence reachable from tests as a `pub const` or `pub fn`, with no
  wording change (§6.3). Also `CHANGELOG.md` and `docs/superpowers/{specs,plans}/`. Must not
  touch `dist-workspace.toml`, `SECURITY.md`, `Cargo.toml`, `Cargo.lock` or `.github/`.
- **Increments.** Two, A and B (§9).
- **Dependencies.** None.
- **Pre-authorised actions.** None.
- **Decisions I expect to make without you.**
  1. A row or a gap whose revert check does not fail at the moved assertion: the row is not acted
     on and its tests stay; the pull request says so (the first audit spec's rule 2).
  2. A gap test that exposes a real bug in what tagteam ships: production code is not changed.
     The gap test is left out, and the bug, with the test that shows it, is recorded here and
     parked as a scope question.
  3. A gap that needs a new hook point or anything outside `May touch` to test (for example a
     seam for the account-lock wait, §5.2), or whose test cannot run reliably inside
     `cargo test` (the `cargo tree` check of §5.2): recorded as not tested, with the reason.
  4. A non-owning pin whose sentence is the only evidence of a behaviour: it keeps the tokens
     that carry that behaviour; if no token does, the pin stays and the pull request names it.
  5. A TUI layout test whose expected row cannot be built from a production function without
     more than exposing what exists: the literal stays and the pull request names it.
  6. An increment whose real size passes its estimate by half: it is split by crate, recorded
     here.
  7. The pre-merge review cannot run while the usual reviewer is out of usage (until
     2026-12-10 13:07): each pull request opens marked `[no Codex review]`, a stand-in review
     approves it, and the review is retried first after 2026-12-10 13:07, then hourly for at
     most 24 hours.
  8. The CLI fixtures' logins expire against the real clock (§7), so `main` fails until pull
     request #76 merges: one test now, and more once the logins expire on 2026-12-11. A failure
     in an increment's suite or CI counts as known only if the same test fails the same way on
     `origin/main` run at the same time; the pull request lists them. Once #76 merges, the
     branch rebases onto `main` and its suite and CI run again.

## 1. Purpose

The audit of 2026-11-28 (`~/Code/.reviews/2026-11-28/tagteam-test-audit.md`, outside the
repository; its authors ran no test) found more missing safety tests than removable ones, and
named brittleness under rewording as the largest cost. The first audit spec acted on the
spot-checked rows and the confirmed gaps, and left out:

- the rows in files that `feat/tagteam-login` and #66 were changing (its §7); both have merged;
- the audit's action 2 (pin each sentence once) and the `str_enum!` part of its action 5;
- the audit's rated-but-unchecked safety gaps and three production questions (its §8).

This change takes those up. tagteam's behaviour does not change, except for the empty passwd name
of §5.1; the one other production fix is in the xtask development tool (§5.2).

## 2. In and out

In: §3 to §6.

Out:

- the audit's action 3 (replaying lower-level rules through the binary and the pty);
- the rest of its action 5: table-driving the variant clones and a unit table for
  `FileFallback::of`;
- every duplicate row the audit's spot-checks did not sample;
- the nine mutual pairs, except those that are pure wording pins, which §6's rule settles;
- the first audit spec's three refuted rows;
- `crates/tagteam-core/tests/simulate.rs:805` and xtask `run()`, for the first audit spec's
  reasons (its §8);
- the SQLite query-planner pins in `tagteam-engine/src/store/usage.rs` and `store/tokens.rs`. They
  are not user-facing, and their constraint lists (`account_id=? AND window>?`, `at>? AND at<?`)
  are the only evidence that a read seeks along the key rather than reading every row.

## 3. The seven enums on `str_enum!` (increment A)

`str_enum!` (`tagteam-core/src/str_enum.rs`) declares a fieldless enum with one stored spelling
per variant and writes `ALL` in declaration order, `as_str` and `parse` from that one list. Seven
enums still write the three by hand:

| Enum | Declared at `9fc025c9` |
|---|---|
| `Mode` | `tagteam-daemon/src/events.rs:15` |
| `WaitingFor` | `tagteam-daemon/src/events.rs:41` |
| `StopReason` | `tagteam-daemon/src/events.rs:72` |
| `OutcomeKind` | `tagteam-daemon/src/status.rs:68` |
| `Trigger` | `tagteam-core/src/autoswitch.rs:22` |
| `NoSwitchReason` | `tagteam-core/src/autoswitch.rs:156` |
| `WindowKind` | `tagteam-core/src/usage.rs:10` |

Each becomes a `str_enum!` invocation with the same variants, order and spellings; doc comments
move onto the invocation. The methods that are not spellings stay in their own `impl` blocks
(`Trigger::must_move`, `NoSwitchReason::outcome`, `WindowKind::has_pace`). `WindowKind` keeps its
`Hash` with an extra `#[derive(Hash)]`. Every hand-written `ALL` lists the variants in declaration
order today, so `ALL` does not change; `WindowKind` gains one.

Tests:

- **Removed:** the parse round-trip, case-sensitivity and "listed in ALL" tests, which the macro's
  own test (`str_enum.rs`) now covers for every enum: in `events.rs`
  `every_mode_parses_from_its_own_spelling`, `every_waiting_for_parses_from_its_own_spelling`,
  `every_mode_is_listed_in_all`, `every_waiting_for_is_listed_in_all`,
  `every_stop_reason_parses_from_its_own_spelling`, `every_stop_reason_is_listed_in_all`; in
  `status.rs` `every_outcome_kind_parses_from_its_own_spelling` and
  `every_outcome_kind_is_listed_in_all`; in `autoswitch.rs`
  `every_no_switch_reason_parses_from_its_own_spelling`, `every_trigger_parses_from_its_own_spelling`,
  `every_no_switch_reason_is_listed_in_all`, `every_trigger_is_listed_in_all`. These include the
  first audit spec's §7 row `autoswitch.rs:1185` and its §8 daemon rows.
- **Kept, one spelling pin per enum**, as `tagteam-engine/src/event.rs` does since its enums moved
  to the macro: `modes_waits_and_stop_reasons_are_spelled_as_d5_spells_them` (`Mode`,
  `WaitingFor`, `StopReason`), `triggers_spell_their_event_names_and_parse_back`,
  `every_no_switch_reason_is_spelled_in_kebab_case`, `kind_names_round_trip_and_unknown_names_parse_to_none`,
  and `status.rs`'s `outcome_kinds_are_spelled_as_status_spells_them` (`OutcomeKind`).
- **Revert check:** a removed test guarded agreement between three hand-written lists, which the
  macro makes impossible to break, so its evidence is that the disagreement can no longer be
  written. Each kept pin is checked by changing one spelling in its invocation and seeing it fail.

## 4. The deferred rows (increment A)

The first audit spec's §7, re-read at `9fc025c9`. The rules of its §3 apply unchanged: no evidence,
no cut; move before removing, and the survivor fails at the moved assertion; compare line by line;
a safety pin is replaced or merged, never dropped; an unhooked test is never folded into a hooked
one; the pull request carries one line of evidence per row.

Line numbers are today's; the first audit spec's are in brackets.

### 4.1 Engine settings

| Row | Action | Moves into the survivor | Mutation, and where the survivor fails |
|---|---|---|---|
| `tests/settings.rs:38` [`:38`] `the_defaults_are_the_specs_table` | removed; survivor `:1308` `every_key_reads_back_its_default_from_the_settings` | `prices.is_empty()`, and `default_provider == None`, which `value()` cannot tell from `Some("")` | `src/settings.rs:1043` a non-empty `prices`; `:1027` `default_provider: Some(ProviderId::new(""))`. Each fails at its moved line |
| `tests/settings.rs:1489` [`:1488`] | merged into `:988` `a_providers_autoswitch_table_comes_first_for_every_key` | a third fixture: a provider table that sets three of the six keys, the other three read from the global table, with no warnings | `src/settings.rs:1420-1422`, a missing key in the provider table ends the lookup instead of falling through: fails at the new fixture |
| `tests/settings.rs:1967` [`:1965`] `every_refusal_says_what_the_value_must_be` | **kept.** Each refusal today is pinned by another test, but this is the only test of every key's command-line refusal, so a key added later is covered only here | — | — |
| `tests/settings.rs:2229` [`:2228`] | removed; survivors `:1150` (shape), `:1439` (bounds), `:1342` (the refusal text), `:1308` (default), `:2043` (apply), `:230` (types), `:1710` (a provider table naming a key that is not per provider is listed unknown) | nothing | `src/settings.rs:315` `per_provider: true` fails `:1150`; `:1134` writing the history key fails `:2043`; `Int` accepting a float fails `:230` |
| `src/settings.rs:1779` [`:1692`] `each_key_applies_the_value_it_shows` | replaced: removed, and `tests/settings.rs:2043` `every_key_s_written_value_is_stored_in_the_settings_it_loads_into` made to catch what it could not | `SAMPLES`' `run.share_extra` becomes a non-empty list (today it equals the default), and the test asserts that every sample differs from its key's default | `src/settings.rs:1136`, the `ShareExtra` arm does nothing: fails at `:2043`'s read-back |

### 4.2 `tagteam-cc` and `tagteam-fake`

| Row | Action | Moves | Mutation, and where it fails |
|---|---|---|---|
| `src/provider.rs:981` [`:945`] and `tests/provider.rs:546` [`:545`], an empty live entry | the unit test asserts the refusal's message, `LIVE_NOT_FRESH`, as the guard at `src/provider.rs:153` and its doc comment intend; without the guard the empty entry is refused as unparsable instead, so today both tests pass with the guard gone. The degraded-read unit test beside it (`:970`) gets the same assertion. The integration test stays: it is the one that shows nothing is written | — | the guard deleted: the unit test fails at the message |
| `tests/provider.rs:688` [`:687`] | the loop that compares `kind_traits` with the function it calls is replaced by the literal traits of `setup_token` and the provider's `credential_kinds()`; the capability, `api_key` and `oauth` pins stay | — | `src/provider.rs:329` returns other traits for `setup_token`: fails at the new literal |
| `tests/provider.rs:769` [`:768`] `the_stages_are_taken_separately_and_released_config_first` | renamed to claim only what it checks: the credential stage does not take the config lock, and dropping the live locks releases all three. The release order is not observable without a hook | — | `lock_credentials` (`src/provider.rs:461`) also takes the config lock: fails at `!config_lock.exists()` |
| `tests/doctor.rs:765` [`:759`] | extended: the checks it loops over are first asserted to be exactly `cc.former-item` and `cc.managed-key`, so the loop cannot be empty | — | `src/doctor.rs:319` `warn` to `info`: fails at the new assertion (it passes today) |
| fake `tests/provider.rs:393` `fake_agent_usage_verdicts` | reduced to what only it checks: `{"meters":"none"}` is a bad response, `{"meters":[]}` is no windows, and one 401 line that shows the fake goes through `UsageResult::from_reply`; renamed. The verdict table is `tagteam-provider/src/provider.rs`'s unit tests (`:1314-1398`) | — | `tagteam-provider/src/provider.rs:610`, the 401 arm deleted: fails its unit test; fake `src/usage.rs:47` reads a non-array as empty: fails the kept `meters` line |

### 4.3 Core `src/autoswitch.rs`: the private-helper tests

Each helper's boundary is also tested through `decide()`, except where "Moves" says. Every merge
puts the missing case into a `decide()`-level test, and the helper test goes.

| Helper test (today) [then] | Survivor | Moves | Mutation, and where it fails |
|---|---|---|---|
| `:1356` [`:1323`] `below_the_threshold_means_usage_strictly_under_it` | `:2133` `a_proactive_landing_is_below_the_threshold_while_any_account_is` | a candidate exactly at the threshold, which is not a landing; an active account at 99.8% under a threshold of 99.9, which is below it | `src/autoswitch.rs:371`, `<` to `<=`: fails at the threshold candidate; `threshold.floor()` there: fails at the fractional case |
| `:1367` [`:1334`] `at_the_limit_is_headroom_zero_or_less` | `:2925`, `:1692` | an active account above 100%; a candidate at 99.5% (headroom exactly 0.5), which is still a target | `:376`, `<= 0.0` to `== 0.0`: fails at the first; `<= 0.5`: fails at the second |
| `:2015` [`:1969`] `a_landing_is_below_the_threshold_unless_every_account_is_above_it` | `:2133` (after the first row), `:2146`, `:2191` | nothing | as the first row; and `landing_ok`'s `every_account_above ||` dropped (`:433`): fails `:2146` and `:2191` |
| `:2023` [`:1977`] hysteresis | `:2115` | nothing. The helper's zero-hysteresis tie cannot reach `beats_by_hysteresis` through `decide()`: a proactive move needs the active account above the threshold and a landing below it, so the candidate always has more headroom | `:439`, `>=` to `>`: fails `:2115` |
| `:2033` [`:1987`] `every_account_above_…` | `:1732` `consume_first_finding_nothing_is_never_blocked` | the active account below the threshold and every candidate above it, the candidate's long window resetting sooner than the active account's (with equal resets the case passes under the mutation) | `:446`, the active account's clause dropped: fails at the new case |
| `:2082` [`:2036`] the recovery axis | `:2146` | an unknown active reset against a known candidate reset, and the reverse | `:475` and `:476` each flipped: each fails at its new case |
| `:2091` [`:2045`] the headroom axis | `:2166`, `:2484` | in `:2484`, the candidate exactly at twice the headroom plus three (95.0 for 95.1) | `:487`, `>` to `>=`: fails `:2484` |
| `:2099` [`:2053`] consume-first's sooner reset | `:1732`, `:2225` | an active account with no known reset against a known candidate | `:493` gains `\|\| matches!(…, (Some(_), None))`: fails at the new case |
| `:2107` [`:2061`] a rechecked reading is fresh for 180 s | `:2696` | a reading with no fetch time; a reading fetched 30 s in the future, which is fresh | `:498`, `is_some_and` to `is_none_or`: fails at the first; the age taken as `(0..=180).contains(now - at)`: fails at the second |

`:2050` and `:1593` stay, as the audit said.

## 5. Gaps and production questions (increment A)

### 5.1 `keychain_account` and an empty passwd name

`tagteam-cc/src/naming.rs:44` takes `$USER` when it is not empty, else the passwd name of the
effective user, and keeps the name when every byte is in `[a-zA-Z0-9._-]`. An empty passwd name
passes that test, because `all` holds over no bytes, so the Keychain account would be the empty
string. Its comment and the core spec's Appendix A.2 both say the name must match
`^[a-zA-Z0-9._-]+$`, and an empty name falls back to `claude-code-user`.

The choice moves into a private function of the two names, with the passwd lookup passed in, so a
test can give it an empty passwd name; `keychain_account` calls it with `env.user` and
`passwd::user_name`. The guard also requires a non-empty name. Test first: `$USER` unset and an
empty passwd name give `claude-code-user`. Mutation: drop the non-empty check. One `Fixed` line in
`CHANGELOG.md`.

### 5.2 The gaps, re-read at `9fc025c9`

The audit rated these as safety gaps without spot-checking them, or the first audit spec listed
them as production questions (its §8). Each new test runs against its mutation before it is
committed.

| Gap | Today | Test | Mutation |
|---|---|---|---|
| engine `src/export.rs:359-361`: an account whose live login cannot be told apart is not exported | untested | `tests/export.rs`: two accounts and a torn global config; both are skipped with "the live login cannot be told apart (", and nothing is exported | the guarded arm deleted, so `:362` (`Unreadable(_) => false`) lets the vault path export the account blind |
| engine `src/export.rs:398-400`: an account whose stored credential cannot be read is not exported | untested | `tests/export.rs`: the idle account's vault entry unreadable; its reason starts "its stored credential cannot be read (" | the arm returns no tokens, which reads as the no-token reason |
| engine `src/oracle.rs:96`: a verdict needs the org to agree as well as the email | the one test (`tests/engine_basics.rs:106`) uses an empty org on both sides | that test, extended with an identity in another org: `OtherIdentity` | the org comparison dropped |
| CLI `src/transfer_cmd.rs:85`: `ExportFile::publish` replaces an existing file | untested; the spec (core §13.3) is silent on an existing destination | `transfer_cmd.rs` unit test: an existing 0644 file is replaced, the result is 0600, and no temporary file is left. This pins today's behaviour; it does not decide whether `export` should refuse an existing file | `publish` refuses an existing target before the rename |
| CLI `export --recipient-file` | `parse_recipients` is unit-tested; no CLI test passes the flag | `tests/transfer_cli.rs`: a file with a comment, a blank line and an SSH key exports a file that key opens; a file with only comments, and a missing file, exit 2 and leave nothing beside the target | the loop over `--recipient-file` paths deleted (`src/app/commands/transfer.rs:42-48`) |
| the shipped binary is built without `test-support` | `dist` builds `tagteam`'s default features; CI's `feature-graph` job checks only `test-doubles` | a new `crates/tagteam/tests/feature_graph.rs` runs `cargo tree -e normal,features --locked --offline` on the workspace crates without `--features` and asserts no `test-support`, `test-hooks`, `file-keychain`, `mock-server`, `test-doubles`, `lock-log` or `real_keychain` feature is on. It sees only the default features and the normal graph, not a `features` key added to `dist-workspace.toml` | `default = ["test-support"]` in `crates/tagteam/Cargo.toml`, for the revert check only |
| xtask `src/compat/run.rs:792`: teardown deletes nothing unless the vault holds the live generation | a weakness its doc comment does not allow: `lineage["live"] != lineage["vault"]` passes when both are null (a wiped or missing live credential and a tokenless vault entry), and the scratch directory and credentials are deleted. A real run does not reach it today, because a real `tagteam add` already fails on such a live login and `!added.success()` refuses first | a third case in `teardown_keeps_everything_unless_the_vault_holds_the_live_generation`, its fake `add` succeeding, with both the live credential and the vault entry overwritten by a wiped credential (the fixture writes a token) and `keep` set: the lineage refusal. With `keep` set, that refusal is the assertion the mutation reaches. Fix: also refuse when `lineage["live"]` is null (one line) | the null check removed |

Three are not tested, for these reasons:

- `tagteam/tests/gate_race.rs:200`, a refresh holder stopped past every timeout, stays
  `#[ignore]`d. It is ignored only because it waits out the real 15 s `AccountLock::WAIT`, and it
  passes when run. A faster version needs a production seam for that wait, and would no longer
  prove that the lock never expires under a stopped holder.
- engine `src/switch/support.rs:261`, `fallback_save_error`, has a unit test of its message
  (`a_failed_fallback_save_names_the_credential_it_protects`). The path that would reach it inside
  a switch is not known to be reachable: the switch saves the live credential before the fallback,
  so the fallback finds it held.
- daemon `src/hosted.rs:308` and `:351` map `Upgrade` and `Schema` to `HostedEnd::Schema`. The
  `Signal` and `Schema` ends are tested (`hosted.rs:924`, `:1028`, `:1050`); `Upgrade` cannot
  happen there, because both functions watch only the schema.

## 6. One owning test per sentence (increment B)

### 6.1 What the inventory found

A read-only pass at `9fc025c9` took every production string of at least four words, searched the
test code of every crate for it, and was checked by hand. About 100 sentences, or families of one
sentence with its variable parts, are pinned as exact text at two or more levels: about 490 pin
sites in about 280 tests and 73 files, of which about 300 sites are outside the module that writes
the sentence. Most are in the TUI (`screens/accounts.rs`, `tokens/table.rs`, `autoline.rs`,
`screens/history/list.rs`, `daemon/mod.rs`) and the CLI (`src/auto.rs`, `src/render.rs`,
`tests/app.rs`, `tests/strategy_cli.rs`, `tests/doctor_cli.rs`). Seven sentences have no exact-text
test where they are written: the three activation hints and the supervisor words (`provider.rs:270-271`) of `tagteam-cc/src/provider.rs`, core
`validate.rs`'s alias rule, `words.rs`'s "No token usage in this range.", and `settings.rs`'s
invalid-TOML warning.

### 6.2 The rule

- **The owner** of a sentence is the module that writes it: `tagteam-engine/src/words.rs` for the
  sentences it builds, an error's `Display`, `tagteam-cc`'s `provider.rs` for its hints, a CLI
  `*_cmd.rs` or `render.rs` for what only the CLI writes. The owner's tests assert its exact text,
  once per branch that changes it. Where the owner has no such test, one is added.
- **Every other level** asserts what it adds: the kind or the error kind, the exit code, the
  stream, and the load-bearing tokens (the names, positions, numbers and commands the sentence
  carries). It does not repeat the sentence's connecting words.
- **A whole-row layout test** in the TUI builds its expected row by calling the production
  function that writes the words, so it still checks the columns, the width and the cut.
- **The CLI's own sentences** (pinned in a CLI unit test and again in a CLI integration test): the
  unit test owns the text; the integration test asserts the exit code, the stream and the tokens.

### 6.3 Production code

A test outside the owner may need the sentence it compares with. Where the owner already has the
text as a private constant or function, it may become `pub` (or `pub(crate)`). No sentence is
reworded and no new formatting function is written.

### 6.4 Evidence

There is no mutation to run for a wording pin. The evidence is this check, on the final commit,
and the suite:

- B's plan carries the inventory as its table: per sentence, the owner, a fixed fragment of the
  sentence (its longest run without variable parts) and the pins found at `9fc025c9`.
- For each fragment, `rg -F -n` over `crates/`, keeping only hits in test code (`tests/` and
  `#[cfg(test)]` modules) that are neither in the owner's file nor, for an owner tested only in
  its crate's integration tests, in that test file.
- No hit remains, except the sites the pull request names under decisions 4 and 5, each with its
  reason, and the sites where the sentence is a test's input rather than its expected result
  (text a fake child prints, which the test passes through), which the pull request lists. The
  check's output is in the pull request.

## 7. Verification

- Each row's and gap's revert check, on the focused test.
- On each increment's final commit, outside the sandbox (the pty and socket tests need it), with
  Rust 1.100.1: `cargo fmt --all --check`; the three `cargo clippy` invocations of
  `CONTRIBUTING.md`; `cargo test --workspace --locked --no-fail-fast --features tagteam/test-support`;
  and `cargo test -p tagteam-engine --locked`.
- Reported as passed/total, with the count before and after. Before, at `9fc025c9`: 4,935 passed
  of 4,936, 6 ignored, 143 targets. The one failure is
  `tagteam/tests/doctor_cli.rs` `the_json_shape_of_a_fixture_with_two_accounts`: the CLI fixtures'
  logins expire on 2026-12-11 against the real clock, so since 2026-12-04 doctor adds a login-expiry
  warning. Pull request #76 fixes it; this change does not touch it (decision 8).
- CI on macOS and Linux.

## 8. Changelog

Increment A adds one `Fixed` line for §5.1. The xtask teardown guard is in a development tool and
has none. The rest changes no behaviour and has no entry.

## 9. Increments

| Increment | Delivers | Non-test estimate | Why the default branch works alone |
|---|---|---|---|
| A | §3, §4, §5 | about 290 lines | The enums keep every spelling and order; the rest is tests and a fallback for an input that could not have worked. |
| B | §6 | about 30 lines | It changes tests, and only the visibility of existing sentences. |

B is stacked on A: its branch starts from A's, its review runs against A's branch, and its pull
request waits until A merges. Each increment has its own plan.

## 10. Records

The plan for A is `docs/superpowers/plans/2026-12-06-tagteam-test-audit-remainder.md`; B's plan is
written once A's pull request is open.

## Decisions made without you

1. **The spec review before sign-off ran on a stand-in reviewer.** The usual independent reviewer
   was out of usage until 2026-12-10 13:07; a second model reviewed the spec cold in its place, and
   its findings were applied before sign-off. To reverse: review the signed spec again once the
   usual reviewer is back, and amend it as a decision here.
2. **The plan review ran on a stand-in reviewer too.** The usual reviewer's plan review
   (`xr-1796580159-54cd473d`) failed on its usage limit; a second model reviewed increment A's plan
   cold in its place, and its findings were applied before execution. To reverse: review the plan
   again once the usual reviewer is back.
3. **Increment B's plan review ran on a stand-in reviewer as well.** The usual reviewer's plan
   review (`xr-1796585976-7bff554d`) failed on its usage limit; a second model reviewed increment B's
   plan cold in its place, and its findings were applied before execution. To reverse: review the
   plan again once the usual reviewer is back.
