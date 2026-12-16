# Changelog

All notable changes to tagteam are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions are calendar versions,
`YYYYMMDD.HHMM.0` in UTC: a version says when a release was made, not whether it is compatible
with the one before, so any release may contain breaking changes. Each section says what changed.

## [Unreleased]

## [20261216.933.0] - 2026-12-16

### Added

- `tagteam doctor` notes (`cc.env.account-dialog`) when two or more Claude Code accounts are
  stored and `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG=1` is set neither in its environment nor under
  `env` in Claude Code's `settings.json`. Since Claude Code 2.1.339 a running session can
  otherwise stop after a switch and ask which account continues it; the README's Quick start
  says how to set the variable.

### Changed

- `tagteam tui` names an account without an alias by its full email address instead of the part
  before the `@`: `1 alex@example.com`, not `1 alex`. This holds in History's event list and
  scope line, the auto line, the action messages and questions, and the token report's account
  filter. History's lane gutter is seven columns wide, so it cuts such a name (`1 alex…`). An
  account with an alias reads as before. After an automatic switch the reason no longer repeats
  the account: `· 5h reached 93%`, not `· alex's 5h reached 93%`. Notifications and the
  statusline's `{account}` are unchanged.
- `tagteam run` now also removes `CLAUDE_CODE_SESSION_IDENTITY_TOKEN`,
  `CLAUDE_SESSION_IDENTITY_TOKEN_FILE`, `CLAUDE_SESSION_INGRESS_TOKEN_FILE` and
  `CLAUDE_CODE_SESSION_OWNER` from the session's environment. The first three carry or point at a
  credential of Claude Code and the last states which account a session belongs to, so a value left
  over from another session could work against the account `run` starts. `run` warns when one was
  set, and `tagteam doctor` reports it.
- Checked against Claude Code 2.1.347, now the newest version tagteam is known to work with.
  `tagteam doctor` no longer warns about Claude Code versions up to 2.1.347.

### Fixed

- With `$USER` unset or empty, an empty passwd name for the current user now gives the Keychain
  account `claude-code-user`, as any name outside `[a-zA-Z0-9._-]` does, instead of an empty
  account name.

### Security

- serde_json is updated to 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650 and
  RUSTSEC-2026-0659).

## [20261130.1234.0] - 2026-11-30

### Added

- `tagteam login [ACCOUNT] [--email E] [--alias A] [--position N] [--yes]` logs an account in
  through Claude Code's own browser login, in a throwaway config home under `login/` in the
  data directory, and stores the result in the vault. It never touches Claude Code's live
  login and never switches: `tagteam switch` activates. With an account it replaces that
  account's login, which must be for that account, and clears its quarantine; without one it
  stores whichever account the browser logs in as. An account that holds an API key is refused.
  The directory and its credential are removed when the login ends; what a failed cleanup or a
  killed `login` leaves is retried by the next `login` or `purge`, and `doctor` reports it.
  `--json` prints `add`'s object.
- `[provider.<id>.login]` in `config.toml`: `browser`, and a `browsers` table keyed by an
  account's alias or email, hold the command `login` opens the URL with, one per browser
  profile. They are read forgivingly and are not registry keys.
- The error kinds `login-failed`, `login-mismatch`, `login-unverified`, `login-unsupported`,
  `login-cleanup-failed`, `vault-unwritable` and `login-running`, and the event kind `login`.
- `tagteam doctor` runs the checks `login.browser`, a warning for a malformed browser entry or
  a program that is not found, and `login.leftover`, a warning for a login directory a killed
  `login` left.
- A full `tagteam purge` cleans up the login directories, lists them in its confirmation,
  refuses while a `login` runs, and its `--json` result gains `logins`, a count.
- `keychain.file_fallback`, default `true`, global only, under `[keychain]` in `config.toml`.
  Set to `false`, a macOS write of Claude Code's login or API key that the Keychain refuses
  fails with the error kind `keychain-fallback-refused` instead of storing the secret in
  `.credentials.json` or `primaryApiKey`, and deletes nothing. Before a switch, a live-token
  refresh or a stored account's refresh, tagteam rewrites the account's own `tagteam` Keychain
  item with its own bytes and refuses there if that fails. The setting is read at each write, and a
  `config.toml` that cannot be read counts as off. The daemon backs off 60 s, doubling to
  15 min, after a refused run. Linux and a plain-text login already on disk are unchanged, and
  so are session profiles, except that a `tagteam run` that needs a stored token that is due is
  refused in a session that cannot write the Keychain.
