//! Shared by the in-process tests (`app.rs`) and the binary tests (`cli.rs`, `kill.rs`). Each
//! test file is its own crate and uses only part of this module, so an item unused by one of
//! them is not dead code overall.
#![allow(dead_code)]

pub mod pty;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use assert_cmd::Command;
use serde_json::{Value, json};
use tagteam_cc::CLAUDE_CODE;
use tagteam_cc::live::Platform;
use tagteam_cc::usage::format_iso8601;
use tagteam_cc::{ClaudeCode, ItemKind, keychain_account, keychain_service};
use tagteam_core::{AccountId, PollBudget, PollPlan, ProviderId, Window, WindowKind};
use tagteam_engine::daemon::{MAX_SOCKET_PATH, daemon_socket_path};
use tagteam_engine::store::{Eligibility, Reserve, Store};
use tagteam_engine::vault::SERVICE;
use tagteam_provider::atomic::ensure_private_dir;
use tagteam_provider::mock_server::{MockReply, MockServer};
use tagteam_provider::splice::replace_top_level;
use tagteam_provider::{
    Env, FakeKeychain, FileKeychain, FlockGuard, Keychain, LAUNCH_DIR, ProfileMarker, Provider,
    canonical_profile_path, profile_path,
};

/// Appendix A.3's refusal, pinned verbatim: its wording is part of the user-facing contract.
pub const LOCKED: &str = "the login keychain is locked (common over SSH); run `security unlock-keychain ~/Library/Keychains/login.keychain-db`, then retry";

/// Where every endpoint points unless a test starts a `MockServer`: a local port nothing
/// listens on, so a request fails at once as `PreSend` and no test reaches the network.
pub const OFFLINE_API_BASE: &str = "http://127.0.0.1:9";

/// The `refreshTokenExpiresAt` of every fixture login: 2100-01-01T00:00:00Z. These tests run
/// against the real clock, so a nearer date would one day fall inside doctor's expiry notice.
pub const LOGIN_EXPIRES_AT: i64 = 4_102_444_800_000;

/// Now, in epoch seconds.
pub fn now_epoch_s() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A fixture root short enough for the daemon's socket (D5.1, D14):
/// `<root>/home/.local/share/tagteam/daemon.sock` must fit `sun_path`, and macOS's own
/// `$TMPDIR` can push it past. It is made under `/tmp`, else under `$TMPDIR` where `/tmp`
/// cannot be written (a sandbox), and it fails the test, saying why, when the socket path
/// would not fit there.
pub fn short_tempdir() -> tempfile::TempDir {
    let d = tempfile::Builder::new()
        .prefix("tt")
        .tempdir_in("/tmp")
        .or_else(|_| tempfile::Builder::new().prefix("tt").tempdir())
        .expect("a temporary directory under /tmp or $TMPDIR");
    let sock = daemon_socket_path(&Env::for_test(d.path()));
    assert!(
        sock.as_os_str().len() <= MAX_SOCKET_PATH,
        "{} is too long for a Unix socket; run the tests where /tmp is writable",
        sock.display()
    );
    d
}

/// The binary in an isolated environment rooted at `root`, with its file-backed Keychain.
pub fn std_cmd(root: &Path) -> std::process::Command {
    let mut c = std::process::Command::new(assert_cmd::cargo::cargo_bin("tagteam"));
    c.env_clear()
        .env("HOME", root.join("home"))
        .env("USER", "tester")
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("TAGTEAM_TEST_KEYCHAIN_DIR", root.join("keychain"))
        .env("TAGTEAM_TEST_PLATFORM", "macos")
        .env("TAGTEAM_TEST_API_BASE", OFFLINE_API_BASE);
    c
}

pub fn cmd(root: &Path) -> Command {
    Command::from_std(std_cmd(root))
}

/// A home where Claude Code has run, with nobody logged in.
pub fn seed_home(env: &Env) {
    fs::create_dir_all(env.home.join(".claude")).unwrap();
    fs::write(env.home.join(".claude.json"), "{\n  \"userID\": \"u\"\n}\n").unwrap();
}

/// What `claude /login` leaves behind, for a login in organization `org` ("" is personal): its
/// `oauthAccount`, and its credential in the Keychain item Claude Code reads. Logging in again
/// with the same identity and a new `rt` is Claude Code rotating the credential.
pub fn login(env: &Env, kc: &dyn Keychain, email: &str, org: &str, rt: &str) {
    login_with_token(env, kc, email, org, "at", rt);
}

/// As `login`, with access token `at`. Tests that tell accounts' requests apart by their bearer
/// token give each account its own.
pub fn login_with_token(env: &Env, kc: &dyn Keychain, email: &str, org: &str, at: &str, rt: &str) {
    let path = env.home.join(".claude.json");
    let doc = fs::read(&path).unwrap();
    let acct = json!({"emailAddress": email, "organizationUuid": org, "accountUuid": format!("uuid-{email}-{org}")});
    fs::write(
        &path,
        replace_top_level(&doc, "oauthAccount", &acct).unwrap(),
    )
    .unwrap();
    let cred = json!({"claudeAiOauth": {"accessToken": at, "refreshToken": rt, "refreshTokenExpiresAt": LOGIN_EXPIRES_AT}});
    kc.upsert(
        &keychain_service(env, ItemKind::OAuth),
        &keychain_account(env),
        cred.to_string().as_bytes(),
    )
    .unwrap();
}

