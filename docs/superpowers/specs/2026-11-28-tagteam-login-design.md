# tagteam — `tagteam login`

**Status:** Implemented — https://github.com/michaelrigart/tagteam/pull/71 (increment 1a), https://github.com/michaelrigart/tagteam/pull/72 (increment 1b), https://github.com/michaelrigart/tagteam/pull/73 (increment 2), https://github.com/michaelrigart/tagteam/pull/74 (increment 3)
**Date:** 2026-11-28
**Size:** about 4,000 lines of non-test code, in four increments (§7). The figure rests on
the measured size of increment 1a (2,503 lines) and on the task sizes that
[the plan](../plans/2026-11-28-tagteam-login.md) gives the rest. The estimate at sign-off was
950 lines in two increments; planning against the code, the cleanup and recheck rules the plan
review added, and the engine side's real size raised it twice (§7).
**Scope:**
- A new command, `tagteam login`, that logs one account in through Claude Code's own browser
  login, in isolation, and stores the result in the vault.
- A browser command per account in `config.toml`.
- The texts that today say "log in with `claude`, then run `tagteam add`".
- A key in the TUI's Accounts screen (third increment).

**Builds on:** the core spec,
[`2026-09-26-tagteam-core-cli-design.md`](2026-09-26-tagteam-core-cli-design.md), cited as
"core §n". This spec amends core §6.2, §6.4, §7.6, §10, §10.5 and §12.5 (§6).

File and line references are as of `81507e2a` and will drift.

---

## 1. Purpose

### 1.1 Why

Michael asked for this on 2026-11-28. Logging in to several Claude accounts on one computer is
awkward: the browser login reuses the one claude.ai session, so he has to log out of one account
in the browser before he can log in as another. Doing it once per account is acceptable. Doing
it again each time tagteam reports that an account needs a new login is not.

He chose a `tagteam login` with a configurable browser profile per account, so each account
stays signed in to claude.ai in its own profile and a re-login is one command and one click. He
chose this over year-long setup tokens, whose only scope is `user:inference`.

### 1.2 What exists

- **No login command.** `tagteam add` stores whatever login Claude Code currently holds
  (`crates/tagteam-engine/src/lifecycle.rs:807-946`). A re-login today is: log out in the
  browser, `claude` → `/login`, log in, `tagteam add`. That replaces Claude Code's live login on
  the way.
- **A stored login that came from elsewhere.** `import` already replaces an account's login
  with one that did not come from the live store, as an explicit replacement (core §12.5):
  `Engine::import_over` (`import.rs:220-295`) through `commit_login` with `from_live: false`.
- **Isolation.** `tagteam run` already starts Claude Code with its own config directory:
  `Provider::session_env(spelling)` sets `CLAUDE_CONFIG_DIR` and scrubs the variables that
  would subvert a login (`crates/tagteam-cc/src/session.rs:390-449`). The provider can read the
  identity and the credential from such a directory and delete its Keychain item
  (`profile_identity`, `read_profile_credential`, `delete_profile_credential`).
- **"Needs a new login".** A refused refresh quarantines the account (core §7). The CLI and
  the TUI then say to log in with `claude` and run `tagteam add`, or to press `A`
  (`EngineError::NeedsRelogin`, `words.rs:840-853`). The daemon's notification only says that
  the account needs a new login.

### 1.3 What Claude Code does (verified against 2.1.332 on macOS)

- **`claude auth login [--claudeai] [--email <email>]`** logs in from the command line.
  `--email` fills in the address on the login page.
- **`CLAUDE_CONFIG_DIR` is honoured.** In a fresh directory the command starts without any
  setup, and the login lands in that directory's own store: on macOS the Keychain item
  `Claude Code-credentials-<first 8 hex of sha256(directory as spelled)>`, on Linux
  `<directory>/.credentials.json`. The identity lands in `<directory>/.claude.json`.