- `tagteam doctor` runs the check `cc.keychain-fallback` while `keychain.file_fallback` is off:
  a warning when `.credentials.json` holds a login or `primaryApiKey` a key.
- `L` on the TUI's Accounts screen logs the selected account in again, running `tagteam login N`
  on the terminal after a confirm. The help overlay lists it, and an account that needs a new
  login says to select it and press `L`.

### Changed

- The TUI's "No accounts yet" names `tagteam login`, and `A` adds the login Claude Code holds
  now.
- Every message that told you to log in with `claude` and run `tagteam add` for a new login now
  says to run `tagteam login N`, and "No accounts yet" offers `tagteam login` and then
  `tagteam switch`, keeping `tagteam add` for a login Claude Code already holds.
- `tagteam run` now also removes `CLAUDE_CODE_RUNNER_MODEL_SOCKET`, the path of a self-hosted
  runner's model socket (new in Claude Code 2.1.332), from the session's environment, so a session
  cannot run on the runner's model access in place of its account's login. It warns when the
  variable was set, and `tagteam doctor` reports it.
- Checked against Claude Code 2.1.332, now the newest version tagteam is known to work with.
  `tagteam doctor` no longer warns about Claude Code versions up to 2.1.332.
- With `autoswitch.strategy` set to `consume-first`, auto hands over to the account below the
  threshold whose long window resets soonest, not the emptiest one, when it leaves a full account
  and for `proactive` and `failover` switches. An account with an unknown reset comes last among
  them. Before, a full account went to the emptiest one, and the `consume-first` check moved
  again after the cooldown. A `proactive` switch under `consume-first` now takes any account
  below the threshold: it no longer has to beat the live account by
  `autoswitch.hysteresis_pct`, which made auto skip the soonest reset and move to it one
  cooldown later. So auto now also leaves an account above the threshold for one just below
  it, where it stayed before. Which accounts qualify has not changed otherwise, and `best` is
  unchanged. When auto leaves a full account or fails over, accounts at or above the threshold
  come after the ones below it, the emptiest first, so accounts at or above the ceiling still
  come last.
  When every account is above the threshold, the `proactive` order by recovery time is
  unchanged.

## [20261111.1935.0] - 2026-11-11

### Added

- `ui.accounts_view` sets the view `tagteam tui`'s Accounts screen opens in: `list` (the
  default) or `compact`.
- `autoswitch.ceiling`, per provider, default 100: the usage at which auto treats an account as
  full. At or above it, auto leaves the account at once, without a cooldown, for an account more
  than 3 points below it, and never moves onto a full account or an API key because of it. It
  must be above `autoswitch.threshold`: `config set` and `config unset` refuse a write that breaks
  the pair, and a file with a broken pair runs with a ceiling of 100 and a warning, as does
  `tagteam auto --threshold` at or above a provider's ceiling.
- Directory mappings in `config.toml`, under `[provider.<id>.mappings]`: each key is a directory
  (`~/…` expands to your home) and each value the alias or email of an account. `tagteam run`
  takes the nearest mapped directory from either source, and where both map the same directory,
  `config.toml` wins. An entry that does not apply here warns and runs plain `claude`: one that
  names no account, several accounts, an API-key account or a position, or that conflicts with
  another entry for the same directory. A mapping follows the name, not the account.
- `tagteam doctor` checks the mappings: `mappings.directory`, `mappings.value`,
  `mappings.conflict` and `mappings.database`.
- `tagteam remove` warns about each `config.toml` mapping whose value named the removed account,
  alone or with other accounts that share its email, and `tagteam alias` about each that resolved
  to an account before and resolves to another account, or to none, after. Each warning says what
  the mapping names now, whether or not its directory exists on this machine. They never edit the
  file.
