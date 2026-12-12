# tagteam — an account's full email address in its name

**Status:** Implemented — https://github.com/michaelrigart/tagteam/pull/84
**Date:** 2026-12-12
**Sign-off:** Michael, 2026-12-12, in the line's pane: "go"
**Size:** about 30 lines of non-test code, in one increment. It rests on the two places in
`words.rs` that change (`bare_name`, and `binding_reached`, which loses its name) and the doc
comments that restate the rule; the rest is tests and records.
**Scope:** `crates/tagteam-engine/src/words.rs`, the tests that pin an account's name
(`crates/tagteam-engine`, `crates/tagteam-tui`), the amended specs of §4, `README.md` where it
shows a changed sentence, and `CHANGELOG.md`. Notifications and the statusline do not change.
**Builds on:** the TUI redesign spec,
[`2026-10-20-tagteam-tui-redesign-design.md`](2026-10-20-tagteam-tui-redesign-design.md)
("redesign §n"), and the daemon spec,
[`2026-10-14-tagteam-daemon-design.md`](2026-10-14-tagteam-daemon-design.md) ("daemon §n").

## Summary

A user asked for tagteam to show an account's full email address, for example in History, where
`1 alex → 2 sam` hides the domain. Today an account without an alias is named by the part of
its address before the `@`. This change names it by the full address everywhere the TUI names an
account in a sentence: History's event list and scope line, the auto line, the action sentences
and the token report's account filter. An alias still wins. Michael signs five choices: all of
those surfaces change, not History alone; the clause after an automatic switch loses its name
(`· 7d reached 93%`); History's seven-column lane gutter stays; the statusline's `{account}`
stays; and notifications stay as they are, because daemon §D6.2 promises that a notification
never carries a full email (§3). The last differs from what the interview proposed.

## Mandate

- **Goal.** An account without an alias is named by its full email address instead of the part
  before the `@`, wherever the TUI names an account in a sentence. An alias still wins, and a
  label without an `@` is unchanged. Notifications and the statusline keep their names.
- **Done when.**
  1. `words::short_name` gives `1 alex@example.com` without an alias, `2 work` with one and
     `3 ci-label` for a label (unit test).
  2. An automatic switch reads `auto switched 1 alex@example.com → 2 work · 5h reached 93%`
     (unit tests in `words.rs`, the auto line's and History's tests).
  3. A notification still names an account without an alias by its local part, and
     `crates/tagteam-daemon/src/notify.rs` is not in the diff (its tests, untouched and green).
  4. At 80 columns §5's History fixture is one row, 80 columns wide at most, that ends in `…`,
     and History's scope line names the scoped account in full and stays one row (tests in
     `history/list.rs` and `history.rs`).
  5. The statusline's `{account}` still gives the local part of an address
     (`the_default_format_names_the_account_and_its_two_main_windows`, untouched and green).
  6. The passages of §4 are amended; `CHANGELOG.md` records the change under Unreleased.
  7. The full suite and the linters pass on the final commit.
  8. Codex's pre-merge review approves, and a Draft PR is open, assigned to Michael, with its
     merge state.
- **May touch.** This repository only: `crates/`, `docs/superpowers/`, `README.md` and
  `CHANGELOG.md`. Not the statusline's placeholders, not notifications, not the store or the
  daemon's protocol, not a plan that has run.
- **Increments.** One.
- **Dependencies.** None.
- **Pre-authorised actions.** None.
- **Decisions I expect to make without you.**
  1. A TUI surface that cuts an address at its `@` and that recon missed: it follows §1's rule
     if it names an account in a sentence, and I list it in the PR. One outside the TUI stays.
  2. A test that pins a column layout which a longer name breaks: I change the test's data or
     its expected cut, never the layout; a layout that would have to change is recorded and left.
  3. A README or help example that shows the old form: I update it to match.

## 1. The name

An account's name is `<position> <alias, else its email address>`: `2 work`,
`1 alex@example.com`. A provider whose logins have no email is named by its label, as today.
`words::bare_name` returns the alias, else the address or label whole; `words::short_name` and
`words::account_name` keep their shape, so every caller follows:

