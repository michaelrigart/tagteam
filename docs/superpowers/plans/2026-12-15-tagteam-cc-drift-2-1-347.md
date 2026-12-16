# Claude Code 2.1.347 drift (issue #81) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The drift check sees names packed into Claude Code's string table, `known-env` and the
scrub list match 2.1.347, and 2.1.347 is recorded as tested by a compat run that proves `tagteam`
was online and renewed a login.

**Architecture:** `scripts/cc-drift.sh` cuts every run of `A-Z0-9_` into names and sorts each into
classified, unclassified or joined. Two names join `CC_SCRUB` and `known-env`. `cargo xtask compat`
asks `tagteam doctor --online` before it looks at the account, `refresh-lock-interop` demands
tagteam's own renewal, and `fresh-global-config` compares `tagteam_cc::config::WRITTEN_KEYS`.

**Tech Stack:** bash 3.2 and BSD or GNU tools, awk; Rust 1.100.1. Prefix cargo with
`export PATH=$HOME/.rustup/toolchains/1.100.1-aarch64-apple-darwin/bin:$PATH; unset RUSTUP_TOOLCHAIN;`.

**Status:** Implemented — #85 (increment 1), #86 (increment 2)

**Spec:** [`../specs/2026-12-15-tagteam-cc-drift-2-1-347-design.md`](../specs/2026-12-15-tagteam-cc-drift-2-1-347-design.md)

**Increments:** the change was split while this plan ran (the spec's "Decisions made without you",
entry 2). Tasks 1 and 2 and Task 5's records for them are the first increment, on
`fix/cc-drift-names-2-1-347`. Tasks 3, 4 and 6 and the rest of Task 5 are the second, on
`fix/cc-compatibility-drift-2026-12`. Two more variables joined Task 2 (entries 1 and 3).

## Global Constraints

- The scrub list grows by exactly `CLAUDE_CODE_SESSION_IDENTITY_TOKEN` and
  `CLAUDE_CODE_SESSION_OWNER`, unless spec decision 1 adds one and the spec records it.
- `known-env`'s `scrub` set equals `CC_SCRUB` plus the descriptor glob (`compat.rs` pins it).
- The script runs under macOS's bash 3.2 with BSD tools and on ubuntu-latest, and needs nothing new.
- No new dependency; `.github/` is not edited; `tested-cc-version` changes only through `--bless`.
- A downloaded Claude Code build is read, never run.
- At most five compat runs from the sign-off on. Each is written under the spec's
  `## Actions performed` before it starts ("started", the time) and after it ends (the outcome).
- Tests and docs use `example.com` addresses. No token, key or account detail is printed.

## Review Focus

