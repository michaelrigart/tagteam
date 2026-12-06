# Test audit remainder, increment B: implementation plan

> **For agentic workers:** run under the `plan-run` skill. Steps use checkbox (`- [ ]`) syntax.
> Implementers do not commit; the controller commits each task on its own.

**Goal:** Increment B of the spec (§6): each user-facing sentence that tests pin at several levels
keeps its exact text only in its owner's tests; every other level asserts the kind, the exit code,
the stream and the load-bearing tokens.

**Architecture:** Test edits, crate by crate. The owners that lack an exact-text test get one first
(Task 1). Every other pin is then rewritten in place: a test outside the owner asserts what its level
adds, and where it needs the whole sentence (a TUI row, a line a CLI passes through) it builds it by
calling the owner's function or reading its constant, so no copy of the connecting words remains
outside the owner. Production code changes only in visibility (§6.3).

**Tech stack:** Rust 1.100.1, cargo workspace (`crates/*`).

**Status:** Implemented — #78

**Spec:** `docs/superpowers/specs/2026-12-06-tagteam-test-audit-remainder-design.md` (signed at
`80bcdf4382eab92965e9bcb6608365a972422771`), §6, and decisions 4, 5 and 6. Increment A's plan is
`2026-12-06-tagteam-test-audit-remainder.md`. Increment A merged as #77 (`e9226814`, a merge commit
over this branch's base) before execution began, so this branch is rebased onto `main` and its pull
request targets `main`; this is the spec's last increment.

## The inventory and the check