/// `a@x.co` at position 1 and `b@x.co` at position 2 (live), both added through the binary with
/// every endpoint offline (`std_cmd`'s default).
fn add_two_accounts(root: &Path) {
    let env = Env::for_test(root);
    let kc = FileKeychain::new(root.join("keychain"));
    seed_home(&env);
    login(&env, &kc, "a@x.co", "", "rt-a");
    cmd(root).arg("add").assert().success();
    login(&env, &kc, "b@x.co", "", "rt-b");
    cmd(root).arg("add").assert().success();
}

/// The two accounts of `add_two_accounts`, with their ids read from `list`.
pub fn two_accounts(root: &Path) -> (String, String) {
    add_two_accounts(root);
    let out = cmd(root).args(["list", "--json"]).output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = |i: usize| v["accounts"][i]["id"].as_str().unwrap().to_owned();
    (id(0), id(1))
}

/// The accounts of `two_accounts`, with the ids read from the store rather than from `list`.
/// `list` collects usage, and with every endpoint offline it would record a failed fetch, and
/// its backoff, before the test seeds its readings.
pub fn two_fresh_accounts(root: &Path) -> (String, String) {
    add_two_accounts(root);
    let store = Store::open_existing(&Env::for_test(root).data_dir().join("tagteam.db"))
        .unwrap()
        .unwrap();
    let rows = store.accounts(&ProviderId::new(CLAUDE_CODE)).unwrap();
    (
        rows[0].id.as_str().to_owned(),
        rows[1].id.as_str().to_owned(),
    )
}

/// Seeds a database mapping of `path` to account `id`, as a version before `map` wrote
/// `config.toml` left it. `map` itself no longer makes one.
pub fn legacy_mapping(root: &Path, path: &str, id: &str) {
    let store = Store::open_existing(&Env::for_test(root).data_dir().join("tagteam.db"))
        .unwrap()
        .unwrap();
    store
        .set_mapping(
            path,
            &ProviderId::new(CLAUDE_CODE),
            &AccountId::from_string(id),
            1,
        )
        .unwrap();
}