- A name packed after text that ends in `_`, before or after lower-case text, or beside binary
  bytes is found (Task 1's `packed` case).
- A new login variable that extends a known name: standing alone it is drift, packed it is listed
  (Task 1's `alone` and `joined` cases).
- A joined name alone never turns the check red, and never hides silently while something else
  drifts (Task 1's `joined-only` and `joined` cases).
- `doctor --online` warning about a host that took the request and gave no answer, while exiting 0,
  stops compat before the account is looked at (Task 4).
- A refresh that only Claude Code made does not pass as tagteam's (Task 4).

---

### Task 1: The drift check finds packed names

**Depends on:** nothing.

**Files:**
- Modify: `scripts/cc-drift.sh` (header comment of check d; the extraction, about line 317; the
  classification loop and the report)
- Test: `scripts/cc-drift-test.sh`

**Interfaces:**
- Produces: the report section `### Unclassified environment names` and `FILE.env-names.txt` as
  today, holding the unclassified names only; a section `### Names joined to other text` whose lines
  read ``- `KNOWN` + `REST` ``. Exit codes are unchanged.

- [ ] **Step 1: Turn case 1 around and add the new cases**

`run_case` starts the script as `"$BASH" "$drift"`, so the bash that runs the test also runs the
script, whatever `env bash` finds. The test prints that bash's version with its last line.

`NATIVE` keeps its text; its comment says that the last three lines hold names against other text.
`NATIVE_UNKNOWN` becomes, in sorted order, `ANTHROPIC_TAGTEAM_FIXTURE_TWO` and
`CLAUDE_CODE_TAGTEAM_FIXTURE_` with each of `ANT`, `LOWER`, `ONE`, `PREFIXED`, `TABLE5`, `THREE`.
Case 4 follows: the first two names are `ANTHROPIC_TAGTEAM_FIXTURE_TWO` and
`CLAUDE_CODE_TAGTEAM_FIXTURE_ANT`, and the rest are `5 more: all 7`.

New cases. Each fake also holds `x("CLAUDE_CODE_OAUTH_TOKEN");`, for the guard:

```bash
# 9. Names packed end to end, after and before other text, are each found; an ANTHROPIC_ inside a
#    name starts none, one after other text that ends in '_' does.
PACKED='x("CLAUDE_CODE_OAUTH_TOKEN");\n'
PACKED+='yepCLAUDE_CODE_TAGTEAM_FIXTURE_AACLAUDE_CODE_OAUTH_TOKENCLAUDE_CODE_TAGTEAM_FIXTURE_BByea\n'
PACKED+='\001CLAUDE_CODE_TAGTEAM_FIXTURE_ANTHROPIC_INNER\002 PROMPT_ANTHROPIC_TAGTEAM_FIXTURE_CC\n'
```

  expects exit 1 and exactly `ANTHROPIC_TAGTEAM_FIXTURE_CC CLAUDE_CODE_TAGTEAM_FIXTURE_AA
  CLAUDE_CODE_TAGTEAM_FIXTURE_ANTHROPIC_INNER CLAUDE_CODE_TAGTEAM_FIXTURE_BB`.

```bash
# 10. A known name with other text joined to it (a word, one letter, or after a scrub glob) is
#     listed apart beside other drift, and not as an unclassified name.
JOINED='x("CLAUDE_CODE_OAUTH_TOKEN");\n'
JOINED+='aCLAUDE_CODE_SESSION_IDENTITY_FIXTUREb aCLAUDE_CODE_CHILD_SESSIONThe\n'
JOINED+='aCLAUDE_CODE_TAGTEAM_FILE_DESCRIPTORBASHb\n'
JOINED+='aCLAUDE_CODE_TAGTEAM_FILE_DESCRIPTORONE_FILE_DESCRIPTORZb\n'
```

  With `x("CLAUDE_CODE_TAGTEAM_FIXTURE_ONE");` added: exit 1, names exactly that one, and the
  section's lines are `` - `CLAUDE_CODE_CHILD_SESSION` + `T` ``,
  `` - `CLAUDE_CODE_SESSION_ID` + `ENTITY_FIXTURE` ``,
  `` - `CLAUDE_CODE_TAGTEAM_FILE_DESCRIPTOR` + `BASH` `` and
  `` - `CLAUDE_CODE_TAGTEAM_FILE_DESCRIPTORONE_FILE_DESCRIPTOR` + `Z` ``: split after the longest
  known part, not the first. With `CC_DRIFT_ENV_REPORT_MAX=1` the section holds the first line and
  `- … and 3 more.`.
  - 11, `joined-only`: `JOINED` alone gives exit 0 and an empty report.
  - 12, `alone`: `JOINED` with `x("CLAUDE_CODE_SESSION_IDENTITY_FIXTURE");` added gives exit 1, names
    that one, and the joined section no longer lists it.

- [ ] **Step 2: Run the test and see it fail on today's script**

Run: `scripts/cc-drift-test.sh`
Expected: cases `native`, `npm`, `capped`, `packed` and `joined` fail on their names.

- [ ] **Step 3: Change the extraction**

Tokens are cut as today and kept when they hold a name start. `env-names` is every name cut from
their runs; `env-alone` is the tokens that are one run by themselves:

```bash
# Cuts each line, a run of A-Z, 0-9 and '_', into names: one starts at every CLAUDE_CODE_ and
# ANTHROPIC_, except an ANTHROPIC_ that follows a '_' inside a name already begun. A bare prefix is
# no name.
split_names() {
  LC_ALL=C awk '
    function emit(end) {
      if (start && end - start > prefix) print substr(s, start, end - start)
    }
    {
      s = $0; n = length(s); start = 0
      for (i = 1; i <= n; i++) {
        if (substr(s, i, 12) == "CLAUDE_CODE_") len = 12
        else if (substr(s, i, 10) == "ANTHROPIC_" && !(start && substr(s, i - 1, 1) == "_")) len = 10
        else continue
        emit(i); start = i; prefix = len; i += len - 1
      }
      emit(n + 1)
    }'
}
```

- [ ] **Step 4: Change the classification and the report**

After the whole-entry loop finds no match: a name in `env-alone` is unclassified. Otherwise it is
joined when `[[ "$name" == ${pattern}[A-Z0-9]* ]]` holds for an entry that ends in neither `_` nor
`*`, and else unclassified. A joined name is split after its longest known part: the
longest prefix that `${name##${pattern}[!_]}` cuts off, less its last character, over the entries
that match so. `#` is not used, because for a glob it takes the shortest. The joined section is
added only when `drift` is already 1. A line shows at most 80 characters of the name, with `…`
where the rest was cut.

- [ ] **Step 5: Run the test, then the script on real builds**

Run: `scripts/cc-drift-test.sh` and `/bin/bash scripts/cc-drift-test.sh`. Expected: `all cases
passed` twice, the second time with version 3.2.

Put the Linux build in a directory whose `package.json` names `@anthropic-ai/claude-code`, beside a
stand-in `claude` that answers as the test's `fake_claude` does, except that its `--version` is
`2.1.347 (Claude Code)`, the build's own; so the build is read and never run.
Then run the script with `--claude` on the kept macOS build and on that stand-in, and keep both
reports and both `env-names.txt` files for Task 2. Expected for each: exit 1, 135 unclassified and 57
joined names, as the spec measured, and the version section, 2.1.347 being newer than the tested
2.1.332; a different count is explained or fixed before going on.

- [ ] **Step 6: Commit** `Find names packed into Claude Code's string table`

### Task 2: The names of 2.1.347

**Depends on:** Task 1 (its reports on the two builds are the list to classify).

**Files:**
- Modify: `crates/tagteam-cc/compat/known-env`, `crates/tagteam-cc/src/session.rs` (`CC_SCRUB`)
- Test: `crates/tagteam-cc/tests/session.rs` (`SCRUBBED`), `crates/tagteam-cc/tests/doctor.rs` (the
  names set and the `unset …` lines), `crates/tagteam/src/app/context.rs` (the scrub test)

- [ ] **Step 1: Add the two names to the three tests; see them fail**

`CLAUDE_CODE_SESSION_OWNER` goes after `CLAUDE_CODE_ORGANIZATION_UUID` and
`CLAUDE_CODE_SESSION_IDENTITY_TOKEN` after `CLAUDE_CODE_RUNNER_MODEL_SOCKET`, in the order
`CC_SCRUB` will have; `SCRUBBED` holds 26.
Run: `cargo test -p tagteam-cc --test session --test doctor` and
`cargo test -p tagteam --bin tagteam context`. Expected: the changed tests fail on the two names.

- [ ] **Step 2: Add them to `CC_SCRUB` and to `known-env`'s scrub groups**

The owner joins "Names the login's account"; the token joins the group `claude auth status` does not
report, whose comment then names 2.1.347 for it. Run the same tests and
`cargo test -p tagteam-cc --lib compat`. Expected: pass.

- [ ] **Step 3: Classify the rest**

Write the block "Added at 2.1.347" from the two `env-names.txt` files Task 1 kept, the macOS and the
Linux build's together, plus `CLAUDE_CODE_SIGNED_CALLS`. Compare it with the exact list read from the
macOS build's string index: every exact name is listed, and each listed name that the index lacks has
its place in the program's text. Comments cover the close calls: the Google credential names, the routing names,
`CLAUDE_CODE_KEEP_LAUNCH_SIGN_IN`, `CLAUDE_CODE_HOST_STARTED_TO_SIGN_IN`,
`CLAUDE_CODE_DISABLE_STARTUP_TOKEN_ASK`, `CLAUDE_CODE_SKIP_PROFILE` and
`CLAUDE_CODE_CUSTOM_HEADERS_HELPER_TTL_MS`. Fragments go into "Not variables".

- [ ] **Step 4: Repeat the `auth status` evidence for the final list**

Each new name, set to `1` and to `fake-value`, in an empty home, against the kept macOS build.
Expected: only `CLAUDE_CODE_PANE_FOLDER_HASH` changes the output. `CLAUDE_CODE_OAUTH_TOKEN` is the
control and must change it.

- [ ] **Step 5: Run the drift check on both builds**

As in Task 1 Step 5, twice. With `CC_DRIFT_COMPAT_DIR` at a copy of `origin/main`'s `compat/`, both
report the new names; with this branch's, the environment section is gone from both (the version
section stays until Task 6).

- [ ] **Step 6: Commit** twice: `Scrub the session identity token and the session owner in run`,
then `Classify the names Claude Code 2.1.347 added`

### Task 3: `fresh-global-config` compares what tagteam writes

**Depends on:** nothing.

**Files:**
- Modify: `crates/tagteam-cc/src/config.rs`, `crates/xtask/src/compat/checks/live.rs`
- Test: `crates/tagteam-cc/src/provider.rs` or `session.rs` (unit), `live.rs` (unit)

**Interfaces:**
- Produces: `tagteam_cc::config::WRITTEN_KEYS: [&str; 7]`, the top-level global-config keys tagteam
  writes: `oauthAccount`, `primaryApiKey`, `customApiKeyResponses`, `projects`, `mcpServers`,
  `hasCompletedOnboarding`, `theme`.

- [ ] **Step 1: Write the failing tests**

In `tagteam-cc`: the keys `identity_surface` names for the global config, and the keys `seed` writes
into an empty profile from an outer config with projects, MCP servers and a theme, are together
exactly `WRITTEN_KEYS`.
In `live.rs`, `fresh_global_config` itself runs on `ctx_with_claude`, whose stand-in `claude` writes
the config of the case, with `activation_config` set to what tagteam made. The cases read the
outcome:
- `cachedFeatureFlags` holds `\u2014` and `oauthAccount` renders as tagteam's: the check passes, and
  a note names `cachedFeatureFlags`.
- `oauthAccount` holds a `\u2014` escape: the rendering expectation fails and names it.
- only `cachedFeatureFlags` is in the file: the expectation that a compared key is there fails.

- [ ] **Step 2: Run them, see them fail, implement, run them again**

Run: `cargo test -p tagteam-cc --lib` and `cargo test -p xtask live`. The check has two expectations,
that the file holds at least one of `WRITTEN_KEYS` and that each one it holds renders as tagteam
renders it, and a note with every other key that differs.

- [ ] **Step 3: Commit** `Compare only the config values tagteam writes in compat`

### Task 4: Compat proves tagteam is online and renews a login

**Depends on:** nothing. It shares `live.rs` with Task 3, so it runs after it.

**Files:**
- Modify: `crates/xtask/src/compat/gate.rs`, `crates/xtask/src/compat/run.rs` (`prepare`),
  `crates/xtask/src/compat/checks/live.rs` (the tagteam-first half of `interop`)
- Test: `gate.rs`, `run.rs` and `live.rs` unit tests

**Interfaces:**
- Produces: `gate::online(ctx: &Ctx) -> Result<Value, HarnessError>`, the evidence for the setup note
  "tagteam's own network", which `prepare` takes before it seeds the default home, only in a run
  with an account; it opens the vault right after. `Tools` gains `vault`, how `prepare` opens the
  compat vault: `setup` passes the real opener, a test one that opens none. That lets a test run
  `prepare` with an account, as the item lookup in `Tools` already does for the Keychain.

- [ ] **Step 1: Write the failing setup tests**

In `run.rs`, `prepare` itself runs with `store_less` false, a vault opener that opens none, the
stand-in `claude` of `a_store_less_setup_opens_no_vault_and_starts_no_tagteam`, and a stand-in
`tagteam` that logs its arguments and prints a `doctor --json` object with the given `online.reach`
checks. It is refused, the error names the host and the stand-in's path, the log holds no `list` and
the report has no account, when a host is `fail`; when it is `warn` and the stand-in exits 0; when a
host has no check; and when the output is no JSON. With both `ok`, also when `doctor` exits 1 over
another check, the log holds `doctor --online --json`, the vault's opening and then `list --json`,
and the refusal is the empty list's "no compat-oauth account".
The existing store-less test covers the other side: its vault opener counts no call, and `prepare`
starts no `tagteam` without an account. Two revert checks, done once: `prepare` without the gate
fails the new test, and the gate without its `store_less` condition fails the store-less one.

- [ ] **Step 2: Add the vault opener to `Tools`, implement `online` and call it in `prepare`**

`tagteam doctor --online --json`. A host is matched by its `https://<host>/` at the start of a
check's `message`, the id being `online.reach`. Run `cargo test -p xtask run`: pass.

- [ ] **Step 3: Write the failing renewal test, then the expectation**

All expectations of `interop`'s tagteam-first half move into one function in `live.rs`,
`judge_tagteam_first`, which takes the probe and what the half observed (paused, locked, whether CC
ended early, both `Ran`s, the expired generation, the vault's generation once `tagteam list` had
ended, and the two generations at the end). It gains "tagteam first: tagteam renewed the login
itself": the vault's generation is there and is not the expired one, the account's row shows no
failed refresh, and stderr has no `could not refresh`.

The tests run it on what this line's compat runs recorded and read the finished outcome. The offline
run (expired and vault equal, `ambiguous`, the warning), where every older expectation holds, fails
on the new one alone; the online run passes; a vault that moved while tagteam warned fails.

- [ ] **Step 4: Run** `cargo test -p xtask` **and commit**
`Require tagteam to be online and to renew the login in compat`

### Task 5: Records

**Depends on:** Tasks 1 to 4 (what they settle).

**Files:**
- Modify: `docs/superpowers/specs/2026-09-26-tagteam-core-cli-design.md` (§9.5, §12.5, §15.4,
  Appendix A.7), `CHANGELOG.md`

- [ ] **Step 1: Amend the core spec** as the spec's §6 lists. Each amended rule ends with
`*(Amended by the [2.1.347 drift spec](2026-12-15-tagteam-cc-drift-2-1-347-design.md).)*`.
- [ ] **Step 2: Add the changelog entry** under Unreleased / Changed: the two variables, what
removing them prevents, and that `run` warns and `doctor` reports them.
- [ ] **Step 3: Commit** `Record what Claude Code 2.1.347 changed`

### Task 6: Record 2.1.347 as tested

**Depends on:** Tasks 1 to 5.

**Files:**
- Modify: `crates/tagteam-cc/compat/tested-cc-version` (by `--bless` only), `README.md` (line 55),
  `CHANGELOG.md`, the spec (`## Actions performed`)

- [ ] **Step 1: Full suite and linters** on the code as it stands:
`cargo test --workspace --no-fail-fast`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo fmt --check`, `shellcheck scripts/cc-drift.sh scripts/cc-drift-test.sh`,
`scripts/cc-drift-test.sh`.
- [ ] **Step 2: `cargo xtask compat --bless`**, with the kept 2.1.347 first on `PATH` if
`claude --version` no longer says 2.1.347. Expected: exit 0, 18 of 18, `tested-cc-version` reads
2.1.347. If compat stops because a host gives no answer, the firewall is waiting: try once more, then
park the step (spec decision 4).

Steps 3 to 5 follow only when all three hold: exit 0, 18 checks passed and none skipped, and
`tested-cc-version` reads 2.1.347. Exit 0 alone is no bless: `--bless` writes nothing when a check was
skipped. Otherwise `tested-cc-version`, `README.md` and the changelog keep naming 2.1.332, the drift
check is expected to report the version and nothing else, and the PR says that 2.1.347 is not
recorded as tested and, for a parked run, gives its command.

- [ ] **Step 3: Update `README.md` and `CHANGELOG.md`** as commit 80a91606 did for 2.1.332.
- [ ] **Step 4: Run the drift check on both builds.** Expected: exit 0, an empty report.
- [ ] **Step 5: Commit** `Bless Claude Code 2.1.347 as tested`

Then the finish: the whole-branch review, Codex's pre-merge review, the full suite and linters on the
final commit, the PR that closes #81, its merge state, and green CI.