- **`BROWSER` is honoured.** Claude Code runs it as one executable with the login URL as its
  only argument; it is not split into words. A probe run on 2026-11-28 with `BROWSER` set to a
  recording script received exactly one argument, the authorize URL, whose `redirect_uri` is
  `http://localhost:<port>/callback`. The login therefore completes when the browser reaches
  that listener, without pasting a code.
- **The fallback stays.** The command also prints the URL and reads a pasted code from the
  terminal.
- **Logout is local.** Nothing in the binary revokes a login at the server.
- **Linux is not yet verified.** The opener in the macOS build reads `BROWSER` before it
  falls back to the platform's own opener, and nothing in it is specific to macOS, but the
  Linux build has not been run. Before increment 1a merges, the probe of 2026-11-28 is repeated
  by hand on Linux, in the Docker setup CONTRIBUTING describes: `claude auth login` with a
  scratch `CLAUDE_CONFIG_DIR` and `BROWSER` set to a recorder. If Linux ignores `BROWSER`, the
  line stops and reports it. The `auth-login-env` compat check (§4, increment 2) then repeats
  it on both platforms.

### 1.4 Why logins expire (finding)

The event log on Michael's machine holds four quarantines between 2026-10-14 and 2026-11-12,
all `invalid_grant`.

- **Two followed a login of a different account within minutes** (2026-10-14 11:51, eight
  minutes after an `add` of another account; 2026-11-11 21:05, forty seconds before one). That
  fits the log-out-then-log-in routine: logging out of claude.ai in the browser appears to end
  the logins that browser session granted. This is inferred from timing; it cannot be confirmed
  from the client.
- **Two have no login nearby** (2026-10-28, 2026-11-12). That fits a second machine using the
  same login: refresh tokens are single-use, so whichever machine refreshes second is refused
  (core §13.3, R9).

Consequences for this spec:
- A browser profile per account removes the first cause, because nothing is logged out.
- Nothing in tagteam can remove the second. The README already says to log in on each machine;
  `tagteam login` makes that cheap. The README's passage gains one sentence saying that a copied
  login is refused on whichever machine refreshes second.

## 2. Goals

- **G1.** `tagteam login N` replaces account N's stored login with a fresh one, using the
  browser command configured for that account, and clears its quarantine.
- **G2.** The login never passes through Claude Code's live store. A running Claude Code never
  sees a half-finished login or another account's login.
- **G3.** A login that turns out to be for another account is never stored.
- **G4.** After the command, the new credential exists only in the vault.
- **G5.** A new account can be logged in and stored in one command.

### Non-goals

- Setup tokens (`add-token` stays as it is).
- Console (API billing) and SSO logins: `--console` and `--sso` are not passed through.
- tagteam performing the OAuth flow itself.
- Choosing or creating browser profiles. tagteam runs the command it is given.
- Syncing a login between machines.
- A command that edits the browser entries. They are written by hand.
- Putting the new login into Claude Code's live store. `login` only stores; `switch` activates,
  as after `import` (§3.6). An earlier draft had `login` switch by itself when the account was
  the live login. Four review rounds each found a new way for that automatic switch to
  displace something the user had not asked about, so Michael took it out on 2026-11-28. It
  can come back as a change of its own.

### Anti-goals

- tagteam printing or logging a credential, ever; or tagteam itself printing, storing or
  logging the login URL or a pasted code. Claude Code's own login prints the URL on the
  terminal and reads a pasted code there, as it does when run by hand; that output is its
  own, and it is what makes the pasted-code fallback work. The URL carries no token (§5).
  *(Reworded from the spec review.)*
- Running the configured browser command through a shell.
- Holding the mutation guard or an account lock while the browser is open. The login
  directory's own `lock` (§3.7) is held throughout; it blocks only the sweep and a full
  purge.

## 3. Design

### 3.1 The command

```
tagteam login ACCOUNT
tagteam login [--email EMAIL] [--alias ALIAS] [--position N] [--yes]
```

- **`login ACCOUNT`** logs in an account already stored. ACCOUNT is resolved as everywhere
  (`refs.rs`: a position, an alias, an exact email). The login must be for that account (§3.5).
  `--alias`, `--position`, `--yes` and `--email` are refused with ACCOUNT.
