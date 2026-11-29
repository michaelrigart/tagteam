# tagteam login — increment 2 (compat) implementation plan

**Status:** Implemented — #73

**Completed (2026-11-29):** every task below was run, and this plan is not to be run again. It
was executed as it stood after the sixth plan-review round, without Codex's approval of it, on
Michael's say. What the task reviews and the pre-merge review changed afterwards is in #73, not
here.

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
`tagteam login`, so the scratch directory never holds the login and is always removed. One rule
guards the Keychain: a home is *claimed* once both its item names were seen free, and the new
code deletes items only of a claimed home.

**Tech stack:** Rust 2024, toolchain 1.100.1; `crates/xtask` only, no new dependency; unit
tests with `/bin/sh` stand-ins for `claude` and `tagteam`.

**Spec:** `docs/superpowers/specs/2026-11-28-tagteam-login-design.md`, increment 2 (§7, row 2):
§4's two compat bullets, and §1.3's last bullet. Cited "S§n"; the core spec is "core §n". Line
references are as of `d5b0f818` and will drift.

**Size:** planned at about 305 lines of non-test code against S§7's 225 (stop line 337). Task 1
alone came to about 400; Michael kept the increment whole on 2026-11-29. It ended at about 600
(about 2,040 as `change-facts` counts), which he accepted as an exception to the ceiling (S§7).

## Global Constraints