- `tagteam tui` switches accounts while it is open and no daemon runs, with the same decision,
  settings and request budget as `tagteam auto` and the daemon. When a daemon starts, the TUI
  stands down. `P` pauses and resumes it through `daemon.autoswitch`, which now pauses both.

### Changed

- `tagteam tui`'s Accounts screen opens in the full list, with the selected account in view.
  To open in the compact view, as before, run `tagteam config set ui.accounts_view compact`.
  `v` still switches between the two.
- Checked against Claude Code 2.1.322, now the newest version tagteam is known to work with.
  `tagteam doctor` no longer warns about Claude Code versions up to 2.1.322.
- Auto's `no switch` line says `every account is above 90%, and none is far enough ahead to
  switch to` when every account is above the threshold and nothing qualifies, in `tagteam tui`,
  `tagteam auto` and `tagteam daemon`. For `--json` consumers, the `no-switch` event's `detail` is
  `all-above` in that case.
- A stored automatic switch's `detail` has a `ceiling` field beside `threshold`.
- `tagteam map` writes `config.toml`, and moves a mapping the database holds for that directory
  there. `tagteam unmap` removes the mapping from both.
- `tagteam map --json` lists the entries of `config.toml` under `configMappings`. `mappings`
  keeps its fields and lists database rows only, so a script that reads it sees an entry leave
  it when `map` moves the entry to the file. `map`'s own result adds `"source": "config"`.
- `tagteam map` refuses an API-key account, since `run` never starts a session for one.
- `tagteam map` refuses an account that has no alias and whose email names more than one
  account, and says to give it an alias first.
- `tagteam auto` refuses a provider that a `tagteam tui` switches for, naming the window's pid
  and saying to press `P` there to pause it, or to quit it. `tagteam doctor` names the window the
  same way when it reports who holds an engine lock.
- `tagteam tui`'s header says `auto on in this window` for its own switching, and `auto runs in
  another tagteam window` for another TUI's. It says when the daemon runs but the TUI has no
  link to its socket, where it said `auto off · no daemon`: `auto runs in the daemon (pid N) ·
  not connected` when the daemon holds the lock, and `daemon runs (pid N) · not connected, state
  unknown` when nothing holds it. `P` then changes nothing and says why. While a daemon that
  started beside the TUI waits for the TUI's own lock, it says `auto moving to the daemon`.
- `tagteam tui` writes nothing once a newer tagteam has migrated the store: it stops its
  refreshes and refuses `r` and every account action but `doctor` and `P`, with `tagteam was
  upgraded; restart the TUI`.

## [20261031.2215.0] - 2026-10-31

### Added

- `tagteam tui`'s Accounts screen lists every account in full on `v`; `v` again returns to the
  compact view.

### Changed

- `tagteam tui`'s Accounts screen shows the account in use in the Now strip, and every account's
  windows in one format.
- `tagteam tui`'s bars have no pace marks. `▲` adds the share expected by now, in words, where it
  fits, and the Now strip shows `▲` on every screen.
- Auto's `no switch needed` line, in `tagteam tui`, `tagteam auto` and `tagteam daemon`, names
  every window of the account in use and marks the one that counts:
  `(5h 9% · 7d 53%◂, switches at 90%)`.
- Checked against Claude Code 2.1.316, now the newest version tagteam is known to work with.
  `tagteam doctor` no longer warns about Claude Code versions up to 2.1.316.
- `tagteam run` now also removes `CLAUDE_CODE_SESSIONS_OAUTH_TOKEN`, Claude Code's cloud-sessions
  token, from the session's environment, so it cannot give a session a credential of another
  account. Claude Code 2.1.316 reads it. `tagteam run` warns when the variable was set, and
  `tagteam doctor` reports it.
- Building tagteam needs Rust 1.89 or newer; it was 1.88.
- The user name and password in a proxy URL (`ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY`) are
  percent-decoded, as curl does, so write a literal `%` in either as `%25`. A proxy variable
  whose user name or password does not decode to UTF-8 is skipped, like any other invalid proxy
  URL: tagteam tries the next variable, or connects directly.
- `config.toml` may use TOML 1.1: inline tables over several lines or with a trailing comma, and
  the `\e` and `\xHH` escapes. A file that does cannot be read by an older tagteam.

### Removed

- Release builds for Intel Macs (`x86_64-apple-darwin`). tagteam supports macOS 27 on Apple
  silicon, and Linux on x86-64 and aarch64.

### Fixed

- `tagteam tui`'s Tokens screen says `before tracking`, not `unknown account`, for unattributed
  usage from before tracking started.
- `tagteam tui` no longer holds a key pressed as the terminal is resized until the next key.

## [20261023.738.0] - 2026-10-23

### Added

- Release files carry GitHub artifact attestations; check one with `gh attestation verify`.
- CI checks RustSec advisories with `cargo-deny`.
- A WARN when an API key is written into a `~/.claude.json` that other users can read.
- `tagteam add-token <TOKEN>` prints a one-line warning on stderr that the token was visible on
  the command line; `tagteam add-token -` and the prompt avoid that.
- The event history records failed switches, when every account is exhausted, and when the daemon
  pauses or resumes auto; an automatic switch records the window that triggered it, and a removed
  account its label.

### Changed

- `--full` exports no longer carry the machine-shared keys (Claude Code's MCP OAuth tokens and
  plugin secrets); they stay on the machine, as default exports already did.
- `tagteam add-token -` on a terminal no longer echoes the token.
- Human output replaces control characters with U+FFFD in a session's project directory and in
  unmanaged login emails; `--json` and CSV keep both raw. The token endpoint's error text is
  sanitized wherever it appears, `--json` warnings included.
- Keychain writes send the credential as text on `security`'s standard input, which roughly
  doubles what fits before the command-line fallback; that fallback now logs a WARN.
- A refreshed token is written to `rescue/` before the vault write, so a kill during the vault
  write no longer loses it.
- The daemon and `tagteam run` wake far less often when idle. A 12-month token report is about
  twice as fast and uses less than half the memory.
- `tagteam tui` no longer wakes up 20 times a second while it waits for a key.
- `tagteam tui`'s header says auto's state and threshold, and a line under it says auto's last
  action in plain words.
- `tagteam tui` marks the selected row with a bar instead of reverse video, and draws in truecolor
  where the terminal supports it and reports its background.
- `tagteam tui`'s footer always shows `? keys` and `q quit`. Help lists every key and what each
  mark means.
- `tagteam tui` reports a successful action in a toast. Doctor, and output too long for a toast,
  open a panel. `r` says what it updated.
- `tagteam tui` asks before `R` starts a session and before it hands the terminal over to unlock
  the keychain. It ignores action keys for 300 ms after a dialog closes.
- `tagteam tui` shows the settings warnings in a banner, and keeps the last token report on screen
  when a new one cannot be read.
- `tagteam tui`'s Accounts screen no longer binds `g` and `G`, and `q` closes an open overlay
  before it quits.
- `tagteam config set default_provider` refusing an invalid id, and the warning for an invalid
  `default_provider` in config.toml, no longer give `claude-code` as an example: they read "must
  be a provider id of lowercase letters, digits and dashes".
- `tagteam --help` and each command's help describe what works for every provider without
  naming Claude Code. The help for the statusline and the shell wrapper, which only Claude
  Code has, still names it.
- `tagteam completions` exits with an error when it cannot write the script, rather than exiting 0
  with a partial one; a reader that closes the pipe early is still not an error.
- The daemon no longer wakes every 60 s because of an account its usage collection skips (one a
  `tagteam run` session owns, or a managed API key); it waits for the next account a round will
  collect.
- When `tagteam run` cannot refresh an account's token because a pending rescue cannot be read,
  it now names the damaged files; it said only that a pending rescue could not be adopted.
- `--json` error types now say what each refusal is; none was renamed or removed. `remove` or
  `purge` refusing to delete the live login reports `deletion-refused`, and a `purge` error that
  names its entry reports the type of the error behind it (both were `io`).
- A session profile without its marker reports `profile-marker-missing`, and an account with no
  stored credential `relogin-required` (both were `invalid-input`). A broken or unreadable
  provider lock reports `lock` (it was `provider`). The active-token refresh's log line gives an
  unmanaged live login the type `unmanaged-account` (it was `invalid-input`).
- `list`, `status` and `history` say usage states in plain words (`needs a new login`,
  `rate-limited (retry 5m)`, `not checked yet`, `▲ fast`). `list`'s `AGE` column is `UPDATED`.
  `history` gives burn rates in `%/h` and says when a window is full, without the projection
  method, which `--json` still has.
- `tagteam auto` and `tagteam daemon` say auto's decisions in plain words, such as
  `no switch needed (77%, switches at 90%)`.
- `tagteam tui`'s Accounts screen leads with the account in use, its bars with pace marks and the
  best account to switch to. Its table has a STATUS column, and the selected account's card shows
  sparklines, what is wrong and how to fix it.
- `tagteam tui` shows the account in use on Tokens and History, and `A` adds the login of the
  provider the screen follows.
- `tagteam tui`'s selection starts on the account in use. The banner and the one-account hint
  follow the selected account's provider.
- Quarantines, quarantine releases and recovered switches that `tagteam auto` or the daemon
  carries out are recorded with `auto` or `daemon` as their source, in the event history and the
  log; some were recorded as `cli`.
- `tagteam tui`'s History is a timeline: usage charts with auto's switches, pauses and failures on
  the same time axis, a lane per account, and an event list that follows a time cursor. `f` picks
  one account, and `⏎` on Accounts opens its history.
- `tagteam tui`'s auto line reads auto's last action from the store, also without the daemon, and
  `w` opens History at it.
- A switch makes up to 5 fewer Keychain calls while it holds Claude Code's locks (15 instead of 20
  for a typical `tagteam switch <N>`), so a Claude Code waiting on those locks waits less.
- `tagteam tui`'s Tokens screen has one control bar for the period, range, grouping and filter,
  and a headline with the report's cost, tokens and responses; from 120 columns, today's cost and
  a sparkline of cost per day; with 5-hour blocks, the active block's progress. Its table says
  `API $` and `RESPONSES`, short model names, a project's name, `~` for an estimated block, and
  `removed account` or `unknown account`; the selected row's detail is labelled `SELECTED`. The
  screen no longer names the time zone; help explains `CACHE W 5M` and `1H`.
- `tagteam tokens` and `tagteam tui` word two notes anew: `at least: N subagent responses are
  still being counted` (led by `≥` in the TUI only) and `$ what this would cost on the API at list
  prices of <date>; not your bill`.
- `tagteam tui` re-reads the token report on the daemon's index events at most every 30 s, every
  5 s while its own refresh runs, and at once after `r`. A report it could not read again keeps
  its banner over a collection's warnings.

### Security

- The daemon client refuses a socket served by another user.
- rustls is updated to 0.23.46 (RUSTSEC-2026-0346 to RUSTSEC-2026-0349).
- rustls-webpki is updated to 0.103.16, and webpki-roots and webpki-root-certs to 1.0.10
  (RUSTSEC-2026-0381 to RUSTSEC-2026-0383).

## [20261016.2230.0] - 2026-10-16

### Added

- `tagteam tokens`: token use and its API-equivalent cost from Claude Code's transcripts, by
  day, month, session or 5-hour block, per account and per model, as a table, `--json` or
  `--csv`. Each request is credited to the account that made it where tagteam can tell (a
  `tagteam run` session, or the default login at the time), and shown as unattributed where it
  cannot. tagteam keeps the counts, never any content, in an index in its store, so the history
  outlives Claude Code's 30-day transcript cleanup; `tokens.retention_days` (default 365) bounds
  it. Prices ship with tagteam, and `[provider.claude-code.prices."<model>"]` tables in
  `config.toml` override them.
- `tagteam run` and `tagteam statusline` now record which session runs under which account, for
  the token report. Neither changes what it prints or its exit code, and the status line stays
  within its time budget.
- `tagteam daemon`: a background process that keeps the usage of the live account and the
  switchable accounts fresh and switches accounts automatically, as `tagteam auto` does, for
  each provider with two or more switchable accounts. Every command still works without it.
- The daemon keeps the `tagteam tokens` index current. It records running Claude Code sessions
  every 5 seconds and indexes new transcript lines every minute, and its socket announces each
  change with a `token-index` event.
- `tagteam daemon install`, `uninstall` and `status`. `install` sets up a LaunchAgent on macOS
  or a systemd user unit on Linux, which starts the daemon at login and restarts it after a
  failure or an upgrade. `install --print` prints the unit instead.
- Notifications from the daemon when it switches accounts, when an account needs a new login,
  and when the live account reaches the switch threshold and the daemon does not switch away
  from it: through `osascript` on macOS and `notify-send` on Linux.
- Settings `daemon.autoswitch` (pause the daemon's switching, per provider), `notify.enabled`
  and `notify.events`.
- A local socket, `daemon.sock` (mode 0600, your user only), that streams the daemon's events
  and answers status requests, for the TUI and for scripts.
- `tagteam doctor` reports the daemon, its service unit, its socket and its notifications.
- The internal `tagteam-daemon` crate on crates.io.
- `tagteam tui`, a terminal UI: the accounts table as `tagteam list` shows it, with gauges and
  a detail pane for the selected account, and usage history with a sparkline per window. Its
  keys run tagteam's own commands (switch, enable and disable, alias, move, remove, add and
  doctor), and `R` runs a session as `tagteam run` does. It refreshes every 30 seconds, and
  collects usage only when `list` would. On a terminal, a bare `tagteam` now opens it; in a
  pipe, or with `--json`, it still runs `list`.
- The TUI's Tokens screen (`2`, or `tagteam tui tokens`) shows the token report by day,
  month, session or 5-hour block, grouped and filtered by account and model, with drill-down
  from a period to its sessions and from a session to its models, and the active block's remaining
  time, burn rate and projection. It brings the token index up to date in the background, and reads the
  report again as the index, the accounts or the clock move.
- With the daemon running, the TUI follows it live. The header shows what the daemon does for
  the selected account's provider (`● live · auto on`, `auto paused`, …), the line above the
  footer shows its latest event, and the TUI reads its views again as the daemon's events come
  in. It leaves collecting usage, and keeping the token index current, to the daemon. `P`
  pauses or resumes the daemon's auto-switching for that provider, as
  `tagteam config set provider.<id>.daemon.autoswitch` does. Without a daemon, or once it
  stops, the TUI refreshes on its own timer, and it connects again when a daemon is back.

### Changed

- `tagteam purge` waits for a running token index refresh before it deletes a provider's data,
  and deletes the index with it. `tagteam remove` keeps a removed account's token usage.
- `tagteam auto` runs on the daemon's scheduler. Its behaviour, output and exit codes are
  unchanged. When the daemon already switches a provider, `auto` says so and names the command
  that pauses it.
- An auto-switch engine that stops now empties its lock file's record, so `tagteam doctor`
  never names a process that no longer drives the provider.

## [20261014.2045.0] - 2026-10-14

### Changed

- `tagteam run` now also removes Claude Code's session-access, gateway and host-credential
  variables (`CLAUDE_CODE_SESSION_ACCESS_TOKEN`, `CLAUDE_CODE_GATEWAY_TOKEN`,
  `CLAUDE_CODE_HOST_CREDS_FILE` and `CLAUDE_CODE_HOST_AUTH_ENV_VAR`) from the session's
  environment, so none of them can give the session a login other than the account's own. It
  warns about each one that was set, and `tagteam doctor` reports them. Variables that only route
  traffic, such as `ANTHROPIC_BASE_URL`, are still passed through.
- `tagteam run` sessions now share Claude Code's task lists (`tasks`) with your default home,
  like its file history and session environments, so a session resumed in another account keeps
  its tasks. Mods in development (`dev-mods`) stay per profile, so Claude Code's sandbox keeps
  protecting them. `tagteam doctor` and the launch no longer report either entry as
  unknown.

## [20261014.1500.0] - 2026-10-14

### Changed

- Checked against Claude Code 2.1.299, now the newest version tagteam is known to work with.
  `tagteam doctor` no longer warns about Claude Code versions up to 2.1.299.

## [20261013.2030.0] - 2026-10-13

First release. tagteam is a multi-account switcher for Claude Code on macOS and Linux.

### Added

- Account storage and switching: `add`, `add-token` (API keys and setup tokens), `remove`,
  `disable`, `enable`, `alias`, `move`, `list`, `status` and `switch`. A switch changes only the
  account identity; Claude Code's memory, history, settings and other local state are left
  alone. An interrupted switch is recovered the next time a command runs.
- A vault for credentials: the login Keychain on macOS (through `/usr/bin/security`) and mode
  0600 files on Linux. Every refresh-token successor is persisted: to the vault, to a rescue
  file, or under `displaced/` when it belongs to another account. If every write fails,
  tagteam reports it. A credential that was not tagteam's to keep is also set aside under
  `displaced/` (`tagteam displaced`).
- Token refresh and usage: OAuth token refresh with quarantine of accounts that need a new
  login, and usage collection with a request budget and failure backoff. `list` shows the 5-hour
  and 7-day windows, spend, per-model limits and reset countdowns for every account.
- Switch strategies: `switch --strategy best` and `--strategy next-available`, with `--model`
  to choose which model limits count.
- `auto`: automatic switching before a rate limit, with a threshold, interval, cooldown and
  hysteresis, the `best` and `consume-first` strategies, `--once` and `--dry-run`, and JSON
  events.
- `run`: Claude Code as another account in its own session, beside the default login, with
  history, projects, memory and settings shared with the default home. `map`, `unmap` and
  `shell-init` choose the account by directory and wrap `claude` in bash, zsh and fish.
- `history`: stored usage samples with burn rate, projected exhaustion and CSV output.
- `statusline`: a fast status line for Claude Code, with `--print-config` for the
  `settings.json` snippet and a configurable `statusline.format`.
- `config`: `list`, `get`, `set`, `unset` and `path` for `config.toml`, with comment-preserving
  edits and per-provider overrides.
- `export` and `import`: age-encrypted by default (passphrase, `age1` or `ssh-ed25519`
  recipients), a plaintext opt-out, and import of claude-swap version 1 exports.
- `doctor`: read-only checks of tagteam's state and its interop with Claude Code, including a
  warning for a Claude Code version newer than the one tagteam was checked against
  (2.1.292). `doctor --online` also checks that the endpoints are reachable.
- `purge`: deletes tagteam's data and Keychain items, and never the live login.
- `completions` for bash, zsh and fish, and `--json` output for scripting (one object per
  command, one event per line for `auto`).
- A file log at `$XDG_STATE_HOME/tagteam/tagteam.log` that never records an email or a
  credential, with `--debug` and `TAGTEAM_LOG`.
- `cargo xtask compat`, a compatibility check against the real `claude`, and a weekly CI job
  that watches the latest Claude Code release for drift.
- Release builds for `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`
  and `aarch64-unknown-linux-musl`, a Homebrew formula in `michaelrigart/homebrew-tap`, and the
  `tagteam` crate on crates.io (`cargo install tagteam --locked`) with the internal
  `tagteam-*` crates it depends on.

[Unreleased]: https://github.com/michaelrigart/tagteam/compare/v20261216.933.0...HEAD
[20261216.933.0]: https://github.com/michaelrigart/tagteam/compare/v20261130.1234.0...v20261216.933.0
[20261130.1234.0]: https://github.com/michaelrigart/tagteam/compare/v20261111.1935.0...v20261130.1234.0
[20261111.1935.0]: https://github.com/michaelrigart/tagteam/compare/v20261031.2215.0...v20261111.1935.0
[20261031.2215.0]: https://github.com/michaelrigart/tagteam/compare/v20261023.738.0...v20261031.2215.0
[20261023.738.0]: https://github.com/michaelrigart/tagteam/compare/v20261016.2230.0...v20261023.738.0
[20261016.2230.0]: https://github.com/michaelrigart/tagteam/compare/v20261014.2045.0...v20261016.2230.0
[20261014.2045.0]: https://github.com/michaelrigart/tagteam/compare/v20261014.1500.0...v20261014.2045.0
[20261014.1500.0]: https://github.com/michaelrigart/tagteam/compare/v20261013.2030.0...v20261014.1500.0
[20261013.2030.0]: https://github.com/michaelrigart/tagteam/releases/tag/v20261013.2030.0
