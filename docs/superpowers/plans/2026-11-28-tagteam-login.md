# tagteam login — increment 1 implementation plan

**Status:** Implemented — increment 1a is #71, increment 1b is #72

**Increments (2026-11-29):** the spec's §7 now splits this plan's increment in two. Tasks 1 to
6 and 12 are increment 1a (the engine side) and are done. Tasks 7 to 11 and 13 are increment
1b, a line of its own stacked on 1a. Task 11's records were written early, in the commit
"Document tagteam login", and held back on 1a by the commit "Hold the login documents back until
the command exists"; increment 1b restores them by reverting that one.

**Goal:** `tagteam login [ACCOUNT]` logs one account in through Claude Code's own browser login in
a throwaway config home, with a browser command per account, and stores the result in the vault
as an explicit replacement, never touching the live login.

**Architecture:** The engine owns everything but the child: `Engine::start_login` runs the
pre-flight and sets up `<data_dir>/login/<name>/` under one short hold of the mutation guard
(`login/dir.rs`), and `Engine::finish_login` reads what the child wrote, verifies it, stores it
through `commit_login` and always cleans up. The CLI (`app/commands/login.rs`) spawns the
provider's login command in the foreground with the directory's `lock` inherited, as `run` spawns
a session, and hands the child's end back. The provider trait gains the login arguments and the
non-secret Keychain item names of a config home, so the engine stays provider-neutral.

**Tech stack:** Rust 2024, MSRV 1.89, toolchain 1.100.1 through mise; `toml_edit`, `rusqlite`,
`fastrand`; CLI tests drive the real binary (`--features tagteam/test-support`) with the fake
`claude`, the file Keychain and `MockServer`.