- Only `crates/xtask`, `CONTRIBUTING.md` and the two specs change. Nothing under
  `crates/tagteam*` changes, and `crates/tagteam-core/src/autoswitch.rs`, `CHANGELOG.md` and
  `README.md` are not touched (PR #66 is open on them). No CHANGELOG entry: no user sees compat.
- No new dependency; `Cargo.lock` does not change. URL handling is written by hand.
- B.70 (core §15.4, `guard.rs`): compat never names a Claude Code Keychain item without a
  scratch hash suffix, and every child gets a `CLAUDE_CONFIG_DIR` the guard accepts.
- The login URL, which carries the PKCE challenge and the state, never reaches the report, an
  error message or a test's output, and compat never writes it to a file: the recorder hands
  it over through a FIFO, which holds nothing at rest. Only counts and booleans about it are
  kept. The child's transcript holds the URL, so it is never put in evidence. A test asserts
  on text that may hold a URL without printing that text on failure.
- No test touches a real account, the login keychain or the real `claude`: stand-in scripts
  only, started through `Cmd` (which clears the environment). The real `claude` runs only in
  Task 5, and no login completes there.
- Nobody but Michael runs `cargo xtask compat login` against the real `claude`.
- Unit tests that start a pty or a process group run unsandboxed and take `sys::serial()`.
- No function takes more than seven arguments (clippy's `too_many_arguments`, which Task 6's
  `-D warnings` runs enforce).

## Review Focus

1. **A scratch home whose eight-hex item suffix is already taken** (another home hashes to the
   same suffix, 1 in 2^32): nothing runs in it and its items are never deleted. Task 1,
   `a_home_is_claimed_only_when_both_its_items_are_free` and
   `only_a_claimed_home_is_forgotten`.
2. **A `claude` that never opens the browser, or opens it late** (it ignores `BROWSER`, exits at
   once, or opens it only when interrupted): the check fails at the deadline, or at once when
   the child is gone, and never hangs. Task 1, `the_check_fails_on_a_claude_that_opens_nothing`.
3. **A URL that only looks right** (`localhost.example`, `user@localhost`, a port out of range,
   two `redirect_uri` parameters, one in the fragment, an `https` URL with no host): judged
   wrong. Task 1, `what_the_browser_got_is_judged_without_keeping_it`.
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
  `live/` before and after, and its items must be absent both times: the check runs before
  anything is activated, so "present" is never a baseline to compare with.
- **A run of only `Standalone` checks opens no store**, whether or not one exists. That is what
  "needs no account" (S§4) and "run on macOS and on Linux" (S§1.3) need: Linux has no test
  account. It applies to `locked-file-probe` too, which never used the store. Such a run still
  builds `tagteam`, so there is one setup path; it starts it never.
- **The child gets a terminal** (`Cmd::pty`), as the hand-run probe of increment 1a did
  (`script`): what `claude auth login` does without one is not what `tagteam login` relies on.
- **The child is stopped with a typed Ctrl-C, and its exit code is noted, not judged.** #72
  proposed recording what Claude Code exits with on Ctrl-C; the check has to stop the child
  anyway.
- **Carried finding 1** (increment 1's plan, "Carried to increment 2's plan"): taken for
  everything this increment adds, by one rule in one place. `Ctx::claim` records a home only
  after both its item names were seen free, and `Ctx::forget_claimed` refuses a home that was
  not claimed, so no ordering mistake can delete an item this run did not make. Every run
  claims its `live/` in setup, before its first child, so a taken name stops the run there;
  the check's home and `compat login`'s `live/` are claimed before anything runs in them. A
  name that is taken is a harness error that says to run again; nothing is retried. A
  store-less teardown deletes no Keychain item. The existing `Ctx::forget`, the homes existing
  checks make with `new_home`, and what a full run's teardown forgets keep their behaviour: a
  proposed follow-up.
- **A command that ignores both Ctrl-C and its terminal's hangup is not ended.** `script`
  runs the command in a session of its own, so `Pty`'s group ending and `quiesce` cover
  `script`, not such a command. That holds for every pty check compat has, and is left as it
  is (a proposed follow-up): Claude Code ends on either, and a survivor could not write a
  credential here, since no login completes without a person in a browser and the browser is
  the recorder. The check judges and cleans the homes after `quiesce` all the same.
- **One authority parser judges both URLs** (the login URL's and the redirect's): a host that
  is not empty, and a port, when there is one, from 1 to 65535. Bracketed IPv6 hosts are not
  read and count as wrong; Claude Code uses neither.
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
| `crates/xtask/src/compat/ctx.rs` | `Ctx::claim`, `forget_claimed`, `claimed_home` |
| `crates/xtask/src/compat/sys.rs` | `Pty::interrupt`: a typed Ctrl-C |
| `crates/xtask/src/compat/checks/standalone.rs` | `auth_login_env`, the recorder, `judge` |
| `crates/xtask/src/compat/checks/mod.rs` | the check's registration |
| `crates/xtask/src/compat/report.rs` | `TEARDOWN_NO_STORE`, `teardown_finished` |
| `crates/xtask/src/compat/run.rs` | the store-less run: selection, setup, teardown |
| `crates/xtask/src/compat/login.rs` | `compat login` through `tagteam login` |
| `CONTRIBUTING.md`, core spec §15.4, login spec §6 | records |

## Order

| Task | Depends on | Tier | Non-test lines |
|---|---|---|---|
| 1 The `auth-login-env` check | none | sp-standard | ~170 |
| 2 A run without the store | 1 | sp-standard | ~70 |
| 3 `compat login` through `tagteam login` | 1, 2 | sp-standard | ~65 |
| 4 Records | none | sp-mechanical | docs |
| 5 Live runs | 1, 2, 3 | controller, unsandboxed | 0 |
| 6 Verification | 1–5 | controller, unsandboxed | 0 |

Tasks 1 to 3 each build `xtask` in the one checkout, so they form a chain. Task 4 builds nothing.

---

### Task 1: The `auth-login-env` check

**Depends on:** none.

**Files:**
- Modify: `crates/xtask/src/compat/ctx.rs` (the `Ctx` struct `:145`, beside `new_home` and
  `forget` `:216-259`, `Ctx::offline` `:723`; tests in its module)
- Modify: `crates/xtask/src/compat/run.rs:508` and `crates/xtask/src/compat/login.rs:172` (the
  two other `Ctx` literals gain the new field, empty; `prepare` claims the default home)
- Modify: `crates/xtask/src/compat/sys.rs` (`impl Pty`, `:974-1009`; a test beside the pty tests)
- Modify: `crates/xtask/src/compat/checks/standalone.rs`
- Modify: `crates/xtask/src/compat/checks/mod.rs` (`CHECKS` `:58`, and
  `every_check_is_listed_once_in_phase_order` `:502`)

**Interfaces:**
- Produces:
  ```rust
  // ctx.rs
  /// Whether the item of `kind` that CC names from a spelling exists; an `Err` is an answer
  /// that could not be had. `security` in a run on macOS; a stand-in in every unit test.
  pub type ItemLookup = Box<dyn Fn(&Roots, &str, ItemKind) -> Result<bool, HarnessError>>;
  /// The real lookup on macOS; elsewhere CC keeps no items, so every answer is `Ok(false)`.
  pub fn real_items(macos: bool) -> ItemLookup;
  // ctx.rs: fields of Ctx
  /// How `claim` asks whether an item exists.
  pub items: ItemLookup,
  /// The homes whose two item names were seen free before anything ran in them (`claim`).
  pub claimed: RefCell<Vec<String>>,
  // ctx.rs: methods of Ctx
  /// Records `spelling` as this run's own once the guard accepts it and neither item CC names
  /// from it exists. A taken name, or an answer that could not be had, is an error, and the
  /// home is not recorded.
  pub fn claim(&self, spelling: &str) -> Result<(), HarnessError>;
  /// `forget`, for a home `claim` recorded; any other home is refused and nothing is deleted.
  pub fn forget_claimed(&self, spelling: &str) -> Result<(), HarnessError>;
  /// A new CC home `homes/<name>`, 0700, claimed before its directory is made.
  pub fn claimed_home(&self, name: &str) -> Result<String, HarnessError>;
  // sys.rs
  /// Types Ctrl-C (byte 0x03) into the terminal.
  pub fn interrupt(&mut self) -> io::Result<()>;          // on Pty
  // checks/standalone.rs
  pub fn auth_login_env(ctx: &mut Ctx) -> Result<Outcome, HarnessError>;
  // `deadline`: how long the browser command has; `patience`: how long a typed Ctrl-C has.
  fn auth_login_env_within(ctx: &mut Ctx, deadline: Duration, patience: Duration)
      -> Result<Outcome, HarnessError>;
  const LOGIN_ARGS: [&str; 3] = ["auth", "login", "--claudeai"];
  #[derive(Debug, PartialEq, Eq)]
  struct Opened { arguments: usize, https: bool, redirect_uris: usize, on_localhost: bool }
  fn judge(recorded: &[u8]) -> Option<Opened>;
  /// The host and port of `authority` (`[userinfo@]host[:port]`): `None` for a host that is
  /// empty or holds anything but ASCII letters, digits, `-` and `.`, or a port that is not a
  /// decimal number from 1 to 65535.
  fn host_port(authority: &str) -> Option<(&str, Option<u16>)>;
  /// Whether `recorded` is whole: its count, then that many arguments, each ended by a NUL.
  fn whole(recorded: &[u8]) -> bool;
  /// What the recorder wrote into `fifo`, when it was whole before `cutoff`; `Ok(None)` when
  /// `cutoff` passed, or `gone()` held with nothing more to read. Nothing is read once
  /// `cutoff` has passed. A signal recorded in `token` is the interruption error.
  fn read_recording(fifo: &File, cutoff: Instant, token: &Cancel,
      gone: impl FnMut() -> bool) -> Result<Option<Vec<u8>>, HarnessError>;
  ```

- [ ] **Step 1: Write the failing tests for the claim** (`ctx.rs` tests, a `Ctx::offline` over
  `make_scratch()` whose `items` the test replaces with a lookup that answers from, and counts
  into, state the test holds; `spelling` is `<scratch>/homes/x`, not yet a directory):
  - `a_home_is_claimed_only_when_both_its_items_are_free`: `claim` is an error, and
    `ctx.claimed` stays empty, when the lookup answers `Ok(true)` only for
    `ItemKind::ManagedKey`, only for `ItemKind::OAuth`, and when it answers
    `Err(harness("unreadable"))` for the managed key after `Ok(false)` for OAuth; the first two
    errors name the service that is taken and say to run again, the third is the error given.
    Both kinds are asked each time. With `Ok(false)` twice it is `Ok` and `ctx.claimed` holds
    the spelling. `claim("/etc")` is the guard's refusal, and the lookup is never asked.
  - `only_a_claimed_home_is_forgotten`: a home made with `new_home("x")` holding a
    `.credentials.json`: `forget_claimed` is an error naming the home, and the file is still
    there. After `claim` `forget_claimed` is `Ok` and the file is gone.
  - `a_claimed_home_is_claimed_before_it_exists`: `claimed_home("y")` returns
    `<scratch>/homes/y`, a directory with mode 0700 that `ctx.claimed` holds. With the lookup
    answering the managed-key item present, `claimed_home("z")` is an error and `homes/z` does
    not exist: a refused home leaves no directory for a teardown to find.
  - `off_macos_no_item_is_ever_looked_up`: `real_items(false)` answers `Ok(false)` for both
    kinds of any spelling.
- [ ] **Step 2: Run them and see them fail.** `cargo test -p xtask --locked compat::ctx::tests`.
  Expected: they do not compile (`Ctx` has no `items`).
- [ ] **Step 3: Implement.** `claim`: `self.roots.services(spelling)?` first; then ask
  `self.items` for `ItemKind::OAuth` and `ItemKind::ManagedKey`, always both; an `Err` is
  returned; an `Ok(true)` is the error "the Keychain item <service> already exists, so
  <spelling> is not this run's to use: run again"; otherwise push the spelling onto `claimed`.
  `real_items(true)` answers with `CcItem::of(roots, spelling, kind)?.exists()` read as
  `Present` → `Ok(true)`, `Absent` → `Ok(false)`, `Unreadable` → a harness error naming the
  service; `real_items(false)` answers `Ok(false)` and names no item. `forget_claimed` is
  `forget` when `claimed` holds the spelling, else the error "<spelling> was never claimed:
  nothing was deleted". `claimed_home` builds `homes/<name>`, claims it, and only then makes it
  with `private_dir`. In the three `Ctx` literals `claimed` is empty; `items` is
  `real_items(macos)` in `login.rs`, a lookup answering `Ok(false)` in `Ctx::offline`, and in
  `run.rs`'s `prepare` the one its caller gives: `prepare`'s two path parameters become one
  `tools: Tools` (`struct Tools { claude: PathBuf, tagteam: PathBuf, items: ItemLookup }`, in
  `run.rs`), which `setup` builds with `real_items(cfg!(target_os = "macos"))`, so `prepare`
  takes six arguments. In `prepare`, `ctx.claim(&live)?`
  follows the `Ctx` literal at once, before `claude --version`: a refusal is a setup failure,
  for every run.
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
  | `http%3A%2F%2Flocalhost%3A65535%2F` | `on_localhost: true` |
  | `http%3A%2F%2Flocalhost.example%2Fcallback` | `on_localhost: false` |
  | `http%3A%2F%2Fuser%40localhost%2Fcallback` | `on_localhost: false` |
  | `https%3A%2F%2Flocalhost%2Fcallback` | `on_localhost: false` |
  | `http%3A%2F%2Flocalhost%3A999999%2F`, `%3A99999%2F`, `%3A0%2F` (ports out of range) | `on_localhost: false` |
  | `http%3A%2F%2Flocalhost%3A1%2F%ZZ` (a bad escape) | `on_localhost: false` |
  | two `redirect_uri` parameters, both local | `redirect_uris: 2, on_localhost: false` |
  | U + `http%3A%2F%2Flocalhost%2F&redirect%5Furi=https%3A%2F%2Fexample.org%2F` (a second one, its name escaped) | `redirect_uris: 2, on_localhost: false` |
  | `1\0https://claude.ai/#?redirect_uri=http%3A%2F%2Flocalhost%2F\0` (only in the fragment) | `redirect_uris: 0, on_localhost: false` |
  | `1\0http://claude.ai/?redirect_uri=http%3A%2F%2Flocalhost%2F\0` | `https: false`, `on_localhost: true` |
  | `1\0https://?redirect_uri=http%3A%2F%2Flocalhost%2F\0` (no authority) | `https: false` |
  | `1\0https://:443/?redirect_uri=http%3A%2F%2Flocalhost%2F\0` (no host) | `https: false` |
  | `1\0https://user@/?redirect_uri=http%3A%2F%2Flocalhost%2F\0` (no host) | `https: false` |
  | `1\0https://claude.ai:bad/?redirect_uri=http%3A%2F%2Flocalhost%2F\0`, and `:0/`, `:65536/`, `:/` | `https: false` |
  | `1\0https://claude.ai:443/?redirect_uri=http%3A%2F%2Flocalhost%2F\0` | `https: true` |
  | `1\0https://claude.ai:bad:443/?redirect_uri=http%3A%2F%2Flocalhost%2F\0`, and `https://[::1]:443/?…` | `https: false` |
  | `1\0https://bad host/?redirect_uri=http%3A%2F%2Flocalhost%2F\0`, and hosts `a_b`, `a%20b` | `https: false` |
  | U + `http%3A%2F%2F%5B%3A%3A1%5D%3A80%2F` (`http://[::1]:80/`), and `http%3A%2F%2Flocalhost%3Ax%3A80%2F` | `on_localhost: false` |
  | `2\0a\0b\0` | `Some(Opened { 2, false, 0, false })` |
  | `0\0` | `Some(Opened { 0, false, 0, false })` |
  | empty, `x\0`, `1\0` (count without its argument) | `None` |

  And `the_login_arguments_are_the_provider_s`: `LOGIN_ARGS` equals
  `ClaudeCode::new(<a FakeKeychain>, Platform::Linux).login_args(None)`.
- [ ] **Step 8: Run them and see them fail; implement `judge`.** The fragment, from the first
  `#`, is dropped before anything else is read. A URL's authority is what follows its scheme
  and `://`, up to the first `/` or `?` or the end. `host_port` reads an authority: the part
  after its last `@`, split at its last `:` into a host, which must not be empty and may hold
  only ASCII letters, digits, `-` and `.`, and a port, which when there is a `:` must be a decimal number from 1 to
  65535. One argument is `https`
  when it starts with `https://` and `host_port` of its authority is `Some`. The query is what
  follows the first `?`. A parameter counts when its name, percent-decoded as values are,
  is exactly `redirect_uri`. With exactly one, its value is percent-decoded (`+` is left alone; a bad escape decodes to
  nothing) and is on localhost when it starts with `http://`, its authority holds no `@`, and
  `host_port` of that authority is `Some(("localhost", _))`. `whole` is what `judge` needs to
  answer `Some`. See them pass. Add to the table's test: `whole` is false for empty, `1\0`
  and `1\0abc` (no final NUL), true for `0\0` and `1\0abc\0`.
- [ ] **Step 9: Write the failing tests for the check** (`standalone.rs` tests, unsandboxed,
  `serial()`). First `the_recording_is_read_only_before_its_cutoff`, on a FIFO of its own
  opened as the check opens it: a thread writes `1\0abc\0` after 100 ms and the cutoff is 2 s
  away: `Ok(Some(…))` with those bytes. The same write after 600 ms with a cutoff 300 ms away:
  `Ok(None)`, returned at about 300 ms. Only `1\0` written: `Ok(None)` at the cutoff. `gone`
  answering true with nothing written: `Ok(None)` at once. `gone` answering true with
  `1\0abc\0` already written before the call: `Ok(Some(…))`, since what is readable is read
  before the child's exit ends the wait. A `gone` that itself writes `1\0abc\0` just before it
  first answers true (the recorder wrote between the read and the exit): `Ok(Some(…))` too. A token already requested: the
  interruption error.

  Then the check's own. Each builds a `Ctx::offline` over `make_scratch()`, claims its
  default home (`ctx.claim(&ctx.live())`, as `prepare` does), sets `ctx.claude` to a 0755
  `/bin/sh` stand-in written into a separate temporary directory (never the scratch
  directory, which the tests search), and calls
  `auth_login_env_within(&mut ctx, Duration::from_secs(3), Duration::from_secs(2))`. A
  stand-in uses absolute paths
  (`/bin/sleep`), since `Ctx::offline` gives its children no `PATH`. `URL` is
  `https://claude.ai/oauth/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A1%2Fcallback&state=SECRETSTATE`.
  "No file holds the URL" below means: no regular file under the scratch directory contains
  `SECRETSTATE`.
  - `the_check_passes_on_a_claude_that_opens_the_browser_command`: the stand-in first sets
    `trap 'exit 130' INT`, prints `URL` on its terminal as Claude Code does (`echo`), runs
    `"$BROWSER" 'URL'`, then `/bin/sleep 30 & wait`. The outcome is `Pass`. The outcome's
    `{:?}` contains neither `SECRETSTATE` nor `oauth/authorize`, asserted with a fixed message
    that does not print it. Its evidence has a note labelled "claude's exit after Ctrl-C" whose
    value is 130. The check's home has no `.credentials.json`. No file holds the URL. The
    outcome came back in under 10 s.
  - `the_check_fails_on_a_claude_that_opens_nothing`: a stand-in that only sleeps: `Fail`, its
    summary naming "the browser command got the login URL as its one argument", after about the
    3 s deadline and not 30 s. A stand-in that exits 1 at once: `Fail` too (not an error
    outcome), in under 2 s. A stand-in that runs the browser command only from its `INT` trap,
    so after the deadline: `Fail` too, and no file holds the URL.
  - `an_exit_the_harness_forced_is_not_noted_as_ctrl_c_s`: a stand-in that first sets both
    handlers (`trap '' INT`, and exit 0 on `TERM`), only then opens the browser, and waits on a
    sleep: the outcome is
    `Pass`, and the note "claude's exit after Ctrl-C" is null, not 0.
  - `the_check_fails_when_a_credential_or_the_default_home_changed`: a stand-in that writes
    `{}` to `$CLAUDE_CONFIG_DIR/.credentials.json` before it opens the browser: `Fail` naming
    "the scratch home holds no credential", and the file is gone afterwards. Another that
    writes `{}` to `.credentials.json` in the default home (its path written into the script):
    `Fail` naming "the default home did not change", and that file is gone afterwards too.
  - `the_probe_home_is_forgotten_when_the_check_is_cancelled`: the stand-in writes `{}` to
    `$CLAUDE_CONFIG_DIR/.credentials.json`, creates a `ready` file, waits for a `go` file (5 s
    at most), then opens the browser and sleeps. A thread waits for `ready`, requests signal 2
    on the `Ctx`'s `cancel` token, and only then creates `go`. The check returns the
    interruption error; no `.credentials.json` is left under `homes/`, and no file holds the
    URL.
  - In `checks/mod.rs`, add `"auth-login-env"` after `"locked-file-probe"` in
    `every_check_is_listed_once_in_phase_order`.
- [ ] **Step 10: Run them and see them fail.**
- [ ] **Step 11: Implement the check and register it.**
  `auth_login_env` is
  `auth_login_env_within(ctx, Duration::from_secs(60), Duration::from_secs(10))`. In order:
  1. `ctx.claimed_home("login-env")`. The default home was claimed by setup (`prepare`), so
     its items were absent before the run's first child.
  2. The FIFO `<scratch>/login-env-browser.fifo`, made with `/usr/bin/mkfifo -m 600` and
     opened by the check for reading and writing before the child starts, so the recorder
     never waits for a reader and nothing it writes outlives the open descriptor. The
     recorder, `<scratch>/login-env-browser`, mode 0700, exactly:
     ```sh
     #!/bin/sh
     printf '%s\0' "$#" "$@" > "$0.fifo"
     ```
  3. Before: `checks::snapshot` of `ctx.layout.live()`.
  4. `ctx.claude(&home, &LOGIN_ARGS).var("BROWSER", &recorder).pty(&ctx.roots)`.
  5. `read_recording(&fifo, Instant::now() + deadline, &ctx.cancel, || pty.finished())?`. It
     waits in slices of at most 100 ms (`term::wait_readable` on the descriptor). Each turn,
     in this order: the token; the clock (past the cutoff: `Ok(None)`); a read of what is
     readable now, returning the bytes once `whole` holds; and only when nothing was readable,
     `gone()`; when that is true, the clock and one more read of what is readable now, as
     above, before `Ok(None)`: the recorder may have written between the read and the exit. So
     a recording a child left before it exited is still read,
     and what arrives after the cutoff never is.
  6. Stop it. When the pty had already finished, the code is null. Otherwise `interrupt()`,
     whose error is ignored (the child may exit under the write), then
     `wait_until(patience, || pty.finished())`. A signal cuts that wait short, so the token is
     looked at next: a signal recorded in `ctx.cancel` is the interruption error, which leaves
     through the cleanup below like any other. Only when the child ended by itself within
     `patience` is the code the one `finish(Duration::ZERO)` returns; when it did not, the
     code is null, and dropping the pty ends it. Note "claude's exit after Ctrl-C" with the
     code, and "claude was still running" with whether it was when step 5 returned.
  7. Expect "the browser command got the login URL as its one argument":
     `judge` of the bytes step 5 returned is `Some(Opened { arguments: 1, https: true,
     redirect_uris: 1, on_localhost: true })`. The evidence is those four fields, or
     `"nothing recorded"`.

  Steps 2 to 7 run in one inner function that owns the pty and the FIFO's descriptor, so both
  are dropped when that function returns, however it returns; the URL was only ever in the
  FIFO and in memory. **Then, on every path, in this order:**
  - `quiesce()`: nothing in a process group of the harness may still be running (see Rulings
    for what that does not cover). If it fails, that is the check's
    error (after the inner function's own, if it had one), and nothing below runs: a process
    that is still alive could write after the cleanup.
  - When the inner function passed, the final state is judged:
    expect "the scratch home holds no credential" (its `.credentials.json` is absent and, on
    macOS, neither of its items exists; the evidence names what was found, never contents), and
    expect "the default home did not change" (`checks::changes` is empty and, on macOS, neither
    of its items exists).
  - `ctx.forget_claimed(&home)`, and, when the default home's `.credentials.json` or, on
    macOS, one of its items exists now, `ctx.forget_claimed(&ctx.live())`: the child made it,
    since setup saw the names free and nothing has been activated. The inner function's error
    comes first; a failed cleanup step is appended to it, or is the check's error when the
    inner function passed.

  It finishes with "`claude auth login` honours `CLAUDE_CONFIG_DIR` and `BROWSER`: one https
  URL with a localhost redirect, and no credential written".

  In `CHECKS`, after `locked-file-probe`: id `auth-login-env`, title "`claude auth login` in a
  scratch home runs the `BROWSER` command with one https URL whose redirect is on localhost,
  and writes no credential (login spec §1.3, §4)", `Phase::Standalone`, not `macos_only`, no
  opt-in.
- [ ] **Step 12: Run the task's tests and see them pass** (unsandboxed):
  `cargo test -p xtask --locked compat::checks`, `compat::ctx::tests`,
  `compat::sys::tests::a_typed_ctrl_c`.
- [ ] **Step 13: Commit.** `git add crates/xtask && git commit -m "Add the auth-login-env compat check"`

### Task 2: A run without the store

**Depends on:** 1.

**Files:**
- Modify: `crates/xtask/src/compat/report.rs` (`TEARDOWN_LAST` `:351`, `teardown_text` `:422`)
- Modify: `crates/xtask/src/compat/run.rs` (`run` `:168`, `conclude` `:378`, `take_run_lock`
  `:430`, `setup` `:438`, `prepare` `:479`, a teardown beside `teardown` `:695`; tests in its
  module)
- Modify: `crates/xtask/src/compat/login.rs:78-83` (uses `ensure_state_dir`)

**Interfaces:**
- Consumes: `auth-login-env` in `CHECKS`, and `Tools` and `ItemLookup` (Task 1).
- Produces:
  ```rust
  // report.rs
  /// The last step of a teardown that opened no store, so had no vault to lock.
  pub const TEARDOWN_NO_STORE: &str = "no store was opened";
  /// Whether teardown ran to its last step: `TEARDOWN_LAST` or `TEARDOWN_NO_STORE`.
  pub fn teardown_finished(steps: &[&'static str]) -> bool;
  // run.rs
  /// Whether every selected check needs no account: such a run opens no store and no vault.
  fn store_less(selected: &[usize]) -> bool;
  /// The compat store's directory, made 0700 if it is missing.
  pub fn ensure_state_dir() -> Result<PathBuf, HarnessError>;
  fn setup(args: &CompatArgs, workspace: &Path, reports: &Path, report: &mut Report,
      store_less: bool) -> Result<Ctx, HarnessError>;
  fn prepare(args: &CompatArgs, layout: Layout, home: PathBuf, path: &OsStr,
      tools: Tools, report: &mut Report, store_less: bool) -> Result<Ctx, HarnessError>;
  fn teardown_store_less(ctx: &mut Ctx, keep: bool, report: &mut Report)
      -> Result<(), HarnessError>;
  ```

- [ ] **Step 1: Write the failing tests** (`run.rs` tests, and one in `report.rs`; `conclude`
  is private to `run.rs`, so what it says is tested there):
  - `only_the_checks_that_need_no_account_run_without_the_store`: with indices found by id in
    `CHECKS`: `store_less` is true for `[locked-file-probe]`, `[auth-login-env]` and both; false
    for `[auth-login-env, auth-status]` and for every index together.
  - `a_store_less_setup_opens_no_vault_and_starts_no_tagteam` (`serial()`): `prepare` with
    `store_less: true`, a `Layout` whose `workspace` is `workspace_root()`, whose `state` is a
    new empty directory and whose `scratch` is `make_scratch()`, a stand-in `claude` that prints
    `2.1.332 (Claude Code)` for `--version`, `tagteam` at `/nonexistent/tagteam`, and an `items` lookup that answers `Ok(false)` and counts
    its questions (so the test asks the real Keychain nothing). It is
    `Ok`; the `Ctx` has no vault and a default `oauth`; `report.claude` is `Some("2.1.332")`;
    the state directory is still empty; `ctx.claimed` holds the default home, and the lookup was asked twice; `report.setup`
    has "the account" with a value saying no account is used, and no "the settle gate".
    With a lookup that answers the managed-key item present, `prepare` is the claim's error,
    and the stand-in `claude`, which logs each call to a file, was never started.
  - `a_store_less_teardown_deletes_only_the_scratch_directory` (`serial()`): on a `Ctx::offline`
    with `tagteam` at `/nonexistent/tagteam`: `teardown_store_less(&mut ctx, false, …)` is `Ok`,
    the scratch directory is gone, and `report.teardown` is
    `Some(vec!["scratch directory deleted", TEARDOWN_NO_STORE])`. With `keep: true` the
    directory stays and the steps are `[TEARDOWN_NO_STORE]`.
  - `report.rs`, `a_teardown_is_finished_at_either_last_step`: `teardown_finished` is true for
    steps ending in `TEARDOWN_LAST` and in `TEARDOWN_NO_STORE`, false for `[]` and for
    `["daemons stopped"]`; `teardown_text` of a report whose steps are
    `["scratch directory deleted", TEARDOWN_NO_STORE]` starts with `finished:` and does not
    contain "vault".
  - `run.rs`, `a_store_less_run_a_signal_ended_never_mentions_the_vault`: `conclude` with a
    requested token on a report whose steps are `["scratch directory deleted",
    TEARDOWN_NO_STORE]` says "teardown had finished" and not "vault"; on a report with no
    teardown and `store_less: true` it says "nothing was torn down" and not "vault"; with
    `store_less: false` it still says "the vault is locked again".
- [ ] **Step 2: Run them and see them fail** (they do not compile).
- [ ] **Step 3: Implement.**
  - `teardown_finished`, used by `teardown_text` and by `conclude` in place of their own
    comparison with `TEARDOWN_LAST`. `conclude`'s sentence "and the vault is locked again" is
    said only when the run opened a store; `conclude` learns that from the steps' last entry
    not being `TEARDOWN_NO_STORE` and from a new `store_less: bool` argument for a run a signal
    ended before teardown.
  - `store_less`: every selected check's phase is `Phase::Standalone`.
  - `ensure_state_dir`: the directory `take_run_lock` names, with its parent created and itself
    made by `ensure_private_dir`; `login.rs`'s `run_login` uses it in place of its own lines.
  - `run`: when store-less, `ensure_state_dir()` before `take_run_lock()` (a harness error as
    the lock's is); `setup(…, store_less)`; teardown is `teardown_store_less` when store-less;
    the kept note's `captured` is true when store-less (nothing was activated).
  - `setup`: when store-less, the store's `tagteam.db` is not required and `report.redact`
    keeps its default (token-shaped runs only: no account's values exist to learn). It passes
    `Tools`, as Task 1 left it.
  - `prepare`: when store-less, no vault is opened; after `seed_trust` it notes "the account"
    as `"none: only checks that need no account were selected"` and returns the `Ctx`, before
    `list`, the profile guard and the settle gate.
  - `teardown_store_less`: begins the report's teardown; unless `keep`, `quiesce()?`, removes
    the scratch directory and records "scratch directory deleted"; with `keep`, says on stderr
    that the directory is kept; then records `TEARDOWN_NO_STORE`. It names no Keychain item and
    starts no child.
- [ ] **Step 4: Run them and see them pass:** `cargo test -p xtask --locked compat::run
  compat::report` as two runs (unsandboxed).
- [ ] **Step 5: Commit.** `git commit -m "Run the account-free compat checks without the store"`

### Task 3: `compat login` through `tagteam login`

**Depends on:** 1, 2.

**Files:**
- Modify: `crates/xtask/src/compat/login.rs` (the module comment, `login_in` `:104`, `kept`
  `:128`, `log_in` `:145`, and the tests' stand-ins and the two scratch-directory tests)

**Interfaces:**
- Consumes: `ensure_state_dir` (Task 2); `Ctx::claim` and `Ctx::forget_claimed` (Task 1);
  `tagteam login ACCOUNT` and `tagteam login --alias ALIAS` (increment 1b,
  `crates/tagteam/src/cli.rs:108`).
- Produces: `login_in` and `log_in` keep their signatures. `kept` is removed.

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
  - `claude` appends `claude <arguments>` to `bin/calls`; when `bin/stuck` exists, its
    `setup-token` makes `$CLAUDE_CONFIG_DIR/kept/` with a file in it and sets `kept/` to mode
    0500; it exits 0.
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
    with `login_exit` 1: the error is exactly "tagteam login failed; its own message, above,
    says why and whether anything was stored"; `bin/calls` has no `setup-token` and no `add-token` line; the scratch directory
    is gone; `finish` is `EXIT_HARNESS`. With `bin/wait` present and a thread that waits for
    `bin/ready`, requests signal 2 on the token and then creates `bin/go`: the error starts
    with `interrupted by SIGINT`, the scratch directory is gone, `finish` is 130.
  - `a_login_the_vault_does_not_hold_fails_though_the_store_lists_it`: `vault: false`:
    `list` names both aliases, no vault file exists, and the error contains `compat's vault
    does not hold compat-oauth` and `default keychain`; the scratch directory is gone; `finish`
    is `EXIT_HARNESS`. (With the final vault check removed this test fails: the run would be
    `Ok`.)
  - `a_scratch_directory_that_cannot_be_removed_is_an_error`: with `bin/stuck`: the login's
    steps pass, the result is an error naming the scratch directory, and `finish` is
    `EXIT_HARNESS` (the test restores the mode and removes the directory).
- [ ] **Step 2: Run them and see them fail:** `cargo test -p xtask --locked compat::login`.
- [ ] **Step 3: Implement.**
  - `log_in`, after the vault is open and the `Ctx` is built: `ctx.claim(&live)?`, before
    anything runs in that home. Its refusal is `log_in`'s error, and nothing was run or
    deleted. (That a refused home is never forgotten is `forget_claimed`'s own rule, tested in
    Task 1; no order of calls here can break it.)
  - Seed `live/`. The account is being renewed when the compat store's `tagteam.db` exists and
    `ctx.list()` names `ALIAS_OAUTH`. Say, on stderr: "Log in with the dedicated test account
    in the browser that opens, or paste the code where claude asks for it. Never use an account
    you work with: compat refreshes its login." Run `tagteam login compat-oauth` for a renewal,
    else `tagteam login --alias compat-oauth`, `attached`. Any end but exit 0 is the error
    "tagteam login failed; its own message, above, says why and whether anything was stored. The
    compat store keeps one test account: to use another, delete the store and run this again."
    (the second sentence came from the task's review), and nothing after it runs. The setup-token steps, the listing and the vault check follow
    unchanged.
  - Whatever the steps after the claim returned, `log_in` then calls
    `ctx.forget_claimed(&live)` and locks the vault. The steps' error comes first; a failed
    `forget_claimed` is appended to it, or is the error when the steps passed.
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

**Depends on:** 1, 2, 3.

No login completes in Steps 1 and 2: the browser command is a recorder. Neither prints the URL.

- [ ] **Step 1: macOS.** `cargo xtask compat --only auth-login-env`, as a Bash call of its own,
  unsandboxed. Expected: exit 0; `target/compat/report.md` shows `auth-login-env` passed, the
  account as none, and teardown finished. Record Claude Code's version and the noted exit after
  Ctrl-C.
- [ ] **Step 2: Linux**, in Docker as CONTRIBUTING describes (`--init`, a non-root user with a
  passwd entry, `HOME` outside `/tmp`), the checkout mounted read-only, named volumes for the
  target directory and the cargo registry. The image is `rust:1` (Docker Hub's current stable
  Rust, with rustup and a C toolchain; `rust:1.100.1`, which CONTRIBUTING names, is not
  published): once the outer script has given `/usr/local/rustup` and `/usr/local/cargo` to the
  user, that user's first `cargo` installs the pinned 1.100.1 from `rust-toolchain.toml`. The
  call is `docker run --rm --init -v <checkout>:/src:ro -v <checkout>/.superpowers/probe:/probe:ro
  -v tagteam-compat-target:/target -v tagteam-compat-registry:/usr/local/cargo/registry
  -w /src -e CARGO_TARGET_DIR=/target rust:1 bash /probe/outer.sh`. Two scripts under `.superpowers/probe/` (untracked):
  the outer one, as root, installs `curl ca-certificates procps`, makes the user, hands it `/target` and the
  toolchain directories and drops to it; the inner one installs Claude Code
  (`curl -fsSL https://claude.ai/install.sh | bash`), puts it on `PATH`, runs
  `cargo xtask compat --only auth-login-env`, saves its exit status, prints `/target/compat/report.md`, and
  exits with the saved status; the outer one `exec`s the inner, so that status is the
  container's. `docker` is the first word of its own Bash call, with no pipe and no redirect;
  the call's exit status is the verdict. Expected: exit 0 and the check passed. Record the
  image and Claude Code's version.
- [ ] **Step 3:** A failure of the check itself on either platform (Claude Code does not open
  `BROWSER`, or writes a credential) stops the line: report it to Michael with the report. A
  failure to run at all (Docker, the network) is reported in the PR under "Check by hand".
- [ ] **Step 4:** Only once Task 3's commit exists: ask Michael, in the pane and the queue, to
  run `cargo xtask compat login` in his own terminal in this checkout (never through `!`), and
  then `cargo xtask compat`. The request names the commit he must be on (Task 3's or later) and
  how to see it (`git log --oneline -1`). It is the only run of Task 3 against the real
  `claude`; until he has, it is the PR's first "Check by hand" item. The line does not wait
  for it.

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

- `Pty` ends and verifies `script`'s process group, not the session `script` gives its
  command; a command that ignores Ctrl-C and the hangup outlives a check (plan review, round 6).
- The homes existing checks make with `Ctx::new_home`, and a run's scratch default home, are
  forgotten at teardown through `Ctx::forget` without having been claimed (carried finding 1,
  for the code this increment does not add). Moving them to `claim` and `forget_claimed` would
  make the rule hold for every home.
