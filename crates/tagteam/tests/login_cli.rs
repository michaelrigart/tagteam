//! `tagteam login` through the real binary, and the fake `claude` it runs. Needs
//! `--features test-support`.
#![cfg(feature = "test-support")]

mod common;

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::{
    FAKE_LOGIN_URL, FakeCall, browser_recorder, cc_item_file, cmd, fake_claude, fake_claude_calls,
    path_with, profile_reply, recorded, short_tempdir, std_cmd, two_accounts, write_config,
};
use serde_json::{Value, json};
use tagteam_cc::ClaudeCode;
use tagteam_cc::live::Platform;
use tagteam_core::AccountId;
use tagteam_engine::store::Store;
use tagteam_engine::vault::SERVICE;
use tagteam_provider::mock_server::MockServer;
use tagteam_provider::{
    Env, FakeKeychain, FileKeychain, Identity, Keychain, LockProbe, Provider, Read, probe_lock,
};

const LONG: Duration = Duration::from_secs(20);

/// `claude auth login --claudeai --email a@x.co` from an empty environment, in `root`, with
/// `vars` set on top of the usual ones.
fn fake_login(root: &Path, dir: &Path, vars: &[(&str, &str)]) -> std::process::Output {
    let bin = fake_claude(root);
    let browser = browser_recorder(root);
    let mut c = std::process::Command::new(bin.join("claude"));
    c.env_clear()
        .args(["auth", "login", "--claudeai", "--email", "a@x.co"])
        .env("HOME", root.join("home"))
        .env("PATH", "/usr/bin:/bin")
        .env("CLAUDE_CONFIG_DIR", dir)
        .env("TAGTEAM_TEST_PLATFORM", "macos")
        .env("TAGTEAM_TEST_KEYCHAIN_DIR", root.join("keychain"))
        .env("USER", "tester")
        .env("BROWSER", &browser)
        .env("BROWSER_OUT", root.join("browser.out"))
        .env("FAKE_CLAUDE_OUT", root.join("claude.out"));
    for (k, v) in vars {
        c.env(k, v);
    }
    c.output().unwrap()
}

fn identity(env: &Env, cc: &ClaudeCode, dir: &Path) -> Read<Identity> {
    cc.profile_identity(env, dir)
}

fn credential_token(env: &Env, cc: &ClaudeCode, dir: &Path) -> Option<String> {
    let spelling = dir.to_str().unwrap();
    let c = cc.read_profile_credential(env, dir, spelling).present()?;
    let v: serde_json::Value = serde_json::from_slice(c.bytes()).unwrap();
    Some(
        v["claudeAiOauth"]["refreshToken"]
            .as_str()
            .unwrap()
            .to_owned(),
    )
}

#[test]
fn the_fake_claude_logs_in_where_claude_code_would() {
    let d = short_tempdir();
    let root = d.path();
    let dir = root.join("cfg");
    let kc = root.join("keychain");
    let cc = ClaudeCode::new(Arc::new(FileKeychain::new(&kc)), Platform::MacOs);
    let env = Env::for_test(root);

    let out = fake_login(root, &dir, &[]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains(&format!("Opening the browser to log in: {FAKE_LOGIN_URL}")),
        "{out:?}"
    );
    let Read::Present(id) = identity(&env, &cc, &dir) else {
        panic!("no identity");
    };
    assert_eq!(id.email.as_deref(), Some("a@x.co"));
    assert_eq!(id.account_uuid.as_deref(), Some("uuid-a@x.co-"));
    assert_eq!(
        credential_token(&env, &cc, &dir).as_deref(),
        Some("rt-login")
    );
    assert_eq!(recorded(&root.join("browser.out")), [FAKE_LOGIN_URL]);
    let calls = fake_claude_calls(&root.join("claude.out"));
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].mode, "login");
    assert!(calls[0].ready);
    assert_eq!(calls[0].exit, Some(0));
}