- **`login` without ACCOUNT** stores whichever account the browser logs in as, the way `add`
  stores a live login: a new account is created, an account already stored is replaced in
  place. `--alias`, `--position` and `--yes` mean what they mean for `add`. With `--email`, the
  login must be for that address (§3.5), and the address picks the browser command (§3.2).
- **Refused, as `add` is:** inside a run shell, and for an API-key account.
- **Help text** names no provider, as the help test requires (`cli.rs:718-750`).
- `login` is listed in `touches_keychain()`, so the Keychain unlock offer runs first.

### 3.2 The browser command

```toml
[provider.claude-code.login]
browser = ["open", "-na", "Google Chrome", "--args", "--profile-directory=Default"]

[provider.claude-code.login.browsers]
"work@example.com" = ["open", "-na", "Google Chrome", "--args", "--profile-directory=Profile 1"]
personal = ["/Applications/Firefox.app/Contents/MacOS/firefox", "-P", "personal"]
```

- **Value: a non-empty array of strings.** The first is the program, absolute or found on
  `PATH`; the rest are its arguments. The login URL is appended as the last argument. No shell
  is involved and nothing is expanded.
- **`browsers` key: an account, by alias or email**, resolved as a mapping's value is
  (config-mappings spec §3.1), restricted to the table's provider. A key that reads as a
  position never applies.
- **Which command applies:**
  1. With ACCOUNT: the `browsers` entries whose key resolves to that account. With `--email`:
     the entry whose key is that address, compared without regard to case.
  2. Else `login.browser`.
  3. Else none: `BROWSER` is left as the environment has it, and Claude Code opens the default
     browser as today.
- **Refused before anything starts**, naming the entry and the file:
  - the entry that applies is not a non-empty array of strings, or holds a NUL or a newline;
  - two entries apply (an alias and an email of the same account) with different commands;
  - the program is not found.
- **Reading** is forgiving, where `mappings` is read: a malformed entry is warned about and
  only stops a login it would apply to. Neither table is a registry key: `config list`, `get`
  and `set` do not show or change them, and the unknown-key check treats every key under
  `provider.<id>.login` as known.
- **`doctor`** warns about a malformed entry and about a program that is not found.
- **The entries follow the name**, as mappings do. `alias` and `remove` do not warn about
  them: an entry that no longer applies falls back to `login.browser`, and §3.5 catches a login
  made in the wrong profile.

### 3.3 Running the login

1. **Before the browser opens**, without keeping a lock:
   - resolve ACCOUNT and the browser command (§3.2);
   - settle an interrupted switch, as `add` does;
   - find the provider's launch command on `PATH` (`LaunchCommandMissing` as `run`);
   - with ACCOUNT, probe the vault under the account's lock and release it: rewrite the
     account's own vault item with its own bytes (`Vault::probe_write`). A session that cannot
     write the vault is refused here, with kind `vault-unwritable`, and not after the browser.
     This probe does not depend on `keychain.file_fallback`: the vault never falls back to a
     file, so the setting's own probe (`Engine::probe_keychain_write`), which passes at once
     under the default, is not the one used. An absent or unreadable item passes, as it does
     there. A new account has no item to probe. *(Changed from the builder check.)*
2. **A throwaway home.** `<data_dir>/login/<random>/`, 0700. One short hold of the mutation
   guard covers, in this order: the sweep of leftovers (§3.7), creating the directory, taking
   its `lock`, checking its name (below), and writing its `record`. The guard is released before the child starts. A
   directory seen without a held `lock` by anyone holding the guard is therefore dead, never
   one still being set up. It holds:
   - `home/`, the config directory, passed by its canonical spelling;
   - `lock`, held with `flock` for as long as tagteam or the child lives (§3.7);
   - `record`: the provider, the canonical spelling, and the provider's complete, non-secret
     identifiers of that home's Keychain items (for Claude Code on macOS, the services and the
     account attribute). Cleanup deletes exactly the recorded items, never ones derived later
     from where the directory is found or from the environment of the command that finds it.
     The credential file is the opposite: it is always the one inside the `home` being cleaned
     up, never a recorded path (§3.7).
   - **The name is chosen so that its items are new.** Before the `record` is written, the
     identifiers must differ from those of every registered provider's live store, every
     session profile and every other login directory, and no Keychain item may exist under
     them. On a confirmed collision another random name is taken. Claude Code names the item
     after eight hex digits of a hash, so two spellings can share one. If the Keychain cannot
     answer whether an item exists, nothing is retried: the unstarted directory is removed,
     the guard is released and the command fails with the read's own error.
   - `open-url`, only when a browser command applies: a 0700 `/bin/sh` script that `exec`s the
     command with each word single-quoted and `"$1"` last. It holds no secret.
