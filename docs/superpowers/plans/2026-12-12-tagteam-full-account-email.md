# Full account email Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The TUI names an account without an alias by its full email address.

**Architecture:** `words::bare_name` stops cutting at the `@`, so `short_name`, `account_name`
and every TUI caller follow. `words::binding_reached` drops the account's name from its clause.
Nothing else in the code changes; the rest is tests and records.

**Tech Stack:** Rust 1.100.1, the workspace's own crates. Prefix cargo with
`export PATH=$HOME/.rustup/toolchains/1.100.1-aarch64-apple-darwin/bin:$PATH; unset RUSTUP_TOOLCHAIN;`.

**Status:** Implemented — #84

**Spec:** [`../specs/2026-12-12-tagteam-full-account-email-design.md`](../specs/2026-12-12-tagteam-full-account-email-design.md)

## Global Constraints

- An alias wins; a label without an `@` is unchanged; a removed account reads as its stored label.
- `crates/tagteam-daemon/src/notify.rs` and `crates/tagteam/src/statusline.rs` are not edited.
- No layout changes: History's lane gutter stays seven columns; rows are cut with `…`.
- Tests and docs use `example.com` addresses only (existing fixtures at other example domains
  stay as they are); no render is committed.
- No new dependencies. No explanatory comments beyond the doc comments that restate the rule.

## Review Focus

- A `from` account without position, alias or email: the sentence names `an account` and the
  clause `5h reached 93%` still appears; with no `from` at all the trigger's words stay.
  Tests in Task 1.
- Two long addresses at 80 columns: the row is cut, one row, never wider than 80. Test in Task 1.
- An address in the scope line beside the range and cursor controls at 80 columns: one row.
  Test in Task 1.
- A label that holds an `@`-free name (`ci-label`): unchanged. Test in Task 1.
- An alias beside a long address: the alias alone shows. Test in Task 1.

---

### Task 1: The name and the clause

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-engine/src/words.rs` (`short_name`'s and `bare_name`'s doc comments
  and `bare_name`'s body, about line 621; `binding_reached`, about line 654; their tests from
  line 1997)
- Modify (doc comments and tests only): `crates/tagteam-tui/src/screens/history/list.rs`,
  `crates/tagteam-tui/src/screens/history.rs`, `crates/tagteam-tui/src/screens/history/lanes.rs`
  (its gutter expectation becomes the seven-column cut of the full name, ending in `…`),
  `crates/tagteam-tui/src/autoline.rs`, and whichever of `actions.rs`,
  `state.rs`, `chrome.rs`, `testutil.rs`, `screens/tokens/table.rs`, `screens/accounts.rs` and
  `crates/tagteam-engine/tests/` hold an expected name that changes

**Interfaces:**
- Produces: `words::short_name(position, alias, email_or_label) -> String` gives
  `<position> <alias, else the address or label whole>`; `words::event` gives
  `auto switched {from} → {to} · {label} reached {pct}%` for `proactive` and `at-limit` with
  `detail`. Signatures are unchanged.

- [ ] **Step 1: Change the unit tests in `words.rs` to the new rule**

`a_short_name_is_the_alias_else_the_email_s_local_part` is renamed
`a_short_name_is_the_alias_else_the_whole_address` and asserts:

```rust
assert_eq!(short_name(1, None, "alex@example.com"), "1 alex@example.com");
assert_eq!(short_name(3, None, "ci-label"), "3 ci-label");
```

Its alias assertion stays as it is (`2 work`).

Every expected sentence in `words.rs`'s tests that holds `1 alex` becomes
`1 alex@example.com`, and `· alex's 5h reached 93%` becomes `· 5h reached 93%`.
`an_automatic_switch_without_a_usable_detail_or_possessive_says_its_trigger` is renamed
`an_automatic_switch_without_a_usable_detail_or_a_from_says_its_trigger`: its no-`from` case
keeps `auto switched to 2 work (before it reached the limit)`, and its unnamed-`from` case
(`account(None, None)`) now expects `auto switched an account → 2 work · 5h reached 93%`.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p tagteam-engine --lib words`
Expected: the changed assertions fail on `1 alex` and on `alex's`.

- [ ] **Step 3: Change `bare_name` and `binding_reached`**

`bare_name` returns `alias.unwrap_or(email_or_label)`. `binding_reached` formats
`{label} reached {pct}%`: it still returns `None` without a `from`, and no longer reads the
`from` account's alias or email. The doc comments of `short_name`,
`bare_name` and `binding_reached` state the new rule and drop T4-29's possessive.

- [ ] **Step 4: Run the engine and TUI suites; update each expected name that changed**

Run: `cargo test -p tagteam-engine -p tagteam-tui`
Each failure is an expected name or sentence: change the expectation to the new rule. A failure
that pins a layout is handled as the spec's expected decision 2 says (the test's data or cut,
never the layout). Doc comments in the TUI that say "local part" for these names follow.

- [ ] **Step 5: Add the surface tests**

These assert literal text, so they fail on the old formatter (check each with the revert check:
restore `words.rs` from `HEAD`, see it fail, restore the change).