/// Writes `text` as the `config.toml` of `root`'s fixture HOME, and returns its path.
pub fn write_config(root: &Path, text: &str) -> PathBuf {
    let path = Env::for_test(root).config_dir().join("config.toml");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

/// A window as a provider reports it, without provider detail.
pub fn usage_window(
    key: &str,
    label: &str,
    kind: WindowKind,
    pct: f64,
    resets_at: Option<i64>,
    period_s: Option<i64>,
) -> Window {
    Window {
        key: key.to_owned(),
        label: label.to_owned(),
        kind,
        pct,
        resets_at,
        period_s,
        detail: None,
    }
}

/// Records `windows` as account `id`'s reading taken at `at_s`, through the store's own write
/// path, as a fetch would: reserve (§8.3 phase 1), then record (phase 3), which writes
/// `usage_state` and one `usage_samples` row per window. One account's readings go in time
/// order, at least 180 s apart (the on-demand rule's minimum age).
pub fn record_reading(root: &Path, id: &str, at_s: i64, windows: &[Window]) {
    let store = Store::open_existing(&Env::for_test(root).data_dir().join("tagteam.db"))
        .unwrap()
        .unwrap();
    let row = store.account(&AccountId::from_string(id)).unwrap().unwrap();
    let reservation = match store
        .reserve_usage(
            &row,
            at_s * 1000,
            Eligibility::OnDemand,
            &PollBudget::STANDARD,
        )
        .unwrap()
    {
        Reserve::Reserved(r) => r,
        other => panic!("no reservation for a reading at {at_s}: {other:?}"),
    };
    let plan = PollPlan {
        interval_s: 300,
        next_poll_at: at_s + 300,
    };
    assert!(
        store
            .record_usage(&reservation, windows, at_s, &plan, 180)
            .unwrap(),
        "the record was fenced out"
    );
}

/// Records `readings` readings of account `id`, `spacing_s` apart, the last at `last_s`, each
/// with the windows `windows_at(taken_at)` gives: a long history as fetches would have left it,
/// through the store's own write path on one connection. `spacing_s` must keep inside the hourly
/// budget (§8.6: 20 requests in 3 660 s, so at least 183 s) and the readings in time order.
pub fn record_history(
    root: &Path,
    id: &str,
    last_s: i64,
    readings: usize,
    spacing_s: i64,
    windows_at: &dyn Fn(i64) -> Vec<Window>,
) {
    let store = Store::open_existing(&Env::for_test(root).data_dir().join("tagteam.db"))
        .unwrap()
        .unwrap();
    let row = store.account(&AccountId::from_string(id)).unwrap().unwrap();
    for i in (0..readings).rev() {
        let at_s = last_s - i as i64 * spacing_s;
        let Reserve::Reserved(reservation) = store
            .reserve_usage(
                &row,
                at_s * 1000,
                Eligibility::Scheduled,
                &PollBudget::STANDARD,
            )
            .unwrap()
        else {
            panic!("no reservation for a reading at {at_s}");
        };
        let plan = PollPlan {
            interval_s: spacing_s,
            next_poll_at: at_s + spacing_s,
        };
        assert!(
            store
                .record_usage(&reservation, &windows_at(at_s), at_s, &plan, 180)
                .unwrap(),
            "the record was fenced out"
        );
    }
}

/// Pads `~/.claude.json` with Claude Code's per-project state to about `bytes` bytes, as a
/// machine that has run it for months has: what `statusline` must parse on a cache miss.
pub fn bloat_claude_json(root: &Path, bytes: usize) {
    let path = Env::for_test(root).home.join(".claude.json");
    let entry = |n: usize| {
        json!({
            "allowedTools": [],
            "history": (0..8).map(|h| json!({
                "display": format!("a prompt typed in project {n}, number {h}, long enough to look real"),
                "pastedContents": {},
            })).collect::<Vec<_>>(),
            "mcpServers": {},
            "lastCost": 1.25,
            "lastSessionId": format!("00000000-0000-4000-8000-{n:012}"),
        })
    };
    let each = serde_json::to_vec(&entry(0)).unwrap().len() + 40;
    let projects: serde_json::Map<String, Value> = (0..bytes / each + 1)
        .map(|n| (format!("/Users/tester/Code/project-{n}"), entry(n)))
        .collect();
    let doc = fs::read(&path).unwrap();
    fs::write(
        &path,
        replace_top_level(&doc, "projects", &Value::Object(projects)).unwrap(),
    )
    .unwrap();
}

/// Rewrites account `id`'s vault copy so its access token expires `in_ms` from now: inside
/// the 10-minute freshen window (§7.2) when `in_ms` is below 600 000.
pub fn expire_vault(root: &Path, id: &str, in_ms: i64) {
    let kc = FileKeychain::new(root.join("keychain"));
    let mut v: Value = serde_json::from_slice(&kc.find(SERVICE, id).present().unwrap()).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    v["claudeAiOauth"]["expiresAt"] = json!(now + in_ms);
    kc.upsert(SERVICE, id, v.to_string().as_bytes()).unwrap();
}

/// The email of the `oauthAccount` Claude Code is logged in as.
pub fn live_email(root: &Path) -> String {
    let config: Value =
        serde_json::from_slice(&fs::read(root.join("home/.claude.json")).unwrap()).unwrap();
    config["oauthAccount"]["emailAddress"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// The usage endpoint's path.
pub const USAGE: &str = "/api/oauth/usage";

/// The recorded usage reply, its windows' resets moved to fixed distances from `now` (as
/// usage_cli.rs's).
pub fn usage_reply(now: i64) -> MockReply {
    let recorded: Value = serde_json::from_str(include_str!(
        "../../../tagteam-cc/tests/fixtures/endpoints/usage-200.json"
    ))
    .unwrap();
    let mut body = recorded["body"].clone();
    body["five_hour"]["resets_at"] = json!(format_iso8601(now + 9_630));
    body["seven_day"]["resets_at"] = json!(format_iso8601(now + 291_630));
    body["limits"][2]["resets_at"] = json!(format_iso8601(now + 291_630));
    MockReply::Json { status: 200, body }
}

/// `a@x.co` at position 1 and `b@x.co` at position 2 (live), each with its own access token, so
/// the server's log tells their identities apart. Neither has a reading.
pub fn two_bearers(root: &Path) -> (AccountId, AccountId) {
    let env = Env::for_test(root);
    let kc = FileKeychain::new(root.join("keychain"));
    seed_home(&env);
    login_with_token(&env, &kc, "a@x.co", "", "at-a", "rt-a");
    cmd(root).arg("add").assert().success();
    login_with_token(&env, &kc, "b@x.co", "", "at-b", "rt-b");
    cmd(root).arg("add").assert().success();
    let store = Store::open_existing(&env.data_dir().join("tagteam.db"))
        .unwrap()
        .unwrap();
    let rows = store.accounts(&ProviderId::new(CLAUDE_CODE)).unwrap();
    (rows[0].id.clone(), rows[1].id.clone())
}

/// The usage requests the server logged with `Bearer <at>`, from any process.
pub fn sent_with(server: &MockServer, at: &str) -> usize {
    let bearer = format!("Bearer {at}");
    server
        .requests()
        .iter()
        .filter(|r| {
            r.path.starts_with(USAGE)
                && r.headers
                    .iter()
                    .any(|(k, v)| k == "authorization" && *v == bearer)
        })
        .count()
}

/// A running binary whose stdout and stderr are read on threads of their own while it runs, so
/// one that prints without end (an `auto` loop) never blocks on a full pipe, and what it has
/// printed so far can be read at any time.
pub struct Running {
    pub child: Child,
    out: Arc<Mutex<Vec<u8>>>,
    err: Arc<Mutex<Vec<u8>>>,
    readers: Vec<JoinHandle<()>>,
}

impl Running {
    /// Spawns `cmd` with its stdout and stderr piped, each drained on a thread of its own.
    pub fn spawn(cmd: std::process::Command) -> Self {
        Self::spawn_reading(cmd, None)
    }

    /// As `spawn`, but its stdout is read only until `lines` lines are in, then closed with the
    /// reader gone: the next write to it fails, as for `tagteam auto --json | head -n 1`.
    pub fn spawn_closing_stdout_after(cmd: std::process::Command, lines: usize) -> Self {
        Self::spawn_reading(cmd, Some(lines))
    }

    fn spawn_reading(mut cmd: std::process::Command, stdout_lines: Option<usize>) -> Self {
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (out, err) = (Arc::default(), Arc::default());
        let readers = vec![
            drain(child.stdout.take().unwrap(), Arc::clone(&out), stdout_lines),
            drain(child.stderr.take().unwrap(), Arc::clone(&err), None),
        ];
        Running {
            child,
            out,
            err,
            readers,
        }
    }

    /// Everything it has printed on stdout so far.
    pub fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.out.lock().unwrap()).into_owned()
    }

    /// Everything it has printed on stderr so far.
    pub fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.err.lock().unwrap()).into_owned()
    }

    /// `wait_for`, on its stderr.
    pub fn wait_for_stderr(&mut self, within: Duration, what: &str, ready: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + within;
        while !ready(&self.stderr()) {
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!("tagteam exited ({status}) before {what}");
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                panic!("tagteam never got to {what}");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Polls every 10 ms until `ready` holds for its stdout so far. Fails the test if it exits
    /// first, or if `within` passes (killing it, so a hung one is not left behind).
    pub fn wait_for(&mut self, within: Duration, what: &str, ready: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + within;
        while !ready(&self.stdout()) {
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!("tagteam exited ({status}) before {what}");
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                panic!("tagteam never got to {what}");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Sends `signal`, as a terminal's Ctrl-C (SIGINT) or `kill` would.
    pub fn signal(&self, signal: i32) {
        // SAFETY: kill(2) reads no memory of ours. The child is one this test spawned and has
        // not reaped, so its pid names it and no other process.
        let rc = unsafe { libc::kill(self.child.id() as libc::pid_t, signal) };
        assert_eq!(rc, 0, "kill: {}", std::io::Error::last_os_error());
    }

    /// Its status and everything it printed, once it has exited. Fails the test, killing it,
    /// if it is still running after `within`.
    pub fn finish(mut self, within: Duration) -> Output {
        let deadline = Instant::now() + within;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                panic!("tagteam was still running {within:?} later");
            }
            thread::sleep(Duration::from_millis(10));
        };
        for reader in self.readers.drain(..) {
            reader.join().unwrap();
        }
        Output {
            status,
            stdout: std::mem::take(&mut *self.out.lock().unwrap()),
            stderr: std::mem::take(&mut *self.err.lock().unwrap()),
        }
    }
}

/// A `Running` that is killed and reaped when it is dropped, so a test that fails part-way
/// never leaves a daemon or an `auto` loop running behind it.
pub struct Guarded(Option<Running>);

impl Guarded {
    pub fn spawn(cmd: std::process::Command) -> Self {
        Guarded(Some(Running::spawn(cmd)))
    }

    fn running(&self) -> &Running {
        self.0.as_ref().expect("still running")
    }

    fn running_mut(&mut self) -> &mut Running {
        self.0.as_mut().expect("still running")
    }

    pub fn pid(&self) -> u32 {
        self.running().child.id()
    }

    pub fn stdout(&self) -> String {
        self.running().stdout()
    }

    pub fn stderr(&self) -> String {
        self.running().stderr()
    }

    pub fn signal(&self, signal: i32) {
        self.running().signal(signal)
    }

    pub fn is_running(&mut self) -> bool {
        self.running_mut().child.try_wait().unwrap().is_none()
    }

    /// Polls every 10 ms until `ready` holds for its stdout so far. Fails the test, with what
    /// it printed, if it exits first or `within` passes.
    pub fn wait_for(&mut self, within: Duration, what: &str, ready: impl Fn(&str) -> bool) {
        self.wait_for_output(within, what, |out, _| ready(out));
    }

    /// As `wait_for`, with its stdout and stderr so far.
    pub fn wait_for_output(
        &mut self,
        within: Duration,
        what: &str,
        ready: impl Fn(&str, &str) -> bool,
    ) {
        let deadline = Instant::now() + within;
        loop {
            let r = self.running_mut();
            let (out, err) = (r.stdout(), r.stderr());
            if ready(&out, &err) {
                return;
            }
            if let Some(status) = r.child.try_wait().unwrap() {
                panic!("tagteam exited ({status}) before {what}\nstdout:\n{out}\nstderr:\n{err}");
            }
            if Instant::now() >= deadline {
                panic!(
                    "tagteam never got to {what} within {within:?}\nstdout:\n{out}\nstderr:\n{err}"
                );
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Its status and everything it printed, once it has exited (`Running::finish`).
    pub fn finish(mut self, within: Duration) -> Output {
        self.0.take().expect("still running").finish(within)
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        if let Some(mut r) = self.0.take() {
            let _ = r.child.kill();
            let _ = r.child.wait();
        }
    }
}

/// Reads `from` into `into` until its end, or, with `lines`, until that many lines are in
/// (the pipe is dropped then, and the writer's next write fails), on a thread of its own.
fn drain(
    mut from: impl Read + Send + 'static,
    into: Arc<Mutex<Vec<u8>>>,
    lines: Option<usize>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut into = into.lock().unwrap();
            into.extend_from_slice(&buf[..n]);
            if lines.is_some_and(|l| into.iter().filter(|b| **b == b'\n').count() >= l) {
                break;
            }
        }
    })
}

/// `id`'s session profile under `root`, as `tagteam run` leaves it for Claude Code (§12.2): the
/// directory and its marker, whose outer home is the default one. Returns the profile and its
/// exported spelling, the `CLAUDE_CONFIG_DIR` its run shell sees.
pub fn cc_profile(root: &Path, id: &str) -> (PathBuf, String) {
    let env = Env::for_test(root);
    let id = AccountId::from_string(id);
    let profile = profile_path(&env, &id);
    ensure_private_dir(&profile).unwrap();
    let cc = ClaudeCode::new(Arc::new(FakeKeychain::new()), Platform::MacOs);
    let spelling = cc.profile_spelling(&canonical_profile_path(&profile).unwrap());
    ProfileMarker {
        provider: ProviderId::new(CLAUDE_CODE),
        account_id: id,
        config_dir: spelling.clone(),
        outer: cc.outer_home(&env),
    }
    .write(&profile)
    .unwrap();
    (profile, spelling)
}

/// A live launch reservation of `profile` (§12.5) while the guard lives: a locked
/// `.tagteam-launch/4242.lock`, which the binary's non-blocking probe sees as held.
pub fn hold_launch(profile: &Path) -> FlockGuard {
    FlockGuard::try_lock(&profile.join(LAUNCH_DIR).join("4242.lock"))
        .unwrap()
        .expect("nothing else holds the reservation")
}

/// Decision 11's fake `claude`: a `/bin/sh` script, so no test ever runs the real one. See
/// `fake_claude` for the variables that steer it.
const FAKE_CLAUDE: &str = r##"#!/bin/sh
# tagteam's fake `claude` for the CLI tests (tests/common/mod.rs, `fake_claude`). Every
# FAKE_CLAUDE_* variable is optional; nothing here reaches the network or the real HOME.
me=$$
home=${CLAUDE_CONFIG_DIR:-$HOME/.claude}
if [ -n "$CLAUDE_CONFIG_DIR" ]; then config=$CLAUDE_CONFIG_DIR/.claude.json; else config=$HOME/.claude.json; fi
record=
sleeper=

note() {
  if [ -n "$FAKE_CLAUDE_OUT" ]; then
    printf '%s %s %s\n' "$me" "$1" "$2" >> "$FAKE_CLAUDE_OUT"
  fi
}

finish() {
  if [ -n "$sleeper" ]; then kill "$sleeper" 2>/dev/null; fi
  if [ -n "$record" ]; then rm -f "$record"; fi
  note exit "$1"
  exit "$1"
}

caught() {
  note signal "$1"
  if [ "$FAKE_CLAUDE_ON_SIGNAL" != continue ]; then finish $((128 + $1)); fi
}
trap 'caught 1' HUP
trap 'caught 2' INT
trap 'caught 15' TERM

pause() {
  sleep "$1" &
  sleeper=$!
  while :; do
    wait "$sleeper"
    if [ "$?" -le 128 ] || ! kill -0 "$sleeper" 2>/dev/null; then break; fi
  done
  sleeper=
}

# A string field of the config's `oauthAccount`, as Claude Code pretty-prints it.
field() {
  sed -n "s/.*\"$1\": *\"\([^\"]*\)\".*/\1/p" "$config" 2>/dev/null | head -n 1
}

mode=session
if [ "$1" = auth ] && [ "$2" = status ]; then mode=auth; fi
if [ "$1" = auth ] && [ "$2" = login ]; then mode=login; fi
note call "$mode"
note ppid "$PPID"
note cwd "$(pwd -P)"
for a in "$@"; do note arg "$a"; done
if [ -n "$FAKE_CLAUDE_OUT" ]; then
  /usr/bin/env | while IFS= read -r line; do note env "$line"; done
fi

if [ "$mode" = auth ]; then
  if [ -n "$FAKE_CLAUDE_AUTH_SLEEP" ]; then pause "$FAKE_CLAUDE_AUTH_SLEEP"; fi
  if [ -n "$FAKE_CLAUDE_AUTH" ]; then
    printf '%s\n' "$FAKE_CLAUDE_AUTH"
    finish "${FAKE_CLAUDE_AUTH_EXIT:-0}"
  fi
  if grep -q '"apiKeyHelper"' "$home/settings.json" 2>/dev/null; then
    printf '{"loggedIn":true,"authMethod":"api_key_helper","apiProvider":"firstParty","apiKeySource":"apiKeyHelper","configDirectory":"%s"}\n' "$home"
    finish "${FAKE_CLAUDE_AUTH_EXIT:-0}"
  fi
  email=$FAKE_CLAUDE_EMAIL
  org=$FAKE_CLAUDE_ORG
  if [ -z "$email" ] && [ -f "$home/.credentials.json" ]; then
    email=$(field emailAddress)
    org=$(field organizationUuid)
  fi
  if [ -n "$email" ]; then
    if [ -n "$org" ]; then org=",\"orgId\":\"$org\""; fi
    printf '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","configDirectory":"%s","email":"%s"%s,"subscriptionType":"max"}\n' \
      "$home" "$email" "$org"
    finish "${FAKE_CLAUDE_AUTH_EXIT:-0}"
  fi
  printf '{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty","configDirectory":"%s"}\n' "$home"
  finish "${FAKE_CLAUDE_AUTH_EXIT:-1}"
fi

if [ "$mode" = login ]; then
  email=$FAKE_CLAUDE_LOGIN_EMAIL
  if [ -z "$email" ]; then
    prev=
    for a in "$@"; do
      if [ "$prev" = --email ]; then email=$a; fi
      prev=$a
    done
  fi
  org=$FAKE_CLAUDE_LOGIN_ORG
  rt=${FAKE_CLAUDE_LOGIN_RT:-rt-login}
  url='@LOGIN_URL@'
  printf 'Opening the browser to log in: %s\n' "$url"
  if [ -n "$BROWSER" ]; then "$BROWSER" "$url"; fi
  write=${FAKE_CLAUDE_LOGIN_WRITE:-both}
  mkdir -p "$home"
  if [ "$write" = both ] || [ "$write" = identity ]; then
    printf '{\n  "oauthAccount": {\n    "emailAddress": "%s",\n    "organizationUuid": "%s",\n    "accountUuid": "uuid-%s-%s"\n  }\n}\n' \
      "$email" "$org" "$email" "$org" > "$config"
  fi
  if [ "$write" = both ] || [ "$write" = credential ]; then
    cred=$(printf '{"claudeAiOauth":{"accessToken":"at-login","refreshToken":"%s","refreshTokenExpiresAt":@LOGIN_EXPIRES_AT@,"scopes":["user:inference","user:profile"]}}' "$rt")
    if [ "$TAGTEAM_TEST_PLATFORM" = linux ]; then
      (umask 077 && printf '%s' "$cred" > "$home/.credentials.json")
    else
      sum=$(printf '%s' "$CLAUDE_CONFIG_DIR" | { sha256sum 2>/dev/null || shasum -a 256; } | cut -c1-8)
      acct=$USER
      if [ -z "$acct" ]; then acct=$(id -un); fi
      case $acct in
        ''|*[!A-Za-z0-9._-]*) acct=claude-code-user ;;
      esac
      hex() { printf '%s' "$1" | od -An -v -tx1 | tr -d ' \n'; }
      mkdir -p "$TAGTEAM_TEST_KEYCHAIN_DIR"
      (umask 077 && printf '%s' "$cred" > "$TAGTEAM_TEST_KEYCHAIN_DIR/$(hex "Claude Code-credentials-$sum").$(hex "$acct")")
    fi
  fi
