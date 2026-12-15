# tagteam — Claude Code 2.1.347, and a drift check that sees packed names

**Status:** Implemented — #85 (increment 1), #86 (increment 2)
**Date:** 2026-12-15
**Sign-off:** Michael, 2026-12-15, in the line's pane, asked to sign off this spec: "continue"
**Size:** about 140 lines of non-test code in one increment, plus about 170 lines of `known-env`
entries and comments. It rests on the extraction and report parts of `scripts/cc-drift.sh` (about
60), compat's reachability step (about 35) and refresh evidence (about 15), the
`fresh-global-config` change (about 25) and two names in `session.rs`.
**Scope:** `scripts/cc-drift.sh` and its test, `crates/tagteam-cc`, `crates/tagteam` (tests),
`crates/xtask`, `docs/superpowers/`, `README.md`, `CHANGELOG.md`. Closes
[issue #81](https://github.com/michaelrigart/tagteam/issues/81).
**Amends:** the core spec,
[`2026-09-26-tagteam-core-cli-design.md`](2026-09-26-tagteam-core-cli-design.md) ("core §n"), as
§6 lists.

## Summary

tagteam was last checked against Claude Code (CC) 2.1.332. CC 2.1.347 packs its strings end to end,
so the weekly drift check, which counts a name only when it stands alone, misses most of the new
ones: it reports 16 real names where there are about 120. This change makes the check find packed
names, classifies those of 2.1.347, and records 2.1.347 as tested. Michael signs four choices:
`tagteam run` removes two more variables, `CLAUDE_CODE_SESSION_IDENTITY_TOKEN` (a login) and
`CLAUDE_CODE_SESSION_OWNER` (the account a session began on); names the check cannot separate are
listed in the report and do not fail it on their own; compat refuses to start when its `tagteam`
cannot reach Anthropic; and compat compares only the config values tagteam itself writes.

## Mandate

- **Goal.** tagteam's compatibility records match Claude Code 2.1.347, and the weekly drift check
  shows the names a new version adds, packed ones included.
- **Done when.**
  1. `scripts/cc-drift.sh` finds names packed against other text. New cases in
     `scripts/cc-drift-test.sh` prove it and fail on today's script.
  2. Every name it finds in the 2.1.347 macOS and Linux builds is classified in `known-env`, and
     on 2.1.347 the check exits 0 with an empty report.
  3. `tagteam run` removes `CLAUDE_CODE_SESSION_IDENTITY_TOKEN` and `CLAUDE_CODE_SESSION_OWNER`
     from a session's environment, and `tagteam doctor` warns when either is set (tests).
  4. `fresh-global-config` compares only the top-level values tagteam writes, and core §9.5 records
     how CC writes its two cache keys.
  5. A compat run that uses the test account ends with exit 2, before any check, unless its
     `tagteam` gets an answer from each of its hosts; and `refresh-lock-interop` fails unless
     `tagteam` itself renewed the login (tests).
  6. `cargo xtask compat --bless` passes 18 of 18 against 2.1.347, and `tested-cc-version`,
     `README.md` and `CHANGELOG.md` name 2.1.347.
  7. The full suite and the linters pass on the final commit, Codex's pre-merge review approves,
     and a PR that closes #81 is open, assigned to Michael, with its merge state and green CI.
- **May touch.** This repository only: `scripts/`, `crates/`, `docs/`, `README.md`, `CHANGELOG.md`.
  Not `.github/`, not a plan that has run.
- **Increments.** One.
- **Dependencies.** None.
- **Pre-authorised actions.** `cargo xtask compat`, `cargo xtask compat --only <check>` and
  `cargo xtask compat --bless`, run from this checkout against the dedicated test account in
  `~/.local/state/tagteam-compat`: at most five runs in all. Each sends a few small requests from
  that account and renews its login, as every compat run does.
- **Decisions I expect to make without you.**
  1. A new name whose meaning the program's text does not show: it is `known`, with a comment when
     it was a close call. Only a name that the text shows to supply or point at a login, or to name
     the login's account, is removed by `run`; a further one of those is recorded for the PR.
  2. CC moves past 2.1.347 during the run: I stay on 2.1.347, from a copy of the installed program
     put first on `PATH`, and the PR says what the newer version adds.
  3. A compat check fails with the hosts reachable: if CC changed, I fix it here when the fix is
     small and inside "May touch". Otherwise 2.1.347 is not recorded as tested, and the PR says so.
  4. The firewall still blocks the rebuilt `tagteam`: I park the compat run with its command and
     finish everything else.

## 1. The drift check finds packed names

**What changed in CC.** Since a version between 2.1.332 and 2.1.345, the program keeps most of its
strings in one table without separators:
`…CLAUDE_CODE_SIDE_CHATCLAUDE_CODE_SIGNED_CALLS_NO_ONE…`.

**Finding a name.** In each file the check reads today:
- A *run* is a longest stretch of `A-Z`, `0-9` and `_`. What stands around it no longer matters.
- A name starts at every `CLAUDE_CODE_` and `ANTHROPIC_` in a run, except an `ANTHROPIC_` that
  follows a `_` inside a name already begun (so `CLAUDE_CODE_SKIP_ANTHROPIC_AWS_AUTH` stays one
  name). It ends where the next one starts, or where the run ends. A bare `CLAUDE_CODE_` or
  `ANTHROPIC_` is no name.

**Classifying it,** in this order:
1. It matches a `known-env` entry as a whole: classified, `scrub` before `known`, as today.
2. It stands alone, so the run is this one name with no letter, digit, `_` or binary byte on either
   side: unclassified, which is drift, as today.
3. It begins with what a `known-env` entry matches and goes on with a letter or digit, not `_`:
   *joined*. An entry that ends in `_` or `*` never counts here.
4. Anything else: unclassified, which is drift.

A name that both stands alone somewhere and is joined elsewhere counts as unclassified.

**The report.** A joined name is a known name against the next text (`CLAUDE_CODE_REPL` +
`Y_GATE_POLICY`) or a new, longer one: where it is packed, `CLAUDE_CODE_SESSION_IDENTITY_TOKEN`
reads as the known `CLAUDE_CODE_SESSION_ID` + `ENTITY_TOKEN`. Nothing in the packed text tells them
apart. (That name also stands alone once, so rule 2 reports it.) So the report gets a section,
"Names joined to other text", one line each, split after the longest known part and cut to 80
characters, for a person to read; `CC_DRIFT_ENV_REPORT_MAX` caps it too. It appears only when
something else drifted, and alone it changes neither the report nor the exit code. Every new CC
version is itself reported, so the list is seen once per version.

Measured on the real builds against today's `known-env`:

| Build | Unclassified | Joined |
|---|---|---|
| 2.1.332 macOS | 10 | 8 |
| 2.1.345 macOS | 123 | 64 |
| 2.1.347 macOS, Linux | 135, 135 | 57, 57 |
| 2.1.348 macOS | 140 | 59 |

About fifteen of the 135 are no variable but a fragment or an error code; they go into `known-env`'s
"Not variables" block.

**What it still cannot see.** A new name that is only the start of a longer one is stored inside
it. 2.1.347 has one, `CLAUDE_CODE_SIGNED_CALLS`, found by reading the program's own string index.
An unclassified name may carry the text after it; whoever classifies it writes the real name, and
rule 3 covers the rest from then on. A new name packed right before text that ends in
`_FILE_DESCRIPTOR` is matched whole by the scrub glob and so goes unreported; the macOS build of
2.1.347 has none.

The guard that fails the check when no scrubbed name is found at all stays. `known-env` holds real
names, and fragments only where no rule above covers them.

Rejected:
- Joined names as drift: every version would fail on about 60 lines of noise.
- Leaving them out of the report, or only those joined to a single letter: a new login variable
  that is only ever packed would go unseen.
- Reading the program's string index in the script: it gives exact names, but the format is
  undocumented, and the same reading found no index in 2.1.345 or in the Linux build.

**Tests** (`scripts/cc-drift-test.sh`, against fake builds): two new names packed together with a
known one; a name after and before lower-case text; a name after binary bytes; an `ANTHROPIC_`
inside a name, and one after other text that ends in `_`; a joined name, by a word and by one
letter, listed beside other drift and silent without it; the same name standing alone, which is
drift; a scrub glob with text joined to it. Case 1 expects names against other text to go unreported
(`…TABLE5`, `…PREFIXED`, `ANT_…`, `…LOWERx`); that turns around, because such text no longer hides a
name.

## 2. The names of 2.1.347

- `known-env` gets one block, "Added at 2.1.347", with every new name of the two builds and a
  comment on the close calls, as the earlier blocks have. The macOS program's string index serves
  as the exact list to check it against.
- **`scrub CLAUDE_CODE_SESSION_IDENTITY_TOKEN`.** CC keeps it among its credentials, and one of its
  commands decodes the token it holds. `claude auth status` reports no change when it is set, so it
  meets core §12.5's rule.
- **`scrub CLAUDE_CODE_SESSION_OWNER`.** CC passes it to sessions it starts itself, beside the
  config directories, and has a message for a session that "belongs to another account, so nothing
  was sent". It joins the names that state the login's account (`CLAUDE_CODE_ACCOUNT_UUID` and the
  two beside it). That a wrong value makes CC refuse is read from the program's text, not observed.