| Surface | Through | Example |
|---|---|---|
| History's event list, and the auto line that repeats it | `words::account_name` | `auto switched 1 alex@example.com → 2 work` |
| The TUI's action sentences | `State::short_name` | `session on 1 alex@example.com ended` |
| The token report's account filter | `words::short_name` | `1 alex@example.com` |
| History's scope line for one account | `scope_name`, through `words::account_name` | `1 alex@example.com` |
| History's lane gutter | `words::account_name`, padded to 7 | `1 alex…` (cut by `pad`, as a long name is today) |

A removed account already reads as its stored label in full, and an account the event does not
name stays `an account`.

## 2. The clause after an automatic switch

`binding_reached` gives `5h reached 93%`, without the `from` account's name. The account is named
in full just before the clause, and a second address would push the percentage off most rows: at
80 columns the sentence has 61 characters. The clause still appears only for `proactive` and
`at-limit` with a stored `detail` (redesign C-17), and no longer needs the `from` account to have
an alias or an email.

Rejected: the local part in the clause (`alex's`), which shows one account under two names in one
sentence; the full address in the clause, for its width.

A row with two long addresses can still fill 80 columns before the clause. `fit_spans` cuts it
with `…` as it cuts any long sentence; wider terminals show the rest. The scope line shares its
row with the range and cursor controls and is cut the same way. No layout changes.

## 3. What does not change

- **Notifications.** Daemon §D6.2 says a notification's body "never carries a credential, an
  organization name or a full email", and a test holds it to that. A notification shows on a
  lock screen and in a shared screen, outside the terminal, so the promise stands:
  `notify::account` keeps the alias, else the local part.
- **The statusline's `{account}`** stays the alias, else the local part: it is a placeholder in
  a format users wrote, the default format included, and `{email}` already gives the address.

Rejected: lifting D6.2's promise so that a notification names the address in full.

## 4. Amended records

A passage that states the rule is edited to the new one and marked
`*(Amended by the full-account-email spec.)*`:

- Redesign §5.3 (account names), §7.4's sentence on the lane gutter, and §11.4: both table rows
  for an automatic switch, the `add` / `import` row and the naming sentence under the table.
- The autoswitch-ceiling spec
  ([`2026-11-11-tagteam-autoswitch-ceiling-design.md`](2026-11-11-tagteam-autoswitch-ceiling-design.md)),
  where it says the sentence stays `alex's 5h reached 96%`.

Mock-ups are not redrawn. Each spec that draws the old names or the possessive gets one note
under its header fields, "Screens here show account names and the automatic-switch clause as they
were before the full-account-email spec": the redesign spec, the accounts-views spec
(`2026-10-26`) and the first TUI spec (`2026-10-14-tagteam-tui-design.md`).

The core spec's statusline placeholders and the daemon spec are unchanged. Plans that have run (T2, T3, T4, the
daemon's scheduler plan) are point-in-time records and stay as written, T4-29's possessive
included; this spec supersedes it.

## 5. Tests

- `words.rs`: `short_name` and `account_name` for alias, address and label; `event` for a
  switch with and without `detail`, by `cli`, `auto` and `daemon`; `binding_reached` with a
  `from` that has neither alias nor email.
- `history/list.rs`: at 80 columns, an automatic `proactive` switch with `detail` from
  `1 alexander.longname@example.com` to `2 samantha.longname@example.com`. The sentence is 97
  characters, so the row must be cut: at most 80 columns, ending in `…`, one row.
- `history.rs`: the scope line for that first account, scoped, at 80 and at 120 columns: one
  row, the full address at 120.
- `autoline.rs`, `actions.rs`, `state.rs`, `tokens/table.rs`: the expected names follow.
- `notify.rs` and `statusline` tests stay green untouched.

Tests and docs use `example.com` addresses only; no render is committed.

## 6. Risks

- **Wider sentences in narrow terminals.** Caught by done-when 4; the cost is a cut reason at 80
  columns for two long addresses, accepted in §2.
- **One account under two names.** A notification says `1 · alex` where the TUI says
  `1 alex@example.com`. The position is in both, and an alias removes the difference.
