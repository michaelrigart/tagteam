# tagteam login — increment 3 (the TUI key) implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status:** Implemented — #74

**Goal:** `L` on the TUI's Accounts screen logs the selected account in again: the TUI steps
aside, `tagteam login N` runs on the real terminal, and the TUI returns on Enter, as `R` does.

**Architecture:** A new `Action::Login(AccountRef)` in `tagteam-tui` that needs the terminal, so
`actions::start` suspends for it. `CliHost::act_foreground` runs it the way it runs `Run`: as a
`tagteam … login N` process of its own (`run_session`), waited for with `run::wait`. It is not
run in-process (`run_here`), because the login command's own wait takes signals out of the
signal token: a SIGTERM or SIGHUP meant for the TUI would end the login and then be forgotten,
and the TUI would wait for Enter in place of shutting down (TUI spec §7.3, §10.2). As a child,
the forwarded signal is recorded again exactly as for `Run`. The child is the CLI's own
dispatch, so the event's source is `cli` (S§3.4 step 4).

**Tech stack:** Rust 2024, toolchain through mise; `ratatui`/`crossterm` in `tagteam-tui`; the
binary's tests drive the real binary with the fake `claude` (`--features tagteam/test-support`),
the pty tests on a pseudo-terminal, outside the sandbox.

**Spec:** `docs/superpowers/specs/2026-11-28-tagteam-login-design.md`, increment 3 (§7), cited
"S§n": S§3.10, S§3.9's last paragraph and S§4's TUI bullet. The TUI specs are
`2026-10-14-tagteam-tui-design.md` ("TUI §n") and `2026-10-20-tagteam-tui-redesign-design.md`
("redesign §n"). Line references are as of `d5b0f818` and will drift.

**Size:** the spec estimates about 200 lines of non-test code. Over 300 stops the run and goes
to Michael (design-records); heading past it is reported to him as soon as it shows.

## Decisions this plan takes (inside S§3.10 and S§8)

- **The key is `L`.** Free on every screen; shifted like the other keys that hand the terminal
  over or reach beyond the table (`R`, `A`, `D`, `P`).
- **`L` asks first**, with the proceed dialog `R` uses: a stray key must not open a browser.
- **A child process, not in-process** (Architecture).
- **The empty state.** S§3.9 says the "No accounts yet" sentence changes with the key, but
  S§3.10's key logs in the *selected* account, and with no accounts none is selected. The
  sentence therefore names the command, as the CLI's own "No accounts yet" does, and keeps `A`:
  ``Run `tagteam login`, or press A to add the login <launch> holds now.``
  A key that logs in a new account from the TUI would be a spec change and is not built.
- **The remedy says to select the account.** The full list draws a remedy under every account
  that needs a login, selected or not, and `L` acts on the selected one.
- **Left as they are:** the one-account hint (`add_hint`) and the unmanaged-login banner. Both
  describe `A`, which stays, and the path they describe works.
- **An API-key account** gets no special case: `L` runs `tagteam login N`, which refuses it in
  its own words on the terminal.

## Global Constraints

- No new dependency; `Cargo.lock` does not change.
- Nothing in `crates/xtask`, and nothing in `crates/tagteam-core/src/autoswitch.rs`.
- tagteam never prints, stores or logs a credential, the login URL or a pasted code; the TUI
  captures none of the login's output (it goes to the terminal).
- No test touches a real account, the login Keychain or the real Claude Code home: the fake
  `claude`, the file or fake Keychain and temporary directories only. Nobody runs a real login.
- `A` (add the live login) keeps its key, its help row and its behaviour.
- No explanatory comments beyond the doc comments the surrounding code carries; match it.
- Implementers run the suites for what they changed and the linters, never the full suite, and
  do not commit.
- Commands: `mise exec -- cargo test -p tagteam-tui`, `mise exec -- cargo test -p tagteam
  --features test-support --test tui_host`, and, outside the sandbox, `… --test tui_pty`;
  `mise exec -- cargo fmt --all --check`; `mise exec -- cargo clippy --workspace --all-targets
  --all-features -- -D warnings`.

## Review Focus

