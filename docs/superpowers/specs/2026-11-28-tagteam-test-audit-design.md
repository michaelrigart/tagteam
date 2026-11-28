# tagteam — acting on the November 2026 test audit

**Status:** Implemented — https://github.com/michaelrigart/tagteam/pull/70
**Date:** 2026-11-28
**Scope:** test code only, in `crates/tagteam-engine`, `crates/tagteam-cc`,
`crates/tagteam-provider`, `crates/tagteam-core`, `crates/tagteam-daemon`, `crates/tagteam-tui`,
`crates/tagteam` (only `tests/tui_pty.rs`) and `crates/xtask`; the files are listed in §4 to §6.
**Size:** 0 lines of non-test code. About 800 lines of test code removed and about 450 added.
The estimate rests on a read of every row below against `a0e77e95` by four reviewers who ran
nothing; no trial was made.

---

## 1. Purpose

The audit of 2026-11-28 read all 4,840 tests and found more missing safety tests than removable
ones. This change acts on the part of it that a second reviewer checked: it fills the confirmed
gaps, replaces the confirmed tests that cannot catch their own bug, and removes or merges the
confirmed duplicates. tagteam's behaviour does not change, so there is no changelog entry.

It is not a small change: it removes tests from the credential, keychain, vault, lock, rescue,
purge, quarantine and switching suites.

The audit is at `~/Code/.reviews/2026-11-28/tagteam-test-audit.md`, outside the repository. Its
authors ran no test. Everything in it is a claim, and §3 says how each claim is proven before it
is acted on.

## 2. What is in and what is out

In, and only these:

- a row that one of the audit's two spot-checks confirmed, or confirmed in part once the named
  unique assertion, input or sequence has moved into the surviving test;
- the six safety gaps of the audit's first action, and the five lower ones (§4).

Out:

- every row the spot-checks did not sample, which includes all nine mutual pairs: none of them
  was sampled, so no owning level is chosen here and neither side is touched;
- the three refuted rows: `tagteam-provider` `http.rs:452`, engine `tests/session.rs:906`,
  engine `tests/run_invariants.rs:256` and `:280`;