fi

if [ "$mode" = session ] && [ -n "$FAKE_CLAUDE_RECORD" ]; then
  mkdir -p "$home/sessions" && chmod 700 "$home/sessions"
  started=$(LC_ALL=C TZ=UTC ps -o lstart= -p "$me" 2>/dev/null | sed 's/^ *//;s/ *$//')
  proc=
  if [ -n "$started" ]; then proc=",\"procStart\":\"$started\""; fi
  record="$home/sessions/$me.json"
  at=$(perl -MTime::HiRes=time -e 'printf "%d", time() * 1000' 2>/dev/null)
  if [ -z "$at" ]; then at="$(( $(date +%s) + 1 ))000"; fi
  printf '{"pid":%s,"sessionId":"fake-%s","cwd":"%s","startedAt":%s,"kind":"%s"%s}\n' \
    "$me" "$me" "$(pwd -P)" "$at" "$FAKE_CLAUDE_RECORD" "$proc" > "$record"
fi
if [ "$mode" = session ] && [ -n "$FAKE_CLAUDE_ROTATE" ]; then
  (umask 077 && printf '%s' "$FAKE_CLAUDE_ROTATE" > "$home/.credentials.json.fake" \
    && mv -f "$home/.credentials.json.fake" "$home/.credentials.json")
