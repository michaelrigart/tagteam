# Claude Code's account dialog after a switch: implementation plan

> **For agentic workers:** run under the `plan-run` skill. Steps use checkbox (`- [ ]`) syntax.
> Both tasks are small and coupled, so the line's own session does them; each keeps its own
> commit and check.

**Goal:** The spec's one increment: `tagteam doctor`'s `cc.env.account-dialog` note (§3), the
`known-env` line, and the README and changelog text (§4).

**Architecture:** One new private function beside `environment` in
`crates/tagteam-cc/src/doctor.rs`, fed the provider's stored-account count through a new
`accounts: usize` argument on `Provider::doctor_checks`, which the engine's doctor fills from
the rows it already read.

**Tech stack:** Rust, cargo workspace (`crates/*`); `serde_json` is already a dependency of
`tagteam-cc`.

**Status:** Implemented — #83

**Spec:** `docs/superpowers/specs/2026-12-11-tagteam-account-dialog-design.md` (signed at
`9debd841dd40de9007a1f9edafc6d3f0a3598fc5`). The spec's §3 holds the exact message, fix and test
table; this plan does not repeat them.

## Global constraints

- Touch only what the spec's `May touch` lists. Never `~/.claude.json`, a real `settings.json`,
  `compat/tested-cc-version`, `Cargo.toml` or `Cargo.lock`.
- No new dependency. No change to an existing check's id, status or text.
- Focused suites per task; the full suite and linters run once after Task 2.

## Task 1: The `cc.env.account-dialog` check

**Depends on:** none.

**Files:** `crates/tagteam-provider/src/provider.rs`, `crates/tagteam-cc/src/provider.rs`,
`crates/tagteam-cc/src/doctor.rs`, `crates/tagteam-cc/tests/doctor.rs`,
`crates/tagteam-engine/src/doctor/mod.rs`, `crates/tagteam-engine/tests/doctor.rs`,
`crates/tagteam/tests/doctor_cli.rs`.

- [ ] **Tests first, in `crates/tagteam-cc/tests/doctor.rs`.** Give `Fx` a
  `checks_for(accounts: usize)` beside `checks()`; `checks()` and `checks_with()` pass `0`, so
  every existing test keeps its meaning. Add the seven cases of the spec's §3 table, grouped as
  the file groups its cases (the note cases in one test, the no-note cases in another, each
  assertion labelled). `settings.json` is written at
  `CcPaths::resolve(&env).config_home.join("settings.json")`. The first case asserts the status
  (`Info`), the whole message and the whole fix, with the resolved path. Run them: they fail to
  compile, then fail.
- [ ] **The trait.** Add `accounts: usize` as the last argument of `Provider::doctor_checks`
  (`tagteam-provider`), documented as "the number of accounts the store holds for this provider,
  `0` when the store cannot be read"; the default body ignores it. `tagteam-fake` does not
  override the method and needs no change.
- [ ] **The check.** In `tagteam-cc/src/doctor.rs`, `checks` takes `accounts` and calls a new
  `account_dialog(env, &paths, accounts, &mut out)` directly after `environment`. It returns at
  once when `accounts < 2`; otherwise the variable counts as set when `env.var(NAME)` is exactly
  `1`, or `settings.json` in `paths.config_home` parses as JSON and `/env/<NAME>` is the string
  `"1"`; any read or parse failure counts as not set. Not set: push the `Info` check with §3's
  message and fix. `environment` and its `cc.env` rule are untouched.
  At this step the engine's call passes a literal `0`, only so the workspace compiles.
- [ ] **The engine and CLI tests, before the wiring.** In
  `crates/tagteam-engine/tests/doctor.rs`: with `fx.add` twice the report holds one
  `cc.env.account-dialog` under the Claude Code provider; with it once, none. In
  `crates/tagteam/tests/doctor_cli.rs`, `the_json_shape_of_a_fixture_with_two_accounts` expects
  the new entry directly after `cc.env`: id `cc.env.account-dialog`, provider `claude-code`,
  status `info`, and its fix with the root replaced as the test already does. A second CLI
  test runs the same two-account fixture with `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG=1` in the
  child's environment and expects no such entry. Run both files with the literal `0` still in
  place: the two-account assertions that expect the note fail.
- [ ] **The engine.** In `Engine::doctor`, replace the `0` with the count of
  `run.all_accounts()` rows whose `provider` is `p.id()` (`0` when `all_accounts()` is `None`).
  Run the two files again: the note assertions pass, and the exported-variable CLI test now
  fails, because the binary puts only declared variables into `Env.vars`.
- [ ] **The capture.** Add the name to `VARS.captured` in `crates/tagteam-cc/src/provider.rs`,
  as a constant the check shares. The exported-variable CLI test passes.
- [ ] **Run** `cargo test -p tagteam-cc --test doctor`, `cargo test -p tagteam-engine --test
  doctor`, `cargo test -p tagteam --features test-support --test doctor_cli` (the file is gated
  on that feature; check that the run reports its tests, not zero), and `cargo clippy
  --workspace --all-targets --locked --features tagteam/test-support -- -D warnings`.
- [ ] **Revert checks,** each applied, run and restored, never committed. Every row of the
  spec's "Fails when" column is produced once: remove the `account_dialog` call; accept any
  environment value; accept any JSON value; treat a parse failure as set; skip the environment
  read; skip the file read; drop the `accounts < 2` return; pass a fixed `2` from the engine; take
  the name out of `VARS.captured`.
  Record which test failed for each in the ledger.

**Done when:** the focused suites pass, and each mutation above fails the test the spec names.

## Task 2: `known-env`, README, changelog, core spec

**Depends on:** Task 1 (the README and changelog name its check).

**Files:** `crates/tagteam-cc/compat/known-env`, `README.md`, `CHANGELOG.md`,
`docs/superpowers/specs/2026-09-26-tagteam-core-cli-design.md`.

- [ ] `known-env`: add `known CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG` in its alphabetical place
  among the `CLAUDE_CODE_DISABLE_*` entries. Run `cargo test -p tagteam-cc` (its tests parse
  the file).
- [ ] `README.md`: the paragraph and the pointer sentence of the spec's §4, with the exact
  `settings.json` entry.
- [ ] `CHANGELOG.md`: one entry under Unreleased, Added.
- [ ] Core spec §13.6, "Claude Code checks": one line for `cc.env.account-dialog`, marked as
  added by this spec, and the `doctor_checks` signature where §13.6 or §4.5 shows it, as far as
  that text already tracks the later arguments.

**Done when:** each of these finds exactly one line, and `cargo test -p tagteam-cc` passes:

- `rg -nx 'known CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG' crates/tagteam-cc/compat/known-env`
- `rg -n 'cc\.env\.account-dialog' docs/superpowers/specs/2026-09-26-tagteam-core-cli-design.md`
- `rg -n '"CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "1"' README.md`
- `rg -c 'CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG' CHANGELOG.md`

## After the tasks

Full suite and linters on the final commit, totals as passed/total; `tagteam doctor` run once
from the built binary against a scratch home with two stored accounts (or, if a scratch home
cannot hold accounts sandboxed, with none, showing the note absent); `change-facts`; the
`sp-architect` whole-branch review; Codex's pre-merge review; the Draft PR.