3. **The child.** `<launch command> auth login --claudeai`, plus `--email <email>` when the
   account's email is known (the stored one with ACCOUNT, else `--email`'s).
   - Environment: `Provider::session_env(spelling)` for `home/`, plus `BROWSER=<open-url>` when
     a browser command applies.
   - It runs in the foreground with the terminal, like a `run` session (`spawn_session`,
     signals forwarded), so the pasted-code fallback works. There is no deadline; Ctrl-C
     cancels.
   - It inherits the `lock` descriptor, as a `run` session inherits its reservation
     (`spawn_session(spec, Some(fd))`). If tagteam is killed and the child lives on, the lock
     stays held, so nothing sweeps a directory whose child can still write a credential.
   - Under `--json` the child's stdout goes to tagteam's stderr, so stdout holds exactly one
     object. The child's output, the URL included, is then on stderr.
4. **A child that exits non-zero or is killed** stores nothing: error kind `login-failed`, or
   the signal's exit code.

The provider trait gains what the engine needs to stay provider-neutral: the login arguments
(given an optional email), or "this provider has no login" (`tagteam-fake` implements both for
tests; an agent without one is refused with kind `login-unsupported`).

### 3.4 Storing the result

After the child exits 0:

1. Read the identity (`profile_identity`) and the credential (`read_profile_credential`) from
   `home/`. Either one absent or unreadable is `login-failed`.
2. Check the account (§3.5).
3. Take the locks in `add`'s order and with `add`'s steps: the mutation guard, `prepare`,
   `lock_prepared` (the account's lock, and the lock of an occupant that `--position` would
   replace), the refusal to destroy an occupant that a session owns, and the identity check
   again under the locks. Then store through `commit_login` as an explicit replacement (core
   §12.5), as `import` replaces a login: `from_live: false`, with `live_names_account` read
   from the live identity under the locks.
   - A new account is created as `add` creates one, with `--position`, `--alias` and `--yes`,
     except that storing does not mark it active (§3.6).
   - **When the live identity names the account, the stored login supersedes the live one, for
     a new row as for an existing one.** An existing row gets this from `begin_replacement`'s
     stale mark. A new row gets the same evidence recorded with it, so that until the user
     switches to it (§3.6), no capture or adoption can write Claude Code's older live login
     over the one just stored. *(Added from the spec review.)*
   - **A live identity that cannot be read refuses the write**, as in `import_over`
     (`Read::Unreadable`): without it, whether the stored login supersedes the live one cannot
     be decided. Nothing is stored, and cleanup runs.
   - With ACCOUNT, a row that was removed while the browser was open is refused.
4. Record a `login` event (a new event kind). Its source is `cli`, also from the TUI, whose
   foreground actions run through the CLI's dispatch as its `add` does.
5. Clean up (§3.7), whatever happened in steps 1 to 4.

**Ownership.** The freshness checks `add` runs on a live login run here on the login just
read, with the same refusals. The oracle's ownership check is stricter than `add`'s: the
credential is stored only when the oracle affirms that it belongs to the identity read beside
it. It is asked before the mutation guard and the account locks are taken; only the login
directory's `lock` is held. A mismatch is refused as in `add`. No answer (offline, a timeout, no usable account ID) is
refused too, with kind `login-unverified`, saying nothing was stored and to try again. `add`
proceeds with a notice there; `login` has just completed an online login, so an answer is
expected, and G3 allows no guess. *(Changed from the spec review.)*