**Spec:** `docs/superpowers/specs/2026-11-28-tagteam-login-design.md`, increment 1 (§7), cited
"S§n"; the compat work (S§4's two compat bullets) is increment 2, with its own plan. The core
spec is cited "core §n". Line references are as of `a0e77e95` and will drift.

## Global Constraints

- No new dependency; `Cargo.lock` does not change (the random name uses the engine's `fastrand`).
- tagteam never prints, stores or logs a credential, the login URL or a pasted code. The child's
  own output, the URL included, is the child's.
- Logs name an account by position and ID only: never an email, the URL, a browser command's
  words, or a path under the data directory (core §14.2).
- Help text names no provider (`help_for_what_every_provider_does_names_no_provider`,
  `cli.rs:718-750`).
- No shell for the browser command: the launcher `exec`s the words single-quoted; nothing is
  expanded.
- The mutation guard and account locks are never held while the child runs; only the login
  directory's `lock` is, from set-up to cleanup, and the child inherits it.
- Tests never touch a real account, the login keychain or the real Claude Code home: the fake
  `claude`, `FakeKeychain`/`FileKeychain`, `Env::for_test` and `tagteam-fake` only. The Linux
  probe (Task 12) runs the real `claude` only inside a throwaway container, with a scratch
  config home, and stops it before any login completes.
- A test child whose arguments or environment a test records or asserts on (the fake `claude`,
  a recorder, the launcher, the binary) starts from `env_clear()` and gets only what the test
  sets, as `std_cmd` does (`crates/tagteam/tests/common/mod.rs:73-83`), so nothing of the
  developer's environment, a credential included, reaches a recording such as
  `FAKE_CLAUDE_OUT` (`:681-683`, which records the whole environment).
- Nothing under `<data_dir>/login/` is followed: `login/` itself, each entry, its `lock`,
  `record` and `home` are checked with `symlink_metadata` before anything opens, enumerates or
  deletes them, and only a regular file is ever opened (S§3.7).
- New error kinds, exactly: `login-failed`, `login-mismatch`, `login-unverified`,
  `login-unsupported`, `login-cleanup-failed`, `vault-unwritable` (S§3.8), and `login-running`
  for purge's refusal while a `login` runs (S§3.7 names no kind; a login is not a session). Reused kinds:
  `api-key-account`, `owner-mismatch`, `invalid-input`, `interrupted`,
  `launch-command-missing`, `interrupted-switch`, `needs-confirmation`, `inside-run-shell`.
- New event kind `login` (source `cli`); new doctor check ids `login.browser` and
  `login.leftover` (both warn).
- `--json` is additive under `schemaVersion: 1`: `login` prints `add`'s object
  `{schemaVersion, ok, account, created}`; purge's result gains `logins` (a count). CHANGELOG
  entry under `## [Unreleased]` (Task 11).
- Implementers run only the focused suites their task names, `cargo fmt --check -p <crate>` for
  each crate the task edits, and `cargo clippy --locked --all-targets -p <crate> -- -D warnings`
  for each crate the task edits and each workspace crate that depends on it (the engine's:
  `tagteam-engine`, `tagteam-daemon`, `tagteam-tui`, `tagteam`), adding `--features
  tagteam/test-support` for `tagteam`. Never `cargo fmt --all`, a `--workspace` command or the
  full suite: those are Task 13's, and another task may be mid-edit in a crate this one does not
  touch.
- Cargo takes one test-name filter before `--`; several go after `--`, where libtest takes them.
  Either way a filter applies to every target named, so one meant for one of several targets is
  a command of its own.
- CLI tests that bind sockets (`MockServer`), send signals or open ptys fail in the sandbox: run
  them unsandboxed. Never run `mise trust`.
- Commits: one plain imperative sentence, no prefix, no agent attribution. Stage with
  `git add <paths>` and commit with `git commit -m "<message>" -- <paths>`, so a task running
  beside another never commits its files.
- No explanatory comments beyond the doc comments the surrounding code carries. Doc comments
  cite the spec as their neighbours do ("login spec §3.7").

## Review Focus

1. **Links and odd files under `login/`:** `login/` a link elsewhere, an entry, `lock`, `record`
   or `home` that is a link or a FIFO, and a live config home that reaches a leftover's `home`
   through a link. Nothing is followed, nothing blocks, and nothing outside is deleted. Task 3,
   `nothing_under_login_is_followed`, `a_leftover_a_live_config_home_reaches_is_left`; Task 9,
   `doctor_and_purge_never_follow_or_block_under_login`.
2. **A record the current environment would name differently** (`USER` changed, the data
   directory moved): exactly the recorded items go, and the file in the `home` where it is now;
   a record naming items its provider would not is left. Task 3,
   `a_sweep_by_another_user_deletes_the_recorded_item`,
   `a_moved_leftover_is_cleaned_where_it_is_now`,
   `a_record_naming_items_its_provider_would_not_is_left`.
3. **tagteam killed while its child lives:** the inherited `lock` keeps sweeps and purge off.
   Task 1, `a_child_given_the_lock_s_descriptor_keeps_it_held`; Task 9,
   `a_login_whose_tagteam_was_killed_is_left_until_its_child_exits`.
4. **Browser words with spaces, quotes, `$` and `*`**, passed unchanged, the URL last. Task 4,
   `the_launcher_passes_each_word_unchanged_and_the_url_last`.
5. **An oracle that does not answer, or answers for someone else:** nothing stored, no directory.
   Task 6, `an_unverified_or_foreign_credential_is_never_stored`.
6. **What changed while the browser was open:** the account an approval named, an account turned
   API key by a landed replacement, and a directory replaced or moved. Task 5,
   `a_confirmation_names_the_occupant_it_was_given_for`; Task 6,
   `a_login_onto_an_api_key_account_is_refused_under_its_lock`,
   `a_confirmed_occupant_that_changed_while_the_browser_was_open_is_refused`,
   `a_login_whose_directory_was_replaced_never_reads_it`.

## Rulings made while planning (inside S)

- **Where the code lives (S§8):** engine `login/{mod.rs,browser.rs,dir.rs}`, CLI
  `app/commands/login.rs`. As for `run`, the engine plans and holds the locks and the vault; the
  CLI owns the terminal, the spawn and the wait.
- **Settings (S§8):** `Settings::login` carries the loaded provider's table, a malformed entry
  kept with why. Resolution reuses `mappings::resolve_value` (`mappings.rs:195`): an entry applies
  when its key names exactly that account (`Named::account()`), so a position or an ambiguous key
  applies to none. `login_browser` reads the file as it stands, through the same reader the
  command's load uses (`read_file`, `settings.rs:1215`), so its warning texts equal the load's,
  and returns that read's warnings with the command it chose; `start_login` pushes them, and
  set-up's sweep pushes its own, onto the caller's `warnings`, which the CLI prints whatever
  `start_login` returned, leaving out those its own load printed (`App::settings_warnings`, `app/mod.rs:55`,
  filtered as `config.rs:109` filters them). A command resolved against another provider's
  table, or a file changed during the prompt, still has its warnings shown, and none twice.
- **The program** is resolved at pre-flight with `find_on_path` on the engine's `PATH`, made
  absolute, and the launcher `exec`s that path.
- **Launcher text and random name (S§8):** both are Task 4's contract, stated there in full (a
  task carries every rule its implementer needs).
- **A login directory's lifecycle** has one shape for every path (Task 3). A `HeldDir` is a
  directory whose `lock` this process holds, fixed by `FileId` when taken (set-up makes one,
  and the sweep and purge take a leftover's by `try_lock`). `verify` (`login/` itself still a real
  directory by `real_login_root`, then the directory and `lock` still the ones taken, and `home`
  while one is recorded, none a link) runs before every read
  from it and every deletion in it. Nothing in it is deleted except by `clean_login_dir`, whose
  caller holds both its lock and the mutation guard, so every check it makes (the profiles
  under `sessions/`, which a launch marks under the same guard, and the other logins' records)
  holds until its deletions are done. It deletes the recorded items, `home` (`remove_dir_all`,
  links as links, S§3.7 step 2 with no provider file name; no `home` is recorded after it) and
  the other children, then `record`, `lock` and the directory; a cleanup that stops keeps
  `record` and `lock`. A leftover with no `lock` file (a set-up interrupted before it) gets one
  from `try_lock`. A set-up that fails cleans its candidate up through the same function, under
  the guard it holds.
- **Every path is cleaned up** (S§3.7): from `set_up_login_dir`'s return to `finish_login`
  nothing returns early. `set_up_login_dir` is `start_login`'s last fallible step; the CLI
  prepares the child's stdout before `start_login`, and a failed spawn or wait becomes `ran`.
  The cleanup's wait for the guard must not end on the signal that ended the login: a signal
  still pending is taken before it and requested again after the cleanup, so only a new one
  interrupts the wait, as `abandon` takes before a refused launch's exit handling
  (`cancel.rs:33-43`, whose list of takers Task 1 extends to `login`). A cleanup
  that cannot take the guard deletes nothing and is `login-cleanup-failed`; the next sweep
  finishes it.
- **The spelling a login exports names its `home`:** set-up refuses a `home` whose spelling
  (`profile_spelling`, NFC of the canonical path) resolves to another file than `home`, so the
  child never writes a credential outside the directory that is cleaned up.
- **An account row is judged under its account lock:** whether it exists, its kind and the
  occupant are decided on the row as read after `lock_account`, whose reconciliation may
  install a pending replacement (`engine.rs:708-754`). A read before the lock only names the
  account or fails early.
- **What a cleanup may delete** is checked before anything goes: the record names only items
  its provider names for the recorded spelling and accounts (so a record naming a vault item or
  another spelling's items is left); no recorded item is a live store's, a stored or orphaned
  profile's (S§3.7), or recorded by another entry whose lock is held (a restored copy of a
  running login's directory); and `refuse_live_files_at` passes.
- **A directory this login set up that was moved or replaced** (`verify` fails) is never read:
  the store step refuses, and the cleanup is `login-cleanup-failed`, saying nothing was stored.
  Task 3's `clean_login_dir` step 1 says, in one place, what happens to its recorded items:
  deleted when `login/` is still real (and its credential file may remain in the moved `home`),
  not deleted when `login/` itself is not; the message reports each item's recorded state. That
  is S§3.7's "a cleanup that fails" and its "store step finds its directory gone stores
  nothing".
- **A `browsers` that is not a table** warns and is ignored; S§3.5 catches a login made in the
  wrong profile.
- **`--position` over another account** is asked before the browser opens, and an approval is
  an account id: `start_login` refuses with `NeedsConfirmation`, which now carries the
  occupant's id,
  and the CLI asks, then starts again with `Replace::Account(id)`, which refuses if the position
  now holds another account. `--yes` is `Replace::Any`, bound to the occupant `start_login`
  finds. `LoginStarted` carries that id as `Expected::occupant`.
- **A live credential linked to a vault file** is never written through: the row a login
  replaces gets `refuse_live_vault_files`, as an occupant it removes does. `start_login`'s probe
  writes no file (the file vault's `probe_write` is the trait's `Ok(true)`, `vault.rs:61-65`;
  only `KeychainVault` overrides it), so it needs none.
- **The activation after a failed replacement** (the controller's ruling, review round 6):
  `login` uses the explicit-replacement path as `import` does (S§3.4, core §12.5). With the
  live identity naming the account, `begin_replacement` records it as the activation
  (`store/mod.rs:1230-1236`) and `rollback_replacement` restores only its epoch
  (`:1333-1340`), as its doc says (`:1184-1186`), so a failed vault write leaves the activation
  naming the live account. `import_over` reaches the same with the same inputs
  (`import.rs:241-272` → `commit_login`, `lifecycle.rs:729-753` → `reconcile_replacement`,
  `engine.rs:731-750`). It is that path's behaviour, shared with `import`; changing it is outside
  this spec (Proposed follow-ups).
- **`.prev` after a failed second vault write** (the controller's ruling, review round 6):
  `Vault::store` writes the current generation to `.prev` before writing the new one
  (`vault.rs:201-212`), so a failure of the second write leaves `.prev` holding the current
  generation and the older one lost, for `import`, `add` and `add-token` as for `login`
  (`lifecycle.rs:737`). It is that path's behaviour; changing it is outside this spec
  (Proposed follow-ups).
- **A renewable account's relogin text names `tagteam login {n}{flag}`** (S§3.9). One writer,
  `Engine::relogin_command(p, row) -> Option<String>` (Task 10): `Some` for a kind `login`
  renews (`refreshable`, `shape.rs:174-178`) that `login` would also accept (Task 5's
  `login_refusal` is `None`: the provider has a login, the row is no API key), `{flag}` being `provider_flag(&row.provider)`
  (`import.rs:366`) since an unqualified position resolves within the default provider
  (`refs.rs:20-24`); `None` for every other kind, whose text keeps main's words exactly. No
  call site formats a login command by hand, and none prints an email.
- **Token accounts keep their existing relogin texts** (the controller's ruling, review round
  8). `login` cannot renew them, and writing a literal repair command for them (identity with or
  without an organisation, an email that needs `--email=`) is a change to `add-token`'s texts,
  outside this spec. `ApiKeyLogin`, `login`'s own refusal, says in words that the account
  holds a key, which `tagteam add-token` stores, and prints no repair command.
- **Rechecked under the store's locks**, since the browser may be open for minutes: one
  `recheck`, after `lock_prepared` (whose reconciliation of a pending replacement may change the
  row), re-establishes `Expected` in account ids: with ACCOUNT, `prep.id` is that id and its
  kind not an API key; and the account `prepare` would remove,
  if any, is the approved occupant. A login that replaces its own position's account removes no
  one and needs no approval.
- **Whether the login was stored** is read from what `commit_login` recorded, not inferred:
  for an existing row, the `login_epoch` it bumps and keeps only when the replacement lands
  (read before and after, under the same locks); for a new row, the row itself with the vault
  entry it wrote. A vault that already held the same generation is never taken for a write,
  and when reconciliation lands it, the text and the row agree. Every "nothing was stored" is
  said only before `commit_login` runs or after that reading.
- **A new row's supersession evidence** is written in one transaction with the row
  (`Store::insert_account_superseding`), which returns the activation it replaced. A vault write
  that fails deletes the row and restores that activation in one transaction. A process killed
  between the two leaves what a killed `add` leaves (a row with no credential), with the
  activation naming it; the record it replaced named an account that was not live, since the
  live identity named the new one.
- **Purge inventories `login/` again under its guard,** refuses any held lock there, and cleans
  every free entry, listed in its confirmation or not: S§3.7 has a full purge clean every
  directory under `login/`, and one that appeared since the plan is a login that died since.
- **The child's end:** a signal forwarded to it, a death by signal, or an exit of
  `128 + SIGHUP|SIGINT|SIGTERM` (Ctrl-C caught) is `Signalled(n)`: nothing stored, exit `128 + n`,
  kind `interrupted`. Any other non-zero exit is `login-failed`.
- **Freshness (S§3.4):** degraded is `degraded-read`, as in `add`; empty, wiped or
  fingerprint-less is `login-failed`, since `no-live-login`'s text points at the live login.
  Claude Code fingerprints the refresh token, else the access token (`tagteam-cc/src/shape.rs:
  51-60`), so a credential is fingerprint-less only when it holds neither.
- **`add-token` accounts (S§8)** are treated as `add` treats a live login stored with another
  kind: the identity key must match, and a match is replaced in place with the login's kind. An
  API-key account is refused (`api-key-account`), whether ACCOUNT names it or the login's
  identity finds it. No stored email: no `--email`.
- **A cleanup that fails after a refusal** is `login-cleanup-failed`, its text carrying the refusal.
- **Purge** refuses a running login with a kind of its own, `login-running`; a `--provider` purge
  leaves `login/` alone.
- **Supersession for a new row (S§3.4)** is `LoginSource::supersede_new`, set by `login` only
  (Answers, 2).
- **`NeedsRelogin`** is `error.rs:85-92` (S§1.2 cites `words.rs:840-853`, the TUI's "press A"
  remedy, which is the TUI increment, S§7's third). It drops its `launch` field.
- **Texts left alone:** `switch/mod.rs:269` and `daemon.rs:31` are neither relogin remedies nor
  S§3.9's onboarding texts.
- **A session profile created while a login is open** (the controller's ruling, review round 4):
  S§3.3 requires the name check when the login directory is set up. The reverse order needs a
  profile first created (or re-spelled) during an open login whose eight-hex suffix
  (`naming.rs:33`) equals that login's, a 1-in-2^32 collision, and closing it means changing the
  session launch path, which is outside this spec. Cleanup still never deletes that profile's
  item (`guarded_items`).
- **Leaves inside `home`** (the controller's ruling, review round 4): `home` was created empty by
  this login and is written only by the child; its files are read as session profiles' are
  (`profile_identity`, `provider.rs:733-735`), and a leaf replaced by a link or a FIFO needs
  same-user interference, SECURITY.md's out-of-scope case (`:131`).
- **Build order is in `Depends on:`.** One checkout, so a task that builds a crate another task
  edits depends on it. Tasks 2–10 each build the engine, so they form one chain. Task 11 writes
  documents and Task 12 runs a container from no checkout; neither builds anything, so both run
  beside the chain, Task 12 best first, since its failure stops the line. Task 13 builds
  everything, so it depends on every other task.

## File structure

| File | Responsibility |
|---|---|
| `crates/tagteam-provider/src/{provider.rs,lib.rs,process.rs,flock.rs,cancel.rs,keychain.rs}` | `ItemName`; `Provider::{login_args, home_items, items_exist, delete_items}`; `spawn_session_with`; `FlockGuard::fd`; `take`'s takers; `FakeKeychain::calls_naming` (Task 9) |
| `crates/tagteam-cc/src/{provider.rs,live.rs,doctor.rs}` | Claude Code's login argv, item names, exact deletes; `cc.auth`'s remedy |
| `crates/tagteam-fake/src/provider.rs` | FakeAgent's login, and `without_login` |
| `crates/tagteam-engine/src/settings.rs` | `BrowserEntry`, `LoginSettings`, the read, the unknown-key arm |
| `crates/tagteam-engine/src/login/mod.rs` (new) | `LoginRequest`, `LoginStarted`, `ChildEnd`, `LoginOutcome`, `start_login`, `finish_login` |
| `crates/tagteam-engine/src/login/browser.rs` (new) | `BrowserCommand`, `BrowserTarget`, `BrowserChoice`, `Engine::login_browser` |
| `crates/tagteam-engine/src/login/dir.rs` (new) | `LoginRecord`, `HeldDir` and its `verify`, the no-follow entry check, the one cleanup, the sweep, set-up, name check, launcher |
| `crates/tagteam-engine/src/{lifecycle.rs,import.rs}` | shared add steps made `pub(crate)`; `supersede_new`; shared warnings |
| `crates/tagteam-engine/src/store/mod.rs` | `insert_account_superseding`, `delete_account_restoring` |
| `crates/tagteam-engine/src/{error.rs,event.rs}` | the new variants and kinds; `EventKind::Login` |
| `crates/tagteam-engine/src/{words.rs,tokens/view/group.rs}`, `crates/tagteam-tui/src/screens/history/marks.rs` | `Login` beside `Import` |
| `crates/tagteam-engine/src/purge.rs`, `crates/tagteam/src/purge_cmd.rs` | a full purge's login directories |
| `crates/tagteam-engine/src/doctor/{mod.rs,login.rs}` | `login.browser`, `login.leftover` |
| `crates/tagteam-engine/src/engine.rs` | test-hooks name queue |
| engine relogin texts (`error.rs`, `active.rs`, `launch.rs`, `switch/{support,plan,transact,freshen}.rs`, `bootstrap.rs`, `provenance.rs`, `doctor/{accounts,profiles,sessions}.rs`), `crates/tagteam/src/render.rs` | S§3.9, `Engine::relogin_command` |
| `crates/tagteam/src/{cli.rs,run.rs,app/mod.rs,app/dispatch.rs}`, `app/commands/{mod.rs,login.rs}` | the command |
| `crates/tagteam/tests/common/mod.rs` | the fake `claude`'s `auth login` mode and login helpers |
| `crates/tagteam-engine/tests/common/mod.rs` | `Fx::plant_login`, `Fx::login_ready`, `Fx::child_logs_in`, `owner`, `FakeFx::with_fake` |
| tests: engine `login_browser.rs`, `login_dir.rs`, `login.rs` (new), `settings.rs`, `purge.rs`, `doctor.rs`; CLI `login_cli.rs` (new), `config_cli.rs`, `run_shell_cli.rs`, `app.rs` | |
| core spec, `README.md`, `SECURITY.md`, `CHANGELOG.md` | S§6 |

## Order

| Task | Depends on | Tier | Non-test lines |
|---|---|---|---|
| 1 Provider side | none | sp-standard | ~150 |
| 2 The browser command | 1 | sp-mechanical | ~190 |
| 3 A login directory, held, checked and cleaned up | 2 | sp-architect | ~260 |
| 4 Setting up a login directory | 3 | sp-standard | ~180 |
| 5 `start_login` | 4 | sp-standard | ~140 |
| 6 `finish_login` | 5 | sp-architect | ~295 |
| 7 The fake `claude` | 6 | sp-mechanical | 0 (test support) |
| 8 The command | 7 | sp-standard | ~185 |
| 9 Purge and doctor | 8 | sp-standard | ~175 |
| 10 Texts | 9 | sp-standard | ~70 |
| 11 Records | none | sp-mechanical | docs |
| 12 Linux probe of `BROWSER` by hand | none | controller, unsandboxed | 0 |
| 13 Verification | 1–12 | controller, unsandboxed | 0 |

## §4 coverage

| S§4 bullet | Task, test |
|---|---|
| The fake `claude` | 7 `the_fake_claude_logs_in_where_claude_code_would` |
| Command 1–5 | 8 `login_n_replaces_the_login_in_place_and_leaves_the_live_store_alone`, `the_child_runs_auth_login_for_the_stored_email_in_a_login_home`, `login_without_an_account_stores_whichever_account_the_browser_logs_in_as`, `login_refuses_flags_beside_an_account_and_an_api_key_account` (+ `run_shell_cli.rs` loop), `json_prints_one_object_and_the_child_s_output_goes_to_stderr`, `a_confirmation_at_the_prompt_is_for_the_account_it_named` |
| Right account | 6 `a_login_for_another_account_stores_nothing_and_names_what_it_got`, `a_login_onto_an_api_key_account_is_refused_under_its_lock` |
| Failure | 6 `a_failed_login_changes_nothing_and_leaves_no_directory` |
| Browser 1 / 2 / 3 / 4 | 8 `the_browser_entry_that_applies_reaches_the_child` / 4 `the_launcher_passes_each_word_unchanged_and_the_url_last` / 2 `a_bad_entry_refuses_only_the_login_it_applies_to` / 2 `a_position_key_never_applies`, `config_list_leaves_the_login_tables_out`, `the_login_tables_pass_the_unknown_key_check` |
| Ownership | 6 `an_unverified_or_foreign_credential_is_never_stored` |
| Occupant | 6 `login_onto_a_session_owned_occupant_is_refused_before_anything_is_written`, `a_confirmed_occupant_that_changed_while_the_browser_was_open_is_refused`; 5 `a_confirmation_names_the_occupant_it_was_given_for` |
| Supersession | 6 `a_new_account_for_the_unmanaged_live_login_is_never_captured_over` |
| Unresolved journal | 5 `an_unresolved_journal_refuses_login_before_the_child_starts` |
| Item collision | 4 `a_name_whose_items_are_taken_is_never_used` |
| Interrupted set-up | 9 `an_interrupted_set_up_is_removed_by_the_sweep_and_by_purge_without_a_keychain_call` |
| Moved leftover | 3 `a_moved_leftover_is_cleaned_where_it_is_now` |
| Set-up race | 4 `a_second_login_leaves_a_directory_set_up_but_not_started` |
| Child outlives tagteam | 9 `a_login_whose_tagteam_was_killed_is_left_until_its_child_exits` |
| Cleanup | 4 `a_failed_cleanup_keeps_the_directory_and_the_next_sweep_finishes_it`, `cleaning_up_removes_the_items_the_home_and_the_directory`; 3 `a_sweep_by_another_user_deletes_the_recorded_item`, `a_leftover_a_live_config_home_reaches_is_left`, `a_home_that_is_a_link_is_left_and_its_target_untouched` |
| Live login (§3.6) | 6 `what_login_says_follows_the_live_identity`, `an_unreadable_live_identity_stores_nothing_and_cleans_up` |
| Vault probe | 5 `a_vault_that_refuses_the_probe_refuses_login_n_before_the_child_starts` |
| Purge | 9 `a_full_purge_cleans_up_login_directories_and_refuses_while_one_runs`, `a_login_started_between_the_plan_and_the_purge_refuses_it` |
| Leftovers | 9 `leftovers_are_swept_when_free_left_when_held_and_reported_by_doctor` |
| Cancel | 8 `a_signal_during_the_child_cleans_up_and_exits_with_its_code`; 4 `a_cleanup_after_a_signal_still_runs` |
| Texts | 10 `a_quarantined_target_that_needs_a_refresh_is_refused_with_a_relogin_message`, `a_printed_login_remedy_names_the_account_it_renews`, `the_printed_login_remedy_renews_that_account`, `an_account_login_cannot_renew_keeps_main_s_relogin_text` (and the per-site table) |
| Compat, `auth-login-env` / end to end | increment 2 (S§7); S§1.3's Linux probe is Task 12, by hand |

### Task 1: Provider side

**Depends on:** none.

**Files:**
- Modify: `crates/tagteam-provider/src/provider.rs` (`ItemName` beside `IdentitySurface` `:140`;
  the methods after `delete_profile_credential` `:860-865`), `lib.rs` (re-exports `:81-98`),
  `process.rs` (`spawn_session_with` beside `spawn_session` `:593`), `flock.rs` (`FlockGuard`
  `:72-128`), `cancel.rs` (`take`'s doc `:33-43` lists `tagteam login`'s takes: its last look
  and its wait, which are `run`'s, and its cleanup's set-aside of a pending signal).
- Modify: `crates/tagteam-cc/src/live.rs` (two `LiveStore` methods beside `delete_items` `:1058`,
  through `delete_verified` `:703` with a fence that always passes), `provider.rs`, `doctor.rs:613`.
- Modify: `crates/tagteam-fake/src/provider.rs` (`login: bool` on `FakeAgent` `:53`, default
  true; `without_login` beside `without_transcripts` `:87`).
- Test: `crates/tagteam-cc/tests/provider.rs`, `crates/tagteam-fake/tests/provider.rs`, and the
  unit tests of `process.rs` and `flock.rs`.

**Interfaces:**
- Produces:
  ```rust
  /// A Keychain item by its non-secret attributes (login spec §3.3).
  #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
  pub struct ItemName { pub service: String, pub account: String }

  // trait Provider, all four required (no defaults: a provider decides what it keeps):
  /// Login spec §3.3: the arguments that log a fresh config home in through the agent's own
  /// browser login, filling in `email`; `None` when the agent has none (`login-unsupported`).
  fn login_args(&self, email: Option<&str>) -> Option<Vec<OsString>>;
  /// Every Keychain item the agent keeps for a config home exported as `spelling`, named as
  /// it names them in `env`; empty where it keeps none.
  fn home_items(&self, env: &Env, spelling: &str) -> Vec<ItemName>;
  /// Whether any of `items` exists, by its attributes alone: never the secret, never a prompt.
  fn items_exist(&self, items: &[ItemName]) -> Read<bool>;
  /// Login spec §3.7: deletes exactly `items`, each verified gone; takes no lock. One that stays
  /// is `ProviderError::ShadowingItem`.
  fn delete_items(&self, items: &[ItemName]) -> Result<(), ProviderError>;

  pub fn spawn_session_with(spec: &SpawnSpec, inherit: Option<RawFd>, stdout: Stdio)
      -> io::Result<Child>;
  /// `fd` for a child to inherit; `file` for the held file's identity (`metadata()`).
  impl FlockGuard { pub fn fd(&self) -> RawFd; pub fn file(&self) -> &File; }
  impl FakeAgent { pub fn without_login(mut self) -> Self; }
  ```
- Claude Code: `login_args` is `auth login --claudeai`, then `--email <email>` when given.
  `home_items` is empty off macOS, else `[OAuth, ManagedKey]` named by `keychain_service`
  (`naming.rs:38`) in `session::profile_env(env, spelling)` (`session.rs:150`), each with
  `keychain_account(env)` (`naming.rs:44`). `items_exist` and `delete_items` go through
  `LiveStore`'s Keychain with the recorded account, never `env`'s.
- FakeAgent: `login_args` is `login`, then `--email <email>`, or `None` after `without_login`;
  it keeps no item (`home_items` empty, `items_exist` `Present(false)`, `delete_items` `Ok`).
- `cc.auth`'s fix (`doctor.rs:613`): "log an account in with `tagteam login`, then make it live
  with the `tagteam switch N` it names; or `tagteam switch` to an account already stored", the
  onboarding shape (S§3.9) that S§3.6's note completes: a login never changes the live login.

- [ ] **Step 1: Write the failing tests.**
  - `crates/tagteam-cc/tests/provider.rs`:
    - `login_args_ask_for_a_claude_ai_login_for_the_email`: `login_args(Some("a@x.co"))` is
      `["auth","login","--claudeai","--email","a@x.co"]`; `login_args(None)` the first three.
    - `home_items_name_both_axes_from_the_spelling_with_this_user`: macOS, `env.user` `tester`,
      spelling `/d/login/n/home`: exactly two items, services `keychain_service` gives with
      `CLAUDE_CONFIG_DIR` set to the spelling (OAuth, ManagedKey), account `tester`. A
      `CLAUDE_SECURESTORAGE_CONFIG_DIR` in `env` changes nothing. Linux: empty.
    - `delete_items_deletes_exactly_the_named_items_whoever_runs_it`: `FakeKeychain` holds
      `(svc,"tester")` and `(svc,"other")`; `env.user` is `other`; deleting `[(svc,"tester")]` is
      `Ok`, removes it and keeps `(svc,"other")`. With `set_fail_delete(svc)` it is
      `Err(ShadowingItem { item, .. })` with `item == svc`.
    - `items_exist_answers_from_attributes_only`: none present `Present(false)`; one present
      `Present(true)`, also with `set_locked(true)`; `set_unreadable` on one `Unreadable`.
  - `crates/tagteam-cc/tests/doctor.rs`: in
    `an_auth_status_that_times_out_or_says_logged_out_is_reported_as_such` (`:334`), the
    logged-out case's fix is the text above.
  - `crates/tagteam-fake/tests/provider.rs`: `fake_agent_logs_in_by_login_unless_built_without_one`.
  - `process.rs` tests: `a_session_s_stdout_goes_where_it_is_sent`: `spawn_session_with(&sh("echo
    out"), None, Stdio::piped())`; the child's stdout reads `"out\n"`.
  - `flock.rs` tests (under `FORK_GUARD`): `a_child_given_the_lock_s_descriptor_keeps_it_held`:
    `try_lock(p)`, `spawn_session(&/bin/sleep 5, Some(g.fd()))`, drop the guard: `probe_lock(p)`
    is `Held`; kill and wait the child: `Free`.
- [ ] **Step 2: Run them; expect compile failures.**
  `cargo test -p tagteam-cc --locked --test provider -- login_args home_items delete_items items_exist`;
  `cargo test -p tagteam-fake --locked --test provider fake_agent_logs_in`;
  `cargo test -p tagteam-provider --locked --lib -- a_session_s_stdout a_child_given_the_lock`.
- [ ] **Step 3: Implement** the Interfaces. `spawn_session_with` is `spawn_session`'s body with
  `cmd.stdout(stdout)`; `spawn_session(spec, inherit)` becomes `spawn_session_with(spec, inherit,
  Stdio::inherit())`.
- [ ] **Step 4: Run the Step 2 commands, then `cargo test -p tagteam-cc --locked` and
  `cargo test -p tagteam-fake --locked`; expect PASS.** Task 1 changes the trait every crate
  builds, so its clippy runs cover every crate that depends on `tagteam-provider`.
- [ ] **Step 5: Commit** the files above: "Let providers name their login and the Keychain items
  of a config home".

### Task 2: The browser command

**Depends on:** Task 1.

**Files:**
- Modify: `crates/tagteam-engine/src/settings.rs`: the types beside `MappingEntry` `:905`;
  `Settings::login` after `mappings` `:983` and its `Default` `:1017`; `read_file` sets it beside
  `:1289`; `Reader::read_login` beside `read_mappings` `:1427`; `place` `:1601` gains
  `["provider", _, "login", ..] => Place::Key` before `["provider", _, rest @ ..]`.
- Create: `crates/tagteam-engine/src/login/mod.rs` (`pub mod browser;`),
  `crates/tagteam-engine/src/login/browser.rs`; `crates/tagteam-engine/src/lib.rs` gains
  `pub mod login;`.
- Test: `crates/tagteam-engine/tests/settings.rs` (its `load_as` `:21`, `inspect_as` `:1122`; the
  full `Settings { .. }` literal at `:134` gains `login: LoginSettings::default()`),
  `crates/tagteam-engine/tests/login_browser.rs` (new), `crates/tagteam/tests/config_cli.rs`.

**Interfaces:**
- Produces:
  ```rust
  /// One browser command of `[provider.<id>.login]` (login spec §3.2), as read.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct BrowserEntry {
      /// `provider.<id>.login.browser` or `provider.<id>.login.browsers."<key>"`.
      pub dotted: String,
      /// A `browsers` entry's key as written; `None` for `browser`.
      pub key: Option<String>,
      /// The words as written, or why the entry is not a command.
      pub command: Result<Vec<String>, String>,
  }
  #[derive(Debug, Clone, PartialEq, Eq, Default)]
  pub struct LoginSettings { pub browser: Option<BrowserEntry>, pub browsers: Vec<BrowserEntry> }
  // Settings: pub login: LoginSettings — the loaded provider's only; not a registry key.

  // login/browser.rs
  /// The command a login runs (login spec §3.2): its entry; the program, as `find_on_path`
  /// found it, by its OS bytes (a `PATH` directory need not be UTF-8); and the words after it.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct BrowserCommand { pub dotted: String, pub program: PathBuf, pub args: Vec<String> }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum BrowserTarget { Account(AccountId), Email(String), Anyone }
  impl Engine {
      /// Login spec §3.2: which command applies to `target`, from `config.toml` as it stands.
      pub fn login_browser(&self, provider: &ProviderId, target: &BrowserTarget)
          -> Result<BrowserChoice, EngineError>;
  }
  /// The command that applies, if any, and the warnings of the read that chose it.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct BrowserChoice { pub command: Option<BrowserCommand>, pub warnings: Vec<String> }
  ```
- The read (forgiving, core §6.4): `table(["provider", id, "login"])`; `browser` and each
  `browsers` value must be a non-empty array of strings, none holding a NUL or a newline. Else the
  entry is kept with `command: Err(why)` and one warning: ``"{path}: `{dotted}` must be a non-empty
  array of strings without a NUL or a newline; a login it applies to is refused"``. A `browsers`
  that is not a table warns ``"{path}: `provider.{id}.login.browsers` must be a table (ignored)"``.
- Which applies: `Account(id)`: every `browsers` entry whose key `resolve_value(store, p, key)`
  names exactly `id` (`Named::account()`); `Email(e)`: every `browsers` entry whose key equals
  `e` ignoring ASCII case (`"A@x.co"` and `"a@x.co"` are two TOML keys); `Anyone`: none. Two
  applying entries with the same words are one command; with different words they conflict
  (below). No entry: `browser`. Neither: `command: None`.
- Refusals, each `EngineError::InvalidInput` naming the file (`config_path`) and the entry, each
  ending ", so this login was not started": an applying entry that is malformed (its `why`); two
  applying entries whose words differ (naming both); a first word `find_on_path(word,
  env.var("PATH"))` does not find ("runs `{word}`, which is not on PATH"). The path it finds is
  `program`, never converted to a string, and absolute (Rulings, "The program"): `find_on_path`
  returns a relative word with a `/` as it is (`process.rs:633-636`), so a relative result is
  joined to the current directory, as `find_on_path` joins a relative `PATH` entry
  (`:643-648`).

- [ ] **Step 1: Write the failing tests.**
  - `tests/settings.rs`: `login_browser_entries_are_read_as_written` (a `browser`, an alias and an
    email `browsers` entry: three entries, `dotted` and `key` as above, no warnings);
    `a_malformed_browser_entry_warns_and_is_kept` (`"open"`, `[]`, `[1]`, `["a\n"]`,
    `["a\u0000"]`: each `command` is `Err`, one warning each naming its dotted key);
    `browsers_that_is_not_a_table_warns_and_is_ignored`;
    `the_login_tables_pass_the_unknown_key_check` (`browser`, `browsers` and a key
    `provider.claude-code.login.other` give `inspect_as(..).unknown == []`; a top-level `[login]`
    with `browser = ["x"]` gives `["login.browser"]`).
  - `tests/login_browser.rs` (`Fx::with(Platform::MacOs, |e| PATH = "/bin")`, three accounts,
    `set_alias(a, "work")`, the file at `settings::config_path(&fx.env)`):
    - `the_entry_for_the_account_applies_by_alias_or_email`: `browser = ["sh", "default"]`,
      `browsers."work" = ["/bin/sh", "w"]`, `browsers."b@x.co" = ["/bin/sh", "e"]`. Each gives
      `program == "/bin/sh"` (c's resolved on PATH) and `args` `["w"]` for a, `["e"]` for b and
      `["default"]` for c; `Email("B@X.CO")` gives b's, `Anyone` the default; no file gives
      `None`.
    - `a_relative_program_is_made_absolute`: `browsers."work"` whose first word is a relative
      path with a `/`, from the test's working directory to an executable in a temporary
      directory: `program` is absolute and names that executable.
    - `a_program_under_a_path_that_is_not_utf8_keeps_its_bytes` (`#[cfg(target_os =
      "linux")]`): `PATH` a directory named `d` + byte `0xff` holding an executable `br`, and
      `browsers."work" = ["br"]`: `program` is exactly that path, byte for byte.
    - `a_position_key_never_applies`: `browsers."1" = […]` with no `browser`: account 1 gives `None`.
    - `a_bad_entry_refuses_only_the_login_it_applies_to`: a malformed `work` entry refuses a
      (`invalid-input`, text holds `provider.claude-code.login.browsers."work"` and the file's
      path) and gives b its own, with that `work` warning in b's `BrowserChoice::warnings`;
      `browsers."C@x.co"` and `browsers."c@x.co"` with different words refuse `Email("c@x.co")`,
      naming both, and with equal words give that command; `work` and `a@x.co` entries with different words refuse a,
      naming both, and with equal words give them; `["no-such-browser"]` refuses with "not on
      PATH".
  - `crates/tagteam/tests/config_cli.rs`: `config_list_leaves_the_login_tables_out` (as
    `config_list_leaves_mappings_out` `:759`: `config list` and `--json` succeed, stdout holds no
    `login`, stderr is empty).
- [ ] **Step 2: Run them; expect failures.**
  `cargo test -p tagteam-engine --locked --test settings login`;
  `cargo test -p tagteam-engine --locked --test login_browser`;
  `cargo test -p tagteam --locked --features test-support --test config_cli config_list_leaves`.
- [ ] **Step 3: Implement** the Interfaces. `resolve_value` and `Named` are already
  `pub(crate)`/`pub` in `mappings.rs`.
- [ ] **Step 4: Run Step 2's commands, then `cargo test -p tagteam-engine --locked --test
  settings --test config_mappings`; expect PASS.**
- [ ] **Step 5: Commit**: "Read and resolve the browser command a login runs".

### Task 3: A login directory, held, checked and cleaned up

**Depends on:** Task 2.

The one shape every later task uses (Rulings, "A login directory's lifecycle"): a `HeldDir` is a
login directory whose `lock` this process holds, fixed by filesystem identity when it was taken.
`verify` runs before every read from it and every deletion in it. `clean_login_dir` is the one
cleanup, for a leftover the sweep or purge takes, for a set-up that failed, and for a finished
login, and it runs only under both the directory's lock and the mutation guard: the credential
first, then `record`, `lock` and the directory.

**Files:**
- Create: `crates/tagteam-engine/src/login/dir.rs`; `login/mod.rs` gains `pub mod dir;`.
- Modify: `crates/tagteam-engine/tests/common/mod.rs`: `Fx::plant_login(&self, name: &str,
  plant: Plant) -> Planted`, which writes `<data_dir>/login/<name>/` as a set-up would leave it
  (`lock`; `home/`; `record` in the format below for a given spelling and items; optionally the
  item in `fx.kc` and `home/.credentials.json`) and, with `plant.held`, holds its lock in
  `Planted`.
- Test: `crates/tagteam-engine/tests/login_dir.rs` (new).

**Interfaces:**
- Consumes: `Provider::{home_items, items_exist, delete_items}`, `ItemName`, `FlockGuard::file`
  (Task 1); `Engine::refuse_live_files_at` (`lifecycle.rs:450`); `probe_lock` (`flock.rs:145`);
  `ProfileMarker::read`, `canonical_profile_path` (`profile.rs:40`); `FileId` (`fsutil.rs:73`);
  `hooks::point` (`hooks.rs:14`).
- Produces:
  ```rust
  /// `<data_dir>/login` (login spec §3.3), whether or not it exists.
  pub fn login_root(env: &Env) -> PathBuf;
  /// `login/` checked without following it: `None` when absent, the path when it is a real
  /// directory; a link or anything else is `EngineError::Io` naming it, and nothing in it is read.
  pub(crate) fn real_login_root(env: &Env) -> Result<Option<PathBuf>, EngineError>;
  /// A login directory's `record` (login spec §3.3). Never a secret.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct LoginRecord { pub provider: ProviderId, pub spelling: String, pub items: Vec<ItemName> }
  /// `Absent` when there is none; `Unreadable` for anything but a regular file holding the format.
  impl LoginRecord { pub fn read(dir: &Path) -> Read<LoginRecord>; }
  /// An entry of `login/`, by `symlink_metadata` before anything opens: never followed, and
  /// nothing but a regular file is ever opened, so a FIFO never blocks.
  pub(crate) enum EntryState { NotADirectory, BadLock, Held, Free }
  pub(crate) fn inspect_entry(entry: &Path) -> io::Result<EntryState>;
  /// A login directory whose `lock` this process holds, fixed when it was taken.
  pub struct HeldDir { /* path, dir: FileId, home: Option<FileId>, lock: FlockGuard,
      record: Option<LoginRecord>, owned: bool */ }
  impl HeldDir {
      pub fn path(&self) -> &Path;
      pub fn home(&self) -> PathBuf;
      pub fn record(&self) -> Option<&LoginRecord>;
      pub fn lock_fd(&self) -> RawFd;
      /// `real_login_root(env)` is still `Some(this directory's parent)`, so `login/` itself is
      /// a real directory and no link (checked first, before anything under it is resolved);
      /// then the directory and its `lock` file (against the held file) are still the ones fixed
      /// when it was taken, by `FileId`, neither a link; so is `home` while one is recorded
      /// (cleanup's removal of `home` clears it). Written `verify()` below.
      pub(crate) fn verify(&self, env: &Env) -> bool;
  }
  /// A cleanup that stopped, as the cleanup recorded it at the step that stopped it: the path,
  /// why (a fixed phrase and that step's error), whether the directory at `dir` was still this
  /// login's (`verify` passed), whether its `home` is still there (until step 5 removes it),
  /// and each recorded item's state. Every message about it is built from these fields alone
  /// (`Unclean::left`), never from what is found afterwards.
  pub(crate) struct Unclean { pub(crate) dir: PathBuf, pub(crate) detail: String,
      pub(crate) dir_ours: bool, pub(crate) home_left: bool,
      pub(crate) items: Vec<(ItemName, ItemState)> }
  /// What the cleanup did to one recorded item.
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub(crate) enum ItemState {
      /// Its delete was verified: the existence probe found it absent.
      Deleted,
      /// No delete was tried (the cleanup stopped before step 5, or at an earlier item).
      NotDeleted,
      /// A delete was tried and the probe did not find it absent (still there, or unreadable).
      Unconfirmed,
  }
  impl Unclean {
      /// What remains, in words, each phrase from one field (`{…}` lists the items in that
      /// state; a phrase whose list is empty is left out):
      /// - `dir_ours`: "it is kept"; `home_left`: ", with its `home`, which may hold the login's
      ///   credential file", else ", its `home` removed"; `NotDeleted`: ", with the Keychain
      ///   items it names, not deleted ({…})"; `Unconfirmed`: ", and Keychain items whose
      ///   deletion could not be confirmed ({…})"; `Deleted`: ", its Keychain items ({…})
      ///   deleted"; then ", and the next `tagteam login` or `tagteam purge` tries again, saying
      ///   what stops it" (a directory still under `login/` is what the sweep reaches);
      /// - not `dir_ours`: "it is no longer this login's directory, so no cleanup reaches its
      ///   `home`, which may hold the login's credential file where the directory went";
      ///   `Deleted`: "; its Keychain items ({…}) were deleted"; `NotDeleted`: "; its Keychain
      ///   items ({…}) were not deleted"; `Unconfirmed`: "; the deletion of ({…}) could not be
      ///   confirmed".
      pub(crate) fn left(&self) -> String;
  }
  pub(crate) enum Taken { Ours(HeldDir), Running, Left(String) }
  impl Engine {
      /// An entry of `login/` as a leftover, under the mutation guard: `inspect_entry`, its lock
      /// by `try_lock` (which makes the file an interrupted set-up never made), then its
      /// `record`. `Held` is `Running`.
      pub(crate) fn take_leftover(&self, entry: &Path, _guard: &MutationGuard) -> Taken;
      /// Login spec §3.7, the one cleanup (above), every step under `_guard`.
      pub(crate) fn clean_login_dir(&self, dir: HeldDir, _guard: &MutationGuard)
          -> Result<(), Unclean>;
      /// Login spec §3.7: every entry of `login/` taken and cleaned up, under the guard this
      /// takes. One warning per entry left; a `login/` that is not a real directory is one.
      pub fn sweep_login_dirs(&self) -> Result<Vec<String>, EngineError>;
      pub(crate) fn sweep_login_dirs_under(&self, guard: &MutationGuard) -> Vec<String>;
      /// The items no login may take or delete: each registered provider's live store
      /// (`identity_surface(env)`'s `credential_items` and `owned_items`), and every entry of
      /// `sessions/`, stored or orphaned, by its marker's `config_dir` when it reads and by its
      /// canonical path, through each provider with sessions' `home_items`. A `sessions/` entry
      /// whose path cannot be resolved, for any cause but a missing target, fails closed
      /// (`EngineError::Io` naming it).
      pub(crate) fn guarded_items(&self) -> Result<BTreeSet<ItemName>, EngineError>;
      /// Every other entry of `login/`'s recorded items, each with whether its lock is held,
      /// listed through `real_login_root` and `inspect_entry` (a root that is no real directory
      /// is `EngineError::Io`; an entry that is no real directory claims nothing).
      pub(crate) fn login_claims(&self, except: &Path) -> Result<Vec<(ItemName, bool)>, EngineError>;
  }
  ```
- `record` is `{"format":"tagteam-login","version":1,"provider","spelling","items":[{"service",
  "account"}]}`, 0600.
- `inspect_entry`: the entry is not a real directory: `NotADirectory`; its `lock` is present and
  not a regular file: `BadLock`; else `probe_lock` gives `Held`, or `Free` (`Missing` included).
- `clean_login_dir`, in order; a check that does not pass deletes nothing:
  1. `verify()`. A leftover that fails it is left. A directory this process set up (`owned`)
     that fails it is no longer the one it set up, and nothing in it is read or deleted; what
     happens to its recorded items (from the `record` held in memory) is decided here, and
     nowhere else:
     - the directory moved away, or another put at its path, or its `home` replaced: `login/`
       is still real, so checks 2 and 3 run, and when they pass the items are deleted; the
       `Unclean` says its `home` may still hold the login's credential file;
     - `login/` itself no longer a real directory (`real_login_root` refuses it): check 3 cannot
       list the other logins' claims (`login_claims` is `EngineError::Io`), so nothing is
       deleted and the `Unclean` records every item `NotDeleted`.
  2. The record names only what its provider would: a registered provider, and items that all
     carry one account A and equal `p.home_items(&env_a, &record.spelling)`, `env_a` being
     `self.env` with `user` `Some(A)` (with no items, `home_items` in `self.env` is empty). An
     `Unreadable` record is left; an absent one is an interrupted set-up, with no Keychain step.
  3. No recorded item is in `guarded_items()`, or claimed by another entry whose lock is held
     (`login_claims`).
  4. `refuse_live_files_at(p, path)` for every registered provider.
  5. Each recorded item in turn, `p.delete_items(&[item])`: `Ok` records it `Deleted`; an error
     records it `Unconfirmed` and stops, the items after it staying `NotDeleted`. Then
     `verify()` and `remove_dir_all(home)`, an absent `home` being done, after which no `home`
     is recorded; then every other child but `record` and `lock`, each as what it is (a link as
     a link).
  6. `hooks::point("login-credential-gone")`; `verify()`, then unlink `record`, then `lock`,
     then `remove_dir`.
- The sweep, under its guard: `real_login_root`, then each entry: `Running` is skipped; `Left(why)`
  is the warning ``"{entry}: a directory `tagteam login` left could not be cleaned up ({why}); it
  is left as it is"`` (nothing was touched); an `Unclean` is ``"{entry}: a directory `tagteam
  login` left could not be cleaned up ({detail}); {left}"``, `left` being `Unclean::left`. A
  removal logs "removed a directory a login left", and no path.

- [ ] **Step 1: Write the failing tests** (`tests/login_dir.rs`, leftovers made with
  `fx.plant_login`; each test that could block runs its sweep on a thread with a 10 s deadline):
  - `a_free_leftover_is_swept_with_its_items_and_credential` (macOS and Linux fixtures): every
    recorded item, `home` and the directory are gone; `login_root` stays.
  - `a_moved_leftover_is_cleaned_where_it_is_now`: a leftover whose `record` names the spelling
    of the same name under another data directory D1, with a file put at that D1 `home` path:
    the sweep deletes the recorded item and this `home`'s file; D1's file survives.
  - `a_sweep_by_another_user_deletes_the_recorded_item`: a leftover recorded with account
    `tester`; the sweep by an engine whose `env.user` is `other` deletes `(service, "tester")`.
  - `a_leftover_a_live_config_home_reaches_is_left`: Linux fixture whose `CLAUDE_CONFIG_DIR` is a
    link to the leftover's `home`: left, with a warning naming it; the live `.credentials.json`
    keeps its bytes.
  - `a_home_that_is_a_link_is_left_and_its_target_untouched`: `home` is a link to another config
    home holding `.credentials.json`: left, warned of, the target's bytes unchanged.
  - `a_record_that_does_not_read_is_left`: `record` holding `{`, and `set_panic_on_delete` on the
    services its path would derive: left with a warning; nothing deleted.
  - `a_record_naming_items_its_provider_would_not_is_left`: a `record` naming the vault item
    `("tagteam", <an account id>)`, and one naming the services of another spelling: each is left
    with a warning, and those items keep their bytes.
  - `nothing_under_login_is_followed`, each case's outside target untouched:
    - `login/` a link to an outside directory holding `x/` with no `record`: the sweep warns,
      naming `login/`, and `x/` survives;
    - an entry that is a link to an outside directory: left and warned of;
    - a `lock` that is a FIFO (`mkfifo`), and one that is a link to an outside file: left;
    - a `record` that is a link to another entry's `record`: unreadable, so left, and the items
      it names are untouched.
  - `a_copied_leftover_never_deletes_the_item_a_running_login_holds`: a held leftover A with its
    item; a copy B (lock free, `record` A's): the sweep leaves B with a warning, and A's item
    keeps its bytes.
  - `a_stopped_cleanup_says_what_it_did_to_each_item` (macOS fixture, two recorded items, the
    OAuth item first): with `set_fail_delete` on the managed-key item's service, the sweep's
    warning names the managed-key item as one whose deletion could not be confirmed and does not
    name the OAuth item, which is gone; with the failure cleared, the next sweep removes the
    directory and the item. The leftover refused at check 3 in
    `a_copied_leftover_never_deletes_the_item_a_running_login_holds` is warned of as kept with
    its `home` and its Keychain items, not deleted.
  - `an_interruption_anywhere_is_finished_by_the_next_sweep`. A leftover with no `lock`, `home`
    or `record`, and one with a `lock` and nothing else, are removed (the interrupted set-up with
    a `home` is Task 9's S§4 test). A leftover whose `junk/` subdirectory cannot be removed (mode
    0500 with a file in it) loses its item and `home` and is left with its `record` and `lock`;
    its warning says its `home` was removed and its Keychain items deleted, and that the next
    sweep tries again. Once `junk/` is writable again, the
    next sweep removes it.
- [ ] **Step 2: Run them; expect failures.** `cargo test -p tagteam-engine --locked --test
  login_dir`.
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4: Run Step 2's command; expect PASS.**
- [ ] **Step 5: Commit**: "Hold, check and clean up login directories, and sweep the ones a
  killed login left".

### Task 4: Setting up a login directory

**Depends on:** Task 3.

**Files:**
- Modify: `crates/tagteam-engine/src/login/dir.rs`.
- Modify: `crates/tagteam-engine/src/error.rs`: `LoginCleanupFailed`, its kind in `kind()`
  (`:592`) and a row in `kind_is_pinned_for_every_variant` (`:748`).
- Modify: `crates/tagteam-engine/src/engine.rs`: under `#[cfg(feature = "test-hooks")]`, a field
  `login_names: Mutex<VecDeque<String>>` (`:139-143`, initialised in `new` `:147`) and its setter
  in the test-hooks `impl` (`:757`).
- Test: `crates/tagteam-engine/tests/login_dir.rs`.

**Interfaces:**
- Consumes: Task 3's `HeldDir`, `LoginRecord`, `Unclean`, `real_login_root`, `guarded_items`,
  `login_claims`, `clean_login_dir`, `sweep_login_dirs_under`; `BrowserCommand` (Task 2);
  `Engine::acquire_guard` (`engine.rs:538`), `hooks::point`, `Cancel::{take, request}`
  (`cancel.rs:21`, `:44`); `FileId` (`fsutil.rs:73`).
- Produces:
  ```rust
  impl LoginRecord { pub(crate) fn write(&self, dir: &Path) -> io::Result<()>; } // 0600
  /// How the login a cleanup follows ended, for its error (Rulings: read, never assumed).
  pub enum LoginEnd { Stored, NotStored(String), MaybeStored(String) }
  pub struct SetUp { pub dir: HeldDir, pub launcher: Option<PathBuf> }
  impl Engine {
      /// Login spec §3.3 step 2, under one short hold of the mutation guard. The sweep's
      /// warnings are pushed onto `warnings` as it makes them, so they survive an error after it.
      pub fn set_up_login_dir(&self, p: &dyn Provider, browser: Option<&BrowserCommand>,
          warnings: &mut Vec<String>) -> Result<SetUp, EngineError>;
      /// Login spec §3.7 for a directory this process set up: `clean_login_dir` under a guard it
      /// takes, an `Unclean` becoming `LoginCleanupFailed`. A guard that cannot be taken (a
      /// timeout, or a signal that arrives while it waits) deletes nothing: `LoginCleanupFailed`,
      /// and the next sweep cleans the directory up. A signal already pending is taken before
      /// the wait and requested again after the cleanup (Rulings, "Every path is cleaned up").
      pub fn clean_up_login_dir(&self, dir: HeldDir, end: LoginEnd) -> Result<(), EngineError>;
      #[cfg(feature = "test-hooks")]
      pub fn queue_login_names(&self, names: &[&str]);
  }
  // EngineError, kind `login-cleanup-failed`:
  LoginCleanupFailed { dir: PathBuf, said: String, detail: String, left: String },
  ```
  Text: ``"{said}, but {dir} could not be cleaned up ({detail}); {left}"``, `left` being the
  `Unclean`'s `left()`. `said` is "the login was stored", "nothing was stored ({why})" or "the
  login may have been stored ({why})", from `LoginEnd`, which records what `finish_login` saw
  (Task 6). A guard that cannot be taken is an `Unclean` with `dir_ours`, `home_left` and every
  item left.

- Set-up, under one `acquire_guard(MutationGuard::TIMEOUT)`:
  1. `real_login_root`, creating `login/` 0700 non-recursively when absent (a link or a file
     there refuses, and nothing is made);
  2. `sweep_login_dirs_under`, whose warnings are pushed onto `warnings`;
  3. per name: under test-hooks the queued names first, else 16 lowercase hex digits
     (`format!("{:016x}", fastrand::u64(..))`). At most 16 names are tried, each counting
     whether it already exists or its items are taken; then set-up refuses with
     `EngineError::Io("no login directory name with new Keychain items in 16 tries")`. For each:
     create `<root>/<name>` 0700 non-recursively (an existing name is the next try);
     `hooks::point("login-dir-made")`;
     `FlockGuard::try_lock(<dir>/lock)`, making the candidate a `HeldDir` (`owned`); `home/`
     0700; `spelling = p.profile_spelling(&fs::canonicalize(home)?)`, which must name `home`
     itself: a `spelling` whose `symlink_metadata` is not `home`'s `FileId` (Linux, where NFC
     can name another directory; a path that is not UTF-8) cleans the candidate up and refuses
     with `EngineError::InvalidInput("{home} cannot be exported as itself, so it cannot be a
     login's config directory")`, as `bootstrap.rs:71-76` refuses a profile path; `items =
     p.home_items(&self.env, &spelling)`. A name whose items meet `guarded_items()` or any
     `login_claims`, or for which `items_exist` is `Present(true)`, is cleaned up and the next
     tried. `Unreadable(e)` is cleaned up and returned as `EngineError::Unreadable(e)` at once;
  4. `record`, `hooks::point("login-recorded")`, then, when `browser` is `Some`, `open-url`:
     `#!/bin/sh\nexec 'w0' 'w1' … "$1"\n`, `w0` the program's OS bytes (`OsStrExt::as_bytes`)
     and the others the configured words, every `'` in each written `'\''`; built as bytes and
     written 0700 by `write_atomic_private` (`atomic.rs:188`, which takes bytes).
  Set-up owns its candidate until it returns `SetUp`: an error before the candidate's lock is
  held removes the empty directory with `remove_dir`, and from the lock on every error is
  returned only after `clean_login_dir` of the candidate, under the same guard.

- [ ] **Step 1: Write the failing tests** (`tests/login_dir.rs`; scripts the tests run are put in
  place as `crates/tagteam/tests/common/mod.rs`'s `install_script` does, against Linux's ETXTBSY):
  - `a_login_directory_is_private_locked_and_recorded`, with a planted leftover whose `record`
    holds `{`: the directory and `home` are 0700 under `login_root`; `LoginRecord::read` equals
    `dir.record()`, its `spelling` the canonical `home` and its `items`
    `fx.cc.home_items(&fx.env, spelling)`; `probe_lock(<dir>/lock)` is `Held` until the `SetUp`
    drops, then `Free`; no `open-url` without a browser; `warnings` holds the one warning naming
    the leftover; the mutation lock is free on return (`common::mutation_lock_free`).
  - `a_home_its_spelling_does_not_name_is_never_used` (`#[cfg(target_os = "linux")]`):
    `Fx::with(Platform::Linux, ..)` whose `xdg_data_home` is under a directory named `cafe` +
    U+0301 (decomposed): `set_up_login_dir` is kind `invalid-input`, `login_root` holds no entry,
    and no directory exists at the NFC spelling.
  - `the_launcher_passes_each_word_unchanged_and_the_url_last`: `BrowserCommand { program:
    recorder, args: ["a b", "it's", "\"q\"", "$HOME", "*"] }`, where `recorder` writes `"$@"`
    NUL-separated to a file. `/bin/sh <open-url> 'https://x/y?a=1&b=2'`, run with `env_clear()`
    and `PATH=/usr/bin:/bin` only, records exactly
    `["a b","it's","\"q\"","$HOME","*","https://x/y?a=1&b=2"]`; the mode is 0700; the text starts
    `#!/bin/sh\nexec '`. On Linux (`#[cfg(target_os = "linux")]` case), the same with the
    recorder in a directory named `r` + byte `0xff` (and `'`): it runs, and records the same.
  - `a_name_whose_items_are_taken_is_never_used` (`#[cfg(feature = "test-hooks")]`), names queued
    `["0000000000000001", "0000000000000002"]` in each case, with the first name's items computed
    beforehand:
    - a stored account's profile whose `ProfileMarker`, written directly, has the first name's
      `home` spelling as `config_dir`, with no item under it: the directory made is the second;
    - the same marker in an orphaned `sessions/<x>` that no account row names: the second;
    - an item exists under the first name's OAuth item: the second is used, and that item's bytes
      are unchanged;
    - a held planted login whose `record` names those items: the second;
    - `fx.kc.set_unreadable` on that item, with a planted leftover whose `record` holds `{`:
      `Err` of kind `unreadable`, `login_root` holds no directory of either name, and
      `warnings` still holds the leftover's warning.
    - 17 names queued, the first 16 each taken (an item under its OAuth item): `Err` of kind
      `io` with the text above, `login_root` holds no entry, and no directory of the 17th name
      was made.
  - `a_login_root_that_is_not_a_directory_is_never_used`: `login/` a link to an outside
    directory, then a regular file: `set_up_login_dir` is kind `io`, naming it, and nothing is
    created in the outside directory or beside the file.
  - `a_second_login_leaves_a_directory_set_up_but_not_started` (`#[cfg(feature =
    "test-hooks")]`). At `login-dir-made` and at `login-recorded`, a callback (`on_point`, then
    `also_on_point`, `engine.rs:769-775`) asserts the mutation lock is held
    (`!mutation_lock_free`): from the empty directory to the held lock and `record`, no sweep can
    run.
    After `set_up_login_dir` returns, with its `SetUp` held, a second engine's
    `set_up_login_dir` (which sweeps) leaves the first directory, `record`, `home` and
    launcher as they were.
  - `a_set_up_that_fails_leaves_nothing` (`#[cfg(feature = "test-hooks")]`): with
    `fail_at(Some("login-dir-made"))`, and again with `fail_at(Some("login-recorded"))` and a
    browser (so the launcher is the step that never runs), the error comes back and `login_root`
    holds no entry.
  - `cleaning_up_removes_the_items_the_home_and_the_directory` (macOS and Linux fixtures),
    through `clean_up_login_dir(dir, LoginEnd::Stored)`: every recorded item is gone, and so
    are `home` and the directory.
  - `the_lock_and_record_go_last_under_the_guard` (`#[cfg(feature = "test-hooks")]`): at a
    `login-credential-gone` point between steps 5 and 6, the item and `home` are gone, `lock`
    and `record` are still there, and the mutation lock is held.
  - `a_cleanup_after_a_signal_still_runs`: `fx.env.cancel.request(2)`, then
    `clean_up_login_dir(dir, LoginEnd::NotStored("x".into()))` is `Ok`, the item, `home` and
    the directory are gone, and `fx.env.cancel.requested()` is `Some(2)` again.
  - `a_failed_cleanup_keeps_the_directory_and_the_next_sweep_finishes_it`: `set_fail_delete` on
    the item's service; `clean_up_login_dir(dir, LoginEnd::NotStored("x".into()))` is kind
    `login-cleanup-failed`, its text naming the directory, the service, "nothing was stored" and
    "tries again"; the directory and `record` are kept. With the failure cleared, `sweep_login_dirs`
    removes both, and the item.
  - `cleaning_up_a_directory_that_was_moved_reports_it`: a `SetUp`'s directory renamed away, then
    another directory put at its old path: `clean_up_login_dir` is `login-cleanup-failed`, its
    text saying the path is no longer this login's directory, its credential file may remain
    where it went, and its Keychain items were deleted, and holding no "tries again"; the
    recorded item is gone; both directories are untouched.
- [ ] **Step 2: Run them; expect failures.**
  `cargo test -p tagteam-engine --locked --features test-hooks --test login_dir`.
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4: Run Step 2's command and `cargo test -p tagteam-engine --locked --lib
  error::tests`; expect PASS.**
- [ ] **Step 5: Commit**: "Set up a private login directory whose Keychain items are new".

### Task 5: `start_login`

**Depends on:** Task 4.

**Files:**
- Modify: `crates/tagteam-engine/src/login/mod.rs`; `lifecycle.rs` (`next_position_precheck`
  `:604` and `managed_row` `:1055` become `pub(crate)`; `prepare` fills `NeedsConfirmation`'s
  new `id`, `:644`); `error.rs` (three variants, kinds, pinned rows; `NeedsConfirmation` `:76`
  gains `id: AccountId`, the occupant's, and its pinned row `:842` one); `crates/tagteam/src/
  app/commands/accounts.rs:368` matches it with `..`.
- Modify: `crates/tagteam-engine/src/import.rs`: `provider_flag` (`:366`) becomes `pub(crate)`,
  for `LoginUnsupported`'s flag.
- Modify: `crates/tagteam-engine/tests/common/mod.rs`: `Fx::login_ready()` and
  `login_ready_on(Platform)` (`Fx::with` `:300` with `PATH=<root>/bin` in `env.vars` and an
  executable `<root>/bin/claude` that no engine test runs); `Fx::login_request()` (Claude Code,
  every option empty); `FakeFx::with_fake(FakeAgent)` beside `FakeFx::new` (`:1342`).
- Test: `crates/tagteam-engine/tests/login.rs` (new).

**Interfaces:**
- Consumes: `login_browser` (Task 2), `HeldDir` (Task 3), `set_up_login_dir`, `SetUp` (Task 4),
  `Provider::login_args` (Task 1), `Vault::probe_write` (`vault.rs:231`), `settle_or_refuse`
  (`engine.rs:501`).
- Produces:
  ```rust
  pub struct LoginRequest {
      pub provider: ProviderId,
      /// `login ACCOUNT` (login spec §3.1): the account the login must be.
      pub account: Option<AccountId>,
      pub email: Option<String>,
      pub position: Option<u32>,
      pub alias: Option<String>,
      /// Whether an account at `position` may be replaced.
      pub replace: Replace,
  }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum Replace {
      /// No: an occupied position is `NeedsConfirmation`, naming the occupant's id.
      Ask,
      /// `--yes`: the account at `position` now.
      Any,
      /// The answer to a confirmation: this account, and no other.
      Account(AccountId),
  }
  /// A login set up and not yet finished: its directory and the child to run.
  /// Task 6 adds the fields its store step reads, each with its first reader, so this task's
  /// `-D warnings` gate never meets an unread field. No `Debug`.
  pub struct LoginStarted { /* dir: HeldDir, spec: SpawnSpec */ }
  impl Engine {
      /// The refusals `login` makes from the provider and the row alone: a provider with no
      /// login (`p.login_args(None)` is `None`) is `LoginUnsupported`; a row of a
      /// `managed_key_axis` kind is `ApiKeyLogin`. `start_login` (steps 2 and 8), `recheck`
      /// (Task 6) and `relogin_command` (Task 10) all ask it, so none can disagree.
      pub(crate) fn login_refusal(&self, p: &dyn Provider, row: Option<&AccountRow>)
          -> Option<EngineError>;
  }
  impl LoginStarted {
      pub fn spec(&self) -> &SpawnSpec; pub fn lock_fd(&self) -> RawFd;
      pub fn dir(&self) -> &HeldDir;
  }
  impl Engine {
      /// Every warning it meets is pushed onto `warnings`, whatever it returns.
      pub fn start_login(&self, req: &LoginRequest, warnings: &mut Vec<String>)
          -> Result<LoginStarted, EngineError>;
  }
  // EngineError:
  /// kind `login-unsupported`: "{app} has no login tagteam can run; log in with it, then run `tagteam add{flag}`", `flag` the provider's `provider_flag`
  LoginUnsupported { app: &'static str, flag: String },
  /// kind `vault-unwritable`: "the vault cannot be written in this session (the Keychain refused a write of {label}'s item, position {position}), so a new login could not be stored; run tagteam from the desktop login session, then retry"
  VaultUnwritable { position: u32, label: String },
  /// kind `api-key-account`: "position {position} is an API-key account: it holds a key, not a login, so there is no login to renew (`tagteam add-token` stores keys)"
  ApiKeyLogin { position: u32 },
  // and, changed, its text as it is:
  NeedsConfirmation { position: u32, occupant: String, id: AccountId },
  ```
- Order, every refusal before anything exists (S§3.3 step 1, "without keeping a lock"):
  1. `refuse_inside_run_shell`;
  2. `login_refusal(p, None)` (a provider with no login);
  3. `alias_arg`; an invalid `--email` (`is_valid_email`) is `invalid-input`;
     `next_position_precheck`; `--position` holding an account O: `Ask`, or `Account(id)` with
     `id != O.id`, is `NeedsConfirmation` naming O; `Any`, or `Account(O.id)`, passes (Task 6
     records O's id as `Expected::occupant`);
  4. with ACCOUNT: `managed_row` (it exists; its kind is judged in step 8);
  5. `settle_or_refuse(&GuardRequest::refusing_one(&provider))`;
  6. `login_browser` with `Account(id)`, `Email(e)` or `Anyone`; its `warnings` are pushed
     onto `warnings`, before set-up's;
  7. `find_on_path(p.launch_command(), env PATH)`, else `LaunchCommandMissing`;
  8. with ACCOUNT, under `lock_account` (whose reconciliation may install a pending
     replacement, `engine.rs:708-754`): the row read again, whose email the child's arguments
     use (Task 6 keeps the row); `login_refusal(p, Some(&row))`; then `vault.probe_write`, and release.
     `Ok(false)` is `VaultUnwritable`; `Ok(true)` and `Err` pass. `keychain.file_fallback` is
     never read here;
  9. `set_up_login_dir`, the last step that can fail: `LoginStarted` is built from what is
     already computed.
- `spec`: `program` the found launch command; `args` `p.login_args(email)`, `email` being the
  row's stored email with ACCOUNT, else `--email`'s; `set` `p.session_env(spelling).set` plus
  `("BROWSER", <open-url>)` when a command applies; `remove` the session's; `cwd` `None`.

- [ ] **Step 1: Write the failing tests** (`tests/login.rs`, `Fx::login_ready()`):
  - `a_vault_that_refuses_the_probe_refuses_login_n_before_the_child_starts`: `fx.add` a,
    `fx.kc.set_fail_write(SERVICE, true)`; with no setting, and again with
    `fx.set_keychain_file_fallback(false)`, `start_login` for a is kind `vault-unwritable`;
    `login_root` does not exist; a's vault bytes are unchanged.
  - `an_unresolved_journal_refuses_login_before_the_child_starts`: as
    `import_refuses_inside_a_run_shell_and_while_a_switch_is_undecidable` (`import.rs:345`):
    `crashed_switch(&fx, &b, &a)` and a live credential neither holds. `start_login` is kind
    `interrupted-switch`; `login_root` does not exist; the vaults are unchanged.
  - `start_login_refuses_before_anything_exists`: for each case the kind, and no `login_root`:
    FakeAgent `without_login` (`FakeFx::with_fake`) `login-unsupported`, its text ending
    ``then run `tagteam add --provider fake-agent` ``; an `add-token` API-key account
    `api-key-account`, and so is an OAuth account with a landed replacement to an API key
    that only `lock_account` installs (`fx.begin_replacement_with(&a, key,
    &Fx::oauth_account("a@x.co"), "api_key", false)` before `start_login`, `key` being the vault
    bytes `add_token` stores for `API_KEY`); `--email nope` `invalid-input`; `--position 1` over
    a with `Replace::Ask`, `needs-confirmation`; a malformed browser entry for a
    `invalid-input`; a fixture without `PATH` `launch-command-missing`.
  - `a_confirmation_names_the_occupant_it_was_given_for`: `--position 2` with b there and
    `Replace::Ask`: `NeedsConfirmation` with b's id; after `fx.engine.move_to(&a, 2)` (a and b
    swap), `Replace::Account(b)` is `NeedsConfirmation` with a's id, and nothing is
    created; `Replace::Account(a)` then starts.
  - `start_login_sets_up_the_login_command`: for a with `browsers."a@x.co" = ["/bin/sh"]` and a
    malformed `browsers."b@x.co"` (whose warning `warnings` holds; Task 8's
    `a_browser_warning_is_shown_once` checks only that it is not printed twice):
    `spec.program == <root>/bin/claude`; `spec.args == cc.login_args(Some("a@x.co"))`; `set`
    holds `CLAUDE_CONFIG_DIR` = the record's spelling and `BROWSER` = the launcher; `remove`
    equals `fx.cc.session_env(spelling).remove`, the provider's own scrub list; the mutation lock
    and a's lock are free while `LoginStarted` lives.
- [ ] **Step 2: Run them; expect failures.** `cargo test -p tagteam-engine --locked --test login`.
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4: Run Step 2's command, `cargo test -p tagteam-engine --locked --test add` and
  `cargo test -p tagteam-engine --locked --lib error::tests`; expect PASS.**
- [ ] **Step 5: Commit**: "Start a login: pre-flight checks, then a login directory and the
  child's command".

### Task 6: `finish_login`

**Depends on:** Task 5.

**Files:**
- Modify: `crates/tagteam-engine/src/login/mod.rs`.
- Modify: `crates/tagteam-engine/src/lifecycle.rs`. `pub(crate)`: `oracle_resolved` `:77`,
  `AddRequest` and its fields `:193`, `refuse_destroying` `:361`, `prepare` `:621`,
  `lock_prepared` `:672`. `LoginSource` (`:180`) gains `pub(crate) supersede_new: bool`, which
  `add_live` (`:928`), `add_token` (`:1038`) and `import.rs` (`:265`, `:340`) pass `false`.
  `commit_login`'s new-row arm (`:756-783`), when `supersede_new && live_names_account`, inserts
  with `insert_account_superseding` instead of `insert_account`, and on a failed vault write
  removes the row with `delete_account_restoring(&prep.id, provider, prev)` instead of
  `delete_account` (`:780`). Both arms pass `hooks::point(self, "commit-after-vault")?` right
  after their vault write lands (after `finish_replacement` `:754`; after `vault.store` `:769`),
  and `hooks::point(self, "commit-before-write")?` before their first write (before
  `begin_replacement` `:731`; before the insert `:758`).
- Modify: `crates/tagteam-engine/src/store/mod.rs`, beside `insert_account` (`:1127`) and
  `delete_account` (`:1458`):
  ```rust
  /// Login spec §3.4: `a` and, in the same transaction, `active_accounts` naming it at
  /// `login_epoch - 1`, so `live_store_stale` holds for it. Returns the activation it replaced.
  pub fn insert_account_superseding(&self, a: &NewAccount<'_>) -> Result<Option<Activation>, StoreError>;
  /// Deletes `id` and, in the same transaction, puts `prev` back as `provider`'s activation.
  pub fn delete_account_restoring(&self, id: &AccountId, provider: &ProviderId,
      prev: Option<&Activation>) -> Result<(), StoreError>;
  ```
- Modify: `crates/tagteam-engine/src/import.rs`: `import_over`'s two warning texts (`:273-288`) move into `pub(crate)` helpers both commands call:
  `fn live_keeps_old_login(&self, p: &dyn Provider, account: &AccountRow) -> String` and
  `fn session_keeps_login(position: u32, owner: &SessionOwner, newer: &str) -> String`
  (`import` passes "the imported one", `login` "the new one"). Import's text is unchanged.
- Modify: `crates/tagteam-engine/src/event.rs` (`Login => "login"`, after `Import`; its test
  `:58-73`), `crates/tagteam-engine/src/words.rs:738` (`Login => "{} logged in"`),
  `crates/tagteam-engine/src/tokens/view/group.rs:338` and
  `crates/tagteam-tui/src/screens/history/marks.rs:37` (`Login` beside `Import`).
- Modify: `crates/tagteam-engine/src/error.rs`: `LoginFailed`, `LoginMismatch`,
  `LoginOwnerMismatch`, `LoginUnverified`, kinds and pinned rows.
- Modify: `crates/tagteam-provider/src/keychain.rs`, the test double only:
  `FakeKeychain::set_misread(&self, s: &str, on: bool)`: `find` for service `s` answers the
  stored bytes with one byte appended, so `Vault::store`'s read-back (`vault.rs:213-216`) fails
  after its write landed, while `upsert`, `exists` and `delete` behave as for any item; and
  `FakeKeychain::set_unreadable_secret(&self, s: &str, a: &str, on: bool)`, whose items `find`
  answers as for `set_unreadable` (`:312-314`) while `exists`, `upsert` and `delete` behave as
  for any item. Each is a new set, empty unless a test fills it, so no other test changes.
- Modify: `crates/tagteam-engine/tests/common/mod.rs`: `pub fn account_lock_free(env: &Env, id:
  &AccountId) -> bool`, as `mutation_lock_free` (`:162`) takes the mutation lock, through
  `AccountLock::try_acquire` (`account_lock.rs:29`); `pub fn owner(email) -> Identity`
  (`identity` `:47` with `account_uuid` `uuid-{email}`); `Fx::child_logs_in(&self, started:
  &LoginStarted, email: &str, rt: &str)`: what `claude auth login` leaves, `oauthAccount`
  `Fx::oauth_account(email)` in `<home>/.claude.json`, and `Fx::credential_json(email, rt)` in
  `record.items[0]` (macOS) or `<home>/.credentials.json` (Linux).
- Test: `crates/tagteam-engine/tests/login.rs`.

**Interfaces:**
- Adds to Task 5's `LoginStarted`, with `start_login` filling them from what it already
  computes: `provider`, `expected: Expected`, `account: Option<AccountRow>` (step 8's row),
  `email`, `position`, `alias` (normalised), `browser: Option<String>` (the applying entry's
  dotted key) and `launch: &'static str`; and
  ```rust
  /// What the user chose or confirmed before the browser opened, by account id: `finish_login`
  /// re-establishes exactly this under the store's locks (Rulings).
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub(crate) struct Expected {
      /// `login ACCOUNT`'s account (step 4's id).
      pub(crate) account: Option<AccountId>,
      /// The occupant that may be removed: the one `replace` allowed at step 3.
      pub(crate) occupant: Option<AccountId>,
  }
  ```
- Consumes: `LoginStarted`, `NeedsConfirmation`'s `id`, `ApiKeyLogin` (Task 5);
  `HeldDir::verify`
  (Task 3); `clean_up_login_dir`, `LoginEnd` (Task 4); `Engine::fail_at` (`engine.rs:759`).
- Produces:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum ChildEnd { Exited(i32), Signalled(i32) }
  #[derive(Debug)]
  pub struct LoginOutcome { pub account: AccountRow, pub created: bool,
      /// Login spec §3.6's warnings and notes, for stderr.
      pub warnings: Vec<String>, pub notes: Vec<String> }
  impl Engine {
      /// Login spec §3.4–§3.7. `ran` is how the child ended, or why it never ran. Cleanup runs
      /// whatever happened; its failure is the error.
      pub fn finish_login(&self, started: LoginStarted, ran: Result<ChildEnd, EngineError>)
          -> Result<LoginOutcome, EngineError>;
  }
  // EngineError:
  /// `login-failed`: "the login did not complete: {why}; nothing was stored"
  LoginFailed { why: String },
  /// `login-mismatch`: "the browser logged in as {got}, not {expected}{browser}; nothing was stored",
  /// `browser` being ", with the browser command `{dotted}`" when one applied
  LoginMismatch { got: String, expected: String, browser: Option<String> },
  /// `owner-mismatch`: "the new login's credential belongs to {found}, not {expected}; nothing was stored"
  LoginOwnerMismatch { expected: String, found: String },
  /// `login-unverified`: "could not verify that the new login belongs to {label}, so nothing was stored; try again"
  LoginUnverified { label: String },
  ```
- `fn recheck(&self, p: &dyn Provider, store: &Store, started: &LoginStarted, prep: &Prepared,
  identity: &Identity, claimed_uuid: Option<&str>) -> Result<(), EngineError>`, in `login/mod.rs`:
  the one place where what was chosen before the browser is re-established, called once, after
  `lock_prepared`, on rows read again then (reconciling a pending replacement under the lock may
  have changed them). It refuses, writing nothing:
  - with `expected.account`: `prep.id` another account, or no row, is `NoSuchAccount(position)`
    (`prepare` finds the row by the login's identity key, which no replacement changes);
  - the row the login would replace (`prep.existing`, read again), with or without ACCOUNT:
    `login_refusal(p, Some(row))` (S§3.1 refuses an API-key account); and
    `refuse_live_vault_files` (`lifecycle.rs:372`), since `commit_login` rewrites its
    `vault/<id>.json` and `<id>.prev.json` by rename, which a live credential linked to either
    would follow (the occupant's are checked by `refuse_destroying`, `:365`);
  - `check_identity_conflict` on the row, as `add` runs it again (`lifecycle.rs:885-889`);
  - the account `prep.occupant` would remove, when there is one, other than
    `expected.occupant`, is `NeedsConfirmation` naming it (no occupant, as when the login
    is the position's own account, needs no confirmation); `refuse_destroying` for it.
- The store step, in order. `started.dir.verify()` runs before each step that reads from or
  deletes in the directory; one that fails is `LoginFailed("its login directory {path} was moved
  or replaced")`, and the cleanup then does what Task 3's `clean_login_dir` step 1 says.
  1. `ran`: `Err(e)` is `e`; `Signalled(n)` `Interrupted(n)`; `Exited(c)` with `c != 0`
     `LoginFailed("`{launch}` exited with {c}")`.
  2. `verify()`; then `p.profile_identity(env, home)` and `p.read_profile_credential(env, home,
     spelling)`. Absent or unreadable is `LoginFailed` with a fixed phrase ("it wrote no
     identity", "it wrote no credential", "its credential cannot be read", …); degraded is
     `DegradedRead`; empty or fingerprint-less `LoginFailed` ("its credential holds no token").
  3. S§3.5, before any lock. With ACCOUNT: `p.identity_key(&identity)` must equal the row's
     `identity_key`, then `check_identity_conflict`. With `--email`: the email must equal it,
     ignoring ASCII case. Otherwise `LoginMismatch { got: identity.display_email(), expected:
     "position N (label)" or the address, browser }`.
  4. The oracle, before any lock: `oracle_resolved(self.oracle.resolve(p, &cred))`. `None` is
     `LoginUnverified`. `!same_owner(&owner, &identity)` is `LoginOwnerMismatch`. `claimed_uuid`
     is the owner's.
  5. `guard_or_refuse`; `verify()`; `prepare` (position, alias, and `yes` true: `recheck` decides
     the occupant); `lock_prepared`; `recheck`; `live_names_account`: `p.live_identity(env)`'s
     identity key equal to the login's, as `add_token` decides it (`lifecycle.rs:1021-1025`),
     where `Unreadable(e)` is `EngineError::Unreadable(e)`.
  6. `commit_login`, with `kind: p.classify(..)` and `LoginSource { from_live: false,
     live_names_account, event: EventKind::Login, added_at: None, supersede_new: true }`. When it
     fails, still under the account's lock, the cleanup says what `commit_login` recorded, read
     against what was read just before it (under the same locks), so a state that merely
     coincides is never taken for a write:
     - an existing row: its `login_epoch` before the call is `e`. `begin_replacement` bumps it
       (`store/mod.rs:1201`), `finish_replacement` keeps it, `rollback_replacement` undoes it
       (`:1335`). Now `e + 1` with no `replacing_fp` is `Stored` (the replacement landed,
       whether `commit_login` finished it or reconciliation did, `engine.rs:731-750`); `e` is
       `NotStored` (it never began, or was rolled back); a `replacing_fp` still pending
       `MaybeStored`;
     - a new row: no row before the call, so the vault entry under `prep.id` is this login's or
       nothing. The row with that entry, of the login's fingerprint (the one `commit_login`
       records, `lifecycle.rs:714-722`), is `Stored`; no entry, row or not, is `NotStored`; an
       entry with no row is `MaybeStored`: `commit_login` deletes the row even when its
       compensating vault delete failed (`lifecycle.rs:769-780`, shared with `add`), which
       leaves that entry under no account;
     - a store or vault read that fails is `MaybeStored`; each carries the error's text.
  7. S§3.6, before the locks go:
     - `live_names_account`: warning `live_keeps_old_login`;
     - otherwise: note "`tagteam switch {n}{flag}` starts using it";
     - `session_state(p, &account)?.owned()`: warning `session_keeps_login(.., "the new one")`;
     - log `account`, `position`, `created`: "logged in an account".
  Then `clean_up_login_dir(started.dir, end)`, after every store lock is released, where `end`
  is `Stored` on success and for an error after `commit_login` returned (step 7's
  `session_state`), step 6's reading after a failed `commit_login`, and
  `NotStored(e.to_string())` for a refusal before it. A refusal is logged by its kind only.

- [ ] **Step 1: Write the failing tests** (`tests/login.rs`; each: `start_login`,
  `child_logs_in`, `fx.oracle.set(Some(owner(email)))` unless the case says otherwise, then
  `finish_login(started, Ok(ChildEnd::Exited(0)))`):
  - `finish_login_stores_the_login_as_an_explicit_replacement`: a quarantined
    (`fx.quarantine`), `login a` as `a@x.co` `rt-new`: `vault_refresh_token(a) == "rt-new"`,
    `login_epoch` one higher, quarantine cleared; the latest event `login` with source `cli`;
    `fx.live_credential()` and the global config's bytes unchanged; `login_root` has no entries,
    and the item is gone. Without ACCOUNT, as `c@x.co`: `created`, at position 3.
  - `a_login_for_another_account_stores_nothing_and_names_what_it_got`: ACCOUNT a with the child
    as `c@x.co`, under a `browsers."a@x.co"` entry: kind `login-mismatch`, text holding `c@x.co`
    and `provider.claude-code.login.browsers."a@x.co"`; `--email z@x.co` with the child as
    `c@x.co`: `login-mismatch`; a removed (`fx.engine.remove`) between `start_login` and
    `finish_login`, the child as `a@x.co`: `no-such-account`, and no new account. Rows and
    vaults as they were before `finish_login`; no entries under `login_root`.
  - `a_login_onto_an_api_key_account_is_refused_under_its_lock`. Without ACCOUNT: an account
    `add_token` stored for `API_KEY` with email `k@x.co` (identity key `k@x.co` and no
    organisation), and the child as `k@x.co` with no organisation, under bare `login` and under
    `--email k@x.co`: `api-key-account`, and that account's vault bytes unchanged. With ACCOUNT,
    the child as `a@x.co`, and between `start_login` and `finish_login`, with `key` the vault bytes `add_token`
    stores for `API_KEY` (`common/mod.rs:137`), either `fx.replace_login(&a, key, "api_key")` (a
    finished replacement, `:779`) or `fx.begin_replacement_with(&a, key,
    &Fx::oauth_account("a@x.co"), "api_key", false)` (a landed replacement that only the lock's
    reconciliation installs, `:727`): `api-key-account` in both, and a's vault still holds `key`.
  - `a_confirmed_occupant_that_changed_while_the_browser_was_open_is_refused`: `--position 2`,
    `Replace::Any`, with b at 2 and the child as `c@x.co`; `fx.engine.move_to(&a, 2)` (a and b
    swap) before `finish_login`: `needs-confirmation` naming a; a and b keep their rows and
    vaults; no new account. The same with b at 2 and the child as `b@x.co`: stored in place, b's
    login renewed, nothing removed.
  - `a_login_whose_directory_was_replaced_never_reads_it`: after `child_logs_in`, `home` is
    replaced by a link to another config home holding the requested identity and a readable
    credential of its own (so nothing but `verify` refuses it before the oracle): the error is
    `login-cleanup-failed` saying "nothing was stored"; the engine, from
    `fx.engine_with_oracle` (`common/mod.rs:947`) with a test-local oracle that counts its calls,
    called it zero times; vaults and rows unchanged; the recorded item is gone (Task 3's step 1,
    first case). The same, with `home` untouched, when `login/` itself is renamed away after
    `child_logs_in` and a link to it put at its old path: the directory, `lock` and `home` keep
    their `FileId`s through the link, so only `verify`'s root check refuses it; zero oracle calls,
    vaults and rows unchanged, `login-cleanup-failed`, and the recorded item still there, the
    error saying its Keychain items were not deleted and naming it (step 1, second case).
  - `a_live_credential_linked_to_the_account_s_vault_file_is_never_written_through`: Linux, a's
    vault file linked as the live `.credentials.json`, as
    `a_live_credential_that_links_to_an_accounts_vault_file_refuses_a_provider_purge`
    (`tests/purge.rs:2198`) builds it, then `login a` as `a@x.co`: kind `deletion-refused`, the
    live file's bytes and a's vault unchanged, no entries under `login_root`.
  - `a_login_whose_directory_went_while_the_oracle_answered_stores_nothing`, for `login a`: an
    engine from `fx.engine_with_oracle` whose oracle asserts `mutation_lock_free(&env)` and
    `account_lock_free(&env, &a)` (S§3.4 "Ownership": only the login directory's `lock` is
    held while it answers),
    renames the login directory away, then answers `owner(email)`: `login-cleanup-failed` saying "nothing was stored" and naming the directory;
    vaults and rows unchanged; the recorded item is gone.
  - `whether_the_login_was_stored_is_what_reconciliation_made_true` (`#[cfg(feature =
    "test-hooks")]`), a quarantined, with `set_fail_delete` on the item's service so that the
    cleanup's text shows the reading:
    - `fail_at(Some("commit-after-vault"))`: "the login was stored"; a's vault holds the new
      login;
    - `set_fail_write(SERVICE)` after `start_login`: "nothing was stored"; a's current vault
      entry, kind, `login_epoch` and quarantine as before, and no replacement pending;
    - the same failing write with a's vault holding, before it, a credential with the login's
      refresh token and another access token (one fingerprint): reconciliation installs the
      replacement (`login_epoch` one higher, quarantine cleared), and the text says "the login
      was stored";
    - that vault, and `fail_at(Some("commit-before-write"))`: nothing began, so the text says
      "nothing was stored" although the vault's fingerprint is the login's; `login_epoch`,
      quarantine and vault bytes as before;
    - `fx.kc.set_unreadable(SERVICE)` after `start_login`: "the login may have been stored";
    - a new account (no ACCOUNT, the child as `c@x.co`), with `fx.kc.set_misread(SERVICE, true)`
      and `fx.kc.set_fail_delete(SERVICE, true)` after `start_login`: the vault write lands and
      fails its read-back, and the compensating delete fails (`lifecycle.rs:769-780`); no row
      names `c@x.co`, a `tagteam` item stays under an account no row has, and the text says "the
      login may have been stored", not "nothing was stored".
  - `an_unverified_or_foreign_credential_is_never_stored`: oracle `None`, `login-unverified`, text
    "nothing was stored" and "try again"; oracle `owner("a@x.co")` with `account_uuid: None`
    (email and organisation the login's), `login-unverified` too; oracle `owner("c@x.co")` for a
    login as `a@x.co`: `owner-mismatch`. Nothing stored, vault bytes unchanged, no directory.
  - `login_onto_a_session_owned_occupant_is_refused_before_anything_is_written`: as
    `add_over_a_session_owned_occupant_refuses_before_writing_anything` (`session.rs:638`):
    `fx.hold_reservation(&fx.make_profile(&a))`, `--position 1 --yes`, child `c@x.co`:
    `session-owned`; positions `[(1,a),(2,b)]`; a's vault present.
  - `a_new_account_for_the_unmanaged_live_login_is_never_captured_over`: `fx.add` a;
    `fx.login("x@x.co","rt-old")` (unmanaged live); a login without ACCOUNT as `x@x.co` `rt-new`
    creates x, and `fx.live_store_stale(&x)` holds. With the oracle still answering
    `owner("x@x.co")`, `fx.switch_to(&a, true)` leaves `vault_refresh_token(x) == "rt-new"`.
    Without `supersede_new` the switch captures `rt-old`: that is the revert check.
  - `what_login_says_follows_the_live_identity`, four cases:
    - b is live: a warning holding "keeps its old login until you run `tagteam switch 2
      --force`"; then `fx.switch_to(&b, true)` makes `live_refresh_token() == "rt-new"`;
    - nothing live (no `oauthAccount`): a note "`tagteam switch 1` starts using it" and no
      warning; then `fx.switch_to(&a, false)` makes the live token `rt-new`;
    - a active in the record while `x@x.co` is live: the note, and no warning or note holds
      `--force`;
    - a session-owned: a warning holding "keeps its login until it exits".
  - `an_unreadable_live_identity_stores_nothing_and_cleans_up`: the global config is `{` when the
    store step reads it (written after `child_logs_in`): kind `unreadable`; nothing stored; no
    directory; the item gone.
  - `a_failed_login_changes_nothing_and_leaves_no_directory`. Cases: `Exited(3)`
    (`login-failed`); only the identity written, and only the credential, each by hand as
    `child_logs_in` writes it (`login-failed`, with "it wrote no credential" and "it wrote no
    identity"); on macOS, the recorded OAuth item's secret read failing
    (`fx.kc.set_unreadable_secret`, below) beside a readable `home/.credentials.json`, which
    `read_credential` reads as degraded (`tagteam-cc/src/live.rs:606-607`), with an oracle
    answering `owner(email)` (`degraded-read`; `set_unreadable` would also fail `exists`,
    `keychain.rs:326-331`, so the cleanup's verified delete, `live.rs:714`, could not succeed);
    a non-empty credential with both tokens empty, `{"claudeAiOauth":{"accessToken":"",
    "refreshToken":""}}`, which has no fingerprint (`login-failed`, "its credential holds no
    token"); no `PATH`
    (`start_login` refuses
    `launch-command-missing`); a signal pending when the store step starts
    (`fx.env.cancel.request(2)` after `child_logs_in`: `interrupted`); and
    `set_fail_write(SERVICE)` after `start_login` (kind `vault`), both for ACCOUNT a and for a new
    account, and for a new account whose identity is the unmanaged live login while the record
    names a (the superseding insert). Every case: no entries under `login_root`, no item under
    the record. A new account: no row, no vault entry, `fx.activation()` as before (the plan's
    own `delete_account_restoring`). ACCOUNT a: a's row, kind, `login_epoch`, quarantine and
    current vault entry as before, and no replacement pending; its `.prev` and the activation
    are what the shared replacement path leaves (Rulings), and neither is asserted.
- [ ] **Step 2: Run them; expect failures.** `cargo test -p tagteam-engine --locked --features
  test-hooks --test login`.
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4: Run Step 2's command, then `cargo test -p tagteam-engine --locked --features
  test-hooks --test add --test import --test session --test timeline --test store --lib`, and
  `cargo test -p tagteam-tui --locked history`; expect PASS.**
- [ ] **Step 5: Commit**: "Store a finished login as an explicit replacement, verified and
  cleaned up".

### Task 7: The fake `claude`

**Depends on:** Task 6.

**Files:**
- Modify: `crates/tagteam/tests/common/mod.rs`: `FAKE_CLAUDE` (`:629-736`; mode detection
  `:674-676`), `fake_claude`'s variable list (`:738-770`), `FakeCall::mode`'s doc (`:818`), and
  helpers.
- Create: `crates/tagteam/tests/login_cli.rs`, opening with `#![cfg(feature = "test-support")]`
  and `mod common;`, as `run_cli.rs:3` does: without the feature the binary has no file Keychain
  or test API base, and `two_accounts`'s `add` would reach the login keychain.

**Interfaces:**
- Produces, in the script: `mode=login` for `auth login`, recorded as every run is. Then:
  1. it prints `Opening the browser to log in: $FAKE_LOGIN_URL` on stdout, and runs
     `"$BROWSER" "$url"` when `BROWSER` is set;
  2. it writes what `FAKE_CLAUDE_LOGIN_WRITE` names (`both`, the default, `identity`,
     `credential` or `none`). The identity goes to `$config`: `{"oauthAccount":
     {"emailAddress", "organizationUuid", "accountUuid": "uuid-<email>-<org>"}}`, pretty-printed
     as `login()` writes it. The credential is `{"claudeAiOauth":{"accessToken":"at-login",
     "refreshToken":"$rt","refreshTokenExpiresAt":1797000000000,"scopes":["user:inference",
     "user:profile"]}}`:
     - with `TAGTEAM_TEST_PLATFORM=linux`, in `$CLAUDE_CONFIG_DIR/.credentials.json`, 0600;
     - else in the file Keychain item `$TAGTEAM_TEST_KEYCHAIN_DIR/<hex(service)>.<hex(account)>`:
       `service` is `Claude Code-credentials-` and 8 hex digits of sha256 of
       `$CLAUDE_CONFIG_DIR` (`sha256sum`, else `shasum -a 256`); `account` is what
       `keychain_account` picks (`tagteam-cc/src/naming.rs:44-60`): `$USER` when non-empty,
       else the effective user's passwd name (`id -un`, as `passwd::user_name` uses `geteuid`),
       that name when it matches `^[A-Za-z0-9._-]+$`, else `claude-code-user`; hex by `od -An -v -tx1 | tr -d ' \n'`;
  3. `note ready`, then `FAKE_CLAUDE_HOLD`/`FAKE_CLAUDE_SLEEP`, signals and `FAKE_CLAUDE_EXIT`
     (default 0) as for a session.

  `email` is `FAKE_CLAUDE_LOGIN_EMAIL`, else `--email`'s value; `org` `FAKE_CLAUDE_LOGIN_ORG`
  (default ""); `rt` `FAKE_CLAUDE_LOGIN_RT` (default `rt-login`).
- Helpers: `pub const FAKE_LOGIN_URL: &str = "https://claude.ai/oauth/authorize?code=true&client_id=fake&redirect_uri=http%3A%2F%2Flocalhost%3A54545%2Fcallback&state=fake"`;
  `pub fn profile_reply(server: &MockServer, email: &str, org: &str)`: the `/api/oauth/profile`
  reply `cli.rs:317-324` gives, for that login;
  `pub fn browser_recorder(root: &Path) -> PathBuf`: `<root>/bin/browser`, installed with
  `install_script`, which writes `"$@"` NUL-separated to `$BROWSER_OUT`;
  `pub fn recorded(out: &Path) -> Vec<String>`; `pub fn cc_item_file(root: &Path, spelling:
  Option<&str>, user: &str) -> PathBuf`, the file Keychain path of that home's OAuth item (`None`:
  the default home's unsuffixed `Claude Code-credentials`).

- [ ] **Step 1: Write the failing test** (`login_cli.rs`):
  `the_fake_claude_logs_in_where_claude_code_would`. It runs `<bin>/claude auth login --claudeai
  --email a@x.co` from a `Command` that calls `env_clear()` first (Global Constraints), then sets
  `HOME`, `PATH=/usr/bin:/bin`, `CLAUDE_CONFIG_DIR=<dir>`, `TAGTEAM_TEST_PLATFORM=macos`,
  `TAGTEAM_TEST_KEYCHAIN_DIR`, `USER=tester`, `BROWSER=<recorder>`, `BROWSER_OUT`, and
  `FAKE_CLAUDE_OUT`. Then:
  - `ClaudeCode::new(Arc::new(FileKeychain::new(kc)), Platform::MacOs)` reads
    `profile_identity(&env, dir)` as `a@x.co` with uuid `uuid-a@x.co-`, and
    `read_profile_credential(&env, dir, spelling)` with refresh token `rt-login`;
  - the recorder got `[FAKE_LOGIN_URL]`; stdout holds the URL line; the call's mode is `login`.
  - With `TAGTEAM_TEST_PLATFORM=linux` the credential is `<dir>/.credentials.json` and no
    Keychain file exists; with `FAKE_CLAUDE_LOGIN_WRITE=none` neither file exists; with
    `FAKE_CLAUDE_EXIT=3` it exits 3; with `FAKE_CLAUDE_LOGIN_EMAIL=c@x.co` it is `c@x.co`; with
    no `USER` set, and again with `USER=`, the provider built with `env.user` `None` reads the
    credential (both name the item by the passwd name).
- [ ] **Step 2: Run it; expect failure.** `cargo test -p tagteam --locked --features test-support
  --test login_cli the_fake_claude`.
- [ ] **Step 3: Implement** the script mode and helpers.
- [ ] **Step 4: Run Step 2's command and `cargo test -p tagteam --locked --features test-support
  --test run_cli` (unsandboxed); expect PASS.**
- [ ] **Step 5: Commit**: "Teach the fake claude to log in as claude auth login does".

### Task 8: The command

**Depends on:** Task 7.

**Files:**
- Modify: `crates/tagteam/src/cli.rs` (`Command::Login` after `AddToken` `:87-100`;
  `touches_keychain` `:528-538` and its doc), `app/dispatch.rs` (beside `:20-24`), `app/mod.rs`
  (`command_name` `:225-255`, its test `:361`), `app/commands/mod.rs` (`mod login;`), `run.rs`
  (`pub(crate) fn first_look(pid: u32, cancel: &Cancel) -> Option<i32>`, the `forward(pid,
  cancel.take(), true, &mut kill_child)` of `:103`, which calls it).
- Create: `crates/tagteam/src/app/commands/login.rs`.
- Test: `crates/tagteam/tests/login_cli.rs`, `run_shell_cli.rs` (the loop at `:191-196`),
  `app.rs` (in-process: its harness `H` `:105-200`, whose `run_in` `:158` takes
  `&mut dyn Prompter` in place of `&mut Scripted`).

**Interfaces:**
- Consumes: `start_login`, `LoginRequest`, `LoginStarted`, `finish_login`, `ChildEnd`,
  `LoginOutcome`, `Replace`, `NeedsConfirmation`'s `id` (Tasks 5–6); `spawn_session_with` (Task 1);
  `run::{wait, exec_failed, first_look}`, `signals::survive_quit`; `App::{resolve,
  print_account, can_prompt, after_prompt}` (`accounts.rs:135`, `:338`; `app/mod.rs:265`,
  `:271`); `prompter.confirm` and `cancelled` as `confirming` uses them (`accounts.rs:362-379`).
- Produces:
  ```rust
  /// Log an account in through the agent's own browser login, and store it
  ///
  /// With ACCOUNT the login must be that account's. Without it, the account the browser logs in
  /// as is stored as `add` stores the live login: new, or replacing the one already stored. The
  /// live login never changes; `tagteam switch N` makes the account live. [provider.<id>.login]
  /// in config.toml names a browser command per account. --json prints {schemaVersion, ok,
  /// account, created}, and the agent's own output goes to stderr.
  Login {
      account: Option<String>,
      /// The address to log in as; it also picks the browser command
      #[arg(long, conflicts_with = "account")] email: Option<String>,
      #[arg(long, conflicts_with = "account")] alias: Option<String>,
      #[arg(long, conflicts_with = "account")] position: Option<u32>,
      /// Replace an account already at --position without asking
      #[arg(long, conflicts_with = "account")] yes: bool,
  },
  // app/commands/login.rs
  pub(in crate::app) fn login(&mut self, account: Option<String>, email: Option<String>,
      alias: Option<String>, position: Option<u32>, yes: bool) -> Result<(), Failure>;
  ```
- Flow:
  1. ACCOUNT through `self.resolve`; the provider is its row's, else `self.provider()`.
  2. Before anything exists: the child's `stdout`, a clone of fd 2
     (`io::stderr().as_fd().try_clone_to_owned()`) under `--json`, else `Stdio::inherit()`, its
     error the command's; `signals::survive_quit()`, whose failure is a warning, as in `run`
     (`run.rs:58-63`).
  3. `start_login` with `replace` `Any` for `--yes`, else `Ask`. On `NeedsConfirmation {
     position, occupant, id }` and `can_prompt()`, ask "Position {position} holds {occupant}.
     Replace it?" (`after_prompt` follows); a yes runs `start_login` once more with
     `Replace::Account(id)`, whose own refusal is the command's error; a no is `cancelled()`. Off
     a terminal the refusal stands. Each call gets a `warnings` vector, and after it returns,
     whatever it returned, each of its warnings not in `self.settings_warnings` (printed by the
     command's own load) goes to `io.warn`.
  4. From `start_login`'s `Ok` to `finish_login` nothing returns early (Rulings, "Every path is
     cleaned up"): a signal at the last look (`cancel.take()`) is `finish_login(started,
     Err(Interrupted(n)))`; `spawn_session_with(spec, Some(lock_fd()), stdout)`, a spawn error
     being `finish_login(started, Err(exec_failed(spec, e)))`.
  5. `first_look`, then `run::wait`. The end, per the Rulings: `last.or(first)` `Some(n)`;
     `status.signal()`; a code of `128 + SIGHUP|SIGINT|SIGTERM`: `Signalled`; else `Exited(code)`;
     a failed wait is `Err(EngineError::Io(e))`.
  6. `finish_login`; `print_account` with "Logged in {name} at position {n}.\n" or "Added {name}
     at position {n}.\n" and `Some(created)`, and `io.out` flushed; then `warnings` through
     `io.warn` and `notes` through `io.note` (S§3.8: the result, then §3.6's warning or note).
- `touches_keychain` lists `Login`; `touches_keychain_only_with_a_store` does not.

- [ ] **Step 1: Write the failing tests** (`login_cli.rs`, unsandboxed: a `Home` fixture of
  `two_accounts` (a at 1, b live at 2), the fake `claude` first on `PATH`, `FAKE_CLAUDE_OUT`, and
  `TAGTEAM_TEST_API_BASE` at a `MockServer` answered by `profile_reply` for the login's email):
  - `login_n_replaces_the_login_in_place_and_leaves_the_live_store_alone`: a quarantined (as
    `cli.rs`'s `quarantine` `:420` does). `login 1` and `login 2` (`FAKE_CLAUDE_LOGIN_RT` new):
    - each exits 0 and prints "Logged in … at position N.";
    - each vault holds its new token; `list --json` shows a not quarantined;
    - the store's last event is `login`;
    - `home/.claude.json` and the live item file (`cc_item_file(root, None, "tester")`) are
      byte-identical before and after both;
    - run once more through `/bin/sh -c 'exec "$0" login 2 2>&1' <tagteam>` (one stream): the
      "Logged in" line comes before the `warning:` line.
  - `the_child_runs_auth_login_for_the_stored_email_in_a_login_home`: the names to scrub are
    taken from the provider, not copied: `ClaudeCode::new(..).session_env("/unused").remove`
    (`CC_SCRUB` and the descriptors present, `tagteam-cc/src/session.rs:390-446`), plus
    `CLAUDE_CODE_TEST_FILE_DESCRIPTOR`. Each is set for tagteam (through `cmd(root)`) to a
    fixture value. `login 1`'s call has args `auth login --claudeai --email a@x.co`, a
    `CLAUDE_CONFIG_DIR` under the canonical `<data_dir>/login/`, and none of those names in its
    recorded environment.
  - `login_without_an_account_stores_whichever_account_the_browser_logs_in_as`:
    - `login --email c@x.co` is "Added c@x.co at position 3.";
    - `login --alias dee` as `d@x.co` stores alias `dee`;
    - `login` as `a@x.co` is "Logged in", `created` false; `login` as `f@x.co` (no flag) is
      "Added f@x.co at position N." with `created` true, N the next position;
    - `login --position 2 --yes` as `e@x.co` replaces b, which `list` no longer shows;
    - `login --position 1` without `--yes`, off a terminal, is `needs-confirmation` with no
      fake call recorded.
  - `app.rs`: `a_confirmation_at_the_prompt_is_for_the_account_it_named`, no child run (both
    outcomes refuse before the spawn): `login --position 1` with a@x.co at 1 and b@x.co at 2,
    and a test-local interactive `Prompter` that, when asked "Position 1 holds a@x.co. Replace
    it?", runs `h.ok(&["move", "1", "2"])` (a and b swap) and answers yes: the command fails with kind
    `needs-confirmation` naming b@x.co, and both accounts keep their rows. Answering no without
    the swap is `cancelled`, and `<data_dir>/login/` holds no entry.
  - `login_refuses_flags_beside_an_account_and_an_api_key_account`: `login 1 --email x@x.co`,
    `login 1 --alias work`, `login 1 --position 2` and `login 1 --yes`, each complete so that
    only the `conflicts_with` can refuse it, exit 2 with stderr naming the conflict and no fake
    call; after `add-token
    sk-ant-api03-…`, `login 3 --json` is `api-key-account`. In `run_shell_cli.rs`, add
    `&["login", "1"]` to the loop of
    `a_run_shell_sees_the_default_home_and_refuses_account_changes`.
  - `json_prints_one_object_and_the_child_s_output_goes_to_stderr`: `login 1 --json`: stdout
    parses as one object `{schemaVersion: 1, ok: true, account: {…}, created: false}` with nothing
    after it; stderr holds the fake's "Opening the browser to log in:" line.
  - `the_browser_entry_that_applies_reaches_the_child` (`browser_recorder`):
    - with `browser = [rec, "default"]`, `browsers."work" = [rec, "alias entry"]` (after `alias 1
      work`) and `browsers."b@x.co" = [rec, "email entry"]`, `login 1` records `["alias entry",
      URL]` and its call's `BROWSER` is `<its login dir>/open-url`;
    - `login 2` records `["email entry", URL]`; `login --email c@x.co` `["default", URL]`;
    - with no file and `BROWSER=<rec>` set for tagteam, the call's `BROWSER` is `<rec>` and it
      records `[URL]`.
  - `a_signal_during_the_child_cleans_up_and_exits_with_its_code`: `FAKE_CLAUDE_HOLD`; once the
    call is `ready`, SIGTERM to tagteam: exit 143, error kind `interrupted`; a's vault unchanged;
    `<data_dir>/login/` holds nothing; the home's item file is gone.
  - `a_browser_warning_is_shown_once`: with a malformed `browsers."b@x.co"` in the file, `login
    1` succeeds and its stderr holds that entry's warning exactly once; and with a leftover
    under `<data_dir>/login/` whose `record` holds `{`, which only `start_login`'s sweep reports
    (the command's own load never sees it), `login 1`'s stderr holds that leftover's warning
    exactly once, so a CLI that dropped `start_login`'s warnings fails here.
  - `the_log_names_the_account_by_position_and_id_only`: after `login 1` with a browser entry,
    the log file (`Env::for_test(root).log_file()`) holds "logged in an account" with `position=1`
    and a's id, and neither `a@x.co`, `oauth/authorize` nor "alias entry".
- [ ] **Step 2: Run them; expect failures.** Unsandboxed: `cargo test -p tagteam --locked
  --features test-support --test login_cli --test run_shell_cli --test app`; `cargo test -p
  tagteam --locked --features test-support --lib -- cli::tests app::tests`.
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4: Run Step 2's commands and `cargo test -p tagteam --locked --features
  test-support --test run_cli --test cli` (unsandboxed); expect PASS.**
- [ ] **Step 5: Commit**: "Add tagteam login".

### Task 9: Purge and doctor

**Depends on:** Task 8.

**Files:**
- Modify: `crates/tagteam-engine/src/purge.rs`: `PurgePlan` (`:46`) gains `pub logins:
  Vec<PathBuf>` and `PurgeReport` (`:79`) `pub logins: usize`; `purge_plan` (`:182`) lists every
  entry of `real_login_root` for a full purge. A full `purge` (`:226`) lists `login/` again
  under its guard at step 6 (after `:308`), never from the plan, and refuses `LoginRunning` for
  the first entry `inspect_entry` finds `Held`. In step 8b (after `:366`) it runs
  `take_leftover` and `clean_login_dir` (with its guard) on every entry of that listing,
  confirmed or not (Rulings), counting each removed and putting each left one (its `why`) or
  failed one (its `Unclean`'s `detail` and `left()`) in
  `failures`, then removes `login_root` with `remove_dir` once it is empty. A `login/` that is
  not a real directory is one failure, and nothing in it is read.
- Modify: `error.rs`: `LoginRunning { dir: PathBuf }`, kind `login-running`, "a `tagteam login`
  is running in {dir}; let it finish, then run `tagteam purge` again"; pinned row.
- Modify: `crates/tagteam/src/purge_cmd.rs`: `summary` (`:20`) lists each directory ("  {dir},
  left by `tagteam login`"), `human` (`:81`) counts them, `json` (`:108`) adds `logins`. Every
  consumer that pins the whole shape: the complete literals `PurgePlan` `:151` and `PurgeReport`
  `:219`, `:248` (the others use `..`, and `config.rs:126` builds from `purge_plan`), the
  engine tests' complete `PurgePlan` literals `crates/tagteam-engine/tests/purge.rs:138`,
  `:162` (`:290` uses `..`), and the expected objects `purge_cmd.rs:258-262` and
  `crates/tagteam/tests/purge_cli.rs:49-52`. One
  renderer test uses `logins: 2`, so a renderer that prints a constant fails it.
- Create: `crates/tagteam-engine/src/doctor/login.rs`; `doctor/mod.rs` gains `mod login;`, the two
  ids in `Id` (`:320-378`), `run.login_leftovers()` after `run.stray_profiles` (`:155`) and
  `run.login(p.as_ref())` after `run.mappings` (`:162`).
- Modify: `crates/tagteam-provider/src/keychain.rs`, the test double only: `FakeKeychain`
  (`:217-232`) counts every `Keychain` call by the service it names (`find`, `exists`,
  `upsert`, `delete`, `delete_service`, `service_has_items`, `keychain.rs:110-140`), and
  `pub fn calls_naming(&self, service: &str) -> usize` reads the count.
- Test: engine `tests/purge.rs`, `tests/doctor.rs` (its `doctor` helper `:30`),
  `tests/login_dir.rs`; CLI `tests/login_cli.rs`, `tests/purge_cli.rs`; `purge_cmd.rs`'s tests.

**Interfaces:**
- Consumes: `real_login_root`, `inspect_entry`, `EntryState`, `take_leftover`, `Taken`,
  `clean_login_dir` (Task 3); `sweep_login_dirs` (Task 3); `Settings::login`, `find_on_path`
  (Task 2).
- Doctor, read-only (doctor/mod.rs `:1-11`). It never sweeps and creates nothing, and reads
  `login/` only through `real_login_root` and `inspect_entry`, so it never follows a link or
  opens anything but a regular file.
  - `login.leftover`, warn: one per entry `Free` ("{dir} is a directory `tagteam login` left; it
    may hold a login outside the vault"), and one per entry `NotADirectory` or `BadLock`, or a
    `login/` that is not a real directory ("{path} under tagteam's login directories is not one
    tagteam made"). Fix: "`tagteam login` and `tagteam purge` each try to clean it up, and say
    what stops them", or, for the second, "move it out of {login_root}".
  - `login.browser`, warn, per provider: an entry whose `command` is `Err` (its `why`, naming the
    entry and the file), and one whose program `find_on_path` does not find. Fix: "edit `{dotted}`
    in {file}", and for the second "install `{word}`, or edit `{dotted}` in {file}".

- [ ] **Step 1: Write the failing tests.**
  - `tests/purge.rs`: `a_full_purge_cleans_up_login_directories_and_refuses_while_one_runs`:
    - a leftover (a dropped `SetUp` with an item and `home/.credentials.json`) is in
      `purge_plan(None).logins`; `purge` removes it and its item, with `report.logins == 1`;
    - with another `SetUp` held, `purge` is `login-running`, its text naming that directory, and
      every account is still stored;
    - a `--provider` purge leaves `login/` as it is.
  - `tests/purge.rs`: `a_login_started_between_the_plan_and_the_purge_refuses_it`: a full plan
    with no login directories, then a held `SetUp`: `purge(&plan)` is `login-running`, and every
    account and vault entry is still there. With that `SetUp` dropped (a login killed since the
    plan), `purge(&plan)` removes it and its item.
  - `tests/doctor.rs`: `doctor_and_purge_never_follow_or_block_under_login`,
    each within 10 s on a deadline thread: an entry whose `lock` is a FIFO, an entry that is a
    link to an outside directory, and a `login/` that is a link to one. Doctor reports each as a
    `login.leftover` warning; a full purge reports each in `failures`; nothing outside is
    deleted.
  - `tests/login_dir.rs`:
    `an_interrupted_set_up_is_removed_by_the_sweep_and_by_purge_without_a_keychain_call`:
    - a directory with a `lock` file nothing holds and no `record`, and an item under the
      services its path would derive;
    - `sweep_login_dirs` removes the directory, the item stays, and
      `fx.kc.calls_naming(service)` is 0 for each of those services: no read, existence probe,
      write or delete named them;
    - the same for a full `purge`.
  - `tests/doctor.rs`: `leftovers_are_swept_when_free_left_when_held_and_reported_by_doctor`:
    - a free leftover F (item and credential file) and a held one H: one `login.leftover` (Warn)
      naming F, whose fix names `tagteam login`;
    - after `sweep_login_dirs`, F is gone with its item and file, H is untouched, and doctor
      reports no `login.leftover`;
    - a free leftover U whose `record` holds `{`: reported with the same fix; `sweep_login_dirs`
      leaves it and returns its warning (the "says what stops them" the fix promises), and
      doctor still reports it.
  - `tests/doctor.rs`: `doctor_warns_about_a_bad_browser_entry`: a malformed `browser` and a
    `browsers` entry running `no-such-browser`: two `login.browser` (Warn), each naming its
    dotted key; a valid file gives none.
  - `login_cli.rs`: `a_login_whose_tagteam_was_killed_is_left_until_its_child_exits`:
    - `login 1` with `FAKE_CLAUDE_HOLD`; once ready, SIGKILL tagteam;
    - `purge --yes --json` is `login-running`, naming the directory;
    - `login 2` (no hold) succeeds, and the first directory and its item file are still there;
    - create the hold file, then wait (10 s deadline) until `probe_lock(<first dir>/lock)` is
      `Free`: the fake notes `exit` before it exits, so its note does not show the inherited
      descriptor gone; then `login 2` again removes the first directory and its item file.
- [ ] **Step 2: Run them; expect failures.** `cargo test -p tagteam-engine --locked --features
  test-hooks --test purge --test doctor --test login_dir`; unsandboxed, `cargo test -p tagteam
  --locked --features test-support --test login_cli a_login_whose`; `cargo test -p tagteam
  --locked --features test-support --lib purge_cmd`.
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4: Run Step 2's commands and `cargo test -p tagteam --locked --features test-support
  --test purge_cli --test doctor_cli` (unsandboxed); expect PASS.**
- [ ] **Step 5: Commit**: "Clean up login directories in a full purge, and report them and bad
  browser entries in doctor".

### Task 10: Texts

**Depends on:** Task 9.

**Files:**
- Modify, in `crates/tagteam-engine/src/`:
  - `switch/support.rs`: `impl Engine { pub(crate) fn relogin_command(&self, p: &dyn Provider,
    row: &AccountRow) -> Option<String> }`: `Some(format!("tagteam login {}{}", row.position,
    self.provider_flag(&row.provider)))` when `p.kind_traits(&row.kind).refreshable` and
    `self.login_refusal(p, Some(row))` is `None` (Task 5: the provider has a login, the row is
    no API key), else `None`, meaning "keep main's words" (Rulings, "A renewable account's
    relogin text" and "Token accounts keep their existing relogin texts"). Every site below has
    the row, so each chooses by it: `Some(cmd)` gives the new text, `None` main's text, byte for
    byte.
    `needs_relogin` (`:281-287`) and `profile_conflict` (`:311`) become `Engine` methods
    taking `p`; their callers `switch/transact.rs:174`, `switch/freshen.rs:193`, `:285`, `:292`,
    `launch.rs:379` and `launch.rs:403`, `:610`, `switch/transact.rs:250`,
    `switch/freshen.rs:276` call them on `self`, and `active.rs:501-505` builds `NeedsRelogin`
    through `self.needs_relogin`;
  - `error.rs`: `NeedsRelogin` (`:85-92`) replaces `launch` with `remedy: String` and reads
    "{label} (position {position}) needs a new login: its stored refresh token can no longer be
    used; {remedy}", `remedy` "run `{cmd}`", or main's "log in with `{launch}`, then run
    `tagteam add`"; `ProfileConflict` (`:180-183`) gains `remedy: String` and ends "; {remedy}",
    `remedy` "run `{cmd}` to resolve it", or main's "log in again with `tagteam add` to resolve
    it"; their rows in `kind_is_pinned_for_every_variant`, `:852-858` and `:956`;
  - `bootstrap.rs:178` and `switch/plan.rs:134`: "…has no stored credential; run `{cmd}`", or
    main's "…; log in and run `tagteam add` again"; `provenance.rs:200` (a log line): "…until
    `{cmd}` replaces the login", or main's "…until `tagteam add` replaces the login";
  - doctor fixes, `{cmd}` from `self.engine.relogin_command(p, row)`, main's text (with its
    `command(.., "add --position N")`) otherwise: `doctor/accounts.rs:241`, `:260` "`{cmd}` logs
    it in again"; `doctor/profiles.rs:334` "`{cmd}`: an explicit replacement settles it";
    `doctor/sessions.rs:55` "if account {n}'s login then stops working, run `{cmd}`".
- Modify: `crates/tagteam/src/render.rs:317-319`: "No accounts yet. Log one in with `tagteam
  login`, then make it live with `tagteam switch 1`; `tagteam add` stores the login `{launch}`
  holds now.\n".
- Test, one owning test per site, each for an OAuth row (`tagteam login 1`):

  | Site | Test |
  |---|---|
  | `NeedsRelogin` | `crates/tagteam/tests/cli.rs:448` `a_quarantined_target_that_needs_a_refresh_is_refused_with_a_relogin_message` (`MESSAGE` `:451`); `tests/freshen.rs:118`; `tests/launch.rs:1975` |
  | `ProfileConflict` | `tests/launch.rs:1586`, `:1631`, `:1981` |
  | `switch/plan.rs:134` | `tests/switch.rs` `a_printed_login_remedy_names_the_account_it_renews` (below) |
  | `bootstrap.rs:178` | `tests/bootstrap.rs` `a_bootstrap_without_a_vault_entry_names_tagteam_login` (new): a's vault entry deleted, `fx.engine.bootstrap_quiescent(&a, cwd)` is `relogin-required`, its text ending "run `tagteam login 1`" |
  | `provenance.rs:200` | `tests/log_lines.rs` `a_provenance_conflict_s_warning_names_tagteam_login` (new): the conflict `tests/launch.rs:1586`'s test sets up; the captured WARN holds "until `tagteam login 1` replaces the login" |
  | doctor | `tests/doctor.rs:513` (quarantined), `a_login_within_seven_days_of_its_expiry_warns` (`:521`, which gains the fix: "`tagteam login 1` logs it in again"), `:1818` (profiles), `:1991` (sessions) |
  | onboarding | `render.rs`'s tests `:939`, `:950`; `crates/tagteam/tests/tui_cli.rs:124`, `app.rs:354`, `:358` |

  - `tests/switch.rs`: `a_printed_login_remedy_names_the_account_it_renews`, in a `FakeFx`
    (claude-code the default, fake-agent the other) holding a claude-code OAuth account a and a
    fake-agent account f (`FakeFx::fake_add`, `common/mod.rs:1418`, a refreshable `fa_token`),
    both at position 1, each with its vault entry deleted. `switch` to each is kind
    `relogin-required`, naming `tagteam login 1` for a and `tagteam login 1 --provider
    fake-agent` for f; for each, `engine.resolve("1", P)` with the command's `--provider` (none
    for a) is that account's id, and for f, without `--provider fake-agent` it would be a.
  - `tests/switch.rs`: `an_account_login_cannot_renew_keeps_main_s_relogin_text`: an API-key
    account k and a setup-token account s (`fx.engine.add_token`), and, in a
    `FakeFx::with_fake(FakeAgent::new().without_login())`, a refreshable `fa_token` account g
    (`fake_add`), each with its vault entry deleted: `switch` to each is `relogin-required` with
    exactly main's text, "{label} cannot be activated: it has no stored credential; log in and
    run `tagteam add` again" (`switch/plan.rs:133-136`). Without the `login_refusal` term, g's
    text would name `tagteam login 1 --provider fake-agent`, which `login-unsupported` refuses.
  - `crates/tagteam/tests/login_cli.rs`: `the_printed_login_remedy_renews_that_account`: a's
    vault entry deleted, `switch 1` fails; the words of the command its error names, run as they
    are through the binary with the fake `claude` logging in as `a@x.co`, succeed, and `list
    --json` shows a's id at position 1 with no row added and a's vault holding the fake's
    refresh token.

- [ ] **Step 1: Update the pinned tests and write the new ones** in the table above; the Texts
  bullet's test `a_quarantined_target_that_needs_a_refresh_is_refused_with_a_relogin_message`'s
  `MESSAGE` now ends "run `tagteam login 1`".
- [ ] **Step 2: Run them; expect failures.** `cargo test -p tagteam-engine --locked --features
  test-hooks --test launch --test freshen --test doctor --test switch --test bootstrap --test
  log_lines --lib`; `cargo test -p tagteam --locked --features test-support --test cli --test
  tui_cli --test app --test login_cli` (unsandboxed); `cargo test -p tagteam --locked
  --features test-support --lib render`.
- [ ] **Step 3: Change the texts.** Then S§3.9's grep for sites not yet known, read by hand (a
  review step, not an assertion):
  ```sh
  rg -n 'then run `tagteam add|tagteam add` again|again with `tagteam add|then `tagteam add|add --position|until `tagteam add' crates/tagteam-engine/src crates/tagteam-cc/src crates/tagteam/src
  ```
  Each match must be one of: a `None` branch above, keeping main's words for a token row;
  `LoginUnsupported`'s text (Task 5), meant, since a provider with no login has only `add`; the
  fixture comment `auto.rs:459`; or a test literal of a token case. Any other is a site this
  task missed: it joins the table with its own test.
- [ ] **Step 4: Run Step 2's commands; expect PASS.**
- [ ] **Step 5: Commit**: "Point every relogin remedy for a renewable account at tagteam login".

### Task 11: Records

**Depends on:** none.

**Files:**
- Modify: `docs/superpowers/specs/2026-09-26-tagteam-core-cli-design.md`. Each passage ends
  "*(Amended by the [login spec](2026-11-28-tagteam-login-design.md).)*":
  - §6.2 (`:626`): `login` joins `add`, `add-token` and `import`;
  - §6.4, after **Mappings** (`:754-758`): **Login browsers**, the `provider.<id>.login` tables,
    read forgivingly, not registry keys, every key under them known;
  - §7.6 (`:1018-1040`): "advisory only" excepts `login`. A new "asked … by `login`" bullet: the
    one caller for which no answer refuses (`login-unverified`), asked while holding only its
    login directory's `lock`;
  - §10, a new "### 10.6 `login [ACCOUNT] [--email E] [--alias A] [--position N] [--yes]`" after
    10.5: S§3.1–§3.8 in brief, pointing at the login spec;
  - §10.5: step 2's summary lists login directories; step 6 refuses while a `login` runs; the full
    purge cleans up `login/`; its **Result** JSON (`:1829-1831`) gains `logins`;
  - "Clearing a quarantine" (`:960-966`): `login` joins `add`, `add-token` and `import` in
    clearing it explicitly (S§4: `login N` clears a quarantine);
  - §12.5 (`:2504`): `login` among the explicit replacements. After the activation-epoch passage:
    it shares `import`'s session-owner warning; what it says about switching follows the live
    identity (S§3.6); a new account the live identity names records the same evidence.
- Modify: `README.md`. Quick start (`:100-138`): `tagteam login`, then `tagteam switch 1`, and
  `tagteam add` for a login Claude Code already holds. The Commands table (`:140`): a `login` row.
  A "### Logging in" passage before "### Automatic switching": what `login N` does, S§3.2's
  Chrome example, a Firefox one (`["/Applications/Firefox.app/Contents/MacOS/firefox", "-P",
  "personal"]`) and their Linux forms, and that `switch` activates. After "log in on each"
  (`:420-421`): "A login copied to another machine is refused on whichever machine refreshes
  second; `tagteam login` makes logging in on each one cheap." "Where data lives" (`:368-377`): a
  `login/` row.
- Modify: `SECURITY.md` "What tagteam stores and protects" (`:34`): S§5's six points.
- Modify: `CHANGELOG.md` `## [Unreleased]`. Added: `tagteam login`, `[provider.<id>.login]`, the
  error kinds, the `login` event kind, doctor's two checks, a full purge's login directories and
  `logins`. Changed: every new-login remedy names `tagteam login N`; "No accounts yet".

- [ ] **Step 1: Write the documents.**
- [ ] **Step 2: Check** that no README or SECURITY sentence promises more than Tasks 1–10 build,
  and that the two core-spec lines that list the explicit replacers now name `login`:
  `rg -n 'replace a login wholesale|clear it explicitly' docs/superpowers/specs/2026-09-26-tagteam-core-cli-design.md`
  prints the `:626` and `:962` passages (as amended), each holding `` `login` `` with its
  backticks, and no other line.
- [ ] **Step 3: Commit**: "Record tagteam login in the core spec, README, SECURITY and CHANGELOG".

### Task 12: Linux probe of `BROWSER` by hand (controller, unsandboxed, no code)

**Depends on:** none. Run it first: if Linux ignores `BROWSER`, the line stops (S§1.3).

S§1.3 repeats the probe of 2026-11-28 on Linux, in the Docker setup CONTRIBUTING describes
(`CONTRIBUTING.md:83-97`: `--init`, a non-root user with a passwd entry, `HOME` outside `/tmp`),
with one departure: the image is `ubuntu:22.04` with `curl ca-certificates procps util-linux
bsdutils`, since the `rust:1.100.1` image CONTRIBUTING names is not on Docker Hub ("not found")
and the probe needs no Rust. Nothing of the checkout is built. Everything the probe judges is
made new inside a `--rm` container, and the verdict is the container's exit status, so nothing
can pass on an earlier run's output. The URL is never printed: only "one argument", "https" and
"redirect to localhost", and on a failure which check failed. The child's output, which holds the
URL with its `state` and `code_challenge`, stays in the container and goes with it. Installing
Claude Code needs the network; if Docker cannot connect, suspect the outbound firewall first.

- [ ] **Step 1: Write the two scripts** with the Write tool, as
  `<checkout>/.superpowers/probe/outer.sh` and `inner.sh` (untracked: `.gitignore:2`), without
  the plan's two-space indent, and readable by others (0644), since the container's user is uid
  1000. `outer.sh` runs as root:
  ```sh
  #!/bin/bash
  set -euo pipefail
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq curl ca-certificates procps util-linux bsdutils > /dev/null
  useradd -m -u 1000 tester
  exec setpriv --reuid=1000 --regid=1000 --clear-groups \
    env HOME=/home/tester USER=tester bash /probe/inner.sh
  ```
  `inner.sh` runs as `tester`. The redirect must be exactly `http://localhost`, an optional
  numeric port, then `/` or its end: no userinfo, no other host, and one `redirect_uri` only:
  ```sh
  #!/bin/bash
  set -euo pipefail
  curl -fsSL https://claude.ai/install.sh | bash
  export PATH="$HOME/.local/bin:$PATH"
  claude --version
  probe=$(mktemp -d "$HOME/probe.XXXXXX")
  mkdir -m 700 "$probe/home"
  cat > "$probe/browser" <<'REC'
  #!/bin/sh
  printf '%s\0' "$@" > "$0.tmp" && mv "$0.tmp" "$0.args"
  REC
  chmod 700 "$probe/browser"
  sleep infinity | CLAUDE_CONFIG_DIR="$probe/home" BROWSER="$probe/browser" \
    script -qfec 'claude auth login --claudeai' /dev/null > "$probe/out" 2>&1 &
  child=$!
  for _ in $(seq 60); do
    [ -e "$probe/browser.args" ] && break
    kill -0 "$child" 2>/dev/null || break
    sleep 1
  done
  running=no; kill -0 "$child" 2>/dev/null && running=yes
  kill "$child" 2>/dev/null || true
  pkill -u tester -f 'claude auth login' || true
  fail() { echo "probe: FAIL: $1 (claude still running at the deadline: $running)"; exit 1; }
  [ -e "$probe/browser.args" ] || fail "the recorder got nothing within 60 s"
  n=$(tr -cd '\0' < "$probe/browser.args" | wc -c)
  [ "$n" -eq 1 ] || fail "the recorder got $n arguments, not one"
  url=$(tr -d '\0' < "$probe/browser.args")
  [[ $url == https://* ]] || fail "not an https URL"
  echo "probe: one argument, https"
  query=${url#*\?}
  [ "$query" != "$url" ] || fail "the URL has no query"
  ru=; count=0
  IFS='&' read -ra params <<< "$query"
  for kv in "${params[@]}"; do
    if [[ $kv == redirect_uri=* ]]; then ru=${kv#redirect_uri=}; count=$((count + 1)); fi
  done
  [ "$count" -eq 1 ] || fail "the URL has $count redirect_uri parameters, not one"
  ru=$(printf '%b' "$(printf '%s' "$ru" | sed 's/%/\\x/g')")
  re='^http://localhost(:[0-9]{1,5})?(/|$)'
  [[ $ru =~ $re ]] || fail "redirect_uri is not exactly on localhost"
  echo "probe: redirect to localhost"
  echo "probe: PASS"
  ```
- [ ] **Step 2: Run** this as a Bash call of its own, nothing before or after it (`docker` runs
  unsandboxed here only as a plain command: no heredoc, pipe or prefix); the call's exit status
  is the verdict:
  ```sh
  docker run --rm --init -v <checkout>/.superpowers/probe:/probe:ro ubuntu:22.04 bash /probe/outer.sh
  ```
  `<checkout>` is the line's checkout, by its absolute path.
- [ ] **Step 3:** Expected: exit status 0, the last line `probe: PASS`, after `claude --version`'s
  line. Any other status fails the task, whatever was printed before. If the recorder got nothing
  while `claude` was still running (Linux ignores `BROWSER`), **stop the line and report it to
  Michael** with the output (S§1.3); do not finish the branch. Record the outcome, the image and
  the Claude Code version in the PR body.

### Task 13: Verification (controller, unsandboxed)

**Depends on:** Tasks 1–12.

- [ ] **Step 1:** The six commands of CONTRIBUTING.md lines 36–41, `cargo fmt --all --check`
  among them, unsandboxed (pty, socket and signal tests). Expected: no formatting diff, no
  clippy warning, every test passing; report passed/total.
- [ ] **Step 2:** `git diff --stat main -- Cargo.lock` is empty.
- [ ] **Step 3:** Walk the §4 coverage table against the tests as committed, and S§3.1–§3.9 rule
  by rule against the diff; list any gap in the PR body.

## Answers to the planning questions

1. **Purge's refusal while a `login` runs** has its own kind, `login-running`.
2. **Supersession for a new row stays with `login`.** `add-token --email` for an unmanaged live
   identity has the same gap; it is outside this spec (Proposed follow-ups).
3. **Size.** This increment plans at about 1,600 lines of non-test code, S§7's estimate since
   the compat work became increment 2 (amended 2026-11-28, Michael's to overturn).

## Proposed follow-ups (outside this spec)

Each goes into the PR as a proposed follow-up; none is built here.
- `add-token --email` for an unmanaged live identity lacks the supersession evidence `login`
  records for a new row (Answers, 2).
- `add` and `add-token` confirm `--position` over an occupant without binding the answer to
  that occupant's id (`App::confirming`, `crates/tagteam/src/app/commands/accounts.rs:362-379`).
- Session profiles export `profile_spelling` (NFC) without checking that it names the profile
  directory (`bootstrap.rs:68-79`), the check Task 4 makes for a login's `home`.
- CONTRIBUTING's Linux Docker setup names `rust:1.100.1`, which is not on Docker Hub
  (`CONTRIBUTING.md:89-97`).
- A failed vault write for an existing row leaves the activation naming the live account
  (Rulings, "The activation after a failed replacement").
- A failure of `Vault::store`'s second write loses the older `.prev` (Rulings, "`.prev` after a
  failed second vault write").
- A new account whose vault write fails and whose compensating vault delete fails too is
  removed while its vault entry stays, under no account (`lifecycle.rs:769-780`, `add`'s path,
  which `login` shares).
- The relogin texts for API-key and setup-token accounts still tell the user to log in and run
  `tagteam add`, which does not apply to a token (Rulings, "Token accounts keep their existing
  relogin texts").

## Carried to increment 2's plan

From the round 4 review of this plan, not verified here:
- A store-less run of standalone checks, and teardown, must forget a scratch home's items only
  once both its OAuth and managed-key items were confirmed absent before `claude` ran: a scratch
  spelling can share its eight-hex suffix with an existing home, whose items `Ctx::forget` would
  delete. Test that a pre-existing item survives a refused probe.
- The `compat login` test fakes must keep account rows apart from vault files, so that
  `a_login_the_vault_does_not_hold_keeps_its_scratch_directory` (`vault: false`) still lists both
  aliases with no vault entry and fails if the final vault check is removed.