1. **A SIGTERM or SIGHUP to the TUI during a login** ends the login, cleans its directory up,
   and shuts the TUI down without waiting for Enter (Task 2's stub and pty tests).
2. **Ctrl-C during the browser login** cancels the login only: nothing stored, the login
   directory gone, the TUI back after Enter (Task 2's pty test).
3. **The selected account moved elsewhere since the TUI read it:** `--expect-account` refuses
   before any child `claude` starts (Task 2's pty test).
4. **`L` with no account selected, while another action runs, right after an overlay closed, or
   once the store is newer than the build** does nothing or says why, as `R` does (Task 1).
5. **A login that fails** (wrong account, non-zero child): the TUI says
   `login failed · its output is above in your terminal's scrollback` and re-reads its views
   (Task 1's outcome test; the failure itself is increment 1b's).

---

### Task 1: `Action::Login` and the `L` key

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-tui/src/host.rs` (the `Action` enum and its methods, its tests)
- Modify: `crates/tagteam-tui/src/actions.rs` (`handle_action_key`, `account_key`, `on_done`,
  tests)
- Modify: `crates/tagteam-tui/src/state.rs` (`label_of`)
- Modify: `crates/tagteam-tui/src/update.rs:266` (the guard after an overlay closes)
- Modify: `crates/tagteam-tui/src/keys.rs` (the `KEYS` table, `states`)
- Modify, only if a test there enumerates the bound keys: `crates/tagteam-tui/src/decode/mod.rs`

**Interfaces:**
- Produces: `Action::Login(AccountRef)`, placed after `Run`.
  - `args()`: `["--provider", P, "--expect-account", ID, "login", N]`: no `--no-color`, as for
    `Run`, because the output is on the terminal.
  - `name()`: `"login"`. `label()`: `format!("logging in {}", named(a))`.
  - `writes_store()`: true. `needs_terminal()`: true, for `Run` and `Login`; its doc comment
    says so.

- [ ] **Step 1: Write the failing tests**

  In `host.rs`:
  - `login_names_its_account_and_keeps_its_colour`: `args(&Action::Login(account(2)))` is
    `"--provider claude-code --expect-account 0192-abc login 2"`; `name()` is `"login"`;
    `needs_terminal()` and `writes_store()` are true.

  In `actions.rs`, beside the `R` tests (`actions.rs:536-575`) and by extending them where one
  case fits:
  - `l_asks_and_enter_hands_the_terminal_to_the_login`: on `loaded(2)` with account 1 selected,
    `L` returns no command and opens `Overlay::Proceed` whose `question` is
    `"Log in to Claude Code as <short name of 1> in this terminal?"`, `detail` is
    `"tagteam steps aside while the browser login runs, then comes back."`, `go` is `"starts"`
    and `then` is `ProceedThen::Start(Action::Login(sel(1)))`; `⏎` then returns
    `[Cmd::Suspend(Action::Login(sel(1)))]`, with `state.running == Some(Action::Login(sel(1)))`
    and `state.on_terminal`.
  - Add `'L'` to the key lists of the existing loops at `actions.rs:766` (another action runs:
    the busy toast, nothing started) and `actions.rs:807` (store newer than the build: refused).
  - Extend `with_no_accounts_only_add_doctor_and_help_do_anything` (`actions.rs:844`) with `L`:
    no command, no overlay.
  - Extend `a_suspended_run_that_asks_again_is_not_asked_about` with `Action::Login(sel(1))`:
    `ActionOutcome::NeedsTerminal` opens no dialog and leaves nothing running.
  - Extend `a_suspended_action_s_outcome_toasts_from_its_exit_code` with `Login`: exit 0 is a
    `Done` toast `login finished`; exit 1 is a `Failed` toast
    `login failed · its output is above in your terminal's scrollback`.

  In `update.rs`, extend the test of the post-overlay guard (T2-18) with `L`, if one lists the
  keys. `keys.rs`'s `every_key_the_table_lists_is_handled` covers the new row once `states` has
  its arm.

  In `overlay/help.rs`, a test that does not iterate `KEYS`:
  `accounts_help_lists_the_login_key`: the help drawn on Accounts at 80 columns has a line that
  holds `L` followed by `log in again here (confirm)`, and the help drawn on Tokens has none.

- [ ] **Step 2: Run them and see them fail**

  `mise exec -- cargo test -p tagteam-tui`: compile errors on `Action::Login`.

- [ ] **Step 3: Implement**

  - `host.rs`: the variant and the five methods as under Interfaces.
  - `state.rs`: `Action::Login(a)` joins the account arm of `label_of`.
  - `actions.rs`: `'L'` joins the Accounts-only arm of `handle_action_key` and gets an arm in
    `account_key` that opens the proceed dialog above (`display` from `names_of`, the short name
    from `state.short_name`), as `'R'` does. In `on_done`, the first arm's guard becomes
    `!action.needs_terminal()`, and the comment on the second names both.
  - `update.rs`: `'L'` joins the guarded keys.
  - `keys.rs`: a row after `R`: `screen: Some(Screen::Accounts)`, `keys: "L"`,
    `does: "log in again here (confirm)"`, `footer: Footer::No`, `probes: &[shifted('L')]`; and
    `'L'` in `states`' Accounts arm.

- [ ] **Step 4: Run the suite and the linters**

  `mise exec -- cargo test -p tagteam-tui`, fmt and clippy: all pass. The help overlay's width
  tests (`overlay/help.rs`) pass with the new row unchanged; if one fails, shorten nothing
  silently: report it.

- [ ] **Step 5: Hand back** (the controller commits: `Add the TUI's L key and its login action`)

### Task 2: The host runs the login on the terminal

**Depends on:** Task 1 (`Action::Login`, its `args()` and `needs_terminal()`).

**Files:**
- Modify: `crates/tagteam/src/tui_host.rs`
- Test: `crates/tagteam/tests/tui_host.rs`, `crates/tagteam/tests/tui_pty.rs`

**Interfaces:**
- Consumes: `Action::Login(AccountRef)` and `Action::args()` from Task 1.
- Produces: nothing a later task calls.

- [ ] **Step 1: Write the failing tests**

  `tests/tui_host.rs`, by extending the `Run` tests over both actions (a loop over the two
  constructors with `"run"` and `"login"`). Each iteration builds its own `Home`, stub, host,
  signal token and sender: the `Run` case leaves its SIGTERM recorded and its `ready` line in
  the stub's file. `signal_once_ready` changes first: when its ten seconds pass without the stand-in's
  `ready`, it requests SIGTERM in the token and only then panics, so a foreground action that
  never spawned the stand-in stops waiting on the terminal and `sender.join()` fails the test.
  With that, the `Login` cases run red and on revert like any other: in-process the login finds
  no agent (the test's `Env` carries no `PATH`), so nothing outside the home is started.
  - `run_starts_tagteam_run_on_the_account_and_a_sigterm_is_forwarded_and_kept`: for `Login`
    the stand-in records `["--provider", "claude-code", "--expect-account", <id>, "login", "1"]`,
    the exit is 143, the stand-in caught `["15"]` once, and `signal.requested()` is
    `Some(SIGTERM)`. Rename the test to cover both.
  - `run_never_runs_inside_the_tui`: `host.act(&Action::Login(..))` is `NeedsTerminal` and
    nothing is spawned.

  `tests/tui_pty.rs` (the fake `claude`'s `auth login` mode; `Home::command` sets
  `FAKE_CLAUDE_HOLD`, which holds a login too, so the first test removes it from the command):
  - `l_logs_the_selected_account_in_on_the_terminal_and_returns`: with the oracle answering
    that the login belongs to `a@x.co`, set up as `login_cli.rs`'s plain `login N` test sets it
    up. `kL`, the question `in this terminal?`, `⏎`; the terminal (not the alternate screen)
    shows `Logged in a@x.co at position 1.` and the return prompt. The one `login` call the
    fake recorded has the arguments `auth login --claudeai --email a@x.co` and a
    `CLAUDE_CONFIG_DIR` under `<data_dir>/login/`. `⏎` brings the accounts table back with
    `login finished`; `q` exits 0 with the terminal restored. Afterwards the store's events
    hold one `login` event whose source is `cli`, `live_email` is still `b@x.co`, and
    `<data_dir>/login/` has no entry.
  - `under_l_a_sigterm_to_the_tui_ends_the_login_and_both_exit`: the login held; once its call
    is `ready`, SIGTERM to the TUI. Exit 143, terminal restored, the output never contains the
    return prompt, the login call caught `[15]`, no `login` event, `<data_dir>/login/` empty.
  - `under_l_ctrl_c_cancels_the_login_and_the_tui_carries_on`: the login held; once its call
    is `ready`, `\x03`; the return prompt; the login call's `(signals, exit)` is
    `([2], Some(130))`, the terminal's Ctrl-C, once; no `login` event; `<data_dir>/login/` empty; `⏎` brings the table back with
    `login failed · its output is above in your terminal's scrollback`; `q` exits 0.
  - `login_on_an_account_moved_elsewhere_is_refused_and_starts_no_login`: as
    `run_on_an_account_moved_elsewhere_is_refused_and_launches_nothing`, with `kL`: the
    terminal shows `tagteam: the selected account changed; nothing was done`, and the fake
    recorded no `login` call.

- [ ] **Step 2: Run them and see them fail**

  `mise exec -- cargo test -p tagteam --features test-support --test tui_host`: the `Login`
  case of the forwarding test fails at `sender.join()` (the stand-in never started). Outside
  the sandbox, `--test tui_pty under_l`:
  `under_l_a_sigterm_to_the_tui_ends_the_login_and_both_exit` fails, because the in-process
  login forgets the SIGTERM and the TUI waits for Enter. If the sandbox refuses `openpty`, say
  so in the hand-back with the output; the controller runs them.

- [ ] **Step 3: Implement**

  In `tui_host.rs`: `act_foreground` matches `Action::Run(_) | Action::Login(_)` to
  `run_session`. `run_session`'s doc comment, the module comment, `exe`'s and `CliHost::new`'s
  say that `Run` and `Login` are each a `tagteam` process of their own and why `Login` is (the
  Architecture paragraph, in two sentences). The "lost track of the session's exit status"
  line names what was lost by the action: `the session's` for `Run`, `the login's` for `Login`.
  `act`'s comment on `needs_terminal` covers both. Nothing else changes: `Action::args()`
  already carries the guard.

- [ ] **Step 4: Run the suites and the linters**

  `--test tui_host` passes; `--test tui_pty` passes outside the sandbox; fmt and clippy pass.

- [ ] **Step 5: Hand back** (the controller commits: `Run the TUI's login as its own tagteam
  process`)

### Task 3: The texts and the records

**Depends on:** Task 1 (the texts name a key that must exist).

**Files:**
- Modify: `crates/tagteam-engine/src/words.rs:840-853` (`remedy`) and its tests
  (`words.rs:2440`, `2674`)
- Modify: `crates/tagteam-tui/src/screens/accounts.rs:442` (the empty state) and the tests that
  quote either sentence (`accounts.rs:1380`, `1396`, `1684`, `2492`, `2593`, `3435`;
  `crates/tagteam-tui/src/view.rs:585`, `630`)
- Modify: `CHANGELOG.md` (Unreleased), `README.md` (where the TUI's keys or a new login are
  described, if anywhere; add nothing new otherwise)
- Modify: `docs/superpowers/specs/2026-10-20-tagteam-tui-redesign-design.md` (§10's table, the
  "No accounts" row at line 477, §11's remedy at line 919 and the example at line 589) and
  `docs/superpowers/specs/2026-10-14-tagteam-tui-design.md:808`, each change marked
  "*(Amended by the [login spec](2026-11-28-tagteam-login-design.md) §3.10.)*"

**Interfaces:** none.

- [ ] **Step 1: Change the tests to the new sentences**

  - The remedy for `NeedsLogin`, `LoginExpired` and `NoLogin`:
    `Select it, then press L to log in to <display name> as <email>.`
    (`Select it, then press L to log in to Claude Code as alex@example.com.`)
  - The empty state:
    ``Run `tagteam login`, or press A to add the login <launch> holds now.``
    (`claude` and `fakeagent` in the two tests; 69 columns with `fakeagent`. If a test's block
    still wraps it, the test joins the wrapped rows; the sentence is not cut further.)
  - One new case in `screens/accounts.rs`, in the full list with two accounts, the second
    selected and the first needing a new login: the first's block shows the remedy above, which
    names selecting it.

- [ ] **Step 2: Run them and see them fail**

  `mise exec -- cargo test -p tagteam-engine words` and `mise exec -- cargo test -p tagteam-tui`.

- [ ] **Step 3: Implement** the two sentences and `remedy`'s doc comment. Grep the workspace for
  `press A` and `then press`: every other hit describes `A` adding the live login and stays.

- [ ] **Step 4: The records**

  - CHANGELOG, under Unreleased → Added: `L` on the TUI's Accounts screen logs the selected
    account in again with `tagteam login N` on the terminal, after a confirm; the help overlay
    lists it, and an account that needs a new login says to press it. Under Changed: the TUI's
    "No accounts yet" names `tagteam login`.
  - The TUI specs' passages listed above, amended in place and marked. Redesign §10 gains the
    row `| Accounts | L | log the selected account in again, here (confirm) | — |`.
  - The login spec and its Status line are not touched here (the Status commit follows the PR).

- [ ] **Step 5: Run the suites and the linters**; **hand back** (the controller commits:
  `Name the L key where an account needs a new login`)

---

## After the tasks (the controller)

1. The full suite once, pty and `cargo-deny` parts outside the sandbox; fmt; clippy.
2. `tagteam tui` against a scratch home with the fake `claude` is what Task 2's pty tests do;
   record their run as the user-style check. A real login in the TUI is Michael's hand check.
3. `change-facts origin/main...feat/tagteam-login-tui` into the ledger; over 300 lines of
   non-test code stops the run.
4. The whole-branch review (`sp-architect`), its fix wave, then Codex's pre-merge review against
   `origin/main...feat/tagteam-login-tui`.
5. Draft PR into `main` with the merge state; then the Status-only commit citing it, with its
   own Codex round. This plan becomes `Implemented` with the PR's number. The login spec's line
   gains the PR, and reads `Implemented` only if #73 has merged by then; otherwise it stays
   `In progress`, said in the PR.