### 3.5 The right account

- **With ACCOUNT:** the login's identity key (email and organisation,
  `tagteam-cc/src/provider.rs:320-322`) must equal the account's. `check_identity_conflict`
  also applies.
- **With `--email`:** the login's email must equal it, compared without regard to case.
- **Otherwise** nothing is stored: error kind `login-mismatch`, naming the account the browser
  logged in as and, when one applied, the browser entry used, so a profile signed in to the
  wrong account is easy to see. The email is printed, never logged.

### 3.6 The live login

`login` never writes Claude Code's live store, and never switches. What it says at the end
depends on the live identity it read under the locks (§3.4 step 3), not on tagteam's record of
the active account:

- **The live identity names this account:** a warning that Claude Code keeps its old login
  until `tagteam switch N --force`.
- **Nothing is live, or another account is:** a
  note that `tagteam switch N` starts using the account. It never suggests `--force`, which
  would displace a login of another account. This differs from `import`, whose warning
  follows the record (`import.rs:273-280`); `import` is not changed here.
- **A session profile owns the account:** `import`'s warning, that whatever runs there keeps
  its login until it exits.

A live identity that cannot be read never reaches this point: §3.4 refuses the write.

*(Changed after the spec review; see the non-goals.)*

### 3.7 Cleanup and leftovers

- **Always, on every path** (success, refusal, failure, cancel), in this order:
  1. delete the Keychain items the `record` names (verified);
  2. delete the credential file inside this `home` (on Linux it is the only copy);
  3. remove the directory.
  - This holds even when the vault write fails. The login is then lost and costs one more
    click; in exchange no credential is ever left outside the vault. *(My call. The design
    message of 2026-11-28 kept the directory in that one case; an unreferenced credential in
    the Keychain is the worse outcome.)*
- **A directory without a `record`** was interrupted during set-up: the `record` is written
  before the child starts, so no child ran and no Keychain item exists for it. Its files are
  removed, under the same checks, without a Keychain step. A `record` that is present but
  does not read is left and reported.
- **Nothing is followed, and nothing live is touched.** Cleanup, the sweep and purge act
  only on a directory whose `home`, if present, is a real directory inside it, not a symlink,
  and they never delete through a link. Before deleting they apply the checks
  profile removal applies (core §10.5):
  - to what is recorded: no recorded identifier is that of a registered provider's live store
    or of a session profile;
  - to what is on disk: `refuse_live_files_at` on the entries about to be removed, so a
    directory that a live config home reaches by another path is refused by its identity on
    the filesystem, whatever the record says.

  A directory that fails a check is left and reported.
- **A cleanup that fails** stops at the step that failed and keeps the directory and its
  `record`, so the next sweep retries with the same identifiers. The command then exits
  non-zero with kind `login-cleanup-failed`, naming the directory and the Keychain item; the
  message says whether the login was stored. *(Changed from the spec review.)*
- **Leftovers of a killed `login`.** Every `login` sweeps `<data_dir>/login/` under the
  mutation guard (§3.3 step 2): a directory whose `lock` is not held is cleaned up as above. A
  directory whose `lock` is held belongs to a `login` whose tagteam or child is still running,
  and is left alone. A leftover that cannot be cleaned up is a warning and does not stop the
  new login. `doctor` reports leftovers and says that `tagteam login` removes them.
- Two `login`s at once are allowed; each has its own directory. Two for the same account each
  store, and the later one stays.
- **`purge`.** A full purge deletes everything tagteam stores (core §10.5), so it cleans up
  every directory under `login/` as above, and lists them in its confirmation. It refuses
  while a `login` is running (a held `lock`), naming it. Because a `login` creates its
  directory under the mutation guard, which purge holds, purge sees every one. A `login` whose
  store step finds its directory gone stores nothing. *(My call, from the builder check.)*

### 3.8 Output

- **Human:** "Logged in work@example.com at position 2." or "Added …", then §3.6's warning
  or note.