- **Not scrubbed,** by core §12.5's existing rule: `CLAUDE_CODE_GOOGLE_CREDENTIAL_HOSTS` and
  `CLAUDE_CODE_SKIP_GOOGLE_CREDENTIAL_CHECK` (a cloud provider's), and the routing names
  (`CLAUDE_CODE_RUNNER_FORWARDER_ORIGIN`, `CLAUDE_CODE_HOST_KEEPS_ROUTE`,
  `CLAUDE_CODE_AGENT_PROXY_GH_API`).
- Evidence: each name the text search gave was set to `1` and to a made-up value in an empty home.
  None of the new ones changed what `claude auth status --json` reports;
  `CLAUDE_CODE_PANE_FOLDER_HASH` made CC stop with a message about its tmux pane. The run repeats
  this for the final list.

Both scrub names go into `CC_SCRUB`, which a test holds equal to `known-env`'s `scrub` entries, and
so into `run`'s warning and `doctor`'s.

## 3. `fresh-global-config`

The check renders every top-level value of CC's config as tagteam would and expects CC's bytes. In
2.1.347 two values differ, `cachedFeatureFlags` and `cachedGrowthBookFeatures`: CC writes their
non-ASCII characters as `\uXXXX` escapes and everyone else's as they are. tagteam writes neither
key, and replaces only the value it was asked to, so nothing is wrong with an account.

The check compares the keys tagteam writes: `oauthAccount`, `primaryApiKey`,
`customApiKeyResponses`, `projects`, `mcpServers`, `hasCompletedOnboarding` and `theme`. It records
any other key that differs as a note, and fails when none of the compared keys is in the file. The
list lives in `tagteam-cc`, beside the code that writes the keys. Rejected: naming the two cache
keys as exceptions, which the next cache key would break again.

## 4. Compat proves that tagteam is online and renews a login

In this line's first two full runs the freshly built `tagteam` got no answer to any request of its
own, most likely because the firewall had not yet allowed the new program; twenty minutes later it
got through. Both runs passed `refresh-lock-interop` all the same, so a version could be recorded as
tested without `tagteam` ever having renewed a login. The first also failed `profile-keychain-item`:
the test login had expired, so CC renewed it during setup and thereby moved it to the Keychain.

Before a run that uses the test account looks at the account, it runs its own build's `tagteam
doctor --online --json`, which sends no credential. The run goes on only when the output holds an
`online.reach` check for both hosts, `platform.claude.com` and `api.anthropic.com`, and each is
`ok`. A `fail`, a `warn` (sent, but no answer, on which `doctor` still exits 0) or a missing check
ends it with exit 2 and an error that names the host and the program's path, and says a firewall may
be waiting for an answer. Nothing has been activated by then. A run of only account-free checks
skips this. That `doctor` gets scratch directories and a scratch vault path, so it asks nothing of
the account's store or vault, and the vault is unlocked only afterwards. Only the account's names
are read earlier: the report's redaction needs them before any child starts.

An answer to `doctor` does not prove a renewal. So the half of `refresh-lock-interop` in which
tagteam goes first also expects that `tagteam list` reports no failed refresh and that the vault
then holds another generation than the one that had expired. In the two offline runs neither held,
and the check passed because the vault and the live store still agreed on the old one.

Tests: with a stand-in `tagteam` that reports a host as `fail`, as `warn` or not at all, setup
refuses and never lists the accounts; with both `ok` it goes on. The refresh expectation fails on
what the offline runs recorded and passes on what the online run did.

## 5. Recording 2.1.347

In this order: the code and `known-env`; the drift check on both builds; then `cargo xtask compat
--bless`; then `README.md` and `CHANGELOG.md`. Afterwards the drift check on 2.1.347 exits 0.

The Linux build is read and never run. The check scans every file of a package whose `package.json`
names `@anthropic-ai/claude-code`, so the build goes into such a directory, beside a stand-in
`claude` like the test's. That run is made twice: with `known-env` as it is on `main`, where it must
report the new names, which proves that it read the Linux build; and with the new one, where it must
report none.

## 6. Records

- Core §9.5: CC's two cache keys and their escapes; §3's key list.
- Core §12.5: the two names in their bullets, and why a name that states the account is removed.
- Core §15.4: the finding rules of §1, the narrowed config check, §4's two additions.
- Core Appendix A.7: what 2.1.347 reads and how its strings are stored.
- `CHANGELOG.md`, Unreleased: the two variables, and 2.1.347 as the newest version checked.

## 7. Risks

- **A real name goes unnoticed in the joined list.** That takes a name that extends a known one and
  never stands alone, and a reader who passes over it. For this version §2's exact list is compared
  with what the check finds.
- **A name the check cannot find.** The two kinds of §1, and a login's name without either prefix,
  as the two of decisions 1 and 3. Widening the check to `CLAUDE_` would add about 200 names to
  classify in 2.1.347, so it is left for a change of its own.
- **Removing `CLAUDE_CODE_SESSION_OWNER` loses something a session needs.** CC sets it for the
  sessions it starts itself, not through `tagteam run`. Compat's `claude` runs go through `run`, so
  a login that stops working shows there.
- **CC changes its string storage again.** Then the check finds no scrubbed name and fails.

## Decisions made without you

1. **`tagteam run` also removes `CLAUDE_SESSION_IDENTITY_TOKEN_FILE`** (2026-12-15).
   - *What came up.* A review found a third new login name. It lacks the `CLAUDE_CODE_` prefix, so
     the drift check does not look for it. It is in 2.1.345 and 2.1.347 and not in 2.1.332. CC keeps
     it in its own list of sign-in variables, beside `CLAUDE_CODE_SESSION_IDENTITY_TOKEN`. By its
     name it points at a file that holds the token §2 removes; the text does not show how it is
     read. Of the names in that list that are new since 2.1.332, it is the only other one that
     points at a login.
   - *Evidence.* In an empty home 2.1.347's `claude auth status --json` reports the same with it set
     as without it (`loggedIn` false, `authMethod` `none`): to `1`, to a path that does not exist,
     to a file with made-up text, to a file with a made-up token, and to that file with
     `CLAUDE_CODE_SESSION_IDENTITY_TOKEN` set too. `CLAUDE_CODE_OAUTH_TOKEN`, the control, changes
     it. So `overridden` would not fire for it.
   - *Options.* Remove it too, or leave it and only name it in the PR.
   - *Taken.* Remove it, by core §12.5's rule and the Mandate's first decision: with only the token
     removed, a session could still get the same token through the file. It joins `CC_SCRUB`,
     `known-env`'s `scrub` entries, core §12.5's fourth bullet, Appendix A.7 and the changelog, with
     the same tests as the other two. The drift check keeps its two prefixes.
   - *To reverse.* Take the name out of `CC_SCRUB`, `known-env`, the three test lists and the
     records.
2. **The change is split into two increments** (2026-12-15).
   - *What came up.* Built, it is 356 non-test lines and 176 in `known-env`, 532 together, where
     `**Size:**` says about 310. That is more than half again, which asks for a split.
     `cc-drift.sh` took 101 lines instead of 60, the reachability step 84 instead of 35, and the
     renewal evidence with `fresh-global-config` 171 instead of 65.
   - *Options.* One increment all the same, or two.
   - *Taken.* Two, the second stacked on the first:
     1. **The names,** about 290 lines: §1, §2, their records in core §12.5, §15.4 (the weekly job)
        and Appendix A.7, and the changelog's entry on the variables; done-when 1, 3 and the names
        of 2. `main` works with it alone: `run` removes the new login names, and the weekly check
        lists what is new. The check still reports 2.1.347 as newer than the tested version, as it
        does today. It needs no compat run, so it does not wait for one.
     2. **Compat and the recording,** about 250 lines: §3, §4, §5, their records in core §9.5 and
        §15.4, `README.md` and the changelog's version line; done-when 2's exit 0, 4, 5 and 6. Its
        PR closes #81.
     The line that took up the signed increment keeps the second one and alone performs the
     Mandate's compat runs. The first one is finished by a line of its own on
     `fix/cc-drift-names-2-1-347`, which performs none. Done-when 7 holds for each PR, except that
     only the second closes #81.
   - *To reverse.* Merge both PRs; nothing depends on the split itself.
3. **`tagteam run` also removes `CLAUDE_SESSION_INGRESS_TOKEN_FILE`** (2026-12-15).
   - *What came up.* The review of the whole change found the same pair as in decision 1, older than
     this change: CC takes its cloud session's token from `CLAUDE_CODE_SESSION_ACCESS_TOKEN`, and
     without that from the descriptor in `CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR` or the file
     this variable names. 2.1.332's code reads so, and 2.1.347 still lists the name among its
     sign-in variables. `run` removes the first two and so leaves exactly the file.
   - *Evidence.* CC's self-hosted runner sets the variable for its agent sessions, so `tagteam run`
     inside one would start a session that can present the outer session's token. `claude auth
     status --json` in an empty home reports no change with it set, for the five cases of decision
     1 (with `CLAUDE_CODE_SESSION_ACCESS_TOKEN` as the second name). Read from the code, not
     exercised in a runner.
   - *Options.* Remove it too, or name it in the PR as an open gap.
   - *Taken.* Remove it, by core §12.5's rule and the Mandate's first decision, in the first
     increment, in the same places as decision 1's name.
   - *To reverse.* As decision 1.

## Actions performed

Runs on the test account in `~/.local/state/tagteam-compat`, at most five since sign-off, all by the
second increment's line.

1. `cargo xtask compat --bless`, before the split. Started 2026-12-15T19:21Z, ended 19:22Z with exit
   2 before the account was looked at: the rebuilt `tagteam` sent its requests to
   `platform.claude.com` and `api.anthropic.com` and got no answer, while `curl` and the installed
   `tagteam` got one from both at the same moment. The likely cause is the firewall, which holds
   back a newly built program until it is allowed: this change touches none of `tagteam`'s network
   code. A run that gets through after the approval will show it. No check ran, and nothing was
   recorded as tested.
2. `cargo xtask compat --bless`, at f355cde, after Michael allowed the build in the firewall. Started
   2026-12-15T21:57Z, ended the same minute with exit 2 at the same point. The build that had been
   allowed reached both hosts; the run then made its own, since cargo started from within `cargo
   xtask` does not reuse a build made outside it, and that one was not allowed. Building as the run
   does gives the same program each time, so the next approval is for that one. No check ran.
3. `cargo xtask compat --bless`, at ff01cd1, after Michael allowed the run's own build in the firewall.
   Started 2026-12-15T22:07Z, ended 22:09Z with exit 0: 18 passed, none failed or skipped, against
   2.1.347, and the teardown finished. Both hosts answered `tagteam`, and in `refresh-lock-interop`
   it renewed the login itself: the vault moved to a new generation, with no failed refresh. CC's
   two cache keys were noted and not compared. `tested-cc-version` now says 2.1.347. Two of the five
   runs are left unused.