fi
note ready
if [ -n "$FAKE_CLAUDE_HOLD" ]; then
  n=0
  while [ ! -e "$FAKE_CLAUDE_HOLD" ] && [ "$n" -lt 600 ]; do
    pause 0.05
    n=$((n + 1))
  done
elif [ -n "$FAKE_CLAUDE_SLEEP" ]; then
  pause "$FAKE_CLAUDE_SLEEP"
fi
finish "${FAKE_CLAUDE_EXIT:-0}"
"##;

/// Writes Decision 11's fake `claude` to `<root>/bin/claude` (0755) and returns `<root>/bin`,
/// to put first on `PATH` (`path_with`). Its config home is `CLAUDE_CONFIG_DIR`, else
/// `$HOME/.claude`. This is the one list of the variables that steer it, each optional; Tasks
/// 12 and 13 use no others:
/// - `FAKE_CLAUDE_OUT`: a file every run appends its record to (`fake_claude_calls`): its pid,
///   parent, directory, arguments and environment, then `ready` once a session runs or a login has written its files, the
///   signals it caught, and its exit.
/// - `FAKE_CLAUDE_EXIT`: the session's exit code (default 0).
/// - `FAKE_CLAUDE_SLEEP`: seconds the session runs before it exits, when `FAKE_CLAUDE_HOLD` is
///   unset.
/// - `FAKE_CLAUDE_HOLD`: a path; the session runs until it exists, for at most 30 s.
/// - `FAKE_CLAUDE_RECORD`: a session-record kind (`interactive`, `bg`, `daemon`). The session
///   writes its record `<home>/sessions/<pid>.json` with it (Appendix A.7: `pid`, `startedAt`,
///   `kind`, and `procStart` when `ps` answers), and a graceful exit removes it. SIGKILL leaves
///   it behind, as for Claude Code.
/// - `FAKE_CLAUDE_ROTATE`: credential JSON the session writes to `<home>/.credentials.json`,
///   0600, by rename, at its start: a rotation of the profile's credential.
/// - `FAKE_CLAUDE_ON_SIGNAL`: `continue` records SIGHUP, SIGINT and SIGTERM and keeps running;
///   otherwise each is recorded and ends the session gracefully with 128 + its number. SIGQUIT
///   keeps its default action.
/// - `FAKE_CLAUDE_AUTH`: `claude auth status`'s reply, verbatim, exiting with
///   `FAKE_CLAUDE_AUTH_EXIT` (default 0).
/// - Without `FAKE_CLAUDE_AUTH`, `auth status` answers from its config home, as Claude Code's
///   does, with `configDirectory` the config home it was given:
///   - `api_key_helper` when `<home>/settings.json` names an `apiKeyHelper`;
///   - else a `claude.ai` login as `FAKE_CLAUDE_EMAIL` (and `FAKE_CLAUDE_ORG`'s `orgId`), or,
///     without them, as the config's `oauthAccount` email and org when `<home>/.credentials.json`
///     exists;
///   - else logged out, exiting 1.
/// - `FAKE_CLAUDE_AUTH_SLEEP`: seconds `auth status` takes before it answers.
/// - `claude auth login` prints `Opening the browser to log in: <url>` (the constant
///   `FAKE_LOGIN_URL`), runs `$BROWSER <url>` when `BROWSER` is set, then writes what
///   `FAKE_CLAUDE_LOGIN_WRITE` names (`both`, the default, `identity`, `credential` or `none`),
///   records `ready`, and ends as a session does (`FAKE_CLAUDE_HOLD`, `FAKE_CLAUDE_SLEEP`,
///   signals, `FAKE_CLAUDE_EXIT`):
///   - the identity, an `oauthAccount` in the config of its home, as `FAKE_CLAUDE_LOGIN_EMAIL`
///     (else the `--email` argument) in `FAKE_CLAUDE_LOGIN_ORG` (default none);
///   - the credential, with refresh token `FAKE_CLAUDE_LOGIN_RT` (default `rt-login`): in
///     `<home>/.credentials.json` (0600) when `TAGTEAM_TEST_PLATFORM` is `linux`, else in the
///     file Keychain item of Claude Code's name for `CLAUDE_CONFIG_DIR` and `USER` (`cc_item_file`).
///
/// Paths and values go into JSON unescaped, so tests keep them free of quotes and
/// backslashes, and records are lines, so no argument or variable may hold a newline.
pub fn fake_claude(root: &Path) -> PathBuf {
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    install_script(
        &bin.join("claude"),
        &FAKE_CLAUDE
            .replace("@LOGIN_URL@", FAKE_LOGIN_URL)
            .replace("@LOGIN_EXPIRES_AT@", &LOGIN_EXPIRES_AT.to_string()),
    );
    bin
}

