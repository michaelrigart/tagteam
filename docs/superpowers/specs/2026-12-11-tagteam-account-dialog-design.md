# tagteam — Claude Code's account dialog after a switch

**Status:** Implemented — https://github.com/michaelrigart/tagteam/pull/83
**Date:** 2026-12-11
**Sign-off:** Michael, 2026-12-11, in the line's pane: "ok"
**Size:** about 90 lines of non-test code, in one increment. It rests on the files in Scope: one
new `doctor` check beside `environment` in `crates/tagteam-cc/src/doctor.rs` (the
`keychain.file_fallback` change added a comparable check and trait argument), one argument on
`Provider::doctor_checks` with two implementations and one caller, and one `known-env` line.
**Scope:** `crates/tagteam-cc/src/doctor.rs`, `crates/tagteam-cc/compat/known-env`,
`Provider::doctor_checks` (`crates/tagteam-provider/src/provider.rs`, `crates/tagteam-cc`,
`crates/tagteam-fake`), its caller (`crates/tagteam-engine/src/doctor/mod.rs`), their tests,
`README.md` and `CHANGELOG.md`. The switch itself, `tagteam run`, the daemon and
`compat/tested-cc-version` do not change.
**Builds on:** the core spec,
[`2026-09-26-tagteam-core-cli-design.md`](2026-09-26-tagteam-core-cli-design.md), cited as
"core §n". This spec adds one check to core §13.6.

## Summary

Since Claude Code 2.1.339 a running session can stop after a tagteam switch with "This session
belongs to another account" and wait for an answer. Claude Code documents a switch for it,
`CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG=1`. tagteam cannot set it, because the sessions that stop
are plain `claude` sessions it does not launch. So tagteam documents the variable in the README
and `tagteam doctor` notes when it is missing; nothing else changes. Michael signs: a note, not a
warning (the dialog does not reproduce on 2.1.345); doctor accepts the variable from its
environment or the user `settings.json`; tagteam writes no Claude Code state for this.

## Mandate

- **Goal.** After tagteam switches accounts, a running Claude Code session keeps working without
  the account dialog, on a setup that tagteam documents and `tagteam doctor` checks.
- **Done when.**
  1. The README's switching section names the dialog, the variable and the two places to set it.
  2. `tagteam doctor` shows the note of §3 exactly in the cases of §3's table; tests cover each
     row.
  3. `known-env` classifies `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG` as `known`.
  4. `CHANGELOG.md` records the note under Unreleased.
  5. The full suite and the linters pass on the final commit.
  6. Codex's pre-merge review approves, and a Draft PR is open, assigned to Michael, with its
     merge state. The PR lists the live check of §5 under "Check by hand".
- **May touch.** This repository only: `README.md`, `CHANGELOG.md`, `crates/tagteam-cc`,
  `crates/tagteam-provider/src/provider.rs`, `crates/tagteam-fake`,
  `crates/tagteam-engine/src/doctor/` and its tests, `crates/tagteam/tests/doctor_cli.rs`, and
  `docs/superpowers`. Not Claude Code's own files (`~/.claude.json`, `settings.json`), not the
  dotfiles, not `compat/tested-cc-version`.
- **Increments.** One.
- **Dependencies.** None.
- **Pre-authorised actions.** None.
- **Decisions I expect to make without you.**
  1. A review asks for a warning instead of a note, or to drop the account-count condition: I
     keep §3 as signed.
  2. A review prefers another way to pass the account count than a trait argument: I take it if
     it is smaller and keeps the check in `tagteam-cc`; otherwise I keep the argument.
  3. The drift line (`fix/cc-compatibility-drift-2026-12`) merges first and already classifies
     the variable: I rebase and drop my `known-env` line.
  4. `settings.json` holds the variable in a shape §3 does not name (a number, a boolean): I
     treat it as not set, and the note stays.

## 1. The problem

Evidence, from Claude Code's changelog, the 2.1.345 binary and Michael's transcripts:

- **2.1.339** added "a prompt in the terminal before a conversation continues on a different
  account or organization than it started on, with options to exit, change login or continue in
  a copy", a "don't ask again" choice, and `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG=1` "to turn the
  dialog off" (anthropics/claude-code#113656).
- **2.1.341** made `claude -p` stop the same way ("rolling out"); `--allow-account-switch` or the
  same variable lets it continue.
- **On 2026-12-10**, on 2.1.340, Michael's sessions stopped after two or three switches: the
  turn failed with "This session belongs to another account, so nothing was sent" (API error
  `stored_login_refused`), in subagents too. Continuing through the dialog went on in a copy of
  the session.
- **On 2026-12-11**, on 2.1.345, Michael could not trigger the dialog again, with or without the
  variable. The changelog names no change; the dialog may be switched on from the server side.

A session is stamped with the account and organization it began on, and Claude Code compares
that with the current sign-in. A global tagteam switch changes the sign-in under every running
plain `claude` session (core §6), so each one can meet the dialog. A `tagteam run` session keeps
one account and never does.

## 2. What tagteam does and does not do

- **Does:** document the variable (§4), note its absence in `doctor` (§3), and classify it as
  `known`, so `tagteam run` passes it through and the weekly drift job does not report it.
- **Does not set the variable.** tagteam does not launch the sessions that stop. `tagteam run`
  sessions never switch, so setting it there buys nothing.