The table at the end of this plan is spec §6.4's inventory: per sentence, the owner files (where its
exact text may stay), a fixed fragment and the pins the read-only inventory found at `9fc025c9`. It
was re-verified at `25cad219` (A's head); rows with a letter prefix (`C`, `E`, `L`) are sentences
re-verification found pinned at two levels that the first inventory missed. Appendix B is the check: it reads
this plan's table, runs `rg -F -n` for each fragment over `crates/`, and prints every hit in test code
outside the row's owner files. At `25cad219` it prints 439 hits in 62 files. Run it as

```
/usr/bin/python3 -I .superpowers/research/audit-remainder/b/pin-check.py . docs/superpowers/plans/2026-12-06-tagteam-test-audit-wording-pins.md
```

(the file is Appendix B's text; copy it there if it is missing). Each task ends when the check prints
no hit in the task's files except the kinds of site Global constraints lets stay.

## Rulings made while planning

These apply the spec without changing it. Each goes into the pull request's Rulings.

1. **Scope.** The inventory's sentences, plus the sentences re-verification and the plan review
   found pinned at two levels (rows `C1`, `E1`-`E5`, `L1`-`L9`, `S1`-`S4`, 27d). A sentence pinned at
   one level only (one crate's integration tests, in one file or several) is outside done-when 3 and
   stays as it is.
2. **Status labels are read from their constants.** `words.rs`'s status labels `NEEDS_LOGIN`,
   `RATE_LIMITED`, `NOT_CHECKED` and `AHEAD` are `pub const`s pinned at several levels (rows `S1`-`S4`),
   and `login expired` is `words::login_valid`'s output for an expired login (row 27d): a test outside
   `words.rs` reads the constant or calls the function. The inventory had listed them as short tokens;
   reading the constant costs nothing and leaves the wording to its owner. A label composed with
   `words.rs`'s own clause (`rate-limited (retry 5m)`, `usage check failed (…)`) is built with the
   function that composes it (`words::usage_words`, `words::status_words`).
3. **Commands and names are tokens.** The supervisor's stop command (`claude daemon stop --any`) and
   its name (`background daemon`) are a command and a name: tokens at every level, as the inventory's
   "Repeated short tokens" says for the twelve engine pins of the command. The command gets its owner
   test (Task 1) and no check row. A whole engine sentence that embeds them (`error.rs`,
   `doctor/sessions.rs`) takes them from the provider's `words()` instead of a literal.
4. **An error's `Display` is owned by the module that declares the error.** `tagteam-engine/src/error.rs`'s
   test module already pins most `EngineError` texts; it gets the missing ones (rows 42, 43, 44, `E1`,
   `E2`), and the engine integration tests that pinned them become non-owner sites.
5. **Integration-only owners keep their file.** Where an owner module has no unit pin and exactly one
   of its crate's integration test files is the test of the operation that writes the sentence
   (strategy, transfer, import, export, settings, auto tick, doctor), that file is an owner file
   (spec §6.4). `tests/settings.rs` gets the missing settings pins (rows 48, 51); `mappings.rs`, whose
   phrases three files share, gets a test module of its own (rows 54, `E5`).
6. **Fragments.** A fragment is a fixed run of the rendered sentence (a constant counts as fixed). Where
   another production sentence writes the same run, its owner files join the row's (25h, 41, 42, 54,
   67, 76, 95, `L5`), and a hit that pins that other sentence at one level is listed as a
   collision, with that sentence's owner, not as a pin. Row 27a (`updated N ago`) and the projection words `at the limit` and `no projection` have no
   fixed run that does not also match unrelated test code: they have no check row, and their pins are
   converted all the same, and Task 4's done condition adds a regular-expression search for row 27a
   (`rg -n 'updated (<1m|[0-9][0-9smhd]*) ago' crates/tagteam-tui/src/screens/accounts.rs`).
7. **CLI-owned text stays private.** The CLI's owner modules (`render`, the `*_cmd` modules,
   `app::commands::*`, `app::context`) are private to the `tagteam` crate, so its integration tests
   cannot read their text, and making a module `pub` is more than §6.3 allows. Those tests assert
   tokens. Text owned by a library crate (`tagteam_engine::words`, an error's `Display`, the provider's
   `words()`, `tagteam_provider::env::EnvError`) is reachable and may be compared with.
8. **Size.** `change-facts` counts every line under `src/` as code, test modules included. Decision 6
   compares the spec's non-test estimate (about 30 lines; split above 45) with the lines changed
   outside `#[cfg(test)]` regions and `tests/` directories, measured by the controller after the last
   task; both figures go into the pull request.

## Global constraints

- **May touch:** test code under `crates/**`; production code only to make an existing constant or
  function `pub` or `pub(crate)` (or a module `pub(crate)` inside a library crate) so a test outside
  the owner can read it, with no wording change and no new constant or function (§6.3); this plan.
  Never `Cargo.toml`, `Cargo.lock`, `dist-workspace.toml`, `SECURITY.md`, `.github/`, `CHANGELOG.md`
  (B changes no behaviour, spec §8).
- **The owner's tests keep the exact text,** once per branch that changes it. Duplicates inside the
  owner's own tests stay.
- **Every other level asserts what it adds** (§6.2): the kind or error kind, the exit code, the stream,
  and the load-bearing tokens: names, positions, numbers, durations, paths and commands. A token may
  keep the one word that says what its number is where the number alone would be ambiguous
  (`position 2`, `pid 4242`, `retry 5m`). It does not repeat the sentence's connecting words.
- **A whole row or line** (a TUI layout golden, a CLI line that prints the engine's words) builds the
  owner's part by calling the owner's function or reading its constant (`tagteam_engine::words::*`,
  `EngineError::…to_string()`, the provider's `words()`), and keeps its own columns, padding, glyphs,
  prefixes (`tagteam: `, `warning: `) and line ends literal, so the test still checks the layout, the
  width and the cut.
- **Every argument of that call is a literal in the test** (or the test's own fixture: the event, the
  view, the account it builds): the threshold, the window text, the clock text (`Some("16:23")`), the
  `Problem` variant, the remedy. Never build an expected value with code the test is checking or any
  helper the code under test computes its arguments with (`history::list::sentence`, `autoline::when`,
  `windows_said`, `words::problem`, the card's own functions): a test built that way agrees with any
  output. Where an argument cannot be written as a literal, assert tokens instead.
- **What may stay, each reported with its reason:** a test input (text a fake child or fixture
  prints and the test passes through, such as a toast that joins a fake CLI's lines); a collision
  (ruling 6); a non-owner pin whose sentence is the only evidence of a behaviour and no token carries it
  (decision 4); a TUI row that cannot be built from a production function without more than exposing
  what exists, such as a footnote the TUI wraps (decision 5).
- **No test is deleted, renamed or skipped,** and no assertion of a kind, exit code, stream, count or
  token is dropped: read the lines your diff removes. A test whose only assertion was the sentence keeps
  an assertion of its kind and tokens.
- **Shared files and formatting.** Check formatting with `rustfmt --edition 2024 --check <your files>`;
  never run `cargo fmt` without `--check`. `crates/tagteam/tests/common/mod.rs` and the other
  `tests/common/` helpers are off-limits. A build error in a file outside your task means another
  task is mid-edit: wait a minute and retry, never touch that file.
- **Toolchain for every cargo call:** `export PATH=$HOME/.rustup/toolchains/1.100.1-aarch64-apple-darwin/bin:$PATH; unset RUSTUP_TOOLCHAIN`.
- **Implementers run the suites for what they changed and the linters, never the full suite:**
  `rustfmt --edition 2024 --check <your files>` and `cargo clippy -p <crate> --all-targets --locked -- -D warnings` (for
  `tagteam`, add `--features tagteam/test-support`). Tests that need a pty or a socket fail in the
  sandbox with "Operation not permitted": rerun those unsandboxed.
- **Each task reports:** per file, the sites rewritten and what each now asserts (one line each);
  every site left, with its kind (input, collision, decision 4, decision 5) and reason; each
  visibility change (`file:line item`); and the check's output for the task's files.

## Review focus

1. A rewritten assertion still fails when the behaviour it guarded breaks: the account, the position,
   the number, the path or the command it named is still asserted, and the stream and exit code are
   unchanged.
2. A row built from the owner's function is built from the same inputs the test feeds the code under
   test, not from a second computation that would agree with any output.
3. The only production changes are visibility; `git diff` outside test code shows nothing else.
4. Each owner test added in Task 1 asserts the whole sentence, exactly.

## Batches

| Batch | Tasks | Why together, or alone |
|---|---|---|
| 1 | 1 | every later task relies on its owner pins |
| 2 | 2 | the library crates every later crate builds on |
| 3 | 3 | the TUI's unit tests (one binary with Tasks 4 and 5); the TUI's sources are built by the CLI |
| 4 | 4 | as Task 3 |
| 5 | 5 | as Task 3 |
| 6 | 6 | the CLI's unit tests: the `tagteam` library every integration test builds |
| 7 | 7, 8, 9 | three disjoint sets of CLI integration test files, each its own test binary |

---

### Task 1: The owners' missing exact-text tests

**Depends on:** none.

**Files:**
- Modify: `crates/tagteam-core/src/validate.rs` (test module)
- Modify: `crates/tagteam-cc/src/provider.rs` (test module)
- Modify: `crates/tagteam-engine/src/error.rs` (test module)
- Modify: `crates/tagteam-engine/src/words.rs` (test module)
- Modify: `crates/tagteam-engine/src/mappings.rs` (a new `#[cfg(test)] mod tests`)
- Modify: `crates/tagteam-engine/tests/settings.rs`

**Interfaces:** none produced; later tasks rely on these pins existing.

The other owners already pin their sentences (the review re-checked each row).

- [ ] **Step 1:** `validate.rs`: `AliasError::LeadingDash`'s `Display` is exactly
  `an alias cannot start with '-'` (row 68).
- [ ] **Step 2:** `tagteam-cc` `provider.rs`: one test of Claude Code's `words()`, the three
  `after_switch_*` hints (rows 60-62) and `supervisor` and `supervisor_stop` (row `C1` and the command
  of ruling 3), each compared with its literal.
- [ ] **Step 3:** `error.rs`: one exact-text assertion each for `NeedsRelogin` (with a remedy),
  `RescuePending`, `NoSuchDisplaced`, `NoSuchAccount` and `AccountBroken` (rows 42, 43, 44, `E1`,
  `E2`), in the style of the module's existing `Display` tests.
- [ ] **Step 4:** `words.rs`: `NO_TOKEN_USAGE` is exactly `No token usage in this range.` (row 33).
- [ ] **Step 5:** `mappings.rs`: a test module asserting `MappingProblem::describe()` for every
  variant, exactly (rows 54, `E5`).
- [ ] **Step 6:** `tests/settings.rs`: `a_corrupt_file_gives_the_defaults_and_one_warning_naming_the_file`
  asserts the whole warning, `{path}: the settings file is not valid TOML; using the defaults` (row 48);
  `a_settings_error_tells_the_user_what_to_do` gains `SettingsError::UnknownProvider`'s text (row 51).
- [ ] **Step 7:** For each new assertion, change one character of its sentence in production, see it
  fail, restore; `git diff` on production files is empty afterwards. One evidence line each.
- [ ] **Step 8:** `cargo test -p tagteam-core --locked --lib validate`, `cargo test -p tagteam-cc --locked --lib provider`,
  `cargo test -p tagteam-engine --locked --lib -- error:: words:: mappings::`, `cargo test -p tagteam-engine --locked --test settings`,
  and clippy for the three crates.
- [ ] **Commit:** `Pin each sentence's exact text at its owner`

### Task 2: The library crates' non-owner pins

**Depends on:** Task 1.

**Files** (rows in brackets; the check lists each site):
- `crates/tagteam-cc/src/locks.rs` [67]; `crates/tagteam-cc/tests/live_store.rs` [63]
- `crates/tagteam-engine/src/switch/mod.rs` [61, 62]; `src/error.rs` [`C1`]; `src/doctor/sessions.rs` [`C1`, `E4`]
- `crates/tagteam-engine/tests/`: `switch.rs` [60-62], `freshen.rs` and `launch.rs` [42, 43],
  `displaced.rs` [44], `export.rs` [`E2`], `config.rs` [51], `import.rs` [68, 69], `collect_active.rs`
  [67], `auto_tick.rs` [53], `run_plan.rs` [54], `doctor.rs`, `session.rs`, `purge.rs` [`E3`, `E5`];
  and the shorter pins no fragment matches: `bootstrap.rs:496` (63), `run_plan.rs:669, 806` (`E5`),
  `doctor.rs:1615`, `session.rs:455`, `switch.rs:1707` (`delete the lock`, `E3`/`E4`)
- `crates/tagteam-daemon/src/`: `auto.rs` [47, 52], `provider_job.rs` and `daemon.rs` [48];
  `protocol.rs:2139` (`S2`: a fetch-error code a wire test passes through) is an input and stays

**Interfaces:** may make an existing item `pub(crate)` or `pub` (report it).

- [ ] **Step 1:** Rewrite each site to the rule. Guidance for the shapes here:
  - an engine error: assert the variant and its fields (`matches!(e, EngineError::NeedsRelogin { position: 1, .. })`,
    the label), or compare with the error built literally (`EngineError::RescuePending { position: 1,
    label: "a@x.co".into(), detail: "<the detail, literal>".into() }.to_string()`), so a field that
    is another sentence (a remedy, a detail) stays exact where it is pinned nowhere else;
  - `freshen.rs:212, 377, 443, 584` and `launch.rs:846` pin `switch/support.rs`'s `works_until_expiry`
    warning, a different sentence that repeats `NeedsRelogin`'s frame and is pinned at this level
    only: collisions (ruling 6), unchanged;
  - the provider's hints: `switch/mod.rs:528-529` become `assert_ne!` checks that the three hints differ
    (what lets the hint-matrix test tell its picks apart); `tests/switch.rs`' constants read the
    provider's `words()` fields;
  - another engine module's sentence inside a unit test of the engine (`doctor/sessions.rs` pinning
    `error.rs`'s `daemon_advice`): compare with the owner's function's output for the same inputs;
  - `locks.rs`: the timeout is `tagteam-provider`'s `TimedOut`; assert the error kind, its path and its
    hint (`CONFIG_HINT` is `locks.rs`'s own text and stays exact there);
  - the daemon's copies of engine warnings (47, 48, 52): assert the event kind and the tokens (key,
    bounds, path, app name).
- [ ] **Step 2:** Run the check; no hit remains in these files except reported sites.
- [ ] **Step 3:** `cargo test -p tagteam-cc --locked`, `cargo test -p tagteam-engine --locked`,
  `cargo test -p tagteam-daemon --locked --lib`, and clippy for the three crates.
- [ ] **Commit:** `Assert kinds and tokens where the library crates pinned another module's words`

### Task 3: The TUI's auto line, history and sources

**Depends on:** Task 1.

**Files:** `crates/tagteam-tui/src/`: `autoline.rs` [1-5, 7, 8, 10, `S1`], `daemon/mod.rs` [1], `chrome.rs`
[10, 76, `S1`, `S2`], `screens/history/list.rs` [3, 10-14, `S1`], `screens/history.rs` [9a], `actions.rs` [27b, 62, 76],
`runtime.rs` [76], `source.rs` [`E1`]; `actions.rs`'s rate-limit toasts [`S2`] build the label from
`words::RATE_LIMITED`; `crates/tagteam-tui/tests/source.rs` [`E1`].

**Interfaces:** may make an existing TUI item `pub(crate)` (report it).

- [ ] **Step 1:** Rewrite each site to the rule. The auto line's rows build their sentence with
  `tagteam_engine::words::no_switch` (a `NoSwitchFacts` of literals: threshold, window text, clock
  text) or `words::event(&e, Some("16:23"))`; `autoline.rs`'s `(reason, detail, sentence)` table builds
  its third column the same way. History rows build their words with `words::event` and literal
  arguments, and keep the marker, time, glyph and the cut literal; the two all-exhausted tests
  (`list.rs` around 483 and 507) keep their clock text (`16:23`, `Wed 14:13`) as literal arguments, and
  their row finders (`contains("near its limit")`, around 497 and 519) use the built sentence. A row
  whose cut cannot be produced from the built sentence stays (decision 5). Status labels in the chrome
  strip read `words::NEEDS_LOGIN` and `words::RATE_LIMITED`. `daemon/mod.rs`'s tests are about the
  window mark; their no-switch sentence is built the same way. The toasts that join a fake CLI's lines
  (`actions.rs`, `runtime.rs`, `chrome.rs:1971`) are inputs and stay. `source.rs`: an engine error's
  message keeps its kind and is compared with the error's `Display`.
- [ ] **Step 2:** Run the check; no hit remains in these files except reported sites.
- [ ] **Step 3:** `cargo test -p tagteam-tui --locked --lib` and `--test source`; clippy for the crate.
- [ ] **Commit:** `Build the TUI's auto line and history rows from the engine's words`

### Task 4: The TUI's Accounts screen

**Depends on:** Task 3 (the same test binary).

**Files:** `crates/tagteam-tui/src/screens/accounts.rs` [11/15-21, 25b, 26, 27b, 27c, 76];
`crates/tagteam-tui/src/screens/accounts/card.rs` [25b, 25f, 26]. Also row 27a's pins (`updated N
ago`; no check row): `accounts.rs` around today's lines 647, 1178-1213, 1421, 1477, 1492, 1632-1715,
1801-1806, 3684; the status labels (`S1`-`S3`, 27d); and `accounts.rs:4183` (`press L to log in to`,
a shorter pin of row 16).

**Interfaces:** none.

- [ ] **Step 1:** Rewrite each site to the rule. A card row builds its words with the functions the
  card calls (`words::problem_sentence`, `words::remedy`, `words::updated`, `words::login_valid`,
  `words::next_update`, `words::projection_clause`, `words::expected_words`, `words::usage_words`) from
  the same view and clock the test renders, and keeps the card's own columns, glyphs and the
  `{rate}%/h · ` join (the TUI's, `card.rs:543`; its pins in `accounts.rs` are collisions) literal.
  Every argument is a literal: `Problem::NeedsLogin`, never `words::problem(v)`; the age, expiry and
  next-update times the test sets. `accounts.rs`'s test module needs `use tagteam_engine::words;`.
  The width tests that use a switch toast as arbitrary text (`accounts.rs` around 1950, 2058, 4237) are
  inputs and stay; the layout check around 1984 that looks for that toast keeps the account name as its
  token.
- [ ] **Step 2:** Run the check, and row 27a's search (ruling 6); no hit remains in these files except
  reported sites.
- [ ] **Step 3:** `cargo test -p tagteam-tui --locked --lib screens::accounts`; clippy for the crate.
- [ ] **Commit:** `Build the Accounts screen's expected rows from the engine's words`

### Task 5: The TUI's Tokens screen

**Depends on:** Task 4 (the same test binary).

**Files:** `crates/tagteam-tui/src/screens/tokens/table.rs` [28-33].

- [ ] **Step 1:** Rewrite each site to the rule. The notes block builds only the words, with
  `words::token_footnotes(&report, "≥", true)` (mark and flag literal), `words::skipped_transcript_lines`,
  `words::unreadable_transcripts` and `words::NO_TOKEN_USAGE` from the report the test builds, and
  keeps the TUI's mark, indent and order literal. A footnote the TUI wraps across rows is never
  wrapped with `view::wrap` or any screen code: either its wrapped rows stay literal (decision 5), or
  the test asserts that the rows, joined back, equal the built sentence, and keeps the break positions
  or row widths literal.
- [ ] **Step 2:** Run the check; no hit remains in this file except reported sites.
- [ ] **Step 3:** `cargo test -p tagteam-tui --locked --lib screens::tokens`; clippy for the crate.
- [ ] **Commit:** `Build the Tokens screen's notes from the engine's words`

### Task 6: The CLI's unit tests

**Depends on:** Task 1.

**Files:** `crates/tagteam/src/`: `auto.rs` [1-6, 9a, 9b], `daemon_cmd.rs` [1], `render.rs` [21-24, 34,
`E5`, `S1`-`S4`], `history.rs` [25a, 25b, 25f, 25h], `tokens_cmd.rs` [31].

- [ ] **Step 1:** Rewrite each site to the rule. These tests own the CLI's line formats (`t+0  #2 …`,
  the usage table's columns, `warning: `) and keep them literal; the engine's part of each line is built
  with `tagteam_engine::words` (`no_switch`, `trigger`, `usage_words`, `status_words`,
  `projection_text`, `unreadable_transcripts`, the label constants) or `MappingProblem::describe()`,
  every argument a literal (the threshold and window text, not `windows_said`).
  `render.rs`'s strategy-reason fixture (row 34, around today's line 959) is an input and stays.
- [ ] **Step 2:** Run the check; no hit remains in these files except reported sites.
- [ ] **Step 3:** `cargo test -p tagteam --locked --features tagteam/test-support --lib -- auto:: daemon_cmd:: render:: history:: tokens_cmd::`
  and clippy for `tagteam` with `test-support`.
- [ ] **Commit:** `Build the engine's words in the CLI's unit tests from the engine`

### Task 7: The CLI's integration tests: app, status and the TUI host

**Depends on:** Task 1.

**Files:** `crates/tagteam/tests/`: `app.rs` [21, 38, 44, 60, 61, 76-79, 87a, 88a-c, 90a, 90b, 99, 100,
`E1`, `L2`, `L4`, `L5`], `cli.rs` [42, 43, 45, 46, `L2`], `tui_host.rs` [46, 60, 68, 76], `tui_cli.rs`
[78], `tui_pty.rs` [73-76], `home_cli.rs` [64-66], `run_shell_cli.rs` [77, `L1`, `L2`], `usage_cli.rs`
[22-24, `L2`, `S2`, `S4`], `logging.rs` [`L9`], `cli.rs` [`S1`]; and `run_cli.rs:1008` (`names no
account`, a shorter pin of `E5`: `MappingProblem::NoAccount.describe()`).

- [ ] **Step 1:** Rewrite each site to the rule. Exit codes and streams stay exact. A CLI-owned sentence
  (ruling 7) becomes its tokens; a library-owned one may be built from its owner (the hint from
  `tagteam_cc`'s `words()`, an `EngineError`'s or `EnvError`'s `Display`, `tagteam_engine::words`), so
  a line such as `tagteam: <error>\n` or `Switched to … (position 1).\n<hint>\n` keeps its prefix, its
  tokens and its line ends. `app.rs:447` (the engine's own `Switched to {}` message in a JSON reply) is
  a collision (ruling 6). The pty tests (`tui_pty.rs`) that look for a sentence on screen keep a token
  that carries it, or stay under decision 4.
- [ ] **Step 2:** Run the check; no hit remains in these files except reported sites.
- [ ] **Step 3:** `cargo test -p tagteam --locked --features tagteam/test-support --test app --test cli --test tui_host --test tui_cli --test home_cli --test run_shell_cli --test usage_cli --test logging --test run_cli`,
  and `--test tui_pty` unsandboxed; clippy for `tagteam` with `test-support`.
- [ ] **Commit:** `Assert tokens in the CLI's app, status and TUI-host tests`

### Task 8: The CLI's integration tests: auto, daemon, strategy, doctor and config

**Depends on:** Task 1.

**Files:** `crates/tagteam/tests/`: `auto_cli.rs` [1, 3, 9a, 80a-d], `daemon_cli.rs` [1, 70a, `L3`],
`daemon_in_process.rs` [`L3`], `daemon_procs.rs` [70a, 85], `daemon_service_cli.rs` [71, 72, 91-96d],
`strategy_cli.rs` [34-37, 60, 76], `doctor_cli.rs` [55-59, 95], `config_cli.rs` [48-51, 84], `map_cli.rs`
[54, `E5`, `L7`].

- [ ] **Step 1:** Rewrite each site to the rule, as Task 7. A JSON reply keeps its other fields exact
  and asserts its `message` by its tokens. `strategy_cli.rs:86` (the engine's `Switched to {}`) is a
  collision; `doctor_cli.rs`'s check rows keep `id`, `status` and `fix` exact. A `wait_for_output`
  condition waits for a token (a pid, a name) where one identifies the moment; otherwise it stays under
  decision 4. `map_cli.rs`'s `it still names more than one account` is the CLI's own sentence (unit-pinned
  in `app/commands/mappings.rs`): tokens here.
- [ ] **Step 2:** Run the check; no hit remains in these files except reported sites.
- [ ] **Step 3:** `cargo test -p tagteam --locked --features tagteam/test-support` with `--test` for each
  file (the daemon and socket tests unsandboxed); clippy for `tagteam` with `test-support`.
- [ ] **Commit:** `Assert tokens in the CLI's auto, daemon, strategy, doctor and config tests`

### Task 9: The CLI's integration tests: tokens, history, transfer, displaced and purge

**Depends on:** Task 1.

**Files:** `crates/tagteam/tests/`: `tokens_cli.rs` [28, 29, 32a, 32b, 33, 97, 98, `E1`, `L6`],
`history.rs` [25a, 25b, 25h, 83, `L8`], `transfer_cli.rs` [39-41, `E2`], `displaced_cli.rs` [44, 86, `L4`,
`L5`], `purge_cli.rs` [46, 90a, 90b].

- [ ] **Step 1:** Rewrite each site to the rule, as Task 7. The token report's footnotes are asserted by
  their tokens (the model name, the count, the date, the `*` mark), because the test does not hold the
  report the CLI built.
- [ ] **Step 2:** Run the check; no hit remains in these files except reported sites.
- [ ] **Step 3:** `cargo test -p tagteam --locked --features tagteam/test-support --test tokens_cli --test history --test transfer_cli --test displaced_cli --test purge_cli`;
  clippy for `tagteam` with `test-support`.
- [ ] **Commit:** `Assert tokens in the CLI's tokens, history, transfer, displaced and purge tests`

---

## After the last task (controller)

1. The check over the whole tree; its output goes into the pull request, each remaining hit with its
   kind and reason.
2. Full suite once, unsandboxed, redirected to a file: `cargo test --workspace --locked --no-fail-fast --features tagteam/test-support`
   and `cargo test -p tagteam-engine --locked`; sum the `test result` lines. Before, on `25cad219`:
   4918 passed of 4918, 6 ignored, 144 targets; after: the same targets, plus the tests Task 1 adds.
   `cargo fmt --all --check` and the three clippy runs of `CONTRIBUTING.md`. A red run is fixed before the
   final review.
3. Size: `change-facts origin/main...test/audit-wording-pins`, and the production lines
   (ruling 8) against the estimate of about 30 (decision 6 above 45).
4. A decision of the spec's list met during the run (4, 5, 6) is recorded as the spec says; one that
   changes what gets built goes into the spec's `## Decisions made without you` and to a `spec`
   checkpoint review before code is built on it.
5. The final `sp-architect` whole-branch review against `origin/main` (rebased onto its latest tip
   first if it moved), and its fix wave.
6. The pre-merge dispatch, `xreview -C <checkout> dispatch --checkpoint pre-merge --diff origin/main...test/audit-wording-pins <absolute body file>`,
   then `collect` in its own call. On exit 7 (out of usage), the `[no Codex review]` route:
   `merge-state` with the stand-in review, the branch published,
   `gh pr create --draft --assignee @me --head test/audit-wording-pins --base main --title "[no Codex review] …" --body-file …`.
7. After the pull request opens: a Status-only commit setting this plan's Status to `Implemented — #<PR>`
   and the spec's to `Implemented — #77 (increment A), #<PR> (increment B)`, a whole-range re-review,
   the branch published again, `merge-state` again.
8. CI polled on a background timer for at most an hour; a failure is fixed with a fresh review, unless it
   fails the same way on `origin/main` at the same time (decision 8).
9. Decision 7: the pre-merge review retried first after 2026-12-10 13:07 (one background timer until
    then), then hourly for at most 24 hours; on an approval of the head, the title marker comes off and
    `merge-state` runs again.

## Appendix A: the inventory

`Owner files` and `Fragment` are what the check reads (paths relative to `crates/`). `Pins at 9fc025c9`
is the first inventory's count by level (`eU`/`eI` engine unit/integration, `cU`/`cI` CLI
unit/integration, TUI, daemon, cc); rows marked `(added)` were found at `25cad219`.

| # | Sentence | Owner files | Fragment | Pins at `9fc025c9` (inventory) |
|---|---|---|---|---|
| 1 | no switch needed (…) | `tagteam-engine/src/words.rs` | `no switch needed (` | cU auto.rs ×5, daemon_cmd.rs; cI auto_cli.rs ×2, daemon_cli.rs ×2; TUI autoline.rs ×3, daemon/mod.rs ×7 |
| 2 | waiting [N] after the last switch | `tagteam-engine/src/words.rs` | `after the last switch` | cU auto.rs; TUI autoline.rs ×7 |
| 3 | every account is near its limit | `tagteam-engine/src/words.rs` | `every account is near its limit` | cU auto.rs ×3; cI auto_cli.rs; TUI autoline.rs ×3, history/list.rs ×2 |
| 4 | can't read the account in use | `tagteam-engine/src/words.rs` | `can't read the account in use` | cU auto.rs ×2; TUI autoline.rs |
| 5 | {app} isn't logged in | `tagteam-engine/src/words.rs` | `isn't logged in` | cU auto.rs ×3; TUI autoline.rs ×2 |
| 6 | every account is above T, and none is far enough ahead to switch to | `tagteam-engine/src/words.rs` | `and none is far enough ahead to switch to` | cU auto.rs |
| 7 | no other account has enough headroom | `tagteam-engine/src/words.rs` | `no other account has enough headroom` | TUI autoline.rs |
| 8 | auto already runs in another process | `tagteam-engine/src/words.rs` | `auto already runs in another process` | TUI autoline.rs |
| 9a | trigger: before it reached the limit | `tagteam-engine/src/words.rs` | `before it reached the limit` | cU auto.rs ×2; cI auto_cli.rs ×2; TUI screens/history.rs |
| 9b | trigger: at the limit | `tagteam-engine/src/words.rs` | `(at the limit)` | (found at `25cad219`: cU auto.rs) |
| 9c | trigger: its usage couldn't be read | `tagteam-engine/src/words.rs` | `its usage couldn't be read` | — |
| 9d | trigger: to use up the account that resets first | `tagteam-engine/src/words.rs` | `to use up the account that resets first` | — |
| 10 | auto switched A → B · … | `tagteam-engine/src/words.rs` | `auto switched ` | TUI autoline.rs (const SWITCHED), chrome.rs, history/list.rs ×3 |
| 11, 15 | X needs a new login · its stored login was refused (…); Needs a new login: its stored login was refused (…) | `tagteam-engine/src/words.rs` | `its stored login was refused` | TUI history/list.rs ×2, autoline.rs; accounts.rs ×7 |
| 12 | X works again | `tagteam-engine/src/words.rs` | `works again` | TUI history/list.rs ×2 |
| 13 | auto couldn't switch to X | `tagteam-engine/src/words.rs` | `auto couldn't switch` | TUI history/list.rs |
| 14 | you switched A → B | `tagteam-engine/src/words.rs` | `you switched ` | TUI history/list.rs |
| 16 | Select it, then press L to log in to {app} as {email}. | `tagteam-engine/src/words.rs` | `Select it, then press L to log in to` | TUI accounts.rs ×6 |
| 17 | Rate-limited: the usage check was turned away for now. | `tagteam-engine/src/words.rs` | `the usage check was turned away for now` | TUI accounts.rs ×4 |
| 18 | tagteam tries again in N. | `tagteam-engine/src/words.rs` | `tagteam tries again in` | TUI accounts.rs ×3 |
| 19 | Old reading: too old to pick the best account by. | `tagteam-engine/src/words.rs` | `too old to pick the best account by` | TUI accounts.rs ×2 |
| 20 | tagteam checks it within N. | `tagteam-engine/src/words.rs` | `tagteam checks it within` | TUI accounts.rs ×2 |
| 21 | usage check failed (…) | `tagteam-engine/src/words.rs` | `usage check failed (` | cU render.rs ×4; cI app.rs ×9 |
| 22 | rate-limited (retry N) | `tagteam-engine/src/words.rs` | `rate-limited (retry` | cU render.rs; cI usage_cli.rs |
| 23 | paused to stay within the request budget | `tagteam-engine/src/words.rs` | `paused to stay within the request budget` | cU render.rs; cI usage_cli.rs |
| 24 | can't read the Keychain (retry N) | `tagteam-engine/src/words.rs` | `can't read the Keychain (retry` | cU render.rs; cI usage_cli.rs |
| 25a | lasts until it resets | `tagteam-engine/src/words.rs` | `lasts until it resets` | cU history.rs; cI history.rs |
| 25b | full in D | `tagteam-engine/src/words.rs` | `· full in ` | cU history.rs; cI history.rs ×2; TUI accounts.rs ×6, card.rs ×4 |
| 25c | should have been full D ago | `tagteam-engine/src/words.rs` | `should have been full` | — |
| 25d | won't fill within a year | `tagteam-engine/src/words.rs` | `won't fill within a year` | — |
| 25f | not enough data yet | `tagteam-engine/src/words.rs` | `not enough data yet` | cU history.rs; TUI card.rs |
| 25h | {rate}%/h · {clause} | `tagteam-engine/src/words.rs`, `tagteam-tui/src/screens/accounts/card.rs` | `%/h · ` | cU history.rs ×2; cI history.rs ×2 |
| 26 | N% expected by now | `tagteam-engine/src/words.rs` | `% expected by now` | TUI accounts.rs ×3, card.rs ×2 |
| 27b | next update in N | `tagteam-engine/src/words.rs` | `next update in ` | TUI accounts.rs ×5, actions.rs |
| 27c | login valid N more | `tagteam-engine/src/words.rs` | `login valid ` | TUI accounts.rs ×7 |
| 28 | No price for M: counted without cost (…) | `tagteam-engine/src/words.rs` | `: counted without cost (` | cI tokens_cli.rs; TUI tokens/table.rs ×7 |
| 29 | at least: N subagent response(s) is/are still being counted | `tagteam-engine/src/words.rs` | `subagent response` | cI tokens_cli.rs; TUI tokens/table.rs ×5 |
| 30 | N transcript lines could not be read, so these totals may be low. | `tagteam-engine/src/words.rs` | `could not be read, so these totals may be low.` | TUI tokens/table.rs ×4 |
| 31 | N transcript files could not be read; the next refresh tries again | `tagteam-engine/src/words.rs` | `could not be read; the next refresh tries again` | cU tokens_cmd.rs; TUI tokens/table.rs ×4 |
| 32a | $ what this would cost on the API at list prices of D; not your bill | `tagteam-engine/src/words.rs` | `what this would cost on the API at list prices of` | cI tokens_cli.rs; TUI tokens/table.rs ×8 |
| 32b | …, with config.toml's for M; not your bill | `tagteam-engine/src/words.rs` | `, with config.toml's for` | (inside row 32a's pins) |
| 33 | No token usage in this range. | `tagteam-engine/src/words.rs` | `No token usage in this range.` | cI tokens_cli.rs; TUI tokens/table.rs ×4 |
| 34 | every candidate is at its limit: … | `tagteam-engine/src/switch/select.rs`, `tagteam-engine/tests/strategy.rs` | `every candidate is at its limit:` | cI strategy_cli.rs; cU render.rs |
| 35 | X already has the most headroom (…) | `tagteam-engine/src/switch/select.rs`, `tagteam-engine/tests/strategy.rs` | `already has the most headroom (` | cI strategy_cli.rs ×2 |
| 36 | no candidate has a usage reading recent enough to rank by | `tagteam-engine/src/switch/mod.rs`, `tagteam-engine/tests/strategy.rs` | `no candidate has a usage reading recent enough to rank by` | cI strategy_cli.rs |
| 37 | skipped X (position N): at its limit (…) | `tagteam-engine/src/switch/select.rs`, `tagteam-engine/tests/strategy.rs` | `): at its limit (` | cI strategy_cli.rs |
| 38 | the passphrase is wrong, or the file is damaged | `tagteam-engine/src/transfer.rs`, `tagteam-engine/tests/transfer.rs` | `the passphrase is wrong, or the file is damaged` | cI app.rs |
| 39 | a recipient must be an age1… or ssh-ed25519 public key | `tagteam-engine/src/transfer.rs`, `tagteam-engine/tests/transfer.rs` | `a recipient must be an age1… or ssh-ed25519 public key` | cI transfer_cli.rs |
| 40 | already stored; pass --force to replace it | `tagteam-engine/src/import.rs`, `tagteam-engine/tests/import.rs` | `already stored; pass --force to replace it` | cI transfer_cli.rs |
| 41 | it has no stored credential | `tagteam-engine/src/export.rs`, `tagteam-engine/tests/export.rs`, `tagteam-engine/src/switch/select.rs`, `tagteam-engine/src/switch/plan.rs`, `tagteam-engine/tests/switch.rs` | `it has no stored credential` | cI transfer_cli.rs ×2 |
| 42 | X (position N) needs a new login: its stored refresh token can no longer be used; … | `tagteam-engine/src/error.rs`, `tagteam-engine/src/switch/support.rs` | `) needs a new login: its stored refresh token can no longer be used;` | eI freshen.rs, launch.rs; cI cli.rs |
| 43 | X (position N) has a refreshed token that is not in the vault yet: …; retry once the vault can be written | `tagteam-engine/src/error.rs` | `) has a refreshed token that is not in the vault yet:` | eI launch.rs ×3, freshen.rs, export.rs; cI cli.rs ×2 |
| 44 | no displaced credential matches … | `tagteam-engine/src/error.rs` | `no displaced credential matches` | eI displaced.rs; cI displaced_cli.rs ×2, app.rs |
| 45 | there is no live login to add; log in with … first | `tagteam-engine/src/error.rs` | `there is no live login to add; log in with` | cI cli.rs |
| 46 | the live login's files are inside what this would delete, since the environment names it/them; … | `tagteam-engine/src/error.rs` | `the live login's files are inside what this would delete, since the environment names` | cI cli.rs, purge_cli.rs, tui_host.rs |
| 47 | `autoswitch.interval_seconds` must be a whole number of seconds from 15 to 3600 | `tagteam-engine/src/settings.rs`, `tagteam-engine/tests/settings.rs` | `must be a whole number` | daemon auto.rs ×2 |
| 48 | {path}: the settings file is not valid TOML; using the defaults | `tagteam-engine/src/settings.rs`, `tagteam-engine/tests/settings.rs` | `the settings file is not valid TOML; using the defaults` | daemon provider_job.rs ×2, daemon.rs; cI config_cli.rs |
| 49 | `{key}` is the same for every provider, so no provider table can set it; … | `tagteam-engine/src/settings.rs`, `tagteam-engine/tests/settings.rs` | `is the same for every provider, so no provider table can set it; name it without` | cI config_cli.rs |
| 50 | … name different providers; give only one of them | `tagteam-engine/src/settings.rs`, `tagteam-engine/tests/settings.rs` | `name different providers; give only one of them` | cI config_cli.rs |
| 51 | unknown provider …; name one this build has, such as … | `tagteam-engine/src/settings.rs`, `tagteam-engine/tests/settings.rs` | `name one this build has, such as` | eI config.rs; cI config_cli.rs |
| 52 | {app} has no long usage window to rank by, so consume-first runs best | `tagteam-engine/src/auto.rs`, `tagteam-engine/tests/auto_tick.rs` | `has no long usage window to rank by, so consume-first runs best` | daemon auto.rs |
| 53 | its refreshed token is in rescue/, not yet in the vault | `tagteam-engine/src/switch/freshen.rs` | `its refreshed token is in rescue/, not yet in the vault` | eI auto_tick.rs |
| 54 | names more than one account | `tagteam-engine/src/mappings.rs`, `tagteam/src/app/commands/mappings.rs` | `names more than one account` | eI run_plan.rs; cI map_cli.rs; cU app/commands/mappings.rs ×3 |
| 55 | the daemon is not running | `tagteam-engine/src/doctor/daemon.rs`, `tagteam-engine/tests/doctor.rs` | `the daemon is not running` | cI doctor_cli.rs |
| 56 | the daemon's {noun} is not installed (…) | `tagteam-engine/src/doctor/daemon.rs`, `tagteam-engine/tests/doctor.rs` | `is not installed (` | cI doctor_cli.rs |
| 57 | no daemon runs, and none left a socket behind | `tagteam-engine/src/doctor/daemon.rs`, `tagteam-engine/tests/doctor.rs` | `no daemon runs, and none left a socket behind` | cI doctor_cli.rs |
| 58 | …, but whether it is loaded cannot be told: … | `tagteam-engine/src/doctor/daemon.rs`, `tagteam-engine/tests/doctor.rs` | `, but whether it is loaded cannot be told:` | cI doctor_cli.rs |
| 59 | … differently from this environment, so the daemon may use another store, home, proxy or log level | `tagteam-engine/src/doctor/daemon.rs`, `tagteam-engine/tests/doctor.rs` | `differently from this environment, so the daemon may use another store, home, proxy or log level` | cI doctor_cli.rs |
| E1 | no account matches … | `tagteam-engine/src/error.rs` | `no account matches` | (added) |
| E2 | position N cannot be exported: … | `tagteam-engine/src/error.rs` | `cannot be exported:` | (added) |
| E3 | …; if nothing runs as {app} for that profile, delete the lock | `tagteam-engine/src/error.rs` | `for that profile, delete the lock` | (added) |
| E4 | stop it with …; if nothing is running at that pid, delete … | `tagteam-engine/src/error.rs` | `; if nothing is running at that pid, delete` | (added) |
| E5 | names no account here | `tagteam-engine/src/mappings.rs` | `names no account here` | (added) |
| 60 | Claude Code picks this up within about 30 s; restart it to apply now. | `tagteam-cc/src/provider.rs` | `Claude Code picks this up within about 30 s; restart it to apply now.` | eI switch.rs; cI app.rs ×2, strategy_cli.rs, tui_host.rs |
| 61 | Active on your next message. | `tagteam-cc/src/provider.rs` | `Active on your next message.` | eU switch/mod.rs; eI switch.rs; cI app.rs |
| 62 | Restart Claude Code to apply. | `tagteam-cc/src/provider.rs` | `Restart Claude Code to apply.` | eU switch/mod.rs; eI switch.rs |
| C1 | a Claude Code background daemon | `tagteam-cc/src/provider.rs` | `a Claude Code background daemon` | (spec §6.1) |
| 63 | the Keychain item … could not be verified gone, so … may still read it | `tagteam-provider/src/provider.rs` | `could not be verified gone, so` | cc tests/live_store.rs |
| 64 | HOME is not set; … | `tagteam-provider/src/env.rs` | `HOME is not set; set it to the absolute path of your home directory` | cI home_cli.rs |
| 65 | HOME is empty; … | `tagteam-provider/src/env.rs` | `HOME is empty; set it to the absolute path of your home directory` | cI home_cli.rs |
| 66 | HOME is …, which is not an absolute path; … | `tagteam-provider/src/env.rs` | `which is not an absolute path; set it to the absolute path of your home directory` | cI home_cli.rs |
| 67 | timed out waiting for the lock … | `tagteam-provider/src/mkdir_lock.rs`, `tagteam-engine/src/error.rs` | `timed out waiting for the lock` | cc locks.rs ×2; eI collect_active.rs |
| 68 | an alias cannot start with '-' | `tagteam-core/src/validate.rs` | `an alias cannot start with '-'` | eI import.rs; cI tui_host.rs |
| 69 | the identity's email is not a valid email address | `tagteam-cc/src/shape.rs`, `tagteam-cc/tests/transfer.rs` | `the identity's email is not a valid email address` | eI import.rs |
| 70a | a daemon already runs (pid N); waiting for it to stop | `tagteam-daemon/src/daemon.rs` | `); waiting for it to stop` | cI daemon_cli.rs, daemon_procs.rs ×2 |
| 70b | a daemon already runs in another process; waiting for it to stop | `tagteam-daemon/src/daemon.rs` | `a daemon already runs in another process; waiting for it to stop` | — |
| 71 | lingering is off for U, so systemd stops the daemon when you log out; … | `tagteam-daemon/src/service.rs` | `, so systemd stops the daemon when you log out; ` | cI daemon_service_cli.rs |
| 72 | {m} was not found; … prints the unit to install yourself | `tagteam-daemon/src/service.rs` | `prints the unit to install yourself` | cI daemon_service_cli.rs |
| 73 | tagteam: the TUI's {lane} lane panicked; the log has the details | `tagteam-tui/src/runtime.rs` | `lane panicked; the log has the details` | cI tui_pty.rs |
| 74 | auto on in this window | `tagteam-tui/src/daemon/words.rs` | `auto on in this window` | cI tui_pty.rs |
| 75 | Your login keychain is locked. | `tagteam-tui/src/actions.rs` | `Your login keychain is locked.` | cI tui_pty.rs |
| 76 | Switched to X (position N). | `tagteam/src/render.rs`, `tagteam-engine/src/switch/transact.rs` | `Switched to ` | cI app.rs ×5, strategy_cli.rs, tui_host.rs, tui_pty.rs |
| 77 | Live: X (not managed by tagteam) | `tagteam/src/render.rs` | ` (not managed by tagteam)` | cI app.rs ×2, run_shell_cli.rs |
| 78 | No accounts yet. Log one in with … | `tagteam/src/render.rs` | `No accounts yet. Log one in with ` | cI app.rs ×2, tui_cli.rs |
| 79 | the Keychain refused the write, so the credential was stored in … | `tagteam/src/render.rs` | `the Keychain refused the write, so the credential was stored in ` | cI app.rs |
| 80a | auto-switch already runs for … | `tagteam/src/app/commands/daemon.rs`, `tagteam/src/auto.rs` | `auto-switch already runs for ` | cI auto_cli.rs ×6 |
| 80b | … (the daemon, pid N; pause it with tagteam config set daemon.autoswitch false) | `tagteam/src/app/commands/daemon.rs` | `; pause it with tagteam config set daemon.autoswitch false)` | cI auto_cli.rs |
| 80c | … (a tagteam window, pid N; press P there to pause it, or quit it) | `tagteam/src/app/commands/daemon.rs` | `; press P there to pause it, or quit it)` | cI auto_cli.rs |
| 80d | auto-switch already runs for X in another process; skipping it | `tagteam/src/auto.rs` | ` in another process; skipping it` | cI auto_cli.rs |
| 83 | there is no live login; name an account, or log in with … first | `tagteam/src/app/commands/tokens.rs` | `there is no live login; name an account, or log in with ` | cI history.rs |
| 84 | …, which this build does not have; using … | `tagteam/src/app/context.rs` | `, which this build does not have; using ` | cI config_cli.rs |
| 85 | tagteam was upgraded; start the daemon again | `tagteam/src/daemon_cmd.rs` | `tagteam was upgraded; start the daemon again` | cI daemon_procs.rs |
| 86 | The files are …/<ID>.json; tagteam never reads one back, … | `tagteam/src/displaced_cmd.rs` | `/<ID>.json; tagteam never reads one back, so restoring one is manual.` | cI displaced_cli.rs |
| 87a | Delete 1 displaced credential? It cannot be recovered. | `tagteam/src/displaced_cmd.rs` | `Delete 1 displaced credential? It cannot be recovered.` | cI app.rs |
| 87b | Delete N displaced credentials? They cannot be recovered. | `tagteam/src/displaced_cmd.rs` | `displaced credentials? They cannot be recovered.` | — |
| 88a | This deletes, for good: | `tagteam/src/purge_cmd.rs` | `This deletes, for good:` | cI app.rs ×2 |
| 88b | It never deletes or changes a live login. | `tagteam/src/purge_cmd.rs` | `It never deletes or changes a live login.` | cI app.rs ×2 |
| 88c | every `tagteam` Keychain item no account names, … | `tagteam/src/purge_cmd.rs` | ` Keychain item no account names, for every tagteam data directory on this Mac` | cI app.rs |
| 90a | Purged X (position N). | `tagteam/src/purge_cmd.rs` | `Purged ` | cI purge_cli.rs, app.rs |
| 90b | Emptied the store and deleted the log. | `tagteam/src/purge_cmd.rs` | `Emptied the store and deleted the log.` | cI purge_cli.rs, app.rs |
| 91 | The daemon will switch accounts unattended; pause it with … | `tagteam/src/service_cmd.rs` | `The daemon will switch accounts unattended; pause it with ` | cI daemon_service_cli.rs |
| 92 | Installed the … at …; it starts at the next login. | `tagteam/src/service_cmd.rs` | `; it starts at the next login.` | cI daemon_service_cli.rs |
| 93 | Installed the … at …, and started the daemon. | `tagteam/src/service_cmd.rs` | `, and started the daemon.` | cI daemon_service_cli.rs |
| 94 | Stopped the daemon; no unit file was left at … | `tagteam/src/service_cmd.rs` | `Stopped the daemon; no unit file was left at ` | cI daemon_service_cli.rs |
| 95 | No … is installed at …. | `tagteam/src/service_cmd.rs`, `tagteam-engine/src/doctor/daemon.rs`, `tagteam-engine/tests/doctor.rs` | `is installed at ` | cI daemon_service_cli.rs ×2 |
| 96a | The daemon is not running. | `tagteam/src/service_cmd.rs` | `The daemon is not running.` | cI daemon_service_cli.rs |
| 96b | …; its state cannot be read (…) | `tagteam/src/service_cmd.rs` | `; its state cannot be read (` | cI daemon_service_cli.rs |
| 96c | A daemon runs as pid N, but its socket does not answer; the log says why. | `tagteam/src/service_cmd.rs` | `, but its socket does not answer; the log says why.` | cI daemon_service_cli.rs |
| 96d | Service: the … at … is … | `tagteam/src/service_cmd.rs` | `Service: the ` | cI daemon_service_cli.rs |
| 97 | --model … matches no indexed model; the index has … | `tagteam/src/tokens_cmd.rs` | `matches no indexed model; the index has ` | cI tokens_cli.rs ×2 |
| 98 | the accounts named belong to more than one provider (…) | `tagteam/src/tokens_cmd.rs` | `the accounts named belong to more than one provider (` | cI tokens_cli.rs |
| 99 | … is a directory; name a file to export to | `tagteam/src/transfer_cmd.rs` | ` is a directory; name a file to export to` | cI app.rs |
| 100 | cannot create the export in …: … | `tagteam/src/transfer_cmd.rs` | `cannot create the export in ` | cI app.rs |
| L1 | This session: … | `tagteam/src/render.rs` | `This session: ` | (added) |
| L2 | Live: X (position N of M) | `tagteam/src/render.rs` | `Live: ` | (added) |
| L3 | daemon started (pid N); Ctrl-C stops it | `tagteam/src/daemon_cmd.rs` | `daemon started (pid ` | (added) |
| L4 | No displaced credentials. | `tagteam/src/displaced_cmd.rs` | `No displaced credentials.` | (added) |
| L5 | Deleted X. | `tagteam/src/displaced_cmd.rs`, `tagteam/src/purge_cmd.rs` | `Deleted ` | (added) |
| L6 | unknown time zone … | `tagteam/src/tokens_cmd.rs` | `unknown time zone ` | (added) |
| L7 | (database; `tagteam map` moves it to the file) | `tagteam/src/render.rs` | ` moves it to the file)` | (added) |
| L8 | No usage history for X. | `tagteam/src/history.rs` | `No usage history for ` | (added) |
| L9 | warning: TAGTEAM_LOG is not a valid filter (…); the log keeps its default | `tagteam/src/logging.rs` | `is not a valid filter` | (added) |
| S1 | needs a new login (status label, in a TUI cell) | `tagteam-engine/src/words.rs` | `✕ needs a new login` | (added; the inventory's short tokens) |
| S1 | needs a new login (status label, at a CLI line's end) | `tagteam-engine/src/words.rs` | `needs a new login\n` | (added) |
| S1 | needs a new login (status label, after the Live line) | `tagteam-engine/src/words.rs` | `, needs a new login` | (added) |
| S1 | needs a new login (status label, in an event) | `tagteam-engine/src/words.rs` | `needs a new login · ` | (added) |
| S2 | rate-limited (status label) | `tagteam-engine/src/words.rs` | `rate-limited` | (added; the inventory's short tokens) |
| S3 | not checked yet (status label) | `tagteam-engine/src/words.rs` | `not checked yet` | (added; the inventory's short tokens) |
| S4 | ▲ fast (status marker) | `tagteam-engine/src/words.rs` | `▲ fast` | (added) |
| 27d | login expired | `tagteam-engine/src/words.rs` | `login expired` | (added; the inventory's short tokens) |

Rows without a check line (ruling 6), converted where they are pinned all the same:

- 25e `at the limit` and 25g `no projection` (projection words): no non-owner pin, and no fixed run
  that does not match unrelated test code.
- 27a `updated N ago`: pinned in the TUI's Accounts tests (Task 4); its fixed runs (`updated `, ` ago`)
  match unrelated test code, so Task 4 searches for it with a regular expression.
- `C2` `claude daemon stop --any` (`tagteam-cc/src/provider.rs`): a command, a token at every level
  (ruling 3); owner test in Task 1.

## Appendix B: the check (`pin-check.py`)

```python
#!/usr/bin/env python3
"""Spec §6.4's check: for each inventory fragment, the test-code hits outside its owner.

Usage: pin-check.py <repo root> <plan.md>

Reads the plan's inventory table (rows `| <id> | <sentence> | <owner files> | <fragment> | ...`,
owner files and the fragment each in backticks, owner paths relative to `crates/`), runs
`rg -F -n` for each fragment over `crates/`, keeps hits in test code (a `tests/` directory, a file
a `#[cfg(test)] mod x;` declares, or an item under a `#[cfg(...test...)]` attribute), other than comment lines, that are not
in an owner file, and prints them. Exit 0 always; the output is the evidence.
"""
import os
import re
import subprocess
import sys

CFG_TEST = re.compile(r"^\s*#\[cfg\((?:.*[(,\s])?test[,)]")
ATTR = re.compile(r"^\s*#\[")
MOD_DECL = re.compile(r"^\s*(?:pub(?:\([a-z]+\))?\s+)?mod\s+([a-z_0-9]+)\s*;")
ROW = re.compile(r"^\|\s*([0-9]+[a-z]?(?:, [0-9]+)?|[A-Z][0-9]+)\s*\|")


def test_files(crates):
    """Files that are test code as a whole: `#[cfg(test)] mod x;` and everything below x/."""
    out = set()
    for root, _, files in os.walk(crates):
        for f in files:
            if not f.endswith(".rs"):
                continue
            path = os.path.join(root, f)
            lines = open(path, encoding="utf-8").read().split("\n")
            for i, line in enumerate(lines):
                if not CFG_TEST.match(line):
                    continue
                j = i + 1
                while j < len(lines) and ATTR.match(lines[j]):
                    j += 1
                m = MOD_DECL.match(lines[j]) if j < len(lines) else None
                if not m:
                    continue
                base = root if f in ("lib.rs", "main.rs", "mod.rs") else os.path.join(root, f[:-3])
                name = m.group(1)
                out.add(os.path.normpath(os.path.join(base, name + ".rs")))
                out.add(os.path.normpath(os.path.join(base, name, "mod.rs")))
                out.add(os.path.normpath(os.path.join(base, name)) + os.sep)
    return out


def item_end(lines, j):
    """Index of the line where the item starting at line j ends: its matching closing brace, or a
    `;` or `,` at depth 0 before any brace. Skips comments, strings, raw strings and char literals."""
    depth, paren, opened = 0, 0, False
    k = j
    while k < len(lines):
        s = lines[k]
        i = 0
        while i < len(s):
            c = s[i]
            if s.startswith("//", i):
                break
            if s.startswith("/*", i):
                close = s.find("*/", i + 2)
                while close < 0 and k + 1 < len(lines):
                    k += 1
                    s, i = lines[k], 0
                    close = s.find("*/")
                i = close + 2
                continue
            m = re.match(r'b?r(#*)"', s[i:])
            if m and (i == 0 or not (s[i - 1].isalnum() or s[i - 1] == "_")):
                term = '"' + m.group(1)
                i += m.end()
                close = s.find(term, i)
                while close < 0 and k + 1 < len(lines):
                    k += 1
                    s, i = lines[k], 0
                    close = s.find(term)
                i = close + len(term)
                continue
            if c == '"':
                i += 1
                while True:
                    while i < len(s) and s[i] != '"':
                        i += 2 if s[i] == "\\" else 1
                    if i < len(s) or k + 1 >= len(lines):
                        break
                    k += 1
                    s, i = lines[k], 0
                i += 1
                continue
            if c == "'":
                if s.startswith("\\", i + 1):
                    close = s.find("'", i + 2)
                    i = close + 1 if close > 0 else i + 1
                    continue
                if i + 2 < len(s) and s[i + 2] == "'":
                    i += 3
                    continue
                i += 1
                continue
            if c in "([" or (c == "<" and not opened):
                paren += 1
            elif c in ")]" or (c == ">" and not opened and s[i - 1 : i] not in ("-", "=")):
                paren -= 1
            elif c == "{":
                depth += 1
                opened = True
            elif c == "}":
                depth -= 1
                if opened and depth == 0:
                    return k
            elif c in ";," and depth == 0 and paren == 0 and not opened:
                return k
            i += 1
        k += 1
    return len(lines) - 1


def test_regions(path):
    """Line ranges (1-based, inclusive) of items under a cfg(test) attribute."""
    lines = open(path, encoding="utf-8").read().split("\n")
    regions = []
    i = 0
    while i < len(lines):
        if CFG_TEST.match(lines[i]):
            start = i
            j = i + 1
            while j < len(lines) and ATTR.match(lines[j]):
                j += 1
            if j >= len(lines):
                break
            end = item_end(lines, j)
            regions.append((start + 1, end + 1))
            i = end + 1
        else:
            i += 1
    return regions


def main():
    repo, plan = sys.argv[1], sys.argv[2]
    crates = os.path.join(repo, "crates")
    whole = test_files(crates)
    region_cache = {}
    rows = []
    for line in open(plan, encoding="utf-8"):
        if not ROW.match(line):
            continue
        cols = [c.strip() for c in line.strip().strip("|").split("|")]
        if len(cols) < 4:
            continue
        owners = [os.path.normpath(os.path.join(crates, p)) for p in re.findall(r"`([^`]+)`", cols[2])]
        frag = re.findall(r"`([^`]+)`", cols[3])
        if not frag:
            continue
        rows.append((cols[0], owners, frag[0]))
    total = 0
    for rid, owners, frag in rows:
        res = subprocess.run(
            ["rg", "-F", "-n", "--no-heading", "--with-filename", "--glob", "*.rs", "--", frag, crates],
            capture_output=True, text=True,
        )
        hits = []
        for h in res.stdout.splitlines():
            path, ln, text = h.split(":", 2)
            path = os.path.normpath(path)
            ln = int(ln)
            if path in owners or text.lstrip().startswith("//"):
                continue
            is_test = (os.sep + "tests" + os.sep) in path or path in whole or any(
                path.startswith(w) for w in whole if w.endswith(os.sep)
            )
            if not is_test:
                if path not in region_cache:
                    region_cache[path] = test_regions(path)
                is_test = any(a <= ln <= b for a, b in region_cache[path])
            if is_test:
                hits.append(f"  {os.path.relpath(path, crates)}:{ln}: {text.strip()}")
        if hits:
            total += len(hits)
            print(f"row {rid} `{frag}`")
            print("\n".join(hits))
    print(f"rows checked: {len(rows)}; test-code hits outside the owner: {total}")


if __name__ == "__main__":
    main()
```