/// Puts an executable script at `path` without this process ever holding a write descriptor to
/// it. Linux refuses to `exec` a file that any process has open for writing (ETXTBSY), and a
/// child that another test thread forked keeps a copy of every descriptor this process holds
/// until it execs. So the body goes to a scratch file that is never run, and a short-lived
/// `install` child, waited for before this returns, is the only process to open `path`.
pub fn install_script(path: &Path, body: &str) {
    let name = path.file_name().unwrap().to_string_lossy();
    let scratch = path.with_file_name(format!(".{name}.src"));
    fs::write(&scratch, body).unwrap();
    let status = std::process::Command::new("install")
        .args(["-m", "755"])
        .arg(&scratch)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "install {}: {status}", path.display());
    fs::remove_file(&scratch).unwrap();
}

/// The first `name` on this test's `PATH`: the shell, if it is installed.
pub fn installed(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// `bin`, then this test process's own `PATH`: what puts the fake `claude` first.
pub fn path_with(bin: &Path) -> OsString {
    let mut path = bin.as_os_str().to_owned();
    if let Some(rest) = std::env::var_os("PATH") {
        path.push(":");
        path.push(rest);
    }
    path
}

/// The login URL the fake `claude auth login` prints and hands the browser.
pub const FAKE_LOGIN_URL: &str = "https://claude.ai/oauth/authorize?code=true&client_id=fake&redirect_uri=http%3A%2F%2Flocalhost%3A54545%2Fcallback&state=fake";

/// The `/api/oauth/profile` reply for a login as `email` in `org` ("" is personal).
pub fn profile_reply(server: &MockServer, email: &str, org: &str) {
    server.on(
        "GET",
        "/api/oauth/profile",
        MockReply::Json {
            status: 200,
            body: json!({"account": {"uuid": format!("uuid-{email}-{org}"), "email": email}, "organization": {"uuid": org}}),
        },
    );
}

/// A browser stand-in at `<root>/bin/browser` that writes its arguments, NUL-separated, to the
/// file `BROWSER_OUT` names.
pub fn browser_recorder(root: &Path) -> PathBuf {
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let path = bin.join("browser");
    install_script(
        &path,
        "#!/bin/sh\nprintf '%s\\0' \"$@\" >> \"$BROWSER_OUT\"\n",
    );
    path
}

/// What `browser_recorder`'s script was given, one entry per argument; a missing file is none.
pub fn recorded(out: &Path) -> Vec<String> {
    let bytes = fs::read(out).unwrap_or_default();
    let mut parts: Vec<String> = bytes
        .split(|b| *b == 0)
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    parts.pop();
    parts
}

/// The file Keychain path of the OAuth item of the home `spelling` names (`None`: the default
/// home's unsuffixed `Claude Code-credentials`), for the account `user` is logged in as.
pub fn cc_item_file(root: &Path, spelling: Option<&str>, user: &str) -> PathBuf {
    let mut env = Env::for_test(root);
    env.user = Some(user.to_owned());
    tagteam_cc::env::set_config_dir(&mut env, spelling.map(OsString::from));
    let hex = |s: String| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    root.join("keychain").join(format!(
        "{}.{}",
        hex(keychain_service(&env, ItemKind::OAuth)),
        hex(keychain_account(&env))
    ))
}

/// One run of the fake `claude`, as it recorded itself in `FAKE_CLAUDE_OUT`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FakeCall {
    pub pid: u32,
    /// `auth` for `claude auth status`, `login` for `claude auth login`, else `session`.
    pub mode: String,
    pub ppid: u32,
    /// Its working directory, symlinks resolved.
    pub cwd: PathBuf,
    /// Its arguments, as the bytes it was given.
    pub args: Vec<OsString>,
    pub env: BTreeMap<String, String>,
    /// The session got as far as running (its record and rotation are written), or the login
    /// has written what it writes.
    pub ready: bool,
    /// The SIGHUP, SIGINT and SIGTERM it caught, by number, in order.
    pub signals: Vec<i32>,
    pub exit: Option<i32>,
}