In `history/list.rs`: an automatic `proactive` switch with `detail` (`label` `5h`, `pct` 93)
from position 1 `alexander.longname@example.com` to position 2 `samantha.longname@example.com`.
At width 160 the row contains
`auto switched 1 alexander.longname@example.com → 2 samantha.longname@example.com · 5h reached 93%`.
At width 80 it is one row, at most 80 columns, ends with `…` and contains
`auto switched 1 alexander.longname@example.com → 2 sam`.

In `autoline.rs`: one test whose stored switch is `stored_switch` with `from` and `to` replaced
by current accounts 1 `alex@example.com` and 2 `sam@example.com`, both without an alias and
present in the state's accounts view. Assert the auto line's text contains the literal
`auto switched 1 alex@example.com → 2 sam@example.com · 5h reached 93%`.

In `history.rs`, beside the scope-line tests: History scoped to the first long-address account,
the head rendered at 80 and at 120 columns. Assert one row each, and that the 120-column row
contains `1 alexander.longname@example.com`.

- [ ] **Step 6: Run the focused suites and the linters**

Run: `cargo test -p tagteam-engine -p tagteam-tui -p tagteam-daemon -p tagteam` and
`cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --check`
Expected: all pass; `git diff --stat` names neither `notify.rs` nor `statusline.rs`.

- [ ] **Step 7: Commit**

`git commit -m "Name an account without an alias by its full address"`

### Task 2: Records

**Depends on:** Task 1 (the sentences it settles).

**Files:**
- Modify: `docs/superpowers/specs/2026-10-20-tagteam-tui-redesign-design.md` (§5.3's account
  names, about line 409; §11.4's two automatic-switch rows, about lines 979–980, and the naming
  sentence, about line 990; one note under the header fields)
- Modify: `docs/superpowers/specs/2026-11-11-tagteam-autoswitch-ceiling-design.md` (about
  line 217)
- Modify: `docs/superpowers/specs/2026-10-26-tagteam-accounts-views-design.md` and
  `docs/superpowers/specs/2026-10-14-tagteam-tui-design.md` (one note under the header fields)
- Modify: `CHANGELOG.md`, and `README.md` only where it shows a TUI sentence that changed

- [ ] **Step 1: Amend the rule passages**

Each edited passage states the new rule and ends
`*(Amended by the [full-account-email spec](2026-12-12-tagteam-full-account-email-design.md).)*`.
§5.3: `<position> <alias, else the email address>` (`2 work`, `1 alex@example.com`). §11.4's
rows: `auto switched 1 alex@example.com → 2 work · 5h reached 93%` and the same names in the
no-`detail` row. The ceiling spec: the sentence is now `5h reached 96%`.

- [ ] **Step 2: Add the mock-up note to the three specs**

Under the header fields of the redesign, accounts-views and first TUI specs:
`*Screens here show account names and the automatic-switch clause as they were before the
[full-account-email spec](2026-12-12-tagteam-full-account-email-design.md).*`

- [ ] **Step 3: CHANGELOG and README**

Under Unreleased, `### Changed`: the TUI names an account without an alias by its full email
address instead of the part before the `@` (History, the auto line, action messages, the token
report's account filter); an automatic switch reads `· 5h reached 93%`; notifications and the
statusline's `{account}` are unchanged. README: search for a TUI sentence in the old form and
update it; the notification examples stay.

- [ ] **Step 4: Check and commit**

Run: `rg -n "local part" docs/superpowers/specs/2026-10-20-tagteam-tui-redesign-design.md`
Expected: no line that states the account-name rule without the amendment mark.
`git commit -m "Amend the specs and changelog for full account addresses"`

### Task 3: Verify and finish

**Depends on:** Tasks 1 and 2.

- [ ] **Step 1: The full suite and the linters on the last commit**

Run `cargo test --workspace` with its output redirected to a file (unsandboxed after a
sandboxed failure on pty or socket tests), `cargo clippy --workspace --all-targets -- -D
warnings`, `cargo fmt --check` and `cargo deny check`. Sum the result lines of the log and
report passed/total. Expected: no failure.

- [ ] **Step 2: Run it as its user does**

In a scratch data directory and config home, store two accounts without an alias at
`example.com` addresses through the fake provider (`crates/tagteam-fake`, as the CLI's
integration tests set it up), run one `tagteam switch 2`, then open `tagteam tui` and look at
History: its list shows `you switched 1 <address> → 2 <address>` with both addresses whole. The
automatic-switch clause and the auto line are covered by Task 1's tests, not by this check. If
the scratch setup cannot be built from the released binary's own commands, record that in the
ledger and the PR's `Check by hand`, and rely on the render tests.

- [ ] **Step 3: Reviews and the PR**

The whole-branch review, then Codex's pre-merge review against
`origin/main...fix/full-account-email` until it approves; push the branch and open the Draft
PR, assigned to Michael, with its merge state.

- [ ] **Step 4: The status commit**

Set the spec's Status to `In progress` with the PR's link and mark this plan as run, in one
docs-only commit. On that commit, the branch's last, run Step 1's full suite and linters again
and a fresh pre-merge round, then push and refresh the PR's merge state.
