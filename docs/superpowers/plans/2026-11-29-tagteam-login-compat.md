# tagteam login — increment 2 (compat) implementation plan

**Status:** In progress

> **For agentic workers:** REQUIRED SUB-SKILL: the `plan-run` skill runs this plan task by task.
> Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `cargo xtask compat` gains the `auth-login-env` check, which needs no account, and
`cargo xtask compat login` logs the test account in through `tagteam login`.

**Architecture:** The check is one more `Standalone` check: it starts the real
`claude auth login --claudeai` in a scratch home whose Keychain item names were seen free, with
`BROWSER` set to a recorder, judges what the recorder got without keeping the URL, and stops the
child before any login completes. A run that selects only `Standalone` checks opens no compat
store and no vault, so the check runs on a machine with no test account (Linux in Docker).
`compat login` replaces `/login` in a scratch `claude` plus `tagteam add` with one
`tagteam login`, so the scratch directory never holds the login and is always removed.

**Tech stack:** Rust 2024, toolchain 1.100.1; `crates/xtask` only, no new dependency; unit
tests with `/bin/sh` stand-ins for `claude` and `tagteam`.

**Spec:** `docs/superpowers/specs/2026-11-28-tagteam-login-design.md`, increment 2 (§7, row 2):
§4's two compat bullets, and §1.3's last bullet. Cited "S§n"; the core spec is "core §n". Line
references are as of `d5b0f818` and will drift.