/// Every run recorded in `out`, in the order they started; a missing file is no runs. Each
/// line is `<pid> <key> <value>`, so runs that overlap never mix. Lines are read as bytes: an
/// argument keeps its own, and every other value is read as UTF-8, lossily.
pub fn fake_claude_calls(out: &Path) -> Vec<FakeCall> {
    let bytes = fs::read(out).unwrap_or_default();
    let mut calls: Vec<FakeCall> = Vec::new();
    for line in bytes.split(|b| *b == b'\n') {
        let mut parts = line.splitn(3, |b| *b == b' ');
        let (Some(pid), Some(key)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Ok(pid) = String::from_utf8_lossy(pid).parse::<u32>() else {
            continue;
        };
        let raw = parts.next().unwrap_or(b"");
        let value = String::from_utf8_lossy(raw);
        let key = String::from_utf8_lossy(key);
        if key == "call" {
            calls.push(FakeCall {
                pid,
                mode: value.into_owned(),
                ..FakeCall::default()
            });
            continue;
        }
        let Some(call) = calls.iter_mut().rev().find(|c| c.pid == pid) else {
            continue;
        };
        match key.as_ref() {
            "ppid" => call.ppid = value.parse().unwrap_or(0),
            "cwd" => call.cwd = PathBuf::from(OsString::from_vec(raw.to_vec())),
            "arg" => call.args.push(OsString::from_vec(raw.to_vec())),
            "env" => {
                if let Some((k, v)) = value.split_once('=') {
                    call.env.insert(k.to_owned(), v.to_owned());
                }
            }
            "ready" => call.ready = true,
            "signal" => call.signals.extend(value.parse::<i32>().ok()),
            "exit" => call.exit = value.parse().ok(),
            _ => {}
        }
    }
    calls
}

/// One assistant response of a fixture transcript (token report spec §2.1): its model, its time,
/// its counts (input, output, 5-minute and 1-hour cache writes, cache reads), and whether its
/// line is final. A subagent's response often never gets a final line (spec §2.3).
#[derive(Debug, Clone, Copy)]
pub struct Turn<'a> {
    pub model: &'a str,
    pub at_ms: i64,
    pub counts: [u64; 5],
    pub final_line: bool,
}