- the rewrite of wording pins (the audit's action 2), the `str_enum!` refactor and every other
  production refactor (action 5);
- every file another open line changes (§7).

## 3. The rules every change follows

1. **No evidence, no cut.** A test is removed only after the revert check: break the production
   rule the test protects, run the named surviving test, see it fail, restore the rule. The
   mutation and the surviving test are named per row in §6. A survivor that stays green means the
   row is not acted on, and the pull request says so.
2. **Move before removing.** Where §6 names an assertion, an input or a sequence that only the
   removed test holds, it moves into the survivor first, and the revert check runs against the
   moved part: the survivor must fail at the moved assertion, not at an earlier one. Where the
   mutation §6 names trips an earlier assertion, another is found that reaches the moved one; if
   none is, the row is not acted on.
3. **Compare the two tests line by line before removing one.** §6 lists what a reading found.
   Anything else the removed test asserts and the survivor does not moves too, or the row is not
   acted on.
4. **A safety pin is replaced or merged, never dropped.** In the suites named in §1, a removed
   test's rule is still asserted by a named test afterwards.
5. **A gap test fails when its branch is broken.** Each new test in §4 is run against the
   mutation named there before it is committed.
6. **A gap test that exposes a real bug stops the line.** Production behaviour is not changed
   here. Michael is told and decides.
7. **An unhooked test is never folded into a hooked one.** A plain
   `cargo test -p tagteam-engine` skips every test behind `test-hooks`. The other direction is
   allowed: §5.1 replaces two hooked tests with an unhooked one.
8. **The pull request carries the evidence:** one line per row, with the mutation, the test that
   failed under it, and the result.

## 4. Gaps to fill

No gap needs non-test code. Only §4.5 needs `test-hooks`.

### 4.1 `tagteam-cc`: a failing fallback hook stops the write

`src/live.rs:672`, reached from `:803` (OAuth) and `:1004` (managed key). Every fallback hook in
the tests returns `Ok`. Two tests in `tests/live_store.rs`, one per item kind: the Keychain write
is refused, the hook returns an error, and the result is that error with the Keychain item still
there, the file (or `primaryApiKey`) not written and the file mode not pinned. Mutation: ignore
the hook's result at `:672`.

### 4.2 `tagteam-cc`: a restore stops when its lock is lost

`src/live.rs:1204-1212` (the global-config step) and `:1279-1284` (a Keychain item). The one
existing test trips at the file step. Two tests in `tests/live_store.rs`. They use a fence that
fails exactly once: `CountingFence` stays tripped, so a restore that wrongly carried on would
still end in a lock error at a later step and the revert check would pass for the wrong reason.
Each asserts a lock error and that every later place still holds its changed value. Mutation:
treat the lock error as an ordinary failure at each of the two sites.

### 4.3 engine: `Vault::delete` checks that the entry is gone

`src/vault.rs:291-302`. Two tests in `tests/vault.rs`: "could not verify", with
`FakeKeychain::set_unreadable` on the `.prev` entry; "still present", with a small backend in
the test whose `delete` succeeds and whose `read` still finds the entry. Mutation: make each arm
return success.

### 4.4 engine: an unreadable vault with a rescue pending

`src/rescue.rs:268`. One unit test in `src/rescue.rs`: an adoptable rescue file exists, the vault
entry is unreadable, and the result is `Unreadable` with the rescue file kept and the vault
unchanged. Mutation: read an unreadable vault as absent.

### 4.5 engine: `LiveMoved` on the active path

`src/active.rs:225-226`. One test in `tests/active.rs`, in `mod hooks`: the
`before-mutation-lock` hook swaps the live login to a second managed account, and the result is
`LiveMoved` with no token request and both vault entries untouched. Mutation: delete the check.

The second `LiveMoved`, after the two-pass loop (`:273`), gets an unhooked test in
`tests/active.rs` if this route reaches it: generation A is live and in the vault, and two
rescues wait for the account, A to B and B to C, with the access tokens of B and C expired. The
first pass adopts and publishes B, the second adopts and publishes C and falls out of the loop.
It asserts `LiveMoved`, generation C live and in the vault, and no token request. Mutation: the
final return gives another result. If the route does not reach the line, it stays untested and
the pull request says so.

### 4.6 daemon: a schema stop exits 75

`src/daemon.rs:355`. One test beside the upgrade test in `src/daemon.rs`: the store's schema
version is raised after `start`, and `serve` returns `DaemonExit::Restart` with
`Stopping { reason: Schema }` as its last event. Mutation: map `Schema` to `Signal`.

### 4.7 The lower gaps: all five are included

Each is one test or an extension of one, with no non-test code.

| Gap | Where the test goes | Mutation |
|---|---|---|
| engine `src/vault.rs:137`: `FileVault::read` on an entry that cannot be read | `tests/vault.rs`, a directory at the entry's path; `read` is `Unreadable` and `store` refuses | read it as absent |
| xtask `run.rs:719`: `teardown` keeps the scratch directory and the live credentials unless the vault holds the live generation | `run.rs` tests, on `Ctx::offline`, already in the live phase, with a fake `tagteam` whose `switch` prints `{"switched":true}` and whose `add` succeeds, and with different readable generations in the live home and the vault. It asserts the lineage refusal by its text, that both are kept and that the report stops before "taken into the vault"; a second case with equal generations completes. Both hold `sys::serial()`, as the tests there that run children do | delete the guard |
| TUI `src/update.rs:160-163`: a refused hand-over resets `on_terminal` | extend `update.rs:566`: `on_terminal` is set to true before the refusal and is false after it; a refusal that carries no action leaves it true | delete line 162 |
| core `src/pace.rs:107`: a period of zero or less | extend `pace.rs:442` | delete the guard |
| provider `src/security.rs:501`: `check_name(account)`, and the backslash at `:337` | extend `security.rs:1424` and `:1431` to both positions | delete line 501; drop the backslash |

## 5. Tests that cannot catch their own bug

### 5.1 engine `tests/collect_active.rs:844` and `:863`

Both signal at `usage-live-identity-read`. The interruptible live read stops there, so the check
at the entry of `refresh_live` (`src/collect.rs:914`) is never reached. They are replaced by one
unhooked test that reaches it by the other route: the usage request is answered 401, and an HTTP
double, holding a clone of the fixture's cancel token, sets the signal as it returns that answer.

An interrupted result is not enough to tell the check apart: a refreshable account would meet
the signal again at the mutation lock. So the live login is a setup token that is still valid
locally, which never refreshes. With the check in place the result is the interruption, the 401
has spent one request slot and stamped the rejected fingerprint, and no `http-401` failure or
backoff is recorded. Mutation: delete the check at `:914`; lines 915-918 then record that
failure.

No hook point is added. If the double cannot do this, the two tests stay as they are and the
pull request says so.

### 5.2 engine `tests/config.rs:1174`

Two writers race behind a barrier; without the settings lock they would nearly always both land.
Replaced, unhooked, in the same place. Each of the two engines' writers gets its own turn: the
test holds `locks/config.lock`, counts the entries for that path in the provider's lock log
(`lock-log`, which the engine's tests already enable; taking the test's own guard logs one),
starts the writer, and waits, with a bound, until the count has grown.
Still holding the lock, it changes a third setting in the file, then releases. The writer's
value and the third setting must both be there, which shows the writer read the file again under
the lock. Without the lock no attempt is logged and the bounded wait fails. One turn per writer,
because a waiting writer retries, so a second entry for the same path would not show that a
second writer had arrived. Mutation: write without taking the lock; and read before taking it.

### 5.3 engine `tests/collect.rs:809`

It accepts `Leased` or `NotDue`, so a broken lease passes whenever the two threads do not overlap.
Replaced, unhooked: the test takes the lease through the store, a second collector gets `Leased`
and sends nothing, and after the lease's 90 s it records. The lease has two guards in
`src/store/usage.rs`, the early return at `:447` and the conditional takeover at `:475-480`, and
each hides the other's absence. Mutation: both removed, so that a held lease is granted.

### 5.4 xtask `run.rs:820`: renamed, not replaced

The order it asserts comes from the test's own scopes; `run()` never runs. `run()` needs a real
`claude`, a real build and, on macOS, a real keychain unlock, and `Ctx` holds a concrete vault
type, so a test of the real order needs a production refactor, which is out of scope. The test
keeps its body, which pins what each primitive does on its own (the child group is ended, the
vault locks on drop, the run lock excludes, the exit is 143), and takes a name and a comment
that claim only that. The gap in `run()` is listed in §8.

### 5.5 engine `tests/strategy.rs:363`: left as it is

The audit asked for a replacement. None exists: a candidate at its limit has no headroom and any
other candidate has some, so the better one is first in the order with or without the filter
(`src/switch/select.rs:186-196`), and no fixture that ends in a switch can depend on it. The
filter is tested by `strategy.rs:380`, `strategy.rs:867` and the unit case at `select.rs:767`.

The test is not removed either. It is the only one that switches, end to end, with one candidate
at its limit and one usable; an engine that refused whenever any candidate was left out would
pass the other three.

## 6. Duplicates removed or merged

"Moves" is what goes into the survivor before the removal. Line numbers are the test's first
line at `a0e77e95`.

### 6.1 engine

| Removed | Survivor | Moves | Mutation for the revert check |
|---|---|---|---|
| `tests/vault.rs:104` | `tests/vault.rs:118` | a 0600 assertion after its first store | `0o600` to `0o644`, `src/vault.rs:142` |
| `tests/vault.rs:279` | `tests/vault.rs:258` | nothing | a refused probe write returns true, `src/vault.rs:103-115` |
| `tests/purge.rs:1880` | `tests/purge.rs:2087` | nothing | `src/live_guard.rs:57` never fires |
| `tests/purge.rs:1853` | `tests/purge.rs:2118` | the vault, row and marker assertions for the second account | the same |
| `src/rescue.rs:441` | `tests/rescue_switch.rs:16`, `src/refresh.rs:917` | the account is quarantined first and the quarantine is cleared by the adoption; the rescued successor carries a login expiry of its own, and the stored account has it after the switch. If the fixture cannot give the successor a different expiry, `:441` stays | adopt with a bare vault store, `src/rescue.rs:283` |
| `src/rescue.rs:475` | `tests/rescue_switch.rs:111` | nothing | drop the predecessor check, `src/rescue.rs:280` |
| `src/rescue.rs:497` | `tests/rescue_switch.rs:64`, `tests/gate.rs:497` | the error's `position`, and the file's full path in the message | an unreadable rescue is skipped, `src/rescue.rs:257`; `position` set to 0 |
| `src/rescue.rs:577` | `tests/rescue_switch.rs:92` | the vault generation after the failure | the adoption's error is ignored, `src/rescue.rs:283-285` |
| `tests/unquarantine.rs:91`, `:157` | `:74`, `:141`, each made a loop over its two sources | both sources stay, as rows | the source hard-coded: for `:74`, where it is passed to `finish_replacement`, `src/engine.rs:733`; for `:141`, at `src/quarantine.rs:94` |
| `src/error.rs:1203` | `src/error.rs:1226` | nothing | the settings lock dropped from `lock_error()`, `src/error.rs:~694` |
| `tests/switch_rollback.rs:540`, `:558` | one two-switch table test in the same file | both rows, with the reload and its count on the first | `Engine::file_fallback` reads only the snapshot, `src/engine.rs:268` |
| `tests/store.rs:1670`, `:1704` | `tests/store.rs:444`, made a table | the pid of 2^32, the top-level array and the nested array, as rows | `holder_pid` widened and cast; `is_snapshot_object` always true, `src/store/mod.rs:354-398` |
| `src/failure.rs:185` | `src/failure.rs:122` | an exhaustive `match` on the kind, so a new variant still stops the build, whose named arm keeps `NAMED.contains(&kind)` | `Http401` in `NAMED` replaced by a copy of another variant, `src/failure.rs:~34` |
| `tests/collect.rs:1050` | `tests/collect.rs:1140` | `usage_bearers == ["at-rt-c", "at-rt-ok"]` | one on the send path that leaves the deadline alone: with the `switch_candidate` filter at `src/collect.rs:338` removed, the survivor already fails at its earliest-poll assertion, before the moved one |
| `src/tokens/reader.rs:479` | `tests/tokens_refresh.rs:181` | the first refresh read the file and left its checkpoint, asserted before the second | an unchanged file is never skipped, and a file never seen is skipped, `src/tokens/reader.rs:62-64` |
| `src/tokens/reader.rs:512` | `src/tokens/reader.rs:491`, `:~579` | "a grown file is not unchanged", in the append setup of `:~579` | `open_at` always starts at 0, `src/tokens/reader.rs:142`; a grown file counted as unchanged, `:62-64` |
| `src/words.rs:1991` | `src/words.rs:1839` | the 50% case | `{pct:.0}` to `{pct:.1}`, `src/words.rs:525` |

Four rows differ from the audit:

- `tests/rotation.rs:76` is not removed. Its fixture has three accounts with the third one live,
  so a rotation that walked past the unreadable account would find a usable target; the survivor
  the audit named has two, and a move would carry the whole test across.
- `tests/switch_rollback.rs:505` is not removed. It is the only test in which the engine already
  knows the fallback is off when the file breaks and nothing reloads it. It stays as it is; only
  `:540` and `:558` merge.
- `src/tokens/reader.rs:512`: the audit's survivor, `tests/tokens_refresh.rs:234`, gives the same
  result when the read starts again from 0. The survivors are its two neighbours in `reader.rs`,
  one of which asserts the resumed offset.
- The two purge rows share a mutation at the walk both guards use, because the orphan guard and
  the envelope guard each hide the other's absence.

### 6.2 `tagteam-cc`

| Removed | Survivor | Moves | Mutation |
|---|---|---|---|
| `tests/live_store.rs:2176` | `tests/live_store.rs:2141`, made a loop over both lock spellings | the row where Claude Code holds only `.storage-write.lock` | the second lock is not taken, `src/locks.rs:178-186` |
| `tests/live_store.rs:2224` | `tests/live_store.rs:2072`, `src/locks.rs:628` | the same row, in `:2072` | the first lock leaks when the second times out, `src/locks.rs:186` |
| `tests/live_store.rs:1495` | `tests/live_store.rs:500` | "not pinned" after its failed fallback | the pin set before the item is removed, `src/live.rs:805-806` |
| `tests/live_store.rs:249` | `tests/live_store.rs:270` | nothing | `degraded` to `fresh`, `src/live.rs:607` |

For `:1495` the audit named `:1352`, which fails on another path; `:500` has the same input.

`src/naming.rs:218-225` is left as it is. What a trim would keep reads the machine's own account
name, so no mutation can fail it and it has no revert check.

### 6.3 `tagteam-provider`, `src/security.rs`

The survivors are in `src/process.rs`, which another line changes; none of them is edited.

| Removed | Survivor | Moves | Mutation |
|---|---|---|---|
| `:1483` | `process.rs:900`, `security.rs:1848` | a non-zero code and stderr through `RunResult::Exited`, in `:1848` | stderr emptied, `security.rs:110` |
| `:1571` | `process.rs:983` | nothing | no process group, `process.rs:387` |

Two rows are not acted on. `:1508` is the only test that bounds how long a runner may wait once
a grandchild holds the pipes; its survivor checks only the result. `:1810` is the only test in
which `ProcessRunner::run` is cancelled while its child runs; the process-level tests do not go
through that wrapper.

### 6.4 `tagteam` (CLI), `tests/daemon_cli.rs`: not acted on

The audit's three rows here (`:96`, `:208`, `:280`) were confirmed only in part, and the part
that is unique turned out to be most of each test: the strict parse of every `--json` line, the
lock record while running, both lock files left empty and not unlinked, the first `mode` event,
the raw read of the socket through to its end, the protocol number and subscriber count off the
wire, and a second daemon followed in `--json` to its first tick. The survivors in
`tests/daemon_procs.rs` run in the other output mode and read through helpers that skip what
they cannot parse. Moving all of that would rewrite the survivors and save little, so the three
tests stay.

### 6.5 `tagteam-core`, `tagteam-daemon`, `tagteam-tui`

| Removed or trimmed | Survivor | Moves | Mutation |
|---|---|---|---|
| core `src/trust.rs:93` | the boundary tests at `:114`, `:156`, `:204` | nothing | each constant raised by one |
| core `src/backoff.rs:247` | `backoff.rs:71`, `:96`, `:140`, `:146`, `:165`, `:184`, `:194`, `:206`, `:222` | nothing | the `-` rejection, `:25`; the cap, `:63`, which `:184` and `:194` catch |
| daemon `src/protocol.rs:1021` | `protocol.rs:1252` | a `no-switch` row with an empty `detail`, in `auto_lines()` | `detail` left out when empty, `protocol.rs:69` |
| TUI `src/chrome.rs:648`, nine rows | `src/daemon/words.rs:260` | kept in chrome: consume-first, no job, stopping, mismatch, no daemon, the T2-11 tail, and the 25-column `idle collect` row as the fit check at 80 | "auto paused" reworded, `words.rs:159`; the header's room one narrower, `chrome.rs:61` |
| TUI `src/chrome.rs:785`, all but three rows | `src/daemon/words.rs:386` | kept in chrome: the 7-digit pid row, the backoff row and the upgraded row, as the fit loop | the header's room eight narrower, `chrome.rs:61` |
| TUI `src/screens/accounts.rs:2247` | `accounts.rs:3685`, `:2291`, `src/view.rs:380` | the rows above and below have no bar and no tint; no reverse video on any of the three rows | the selection also drawn on the next row, `accounts.rs:489` |
| TUI `src/screens/accounts.rs:1919` | `accounts.rs:1958` | `retry_at`, and the two problem lines together | the retry line dropped |
| TUI `tests/source.rs:756` | engine `tests/tokens_view.rs:1187`, `:1323` | a drill into an unattributed row | `Unattributed` mapped to another selector, engine `src/tokens/view/mod.rs:193` |
| CLI `tests/tui_pty.rs:554` | TUI `src/detect.rs`, the split-reply unit test | nothing | found at execution; no cut without one |
| CLI `tests/tui_pty.rs:683` | TUI `src/input.rs`, the same bound | nothing | the same |
| CLI `tests/tui_pty.rs:721`, `:756` | `tui_pty.rs:700`, made a table of three scripts | both scripts, as rows | the same |

The other four reply-filter pty tests the audit listed (`:637`, `:650`, `:742`, `:777`) stay.
They are the only tests of crossterm's real decoding of a split answer and of the two hand-offs
end to end, which is what a crossterm update can break.

## 7. Deferred: confirmed rows in files another line changes

`feat/tagteam-login` and `feat/consume-first-handover-order` (#66) are open. Their file lists were
read again on 2026-11-28; this change edits none of those files. These confirmed rows wait for
those lines to merge:

| Row | File | Held by |
|---|---|---|
| engine `tests/settings.rs:38`, `:1488`, `:1965`, `:2228` | `crates/tagteam-engine/tests/settings.rs` | login |
| engine `src/settings.rs:1692` | `crates/tagteam-engine/src/settings.rs` | login |
| `tagteam-cc` `tests/provider.rs:545`, `:687`, `:768`, and `src/provider.rs:945` | both files | login |
| `tagteam-cc` `tests/doctor.rs:759` | `crates/tagteam-cc/tests/doctor.rs` | login |
| `tagteam-fake` `tests/provider.rs:393` | `crates/tagteam-fake/tests/provider.rs` | login |
| core `src/autoswitch.rs:1185` and the private-helper tests | `crates/tagteam-core/src/autoswitch.rs` | #66 |

The new tests of §4.1 and §4.2 go in `tagteam-cc`'s `tests/live_store.rs`, which neither line
changes, although the code they test, `src/live.rs`, is changed by the login line.

## 8. Left alone, and why

- **The daemon's enum tests** (`events.rs:269`, `:278`, `:287`, `:302`, `:315`, `:324`,
  `status.rs:240`, `:249`): they are redundant only once the enums use `str_enum!`, which is a
  production refactor.
- **core `tests/simulate.rs:805`:** the audit is right that it checks only the harness's seed. It
  has no surviving test and protects no production rule, so there is no revert check to pass, and
  it is the only guard on the file's premise that a seed replays its traces.
- **`run()` in xtask** (§5.4) stays untested.

Seen during the recon and not acted on; each is a question about production code:

- `tagteam-cc` `src/naming.rs:52`: the guard on the account name accepts an empty name from the
  passwd entry, while its comment promises at least one character.
- xtask `run.rs:719`: the teardown guard compares two generations and would pass if both were
  missing.
- engine `src/switch/support.rs:262`, `fallback_save_error`, and daemon `src/hosted.rs:308` and
  `:351` have no test; the audit did not list them.

## 9. Verification

- Each row's revert check, as §3 sets out, on the focused test.
- On the final commit, with Rust 1.100.1 and outside the sandbox (the pty and socket tests need
  it): `cargo fmt --all --check`; the three `cargo clippy` invocations of `CONTRIBUTING.md`;
  `cargo test --workspace --locked --no-fail-fast --features tagteam/test-support`; and
  `cargo test -p tagteam-engine --locked`, which shows the unhooked replacements run without the
  feature.
- Reported as passed/total, with the test count before and after. Before, at `a0e77e95`:
  4,808 passed of 4,814, 6 ignored. Expected after: about 15 fewer tests.
- CI on macOS and Linux.

## 10. Records

The plan is `docs/superpowers/plans/2026-11-28-tagteam-test-audit.md`. One pull request; no
increments, because no non-test code changes.

## 11. Outcome

Recorded at the end of the run; the sections above are as signed.

- Test count: 4,814 before, 4,796 after: 17 new tests and 35 gone. The new ones are twelve gap
  tests, the three replacements of §5, and two that took merges (the rollback table test and
  the unattributed drill in the engine's token view). The ones gone are the four that §5
  replaced and 31 removed or merged. Four existing tests were extended for §4.7: one in
  `pace.rs`, one in `update.rs` and two in `security.rs`.
- The second `LiveMoved` (§4.5) is reachable by the two-rescue route and has its test.
- Rows of §6 that were not acted on after all, their tests kept. In each, no mutation made the
  survivor fail at the moved assertion, or the removed test turned out to be the only one of its
  kind:
  - engine `src/rescue.rs:577`: a failed write leaves the vault as it was, so the moved vault
    assertion can never be the one that fails;
  - engine `tests/purge.rs:1853`: the shared mutation fails the survivor at its `unwrap_err`,
    before the moved assertions;
  - engine `tests/collect.rs:1050`: every account a round collects gets an outcome, so the
    outcomes assertion fails before the moved bearer assertion;
  - CLI `tests/tui_pty.rs:554`: the pty test passes under the mutation its unit twin catches;
  - CLI `tests/tui_pty.rs:683`: the only test of a lone Esc through the real terminal after a
    reply.
- §6.5 says nine rows leave `chrome.rs:648`; eight were outside the kept list, and eight left.
- The teardown test of §4.7 runs its equal-generations case with `keep`, and its refusal case
  without its homes directory, so that neither can reach the cleanup of daemon sockets under
  `/tmp`.
- The revert checks, one line per row, are in the pull request.