**Size:** about 285 lines of non-test code (Task 1 ~150, Task 2 ~60, Task 3 ~75), against S§7's
225. The stop line is 337 (S§7's estimate and a half).

## Global Constraints

- Only `crates/xtask`, `CONTRIBUTING.md` and the two specs change. Nothing under
  `crates/tagteam*` changes, and `crates/tagteam-core/src/autoswitch.rs`, `CHANGELOG.md` and
  `README.md` are not touched (PR #66 is open on them). No CHANGELOG entry: no user sees compat.
- No new dependency; `Cargo.lock` does not change. URL handling is written by hand.
- B.70 (core §15.4, `guard.rs`): compat never names a Claude Code Keychain item without a
  scratch hash suffix, and every child gets a `CLAUDE_CONFIG_DIR` the guard accepts.
- The login URL, which carries the PKCE challenge and the state, never reaches the report, an
  error message or a test's output: only counts and booleans about it do. The child's transcript
  holds the URL, so it is never put in evidence.
- No test touches a real account, the login keychain or the real `claude`: stand-in scripts
  only, started through `Cmd` (which clears the environment). The real `claude` runs only in
  Task 5, and no login completes there.
- Nobody but Michael runs `cargo xtask compat login` against the real `claude`.
- Unit tests that start a pty or a process group run unsandboxed and take `sys::serial()`.

## Review Focus

1. **A scratch home whose eight-hex item suffix is already taken** (another home hashes to the
   same suffix, 1 in 2^32): the check must never run `claude` in it or delete its items. Task 1,
   `a_fresh_home_is_never_one_whose_items_exist`.
2. **A `claude` that never opens the browser** (it ignores `BROWSER`, or exits at once): the
   check fails at the deadline, or at once when the child is gone, and never hangs. Task 1,
   `the_check_fails_on_a_claude_that_opens_nothing`.
3. **A redirect that only looks local** (`localhost.example`, `user@localhost`, two
   `redirect_uri` parameters, one in the fragment): judged not local. Task 1,
   `what_the_browser_got_is_judged_without_keeping_it`.
4. **A machine with no compat store and no vault**: a run of only the checks that need no
   account works, and never starts `tagteam`. Task 2,
   `a_store_less_setup_opens_no_vault_and_starts_no_tagteam`.
5. **A `tagteam login` that fails, or a Ctrl-C while the browser is open**: `compat login` stops
   before the setup token, leaves no scratch directory, and exits 2 or 130. Task 3,
   `a_failed_or_interrupted_tagteam_login_stops_there_and_leaves_no_scratch_directory`.

## Rulings

- **"The live store" in S§4's `auth-login-env` bullet is the run's scratch default home**
  (`live/`), as everywhere in compat (`registry.rs:6`). B.70 forbids compat to name the user's
  own unsuffixed item, so the user's real store is not read. The check compares a snapshot of
  `live/` (and, on macOS, whether its OAuth item exists) before and after.
- **A run of only `Standalone` checks opens no store**, whether or not one exists. That is what
  "needs no account" (S§4) and "run on macOS and on Linux" (S§1.3) need: Linux has no test
  account. It applies to `locked-file-probe` too, which never used the store. Such a run still
  builds `tagteam`, so there is one setup path; it starts it never.
- **The child gets a terminal** (`Cmd::pty`), as the hand-run probe of increment 1a did
  (`script`): what `claude auth login` does without one is not what `tagteam login` relies on.
- **The child is stopped with a typed Ctrl-C, and its exit code is noted, not judged.** #72
  proposed recording what Claude Code exits with on Ctrl-C; the check has to stop the child
  anyway.
- **Carried finding 1** (increment 1's plan, "Carried to increment 2's plan"): taken for the
  home the new check makes. `Ctx::fresh_home` sees both items absent before the directory
  exists, so `forget`, in the check and in teardown, deletes only items made in this run. A
  store-less teardown deletes no Keychain item at all. `compat login`, which now forgets its
  `live/` on failure too, first sees that home's item names free, and forgets nothing when
  they are not. The homes existing checks make with `new_home`, and a run's `live/` at
  teardown, keep their behaviour: a proposed follow-up, outside this increment.
- **The default home's items must be absent for `auth-login-env`**, before and after: the
  check runs before anything is activated, so "present" is never a baseline to compare with.
- **Carried finding 2**: taken. Task 3's stand-in `tagteam` keeps account rows apart from vault
  files.
- **`compat login` always removes its scratch directory.** It was kept on failure because
  `/login` left the only copy of the login in `live/`. `tagteam login` keeps the login in its
  own throwaway home under the compat store and cleans that up itself (S§3.7), so the scratch
  directory holds no login at any point.
- **First login or renewal:** `tagteam login compat-oauth` when the compat store already lists
  that alias, so a login for another account is refused by tagteam (S§3.5); otherwise
  `tagteam login --alias compat-oauth`.
- **Core §15.4 is amended** (the test account bullet, the checks list), marked as the other
  amendments are, and S§6 gains the bullet that names it. S§6 did not list §15.4; without the
  amendment the core spec would describe a login flow that no longer exists.

## File structure

| File | Responsibility |
|---|---|
| `crates/xtask/src/compat/ctx.rs` | `Ctx::fresh_home`: a new home whose item names are free |
| `crates/xtask/src/compat/sys.rs` | `Pty::interrupt`: a typed Ctrl-C |
| `crates/xtask/src/compat/checks/standalone.rs` | `auth_login_env`, the recorder, `judge` |
| `crates/xtask/src/compat/checks/mod.rs` | the check's registration |
| `crates/xtask/src/compat/run.rs` | the store-less run: selection, setup, teardown |
| `crates/xtask/src/compat/login.rs` | `compat login` through `tagteam login` |
| `CONTRIBUTING.md`, core spec §15.4, login spec §6 | records |

## Order

| Task | Depends on | Tier | Non-test lines |
|---|---|---|---|
| 1 The `auth-login-env` check | none | sp-standard | ~150 |
| 2 A run without the store | 1 | sp-standard | ~60 |
| 3 `compat login` through `tagteam login` | 1, 2 | sp-standard | ~75 |
| 4 Records | none | sp-mechanical | docs |
| 5 Live runs | 1, 2 | controller, unsandboxed | 0 |
| 6 Verification | 1–5 | controller, unsandboxed | 0 |

Tasks 1 to 3 each build `xtask` in the one checkout, so they form a chain. Task 4 builds nothing.

---

### Task 1: The `auth-login-env` check

**Depends on:** none.

**Files:**
- Modify: `crates/xtask/src/compat/ctx.rs` (beside `new_home`, `:216-223`; tests in its module)
- Modify: `crates/xtask/src/compat/sys.rs` (`impl Pty`, `:974-1009`; a test beside the pty tests)
- Modify: `crates/xtask/src/compat/checks/standalone.rs`
- Modify: `crates/xtask/src/compat/checks/mod.rs` (`CHECKS` `:58`, and
  `every_check_is_listed_once_in_phase_order` `:502`)

**Interfaces:**
- Produces:
  ```rust
  // ctx.rs
  /// A new CC home `homes/<prefix>-<12 hex>`, 0700, whose OAuth and managed-key items were both
  /// seen absent before the directory was made.
  pub fn fresh_home(&self, prefix: &str) -> Result<String, HarnessError>;
  /// Whether neither item CC names from `spelling` exists. Off macOS there are none: true.
  pub fn items_free(&self, spelling: &str) -> Result<bool, HarnessError>;
  // `exists(spelling, kind)` answers for one item; an `Err` is an answer that could not be had.
  pub(crate) fn items_free_with(&self, spelling: &str,
      exists: &mut impl FnMut(&str, ItemKind) -> Result<bool, HarnessError>)
      -> Result<bool, HarnessError>;
  fn fresh_home_with(&self, prefix: &str,
      exists: impl FnMut(&str, ItemKind) -> Result<bool, HarnessError>)
      -> Result<String, HarnessError>;
  // sys.rs
  /// Types Ctrl-C (byte 0x03) into the terminal.
  pub fn interrupt(&mut self) -> io::Result<()>;          // on Pty
  // checks/standalone.rs
  pub fn auth_login_env(ctx: &mut Ctx) -> Result<Outcome, HarnessError>;
  fn auth_login_env_within(ctx: &mut Ctx, deadline: Duration) -> Result<Outcome, HarnessError>;
  const LOGIN_ARGS: [&str; 3] = ["auth", "login", "--claudeai"];
  #[derive(Debug, PartialEq, Eq)]
  struct Opened { arguments: usize, https: bool, redirect_uris: usize, on_localhost: bool }
  fn judge(recorded: &[u8]) -> Option<Opened>;
  ```

- [ ] **Step 1: Write the failing tests for `fresh_home`** (`ctx.rs` tests, a `Ctx::offline`
  over `make_scratch()`):
  - `a_fresh_home_is_never_one_whose_items_exist`, run twice: `exists` answers `Ok(true)` only
    for the first spelling's `ItemKind::ManagedKey` (its OAuth item absent), then only for the
    first spelling's `ItemKind::OAuth`. Each time the result is the second spelling, which is a
    directory with mode 0700 named `homes/x-<12 hex>` that `roots.services` accepts; `homes/`
    holds exactly that one entry (the first candidate was never created, so no teardown can
    name its items); and `exists` was asked about both kinds of the spelling returned.
  - `an_unreadable_item_answer_makes_no_home`: `exists` answers `Ok(false)` for OAuth and
    `Err(harness("unreadable"))` for the managed key: the error is returned as it is and
    `homes/` is empty.
  - `a_fresh_home_gives_up_after_four_taken_names`: `exists` always `Ok(true)`: an error naming
    the prefix, four spellings asked about, `homes/` empty.
- [ ] **Step 2: Run them and see them fail.**
  `cargo test -p xtask --locked compat::ctx::tests::a_fresh_home` (and the other two names).
  Expected: they do not compile (`fresh_home_with` is missing).
- [ ] **Step 3: Implement.** `items_free_with` asks `exists` for `ItemKind::OAuth` and
  `ItemKind::ManagedKey`, always both, and is true only when both answer `Ok(false)`; an `Err`
  is returned. `fresh_home_with`, for each of at most four candidates: build the spelling, pass
  it to `self.roots.services`, ask `items_free_with`; when free, make the directory with
  `private_dir` and return. The real `exists`, which `items_free` and `fresh_home` pass on
  macOS, is `self.item(spelling, kind)?.exists()`: `Present` is `Ok(true)`, `Absent` is
  `Ok(false)`, `Unreadable` is a harness error naming the service. Off macOS `items_free` is
  `Ok(true)` and `fresh_home` passes an `exists` that answers `Ok(false)`.
- [ ] **Step 4: Run them and see them pass.**
- [ ] **Step 5: Write the failing test for `Pty::interrupt`** (`sys.rs` tests, with `serial()`
  and the module's `test_roots`): `a_typed_ctrl_c_reaches_the_foreground_process`: a pty
  running `/bin/sh -c 'trap "exit 7" INT; echo ready; /bin/sleep 30 & wait'`; once the
  transcript holds `ready` (within 5 s), `interrupt()`, then `finish(Duration::from_secs(5))`
  is `Ok(Some(7))` in under 5 s. If a platform's `script` does not pass the code on, report it
  instead of weakening the assertion.
- [ ] **Step 6: Run it and see it fail; implement `interrupt`; see it pass** (unsandboxed).
- [ ] **Step 7: Write the failing tests for `judge`** (`standalone.rs` tests), one table in
  `what_the_browser_got_is_judged_without_keeping_it`. The recorder's format is the argument
  count, then each argument, each followed by a NUL. With
  `U = "https://claude.ai/oauth/authorize?code=true&client_id=c&redirect_uri="`:

  | recorded | `judge` |
  |---|---|
  | `1\0` + U + `http%3A%2F%2Flocalhost%3A54545%2Fcallback&state=s\0` | `Some(Opened { 1, true, 1, true })` |
  | the same with `http%3A%2F%2Flocalhost%3A54545` (no path) | `on_localhost: true` |
  | `http%3A%2F%2Flocalhost%2Fcallback` (no port) | `on_localhost: true` |
  | `http%3A%2F%2Flocalhost.example%2Fcallback` | `on_localhost: false` |
  | `http%3A%2F%2Fuser%40localhost%2Fcallback` | `on_localhost: false` |
  | `https%3A%2F%2Flocalhost%2Fcallback` | `on_localhost: false` |
  | `http%3A%2F%2Flocalhost%3A999999%2F` | `on_localhost: false` |
  | `http%3A%2F%2Flocalhost%3A99999%2F`, and `%3A0%2F` (ports out of range) | `on_localhost: false` |
  | `http%3A%2F%2Flocalhost%3A65535%2F` | `on_localhost: true` |
  | `1\0https://?redirect_uri=http%3A%2F%2Flocalhost%2F\0` (no host) | `https: false` |
  | `1\0https://claude.ai/#?redirect_uri=http%3A%2F%2Flocalhost%2F\0` | `redirect_uris: 0, on_localhost: false` |
  | `http%3A%2F%2Flocalhost%3A1%2F%ZZ` (a bad escape) | `on_localhost: false` |
  | two `redirect_uri` parameters, both local | `redirect_uris: 2, on_localhost: false` |
  | `redirect_uri` only after a `#` | `redirect_uris: 0, on_localhost: false` |
  | `1\0http://claude.ai/?redirect_uri=http%3A%2F%2Flocalhost%2F\0` | `https: false`, `on_localhost: true` |
  | `2\0a\0b\0` | `Some(Opened { 2, false, 0, false })` |
  | `0\0` | `Some(Opened { 0, false, 0, false })` |
  | empty, `x\0`, `1\0` (count without its argument) | `None` |

  And `the_login_arguments_are_the_provider_s`: `LOGIN_ARGS` equals
  `ClaudeCode::new(<a FakeKeychain>, Platform::Linux).login_args(None)`.
- [ ] **Step 8: Run them and see them fail; implement `judge`.** The fragment, from the first
  `#`, is dropped before anything else is read. One argument is `https` when it starts with
  `https://` and what follows, up to the first `/` or `?` or the end, is not empty. The query
  is what follows the first `?`. A parameter counts when its name is exactly `redirect_uri`.
  With exactly one, its value is percent-decoded (`+` is left alone; a bad escape decodes to
  nothing) and is on localhost when it is `http://localhost`, then nothing, or `:` and a
  decimal port from 1 to 65535, then the end or a `/`. See them pass.
- [ ] **Step 9: Write the failing tests for the check** (`standalone.rs` tests, unsandboxed,
  `serial()`). Each builds a `Ctx::offline` over `make_scratch()`, sets `ctx.claude` to a 0755
  `/bin/sh` stand-in written into the scratch directory, and calls
  `auth_login_env_within(&mut ctx, Duration::from_secs(3))`. A stand-in uses absolute paths
  (`/bin/sleep`), since `Ctx::offline` gives its children no `PATH`.
  - `the_check_passes_on_a_claude_that_opens_the_browser_command`: the stand-in first sets
    `trap 'exit 130' INT`, then runs
    `"$BROWSER" 'https://claude.ai/oauth/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A1%2Fcallback&state=SECRETSTATE'`,
    then `/bin/sleep 30 & wait`. The outcome is `Pass`; the outcome's
    `{:?}` does not contain `SECRETSTATE` or `oauth/authorize`; its evidence has a note
    labelled "claude's exit after Ctrl-C" whose value is 130; the check's home has no
    `.credentials.json`; the outcome came back in under 10 s.
  - `the_check_fails_on_a_claude_that_opens_nothing`: a stand-in that only sleeps: `Fail`, its
    summary naming "the browser command got the login URL as its one argument", after about the
    3 s deadline and not 30 s. A stand-in that exits 1 at once: `Fail` too (not an error
    outcome), in under 2 s. A stand-in that runs the browser command only from its `INT` trap,
    so after the deadline: `Fail` too, though the recorder's file exists by then.
  - `the_check_fails_when_a_credential_or_the_default_home_changed`: a stand-in that writes
    `{}` to `$CLAUDE_CONFIG_DIR/.credentials.json` before it opens the browser: `Fail` naming
    "the scratch home holds no credential", and the file is gone afterwards. Another that
    writes a file into the default home (its path written into the script): `Fail` naming "the
    default home did not change".
  - `the_probe_home_is_forgotten_when_the_check_is_cancelled`: the stand-in writes `{}` to
    `$CLAUDE_CONFIG_DIR/.credentials.json`, opens the browser and sleeps; the `Ctx`'s `cancel`
    token is requested (signal 2) by a thread once the recorder's file exists. The check
    returns the interruption error, and no `.credentials.json` is left under `homes/`.
  - In `checks/mod.rs`, add `"auth-login-env"` after `"locked-file-probe"` in
    `every_check_is_listed_once_in_phase_order`.
- [ ] **Step 10: Run them and see them fail.**
- [ ] **Step 11: Implement the check and register it.**
  `auth_login_env` is `auth_login_env_within(ctx, Duration::from_secs(60))`. In order:
  1. `ctx.fresh_home("login-env")`.
  2. The recorder, `<scratch>/login-env-browser`, mode 0700, exactly:
     ```sh
     #!/bin/sh
     printf '%s\0' "$#" "$@" > "$0.tmp" && mv "$0.tmp" "$0.args"
     ```
  3. Before: `checks::snapshot` of `ctx.layout.live()`. On macOS the default home's items must
     be free (`ctx.items_free(&ctx.live())`): the check runs before anything is activated, so a
     taken name, like an answer that cannot be had, is a harness error and `claude` never
     starts.
  4. `ctx.claude(&home, &LOGIN_ARGS).var("BROWSER", &recorder).pty(&ctx.roots)`.
  5. `wait_until(deadline, …)` for `<recorder>.args` to exist or the pty to finish. **Then
     read the recording at once**, before the child is told anything: what the recorder writes
     later does not count.
  6. Stop it: when the pty has not finished, `interrupt()`, whose error is ignored (the child
     may exit under the write); then `finish(Duration::from_secs(10))`. Note "claude's exit
     after Ctrl-C" with the code (null when it had to be ended or had already gone), and
     "claude was still running" with whether it was when the wait ended.
  7. Expect "the browser command got the login URL as its one argument":
     `judge` of the bytes read in step 5 is `Some(Opened { arguments: 1, https: true,
     redirect_uris: 1, on_localhost: true })`. The evidence is those four fields, or
     `"nothing recorded"`.
  8. Expect "the scratch home holds no credential": its `.credentials.json` is absent, and
     `ctx.items_free(&home)` is true. The evidence names what was found, never contents.
  9. Expect "the default home did not change": `checks::changes` is empty and
     `ctx.items_free(&ctx.live())` is still true.
  10. Finish with "`claude auth login` honours `CLAUDE_CONFIG_DIR` and `BROWSER`: one https URL
      with a localhost redirect, and no credential written".

  **The probe home is forgotten on every path once the child has stopped.** Steps 2 to 10 run
  in one inner function that owns the pty, so the pty is dropped (its group ended) when that
  function returns, however it returns. Then `ctx.forget(&home)` runs: whatever is there was
  made in this run (`fresh_home`). The inner function's error comes first; a failed `forget`
  is appended to it, or is the check's error when the inner function passed.

  In `CHECKS`, after `locked-file-probe`: id `auth-login-env`, title "`claude auth login` in a
  scratch home runs the `BROWSER` command with one https URL whose redirect is on localhost,
  and writes no credential (login spec §1.3, §4)", `Phase::Standalone`, not `macos_only`, no
  opt-in.
- [ ] **Step 12: Run the task's tests and see them pass** (unsandboxed):
  `cargo test -p xtask --locked compat::checks` and `compat::ctx::tests::a_fresh_home`,
  `compat::sys::tests::a_typed_ctrl_c`.
- [ ] **Step 13: Commit.** `git add crates/xtask && git commit -m "Add the auth-login-env compat check"`

### Task 2: A run without the store

**Depends on:** 1.

**Files:**
- Modify: `crates/xtask/src/compat/run.rs` (`run` `:168`, `take_run_lock` `:430`, `setup`
  `:438`, `prepare` `:479`, a teardown beside `teardown` `:695`; tests in its module)
- Modify: `crates/xtask/src/compat/login.rs:78-83` (uses `ensure_state_dir`)

**Interfaces:**
- Consumes: `auth-login-env` in `CHECKS` (Task 1).
- Produces (all in `run.rs`):
  ```rust
  /// Whether every selected check needs no account: such a run opens no store and no vault.
  fn store_less(selected: &[usize]) -> bool;
  /// The compat store's directory, made 0700 if it is missing.
  pub fn ensure_state_dir() -> Result<PathBuf, HarnessError>;
  fn setup(args: &CompatArgs, workspace: &Path, reports: &Path, report: &mut Report,
      store_less: bool) -> Result<Ctx, HarnessError>;
  fn prepare(args: &CompatArgs, layout: Layout, home: PathBuf, path: &OsStr, claude: PathBuf,
      tagteam: PathBuf, report: &mut Report, store_less: bool) -> Result<Ctx, HarnessError>;
  fn teardown_store_less(ctx: &mut Ctx, keep: bool, report: &mut Report)
      -> Result<(), HarnessError>;
  ```

- [ ] **Step 1: Write the failing tests** (`run.rs` tests):
  - `only_the_checks_that_need_no_account_run_without_the_store`: with indices found by id in
    `CHECKS`: `store_less` is true for `[locked-file-probe]`, `[auth-login-env]` and both; false
    for `[auth-login-env, auth-status]` and for every index together.
  - `a_store_less_setup_opens_no_vault_and_starts_no_tagteam` (`serial()`): `prepare` with
    `store_less: true`, a `Layout` whose `workspace` is `workspace_root()`, whose `state` is a
    new empty directory and whose `scratch` is `make_scratch()`, a stand-in `claude` that prints
    `2.1.332 (Claude Code)` for `--version`, and `tagteam` at `/nonexistent/tagteam`. It is
    `Ok`; the `Ctx` has no vault and a default `oauth`; `report.claude` is `Some("2.1.332")`;
    the state directory is still empty; `report.setup` has "the account" with a value saying
    no account is used, and no "the settle gate".
  - `a_store_less_teardown_deletes_only_the_scratch_directory` (`serial()`): on a `Ctx::offline`
    with `tagteam` at `/nonexistent/tagteam`: `teardown_store_less(&mut ctx, false, …)` is `Ok`,
    the scratch directory is gone, and `report.teardown` is
    `Some(vec!["scratch directory deleted", TEARDOWN_LAST])`. With `keep: true` the directory
    stays and the steps are `[TEARDOWN_LAST]`.
- [ ] **Step 2: Run them and see them fail** (they do not compile).
- [ ] **Step 3: Implement.**
  - `store_less`: every selected check's phase is `Phase::Standalone`.
  - `ensure_state_dir`: the directory `take_run_lock` names, with its parent created and itself
    made by `ensure_private_dir`; `login.rs`'s `run_login` uses it in place of its own lines.
  - `run`: when store-less, `ensure_state_dir()` before `take_run_lock()` (a harness error as
    the lock's is); `setup(…, store_less)`; teardown is `teardown_store_less` when store-less;
    the kept note's `captured` is true when store-less (nothing was activated).
  - `setup`: when store-less, the store's `tagteam.db` is not required and `report.redact`
    keeps its default (token-shaped runs only: no account's values exist to learn).
  - `prepare`: when store-less, no vault is opened; after `seed_trust` it notes "the account"
    as `"none: only checks that need no account were selected"` and returns the `Ctx`, before
    `list`, the profile guard and the settle gate.
  - `teardown_store_less`: begins the report's teardown; unless `keep`, `quiesce()?`, removes
    the scratch directory and records "scratch directory deleted"; with `keep`, says on stderr
    that the directory is kept; then records `TEARDOWN_LAST`. It names no Keychain item and
    starts no child.
- [ ] **Step 4: Run them and see them pass:** `cargo test -p xtask --locked compat::run`
  (unsandboxed).
- [ ] **Step 5: Commit.** `git commit -m "Run the account-free compat checks without the store"`

### Task 3: `compat login` through `tagteam login`

**Depends on:** 1, 2.

**Files:**
- Modify: `crates/xtask/src/compat/login.rs` (the module comment, `login_in` `:104`, `kept`
  `:128`, `log_in` `:145`, and the tests' stand-ins and the two scratch-directory tests)

**Interfaces:**
- Consumes: `ensure_state_dir` (Task 2); `Ctx::items_free` and `Ctx::items_free_with`
  (Task 1, the latter `pub(crate)`); `tagteam login ACCOUNT` and `tagteam login --alias ALIAS`
  (increment 1b, `crates/tagteam/src/cli.rs:108`).
- Produces: `login_in` keeps its signature and calls
  `login_in_with(…, exists: impl FnMut(&str, ItemKind) -> Result<bool, HarnessError>)`, the
  tests' seam, with the real answer; `log_in` gains the same last parameter. `kept` is removed.

- [ ] **Step 1: Rewrite the stand-ins and write the failing tests** (`login.rs` tests).
  `fakes(bin, login_exit, vault)`:
  - `tagteam` appends its arguments as one line to `bin/calls`. `login`: when `bin/wait`
    exists, it creates `bin/ready` and waits up to 5 s for `bin/go`; then, when `login_exit`
    is 0, it creates `$XDG_DATA_HOME/tagteam/tagteam.db` (empty), the row file `bin/row-oauth`
    and, when `vault`, the vault file `$XDG_DATA_HOME/tagteam/vault/1.json`; it exits
    `login_exit`. `add-token` creates `bin/row-setup` and, when `vault`, `vault/2.json`.
    `remove` deletes `bin/row-setup`. `list` prints an `accounts` array with the
    `compat-oauth` row (id `1`) only when `bin/row-oauth` exists and the `compat-setup-token`
    row (id `2`) only when `bin/row-setup` exists. Rows and vault files are separate files.
  - `claude` appends `claude <arguments>` to `bin/calls` and exits 0.
  - `login_with(bin, login_exit, vault, token)` reuses one `state` directory per `bin`
    (`bin/state`), so a second call sees the first one's store.

  Tests (the two existing scratch-directory tests are replaced by these):
  - `a_first_login_names_the_alias_and_a_renewal_names_the_account`: the first `login_with` is
    `Ok`, its scratch directory is gone, and `bin/calls` holds, in order, `login --alias
    compat-oauth`, `claude setup-token`, `remove compat-setup-token`, `add-token --alias
    compat-setup-token`; no line is `add --alias compat-oauth` and no line is a bare `claude`.
    The second `login_with` on the same `bin` is `Ok`, and the first line it adds that starts
    with `login` is `login compat-oauth` (a `list --json` comes before it). `finish` is
    `EXIT_PASS` for both.
  - `a_failed_or_interrupted_tagteam_login_stops_there_and_leaves_no_scratch_directory`:
    with `login_exit` 1: the error contains `tagteam login failed`, `bin/calls` has no
    `setup-token` and no `add-token` line, the scratch directory is gone, `finish` is
    `EXIT_HARNESS`. With `bin/wait` present and a thread that waits for `bin/ready`, requests
    signal 2 on the token and creates `bin/go`: the error starts with `interrupted by SIGINT`,
    the scratch directory is gone, `finish` is 130.
  - `a_login_the_vault_does_not_hold_fails_though_the_store_lists_it`: `vault: false`:
    `list` names both aliases, no vault file exists, and the error contains `compat's vault
    does not hold compat-oauth` and `default keychain`; the scratch directory is gone; `finish`
    is `EXIT_HARNESS`. (With the final vault check removed this test fails: the run would be
    `Ok`.)
  - `a_scratch_home_whose_item_names_are_taken_is_never_used_or_forgotten`: `log_in`'s steps
    are reached through a seam that takes the `exists` answer (as `fresh_home_with` does);
    with the default home's managed-key item answered present, the error says the scratch
    home's Keychain item names are taken and to run again, `bin/calls` does not exist (nothing
    ran), and `exists` was asked only the two questions (no delete follows).
  - `a_scratch_directory_that_cannot_be_removed_is_an_error`: a stand-in `claude` whose
    `setup-token` makes `$CLAUDE_CONFIG_DIR/kept/` with a file in it and then mode 0500 on
    `kept/`: the login's steps pass, the result is an error naming the scratch directory, and
    `finish` is `EXIT_HARNESS` (the test restores the mode and removes it).
- [ ] **Step 2: Run them and see them fail:** `cargo test -p xtask --locked compat::login`.
- [ ] **Step 3: Implement.**
  - `log_in`, after the vault is open and the `Ctx` is built, as today: guard `live/`. Then,
    before anything runs in it, its item names must be free (`ctx.items_free(&live)`, through
    the test seam): when they are not, or the answer cannot be had, `log_in` returns "the
    scratch home's Keychain item names are taken (<services>); nothing was run: run `cargo
    xtask compat login` again", and **nothing is forgotten**. Only past this point is `live/`
    this run's own.
  - Seed `live/`. The account is being renewed when the compat store's `tagteam.db` exists and
    `ctx.list()` names `ALIAS_OAUTH`. Say, on stderr: "Log in with the dedicated test account
    in the browser that opens, or paste the code where claude asks for it. Never use an account
    you work with: compat refreshes its login." Run `tagteam login compat-oauth` for a renewal,
    else `tagteam login --alias compat-oauth`, `attached`. Any end but exit 0 is the error
    "tagteam login failed; its own message, above, says why and whether anything was stored",
    and nothing after it runs. The setup-token steps, the listing and the vault check follow
    unchanged.
  - Whatever the steps after the free-names check returned, `log_in` then forgets `live/`
    (`ctx.forget`) and locks the vault. The steps' error comes first; a failed `forget` is
    appended to it, or is the error when the steps passed.
  - `login_in` removes the scratch directory on every path. `log_in`'s error comes first; a
    removal that fails is appended to it, naming the directory, or is the error when `log_in`
    passed. `kept`, and the item name `login_in` computed for it, go.
  - The module comment and `login_in`'s say what is true now: the login is made by
    `tagteam login`, which keeps it in its own throwaway home under the compat store and
    cleans that up; the scratch directory holds only the home `claude setup-token` runs in.
- [ ] **Step 4: Run them and see them pass:** `cargo test -p xtask --locked compat::login`
  (unsandboxed: `attached` children).
- [ ] **Step 5: Commit.** `git commit -m "Log the compat test account in through tagteam login"`

### Task 4: Records

**Depends on:** none.

**Files:**
- Modify: `CONTRIBUTING.md:109-122`
- Modify: `docs/superpowers/specs/2026-09-26-tagteam-core-cli-design.md:3540-3578`
- Modify: `docs/superpowers/specs/2026-11-28-tagteam-login-design.md` (§6, the core spec list)

- [ ] **Step 1: CONTRIBUTING.** The `compat login` line's comment becomes "log the test account
  in (through `tagteam login`); again when its login expires". After the code block, one
  sentence: a run of only the checks that need no account, such as
  `cargo xtask compat --only auth-login-env`, needs no test account and no `compat login`.
- [ ] **Step 2: Core §15.4**, each change marked "*(Amended by the login spec.)*":
  - the test account bullet: `cargo xtask compat login` runs `tagteam login` for the user to
    log the account in, and keeps the login in the compat store; the rest of the bullet stays;
  - the checks list gains: `claude auth login` in a scratch home runs the `BROWSER` command
    with exactly one argument, an `https` URL whose `redirect_uri` is on `localhost`, and
    writes no credential; it needs no account, and a run of only such checks opens no compat
    store.
- [ ] **Step 3: Login spec §6**, one bullet in the core spec list, marked "*(Added with
  increment 2.)*": §15.4: `compat login` goes through `tagteam login`, and the `auth-login-env`
  check.
- [ ] **Step 4: Commit.** `git commit -m "Record the compat changes of tagteam login"`

### Task 5: Live runs (controller, unsandboxed, no code)

**Depends on:** 1, 2.

No login completes in either run: the browser command is a recorder. Neither prints the URL.

- [ ] **Step 1: macOS.** `cargo xtask compat --only auth-login-env`, as a Bash call of its own,
  unsandboxed. Expected: exit 0; `target/compat/report.md` shows `auth-login-env` passed, the
  account as none, and teardown finished. Record Claude Code's version and the noted exit after
  Ctrl-C.
- [ ] **Step 2: Linux**, in Docker as CONTRIBUTING describes (`--init`, a non-root user with a
  passwd entry, `HOME` outside `/tmp`), the checkout mounted read-only, named volumes for the
  target directory and the cargo registry. Two scripts under `.superpowers/probe/` (untracked):
  the outer one, as root, installs `curl ca-certificates procps` and the pinned toolchain,
  makes the user and drops to it; the inner one installs Claude Code
  (`curl -fsSL https://claude.ai/install.sh | bash`), puts it on `PATH`, runs
  `cargo xtask compat --only auth-login-env`, saves its exit status, prints `report.md`, and
  exits with the saved status; the outer one `exec`s the inner, so that status is the
  container's. `docker` is the first word of its own Bash call, with no pipe and no redirect;
  the call's exit status is the verdict.
  Expected: exit 0 and the check passed. Record the image and Claude Code's version.
- [ ] **Step 3:** A failure of the check itself on either platform (Claude Code does not open
  `BROWSER`, or writes a credential) stops the line: report it to Michael with the report. A
  failure to run at all (Docker, the network) is reported in the PR under "Check by hand".
- [ ] **Step 4:** Ask Michael, in the pane and the queue, to run `cargo xtask compat login` in
  his own terminal in this checkout (never through `!`), and then `cargo xtask compat`. It is
  the only run of Task 3 against the real `claude`; until he has, it is the PR's first "Check
  by hand" item. The line does not wait for it.

### Task 6: Verification (controller, unsandboxed)

**Depends on:** 1–5.

- [ ] **Step 1:** On the head, with the pinned toolchain first on `PATH`:
  `cargo fmt --all --check`; the three clippy runs CI makes (`.github/workflows/ci.yml:40-44`);
  `cargo test --workspace --locked --no-fail-fast --features tagteam/test-support`. Expected: no
  diff, no warning, every test passing; report passed/total.
- [ ] **Step 2:** `git diff --stat origin/main -- Cargo.lock CHANGELOG.md README.md
  crates/tagteam-core` is empty.
- [ ] **Step 3:** Measure the non-test size against the stop line (337), and walk S§4's two
  compat bullets and S§1.3's last bullet against the diff; list any gap in the PR body.

## Proposed follow-ups (outside this increment)

- The homes existing checks make with `Ctx::new_home`, and the scratch default home, are
  forgotten at teardown without their item names having been seen free first (carried
  finding 1, for the code this increment does not add).