#[test]
fn the_fake_login_follows_its_variables() {
    let d = short_tempdir();
    let root = d.path();
    let dir = root.join("cfg");
    let cc = ClaudeCode::new(
        Arc::new(FileKeychain::new(root.join("keychain"))),
        Platform::MacOs,
    );
    let env = Env::for_test(root);
    let item = cc_item_file(root, dir.to_str(), "tester");

    let out = fake_login(root, &dir, &[("TAGTEAM_TEST_PLATFORM", "linux")]);
    assert!(out.status.success(), "{out:?}");
    let file = dir.join(".credentials.json");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let linux = ClaudeCode::new(
        Arc::new(FileKeychain::new(root.join("keychain"))),
        Platform::Linux,
    );
    assert_eq!(
        credential_token(&env, &linux, &dir).as_deref(),
        Some("rt-login")
    );
    assert!(!item.exists(), "no Keychain item on Linux");
    assert!(
        fs::read_dir(root.join("keychain"))
            .map(|mut d| d.next().is_none())
            .unwrap_or(true),
        "nothing in the Keychain on Linux"
    );
    fs::remove_dir_all(&dir).unwrap();

    let out = fake_login(root, &dir, &[("FAKE_CLAUDE_LOGIN_WRITE", "none")]);
    assert!(out.status.success(), "{out:?}");
    assert!(!dir.join(".credentials.json").exists());
    assert!(!dir.join(".claude.json").exists());
    assert!(!item.exists());

    let out = fake_login(root, &dir, &[("FAKE_CLAUDE_EXIT", "3")]);
    assert_eq!(out.status.code(), Some(3));
    fs::remove_dir_all(&dir).unwrap();
    fs::remove_file(&item).unwrap();

    let out = fake_login(root, &dir, &[("FAKE_CLAUDE_LOGIN_EMAIL", "c@x.co")]);
    assert!(out.status.success(), "{out:?}");
    let Read::Present(id) = identity(&env, &cc, &dir) else {
        panic!("no identity");
    };
    assert_eq!(id.email.as_deref(), Some("c@x.co"));
}

#[test]
fn the_fake_login_names_its_item_by_the_passwd_name_without_a_user() {
    let d = short_tempdir();
    let root = d.path();
    let dir = root.join("cfg");
    let cc = ClaudeCode::new(
        Arc::new(FileKeychain::new(root.join("keychain"))),
        Platform::MacOs,
    );
    let mut env = Env::for_test(root);
    env.user = None;
    for user in [None, Some("")] {
        let vars: Vec<(&str, &str)> = user.map(|u| ("USER", u)).into_iter().collect();
        let bin = fake_claude(root);
        let mut c = std::process::Command::new(bin.join("claude"));
        c.env_clear()
            .args(["auth", "login", "--claudeai", "--email", "a@x.co"])
            .env("HOME", root.join("home"))
            .env("PATH", "/usr/bin:/bin")
            .env("CLAUDE_CONFIG_DIR", &dir)
            .env("TAGTEAM_TEST_PLATFORM", "macos")
            .env("TAGTEAM_TEST_KEYCHAIN_DIR", root.join("keychain"));
        for (k, v) in vars {
            c.env(k, v);
        }
        assert!(c.output().unwrap().status.success());
        assert_eq!(
            credential_token(&env, &cc, &dir).as_deref(),
            Some("rt-login")
        );
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(root.join("keychain")).unwrap();
    }
}

/// `a@x.co` at position 1 and `b@x.co` live at 2, the fake `claude` first on `PATH`, and
/// `browser_recorder` beside it.
struct Home {
    dir: tempfile::TempDir,
    a: String,
    b: String,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = two_accounts(dir.path());
        fake_claude(dir.path());
        browser_recorder(dir.path());
        Home { dir, a, b }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn out(&self) -> PathBuf {
        self.root().join("claude.out")
    }

    fn browser_out(&self) -> PathBuf {
        self.root().join("browser.out")
    }

    fn rec(&self) -> String {
        self.root().join("bin/browser").to_str().unwrap().to_owned()
    }

    fn login_root(&self) -> PathBuf {
        Env::for_test(self.root()).data_dir().join("login")
    }

    /// The binary with the fake `claude` first on `PATH`, the profile endpoint at `server`, and
    /// the fake's login as `email`.
    fn tagteam(&self, server: &MockServer, email: &str) -> Command {
        let mut c = std_cmd(self.root());
        c.env("PATH", path_with(&self.root().join("bin")))
            .env("FAKE_CLAUDE_OUT", self.out())
            .env("FAKE_CLAUDE_LOGIN_EMAIL", email)
            .env("BROWSER_OUT", self.browser_out())
            .env("TAGTEAM_TEST_API_BASE", server.base_url());
        c
    }

    /// `tagteam <args>`, the browser logging in as `email`.
    fn run(&self, email: &str, args: &[&str], vars: &[(&str, &str)]) -> Output {
        let server = MockServer::start();
        profile_reply(&server, email, "");
        let mut c = self.tagteam(&server, email);
        c.args(args);
        for (k, v) in vars {
            c.env(k, v);
        }
        c.output().unwrap()
    }