- **`--json`:** `add`'s object (`{schemaVersion, ok, account, created}`).
- **Error kinds:** `login-failed`, `login-mismatch`, `login-unverified`, `login-unsupported`,
  `login-cleanup-failed`, `vault-unwritable`;
  existing kinds for everything else.
- **Logs** name the account by position and ID, and never hold the URL, the email or the
  browser command's arguments.

### 3.9 Texts

Every text that tells the user to log in with `claude` and then run `tagteam add` says to run
`tagteam login N` instead. Known today: `EngineError::NeedsRelogin`, `NoStoredCredential`, the
session-profile conflict (`error.rs:181`), the remedies in `bootstrap.rs`, `switch/plan.rs`
and `provenance.rs`, and `tagteam-cc/src/doctor.rs:613`. The builder greps for the rest.

The onboarding texts ("No accounts yet", `render.rs:318`, and the README's Quick start) offer
`tagteam login` followed by `tagteam switch N`, and keep `tagteam add` for a login Claude Code
already holds.

The TUI's texts ("press A here" in `words.rs`, and `tagteam-tui/src/view.rs:585`) change with
its key (§3.10).

### 3.10 The TUI (third increment)

- A key on the Accounts screen logs in the selected account: a new `Action::Login(AccountRef)`
  that needs the terminal, so the TUI suspends, runs §3.3 to §3.7 on the real terminal, and
  returns on Enter, as `Run` does.
- The key is the builder's choice among the free ones, shown in the help overlay and in the
  remedy text of an account that needs a new login.
- `A` (add the live login) stays.

## 4. Tests

No test touches a real account, the login keychain or the real Claude Code home.

- **The fake `claude`** (`crates/tagteam/tests/common/mod.rs`) gains an `auth login` mode: it
  records its arguments and environment, optionally runs `$BROWSER <url>`, writes the identity
  and the credential into `$CLAUDE_CONFIG_DIR` as the real one does on the test platform, and
  can be told to exit non-zero, to log in as another account, or to write nothing.
- **Command:**
  - `login N` replaces the login in place, clears a quarantine, records a `login` event and
    leaves the live store and `~/.claude.json` byte-identical, whether or not N is live;
  - the child gets `auth login --claudeai --email <stored email>`, `CLAUDE_CONFIG_DIR` under
    `<data_dir>/login/`, and none of the scrubbed variables;
  - `login --email` creates an account; `login` alone creates one; an identity already stored
    is replaced in place; `--position`, `--alias` and `--yes` behave as for `add`;
  - flags refused with ACCOUNT; refused inside a run shell and for an API-key account;
  - `--json` prints one object, with the child's stdout on stderr.
- **Right account:** a login for another account, and for another email, stores nothing and
  names what it got.
- **Failure:** a non-zero child, a missing credential, a missing identity, a missing launch
  command, a vault write that fails: nothing changes, and in every case the directory and its
  credential are gone.
- **Browser command:**
  - alias entry, email entry, `login.browser`, and none, each reaching the child's `BROWSER`
    (or leaving it alone);
  - the launcher passes words with spaces and quotes unchanged and appends the URL;
  - malformed entry, conflicting entries and a missing program are refused before the child
    starts; a malformed entry for another account only warns;
  - a position key never applies; `config list` shows neither table; the unknown-key check
    passes them.
- **Ownership:** an identity for one account beside a credential for another is refused; an
  oracle that gives no answer is refused with `login-unverified`; nothing is stored in either
  case.
- **Occupant:** `login --position N --yes` onto a position whose account a session owns is
  refused as `add` refuses it, before anything is written.
- **Supersession:** a new account whose identity is Claude Code's unmanaged live login: a
  later switch away does not capture the old live login over the stored one.
- **Unresolved journal:** one present when `login` starts refuses it before the child starts,
  and nothing is stored.
- **Item collision:** a candidate directory whose Keychain identifiers equal a session
  profile's, or under which an item already exists, is not used; another name is taken, and
  the existing item is untouched. The same holds for the identifiers of another `login` that
  has written its `record` but whose child has not yet written an item. An unreadable Keychain
  answer fails the command without a retry and leaves no directory.
- **Interrupted set-up:** a directory with no `record` and no held `lock` is removed by the
  sweep and by purge without a Keychain call.
- **Moved leftover:** after a leftover is moved, a file at its old `home` path survives the
  sweep, the file in the moved `home` is deleted, and the recorded Keychain item is deleted.
- **Set-up race:** a second `login` that sweeps while the first is between creating its
  directory and starting its child leaves that directory alone.
- **Child outlives tagteam:** with tagteam killed and the child alive, a second `login` and a
  purge leave the directory alone; once the child exits, the sweep removes it.
- **Cleanup:** a Keychain deletion that fails keeps the directory and `record`, exits with
  `login-cleanup-failed`, and the next sweep removes both; a sweep run
  with another `USER` still deletes the item named in the `record`; a leftover
  whose `home` a live config home reaches through a symlink is left, and the live credential
  file stays; a `home` that is a symlink to another
  config home is left and reported, and that home's credential is untouched.
- **Live login (§3.6):**
  - the live identity names the account: the warning appears, and `tagteam switch N --force`
    then installs the new login;
  - nothing live: the note appears, and `tagteam switch N` activates the account;
  - tagteam's record names the account while another account is live: the note appears, and
    no text mentions `--force`;
  - a session-owned account gets its warning;
  - a live identity that cannot be read: nothing is stored, and the directory and its
    credential are gone.
- **Vault probe:** a vault that refuses the probe write refuses `login N` before the child
  starts, whatever `keychain.file_fallback` says.
- **Purge:** a full purge removes a leftover and its credential and lists it; it refuses while
  a `login` holds its `lock`.
- **Leftovers:** a directory with a free `lock` is swept, credential included; one with a held
  `lock` is left; `doctor` reports them.
- **Cancel:** a signal during the child cleans up and exits with the signal's code.
- **Texts:** the relogin messages name `tagteam login`.
- **TUI (third increment):** the key runs the action in the foreground; the remedy and the
  help overlay name it.
- **Compat, against the real Claude Code:** a new check, `auth-login-env`, needs no account. It
  runs `claude auth login` with a scratch `CLAUDE_CONFIG_DIR` and `BROWSER` set to a recorder,
  and passes when the recorder got exactly one argument, an `https` URL whose `redirect_uri` is
  on `localhost`, before a deadline. It then stops the child and checks that neither the
  scratch Keychain item nor the live store changed. It is run on macOS and on Linux (§1.3).
- **Compat, end to end:** `cargo xtask compat login` logs the test account in with
  `tagteam login` in place of `/login` plus `tagteam add`, so every renewal of the test login
  exercises the real flow.

## 5. Security

- The credential exists in three places during a login: Claude Code's store for `home/`
  (briefly), tagteam's memory, and the vault. §3.7 removes the first on every path.
- The directory is 0700 under the data directory; the launcher is 0700 and holds only the
  configured command.
- The configured command runs as the user, from the user's own `config.toml`, like a shell
  alias. SECURITY.md says so.
- The login URL carries the PKCE challenge and state, never a token. tagteam passes it to the
  browser command and neither stores nor logs it. Claude Code prints it on the terminal.
- tagteam contacts no new host. Claude Code does the login.
- The environment scrub is `run`'s, so an inherited token or OAuth override cannot redirect the
  login.

## 6. Records

- **Core spec**, each passage marked "*(Amended by the login spec.)*":
  - §6.2: `login` joins `add`, `add-token` and `import` as a command that replaces a login
    wholesale;
  - §6.4: the `provider.<id>.login` tables, next to `mappings`;
  - §7.6: `login` joins the callers of the oracle, and is the one caller for which no answer
    refuses the operation (`login-unverified`); it asks while holding only its login
    directory's `lock`;
  - §10: the command, and §10.5: a full purge cleans up `login/` and refuses while a `login`
    runs;
  - §12.5: `login` is an explicit replacement. It shares `import`'s session-owner warning;
    what it says about switching is §3.6's rule, which follows the live identity;
  - §15.4: `compat login` goes through `tagteam login`, and the `auth-login-env` check.
    *(Added with increment 2.)*
- **README:** Quick start, the Commands table, a "Logging in" passage with the browser
  examples for Chrome and Firefox, the two-machines sentence (§1.4), "Where data lives"
  (`login/`).
- **SECURITY.md:** §5's points.
- **CHANGELOG:** under Unreleased.

## 7. Increments

| # | Name | Delivers | Estimate | Why main works with it alone |
|---|---|---|---|---|
| 1a | Engine side | the provider's login arguments and item names, the browser command (§3.2), the login directory and its cleanup (§3.3, §3.7), starting and finishing a login (§3.4 to §3.6), their tests, the hand-run Linux probe (§1.3) | 2,503 lines, measured; an exception to the ceiling | Nothing calls it: no command, text or document refers to a login yet. |
| 1b | `login` command | the command (§3.1, §3.8), purge and doctor (§3.9), the texts, their tests, the records (§6) | about 700 lines | The command is complete; the TUI still offers `A` and its remedy still describes a path that works. |
| 2 | Compat | both compat changes of §4 (`auth-login-env`, and `compat login` through `tagteam login`) | about 600 lines, an exception to the ceiling as `change-facts` counts (see below) | It changes only the compat tooling. |
| 3 | TUI key | §3.10 and its tests | about 200 lines | It only adds a key that calls increment 1b. |

*Changed on 2026-11-28, after sign-off:* the plan for the first increment came to about 1,800
lines against 750, close to the 2,000-line ceiling, so the compat work became an increment of
its own and the estimates were raised. Purge stays with the command, so the default branch
never has a full purge that misses a login directory. Michael had not answered the size
question when the review was ready to continue; the split was taken under his rule of
2026-10-22 for calls that stay inside the spec's goals and are easy to reverse, and it is his
to overturn.

*Changed on 2026-11-29:* the first increment passed the ceiling while it was built: 2,503
lines after six of its ten code tasks, against an estimate of 1,600. Michael split it in two.
Increment 1a is the engine side as built, and he accepted its size as an exception to the
ceiling: it is one replacement path whose parts are tested through each other, and each task's
review judged its size warranted. It merges unreferenced; increment 1b turns it on. Until 1b
merges, a full purge and doctor do not know the `login/` directory, and nothing creates one.
Both increments run from the one plan: Tasks 1 to 6 and 12 are 1a, Tasks 7 to 11 and 13 are 1b.

*Changed on 2026-11-29, for increment 2:* its first task, the `auth-login-env` check, came to
about 400 lines of non-test code against 225 estimated for the whole increment, so the line
stopped at its stop line (337). The estimate predated what the plan review added: the rule
that a scratch home is claimed before use, the cleanup on every path, and the hand-written URL
handling. Michael kept it as one increment and one pull request; its estimate is now about 535
lines of non-test code (about 1,700 as `change-facts` counts, which includes the tests that live
in the source files).

The pre-merge review then added tests and fixes: the increment ended at about 600 lines of
non-test code, and at 2,001 lines as `change-facts` counts, one over the 2,000 ceiling. Michael
accepted that as an exception on 2026-11-29 and kept the one pull request (#73): the overshoot
is tests in the source files, and the code had been reviewed and approved as one piece. One
more test, from the review of that record, brought the figure to 2,037.

## 8. Left to the builder

- Where the code lives: a `login.rs` in the engine and in the CLI's commands is expected,
  with the trait addition in `tagteam-provider`, `tagteam-cc` and `tagteam-fake`.
- How the pre-flight, the child and the store step are split between the CLI (which owns the
  terminal and the child) and the engine (which owns locks and the vault), following `run`.
- How `Settings` carries the browser entries, and whether resolving them shares code with the
  mappings lookup.
- The random directory name, the launcher's exact text, and message wording within §3's
  meaning.
- How an account stored by `add-token` is treated by `login N`: as `add` treats a live login
  for an identity stored with another kind.