- **Does not write Claude Code's state.** The "don't ask again" choice appears to be kept as
  `approvedAccountMoves` in `~/.claude.json`. It is undocumented, so tagteam leaves it alone.
  tagteam does not edit `settings.json` either: `doctor` changes nothing (core §13.6), and the
  file is the user's.
- **Overlap.** The sibling line `fix/cc-compatibility-drift-2026-12` handles general drift
  against the newest Claude Code. This dialog, its variable and its `known-env` line belong to
  this spec.

## 3. The doctor check

A new check, `cc.env.account-dialog`, runs with the Claude Code provider's other environment
checks. It reads only.

**Where the variable counts as set:** its value is exactly `1`, in either

- doctor's own environment (`Env::var`), or
- the string at `env.CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG` in `settings.json` in the config home
  doctor resolved (`CcPaths::resolve(env).config_home`). A missing, unreadable or unparsable
  file, or any other shape, counts as not set and is not an error.

**The account count** is the number of accounts the store holds for the provider. The engine
passes it to `Provider::doctor_checks` as a new argument, `accounts: usize`; the fake provider
ignores it. With the store unreadable the engine passes `0`.

| Accounts | Variable | Result |
|---|---|---|
| fewer than 2 | any | no `cc.env.account-dialog` check |
| 2 or more | set in the environment or in `settings.json` | no `cc.env.account-dialog` check |
| 2 or more | not set in either | one `Info` check with the text and fix below |

It is `Info`, not `Warn`: the dialog does not reproduce today, and a warning would change
doctor's summary for every user with two accounts. The existing `cc.env` "ok" line and its rule
(pushed when `environment` added nothing) do not change; the new check is pushed after it.

- **Message:** "CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG is not set: Claude Code 2.1.339 and later can
  stop a running session after a switch and ask which account continues it ("This session
  belongs to another account")".
- **Fix:** "set CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG=1 in the shell that starts `claude`, or add
  "CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "1" (a string) under "env" in <config home>/settings.json",
  with the resolved path.

Tests, in `crates/tagteam-cc/tests/doctor.rs`. Each names the regression it catches, and is
shown to fail under it before the PR:

| Case (2 accounts unless said) | Expect | Fails when |
|---|---|---|
| variable nowhere | the note, with its text and fix | the check is removed |
| environment `0`, no `settings.json` | the note | any value counts as set |
| `settings.json` is not JSON | the note | a bad file is an error or counts as set |
| `settings.json` holds the number `1` | the note | a non-string counts as set |
| environment `1`, no `settings.json` | no note | the environment is ignored |
| `settings.json` holds the string `"1"`, environment unset | no note | the file is ignored |
| 1 account, variable nowhere | no note | the account condition is dropped |

`crates/tagteam-engine/tests/doctor.rs` gets one case: with two stored accounts and the variable
nowhere, doctor's report holds the note; with one, it does not. It fails when the engine passes
a fixed count.

## 4. README and changelog

In "Quick start", after "A running Claude Code session picks up the new login…", one paragraph:
since Claude Code 2.1.339 a running session may stop after a switch and ask which account
continues it; `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG=1` turns that off; set it in the shell that
starts `claude`, or in Claude Code's `settings.json`, shown as the exact entry
`"env": { "CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG": "1" }` with the value a string; `tagteam doctor`
notes when it is missing. "Automatic switching" gets one sentence pointing there. The text claims only what the
changelog says, not that tagteam verified the variable.

`CHANGELOG.md`, Unreleased, Added: the doctor note and the README paragraph, in one entry.

## 5. Risks and how they are caught

- **The variable is not verified live.** The dialog does not reproduce on 2.1.345, so no run
  showed the variable working, or `settings.json`'s `env` carrying it. The README says what the
  changelog says. The PR's "Check by hand" asks Michael, the next time the dialog appears, to
  start a fresh `claude` with the variable already set (a running process does not take it up),
  send a message, switch again, and confirm that this session continues without the dialog, and
  whether it continues in a copy.
- **Claude Code renames or drops the variable.** Nothing catches this by itself: the weekly
  drift job reports only names no `known-env` entry matches, not an entry whose name is gone.
  The cost is a stale note and README paragraph that recommend a variable with no effect; a
  renamed variable does show up there as unclassified. Accepted: teaching the drift job to
  report vanished names is the drift line's kind of work, outside this spec.
- **The note nags someone who chose "don't ask again".** That choice is undocumented state
  tagteam does not read; the note is `Info` and names its fix, so the cost is one line.

## 6. Rejected

- **A warning.** Rejected for the reason in §3.
- **Shell environment only.** Doctor would then note wrongly for anyone who keeps Claude Code's
  variables in `settings.json`, which Claude Code applies to its own process.
- **Writing `approvedAccountMoves` at a switch, or editing `settings.json`.** Undocumented or
  not tagteam's file (§2).
- **A second compat test account and an automated live check.** A new login flow and pty
  driving for a dialog that does not reproduce; not worth it now.

## After sign-off

- **2026-12-11, Michael, in the line's pane ("yes"):** the line may edit one test expectation in
  `crates/tagteam/src/app/context.rs`, outside `May touch`. The variable has to be among the
  provider's captured variables (`VARS.captured`) for an exported value to reach the check of
  §3, and that file's unit test pins the captured list. Nothing else in the file changes.