    fn calls(&self) -> Vec<FakeCall> {
        fake_claude_calls(&self.out())
    }

    fn store(&self) -> Store {
        Store::open_existing(&Env::for_test(self.root()).data_dir().join("tagteam.db"))
            .unwrap()
            .unwrap()
    }

    fn vault_rt(&self, id: &str) -> String {
        let bytes = FileKeychain::new(self.root().join("keychain"))
            .find(SERVICE, id)
            .present()
            .expect("a vault generation");
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        v["claudeAiOauth"]["refreshToken"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn list(&self) -> Value {
        let out = cmd(self.root()).args(["list", "--json"]).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn login_dirs(&self) -> usize {
        fs::read_dir(self.login_root()).map_or(0, Iterator::count)
    }

    /// `login 1 --json`, its child held until `hold` exists, started and waited for until the
    /// child has logged in: tagteam, and the fake's record of that call.
    fn start_held_login(
        &self,
        server: &MockServer,
        hold: &Path,
    ) -> (std::process::Child, FakeCall) {
        let mut child = self
            .tagteam(server, "a@x.co")
            .args(["login", "1", "--json"])
            .env("FAKE_CLAUDE_HOLD", hold)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + LONG;
        let call = loop {
            if let Some(call) = self.calls().into_iter().find(|c| c.ready) {
                break call;
            }
            assert!(child.try_wait().unwrap().is_none(), "tagteam ended early");
            assert!(Instant::now() < deadline, "the login never got ready");
            thread::sleep(Duration::from_millis(10));
        };
        (child, call)
    }
}

fn quarantine(root: &Path, id: &str) {
    Store::open_existing(&Env::for_test(root).data_dir().join("tagteam.db"))
        .unwrap()
        .unwrap()
        .set_quarantine(&AccountId::from_string(id), "invalid_grant", "sha256:0", 1)
        .unwrap();
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn error_kind(out: &Output) -> String {
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    v["error"]["type"].as_str().unwrap().to_owned()
}

#[test]
fn login_n_replaces_the_login_in_place_and_leaves_the_live_store_alone() {
    let h = Home::new();
    quarantine(h.root(), &h.a);
    let claude_json = h.root().join("home/.claude.json");
    let item = cc_item_file(h.root(), None, "tester");
    let before = (fs::read(&claude_json).unwrap(), fs::read(&item).unwrap());

    for (n, email, id, rt) in [(1, "a@x.co", &h.a, "rt-a2"), (2, "b@x.co", &h.b, "rt-b2")] {
        let out = h.run(
            email,
            &["login", &n.to_string()],
            &[("FAKE_CLAUDE_LOGIN_RT", rt)],
        );
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(
            stdout(&out).contains(&format!("Logged in {email} at position {n}.\n")),
            "{}",
            stdout(&out)
        );
        assert_eq!(h.vault_rt(id), rt);
    }
    assert_ne!(h.list()["accounts"][0]["usageStatus"], "relogin_required");
    let last = h.store().events().unwrap().pop().unwrap();
    assert_eq!((last.kind.as_str(), last.source.as_str()), ("login", "cli"));
    assert_eq!(
        (fs::read(&claude_json).unwrap(), fs::read(&item).unwrap()),
        before,
        "the live login is untouched"
    );

    let server = MockServer::start();
    profile_reply(&server, "b@x.co", "");
    let mut sh = Command::new("/bin/sh");
    sh.env_clear();
    let tagteam = h.tagteam(&server, "b@x.co");
    for (k, v) in tagteam.get_envs() {
        if let Some(v) = v {
            sh.env(k, v);
        }
    }
    let out = sh
        .args(["-c", "exec \"$0\" login 2 2>&1"])
        .arg(assert_cmd::cargo::cargo_bin("tagteam"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stdout(&out));
    let text = stdout(&out);
    let (result, warning) = (text.find("Logged in"), text.find("warning:"));
    assert!(
        result.is_some() && warning.is_some() && result < warning,
        "the result comes before the warning: {text}"
    );
}

#[test]
fn the_printed_login_remedy_renews_that_account() {
    let h = Home::new();
    FileKeychain::new(h.root().join("keychain"))
        .delete(SERVICE, &h.a)
        .unwrap();
    let out = cmd(h.root()).args(["switch", "1"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let text = stderr(&out);
    let remedy = text
        .trim_end()
        .strip_suffix('`')
        .and_then(|t| t.rsplit_once('`'))
        .map(|(_, command)| command)
        .unwrap_or_else(|| panic!("no command named: {text}"));
    let words: Vec<&str> = remedy.split(' ').collect();
    assert_eq!(words, ["tagteam", "login", "1"], "{text}");
    let before = h.list()["accounts"].as_array().unwrap().len();

    let out = h.run("a@x.co", &words[1..], &[("FAKE_CLAUDE_LOGIN_RT", "rt-a2")]);

    assert!(out.status.success(), "{}", stderr(&out));
    let list = h.list();
    assert_eq!(list["accounts"].as_array().unwrap().len(), before);
    assert_eq!(list["accounts"][0]["id"], json!(h.a));
    assert_eq!(list["accounts"][0]["position"], json!(1));
    assert_eq!(h.vault_rt(&h.a), "rt-a2");
}

#[test]
fn the_child_runs_auth_login_for_the_stored_email_in_a_login_home() {
    let h = Home::new();
    let cc = ClaudeCode::new(Arc::new(FakeKeychain::new()), Platform::MacOs);
    let mut scrubbed: Vec<OsString> = cc.session_env("/unused").remove;
    scrubbed.push("CLAUDE_CODE_TEST_FILE_DESCRIPTOR".into());
    assert!(scrubbed.len() > 2, "{scrubbed:?}");

    let server = MockServer::start();
    profile_reply(&server, "a@x.co", "");
    let mut c = h.tagteam(&server, "a@x.co");
    for name in &scrubbed {
        c.env(name, h.root().join("home/.claude"));
    }
    let out = c.args(["login", "1"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    let calls = h.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let call = &calls[0];
    assert_eq!(call.mode, "login");
    assert_eq!(
        call.args,
        ["auth", "login", "--claudeai", "--email", "a@x.co"].map(OsString::from)
    );
    let login_root = fs::canonicalize(Env::for_test(h.root()).data_dir())
        .unwrap()
        .join("login");
    let config = call.env.get("CLAUDE_CONFIG_DIR").expect("a config home");
    assert!(
        Path::new(config).starts_with(&login_root),
        "{config} is under {}",
        login_root.display()
    );
    for name in &scrubbed {
        let name = name.to_str().unwrap();
        assert!(!call.env.contains_key(name), "{name} reached the child");
    }
}

#[test]
fn login_without_an_account_stores_whichever_account_the_browser_logs_in_as() {
    let h = Home::new();
    let object = |out: &Output| -> Value {
        assert!(out.status.success(), "{}", stderr(out));
        serde_json::from_slice(&out.stdout).unwrap()
    };

    let out = h.run("c@x.co", &["login", "--email", "c@x.co"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("Added c@x.co at position 3.\n"),
        "{}",
        stdout(&out)
    );

    let v = object(&h.run("d@x.co", &["login", "--alias", "dee", "--json"], &[]));
    assert_eq!(v["account"]["email"], "d@x.co");
    assert_eq!(v["account"]["alias"], "dee");
    assert_eq!(v["created"], true);

    let out = h.run("a@x.co", &["login"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("Logged in a@x.co at position 1.\n"),
        "{}",
        stdout(&out)
    );
    let v = object(&h.run("a@x.co", &["login", "--json"], &[]));
    assert_eq!(
        (v["account"]["number"].as_u64(), &v["created"]),
        (Some(1), &json!(false))
    );

    let out = h.run("f@x.co", &["login"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("Added f@x.co at position 5.\n"),
        "{}",
        stdout(&out)
    );

    let v = object(&h.run(
        "e@x.co",
        &["login", "--position", "2", "--yes", "--json"],
        &[],
    ));
    assert_eq!(
        (v["account"]["email"].as_str(), &v["created"]),
        (Some("e@x.co"), &json!(true))
    );
    let listed = h.list().to_string();
    assert!(
        !listed.contains("b@x.co") && listed.contains("e@x.co"),
        "{listed}"
    );

    let calls = h.calls().len();
    let out = h.run("g@x.co", &["login", "--position", "1", "--json"], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(error_kind(&out), "needs-confirmation");
    assert_eq!(h.calls().len(), calls, "no browser opened");
}

#[test]
fn login_refuses_flags_beside_an_account_and_an_api_key_account() {
    let h = Home::new();
    for flags in [
        &["--email", "x@x.co"][..],
        &["--alias", "work"],
        &["--position", "2"],
        &["--yes"],
    ] {
        let out = h.run("a@x.co", &[&["login", "1"], flags].concat(), &[]);
        assert_eq!(out.status.code(), Some(2), "{flags:?}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("cannot be used with"),
            "{flags:?}: {}",
            stderr(&out)
        );
    }
    assert!(h.calls().is_empty(), "no browser opened");

    cmd(h.root())
        .args(["add-token", "sk-ant-api03-key"])
        .assert()
        .success();
    let out = h.run("a@x.co", &["login", "3", "--json"], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(error_kind(&out), "api-key-account");
    assert!(h.calls().is_empty(), "no browser opened");
}

#[test]
fn json_prints_one_object_and_the_child_s_output_goes_to_stderr() {
    let h = Home::new();
    let out = h.run("a@x.co", &["login", "1", "--json"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let v: Value = serde_json::from_slice(&out.stdout).expect("stdout is one object");
    assert_eq!(
        (&v["schemaVersion"], &v["ok"], &v["created"]),
        (&json!(1), &json!(true), &json!(false))
    );
    assert_eq!(v["account"]["email"], "a@x.co");
    assert!(
        stderr(&out).contains("Opening the browser to log in:"),
        "{}",
        stderr(&out)
    );
    assert!(!stdout(&out).contains("Opening the browser"));
}

#[test]
fn the_browser_entry_that_applies_reaches_the_child() {
    let h = Home::new();
    let rec = h.rec();
    cmd(h.root())
        .args(["alias", "1", "work"])
        .assert()
        .success();
    write_config(
        h.root(),
        &format!(
            "[provider.claude-code.login]\nbrowser = [\"{rec}\", \"default\"]\n\
             [provider.claude-code.login.browsers]\n\"work\" = [\"{rec}\", \"alias entry\"]\n\
             \"b@x.co\" = [\"{rec}\", \"email entry\"]\n"
        ),
    );
    let launcher = |call: &FakeCall| -> PathBuf {
        let browser = PathBuf::from(call.env.get("BROWSER").expect("BROWSER is set"));
        assert_eq!(browser.file_name().unwrap(), "open-url");
        assert_eq!(browser.parent().unwrap().parent().unwrap(), h.login_root());
        browser
    };
    let recorded_after = |before: usize| recorded(&h.browser_out())[before..].to_vec();

    let out = h.run("a@x.co", &["login", "1"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(recorded_after(0), ["alias entry", FAKE_LOGIN_URL]);
    launcher(&h.calls()[0]);

    let out = h.run("b@x.co", &["login", "2"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(recorded_after(2), ["email entry", FAKE_LOGIN_URL]);

    let out = h.run("c@x.co", &["login", "--email", "c@x.co"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(recorded_after(4), ["default", FAKE_LOGIN_URL]);

    fs::remove_file(Env::for_test(h.root()).config_dir().join("config.toml")).unwrap();
    let out = h.run("a@x.co", &["login", "1"], &[("BROWSER", &rec)]);
    assert!(out.status.success(), "{}", stderr(&out));
    let call = h.calls().pop().unwrap();
    assert_eq!(call.env.get("BROWSER"), Some(&rec));
    assert_eq!(recorded_after(6), [FAKE_LOGIN_URL]);
}

#[test]
fn a_signal_during_the_child_cleans_up_and_exits_with_its_code() {
    let h = Home::new();
    let hold = h.root().join("hold");
    let _release = Release(hold.clone());
    let server = MockServer::start();
    profile_reply(&server, "a@x.co", "");
    let (mut child, call) = h.start_held_login(&server, &hold);
    let spelling = call.env.get("CLAUDE_CONFIG_DIR").unwrap().clone();
    let item = cc_item_file(h.root(), Some(&spelling), "tester");
    assert!(item.exists(), "the login wrote its item");

    // SAFETY: kill(2) reads no memory of ours; the pid is a child this test has not reaped.
    assert_eq!(
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) },
        0
    );
    let deadline = Instant::now() + LONG;
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "tagteam outlived its signal");
        thread::sleep(Duration::from_millis(10));
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(128 + libc::SIGTERM),
        "{}",
        stderr(&out)
    );
    assert_eq!(error_kind(&out), "interrupted");
    assert_eq!(h.vault_rt(&h.a), "rt-a");
    assert_eq!(h.login_dirs(), 0);
    assert!(!item.exists(), "the home's item is gone");
}

#[test]
fn a_login_whose_tagteam_was_killed_is_left_until_its_child_exits() {
    let h = Home::new();
    let hold = h.root().join("hold");
    let _release = Release(hold.clone());
    let server = MockServer::start();
    profile_reply(&server, "a@x.co", "");
    let (mut child, call) = h.start_held_login(&server, &hold);
    let spelling = call.env.get("CLAUDE_CONFIG_DIR").unwrap().clone();
    let name = Path::new(&spelling).parent().unwrap().file_name().unwrap();
    let first = h.login_root().join(name);
    let item = cc_item_file(h.root(), Some(&spelling), "tester");
    assert!(item.exists() && first.is_dir());

    // SAFETY: kill(2) reads no memory of ours; the pid is a child this test has not reaped.
    assert_eq!(
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGKILL) },
        0
    );
    child.wait().unwrap();

    let out = h.run("a@x.co", &["purge", "--yes", "--json"], &[]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert_eq!(error_kind(&out), "login-running");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains(first.to_str().unwrap()),
        "{v}"
    );
    assert_eq!(h.vault_rt(&h.a), "rt-a", "the purge deleted nothing");

    let out = h.run("b@x.co", &["login", "2"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        first.is_dir() && item.exists(),
        "the sweep left a running login"
    );

    fs::write(&hold, b"").unwrap();
    let deadline = Instant::now() + LONG;
    while probe_lock(&first.join("lock")).unwrap() != LockProbe::Free {
        assert!(
            Instant::now() < deadline,
            "the child never let go of its lock"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let out = h.run("b@x.co", &["login", "2"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!first.exists(), "the next login removed it");
    assert!(!item.exists(), "and its item");
}

#[test]
fn a_child_that_exits_non_zero_stores_nothing_and_its_code_picks_the_error() {
    let h = Home::new();
    for (code, exit, kind) in [("130", 130, "interrupted"), ("1", 1, "login-failed")] {
        let out = h.run(
            "a@x.co",
            &["login", "1", "--json"],
            &[
                ("FAKE_CLAUDE_EXIT", code),
                ("FAKE_CLAUDE_LOGIN_RT", "rt-new"),
            ],
        );
        assert_eq!(out.status.code(), Some(exit), "{code}: {}", stderr(&out));
        assert_eq!(error_kind(&out), kind, "{code}");
        assert_eq!(h.vault_rt(&h.a), "rt-a", "{code}");
        assert_eq!(h.login_dirs(), 0, "{code}");
    }
}

#[test]
fn a_browser_warning_is_shown_once() {
    let h = Home::new();
    write_config(
        h.root(),
        "[provider.claude-code.login.browsers]\n\"b@x.co\" = \"not an array\"\n",
    );
    let out = h.run("a@x.co", &["login", "1"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let entry = "provider.claude-code.login.browsers.\"b@x.co\"";
    assert_eq!(stderr(&out).matches(entry).count(), 1, "{}", stderr(&out));

    let leftover = h.login_root().join("leftover-dir");
    fs::create_dir_all(&leftover).unwrap();
    fs::write(leftover.join("record"), "{").unwrap();
    let out = h.run("a@x.co", &["login", "1"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stderr(&out).matches("leftover-dir").count(),
        1,
        "{}",
        stderr(&out)
    );
}

#[test]
fn the_log_names_the_account_by_position_and_id_only() {
    let h = Home::new();
    let rec = h.rec();
    cmd(h.root())
        .args(["alias", "1", "work"])
        .assert()
        .success();
    write_config(
        h.root(),
        &format!(
            "[provider.claude-code.login.browsers]\n\"work\" = [\"{rec}\", \"alias entry\"]\n"
        ),
    );
    let out = h.run("a@x.co", &["login", "1"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let log = fs::read_to_string(Env::for_test(h.root()).log_file()).unwrap();
    let line = log
        .lines()
        .find(|l| l.contains("logged in an account"))
        .unwrap_or_else(|| panic!("no login line: {log}"));
    assert!(line.contains("position=1") && line.contains(&h.a), "{line}");
    for secret in ["a@x.co", "oauth/authorize", "alias entry"] {
        assert!(!log.contains(secret), "the log holds {secret}: {log}");
    }
}

/// Creates the hold file when dropped, so a failing test never leaves a fake `claude` running
/// out its 30 s.
struct Release(PathBuf);

impl Drop for Release {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, b"");
    }
}