/// A finished response of `model` at `at_ms`.
pub fn turn(model: &str, at_ms: i64, counts: [u64; 5]) -> Turn<'_> {
    Turn {
        model,
        at_ms,
        counts,
        final_line: true,
    }
}

/// `at_ms` as Claude Code stamps a transcript line: ISO 8601 UTC, to the millisecond.
pub fn cc_timestamp(at_ms: i64) -> String {
    let seconds = tagteam_core::time::format_iso8601(at_ms.div_euclid(1000));
    format!(
        "{}.{:03}Z",
        seconds.trim_end_matches('Z'),
        at_ms.rem_euclid(1000)
    )
}

/// Claude Code's transcript line for one assistant response (token report spec §2.1–2.2), with
/// `text` as its only content and `/w` as its working directory. A line that is not final is
/// a subagent's streaming snapshot: no `stop_reason`, on a sidechain.
pub fn assistant_line(
    session: &str,
    message_id: &str,
    request_id: &str,
    t: &Turn,
    text: &str,
) -> String {
    let [input, output, write_5m, write_1h, read] = t.counts;
    let stop = if t.final_line {
        json!("end_turn")
    } else {
        Value::Null
    };
    json!({
        "parentUuid": null,
        "isSidechain": !t.final_line,
        "type": "assistant",
        "requestId": request_id,
        "sessionId": session,
        "timestamp": cc_timestamp(t.at_ms),
        "cwd": "/w",
        "message": {
            "id": message_id,
            "type": "message",
            "role": "assistant",
            "model": t.model,
            "content": [{"type": "text", "text": text}],
            "stop_reason": stop,
            "usage": {
                "input_tokens": input,
                "output_tokens": output,
                "cache_creation_input_tokens": write_5m + write_1h,
                "cache_creation": {
                    "ephemeral_5m_input_tokens": write_5m,
                    "ephemeral_1h_input_tokens": write_1h,
                },
                "cache_read_input_tokens": read,
                "server_tool_use": {"web_search_requests": 0},
                "service_tier": "standard",
            },
        },
    })
    .to_string()
}

/// Appends one line per turn, each its own response with "x" as its only content, to the
/// session's transcript `<home>/.claude/projects/-w/<session>.jsonl`, where Claude Code keeps
/// it. Returns the file.
pub fn write_transcript(root: &Path, session: &str, turns: &[Turn]) -> PathBuf {
    let dir = Env::for_test(root).home.join(".claude/projects/-w");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{session}.jsonl"));
    let mut text = fs::read_to_string(&path).unwrap_or_default();
    let before = text.lines().count();
    for (i, t) in turns.iter().enumerate() {
        let n = before + i;
        let line = assistant_line(
            session,
            &format!("msg_{session}_{n}"),
            &format!("req_{session}_{n}"),
            t,
            "x",
        );
        text.push_str(&line);
        text.push('\n');
    }
    fs::write(&path, text).unwrap();
    path
}
