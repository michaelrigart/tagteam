//! `tagteam doctor` through the binary (§13.6): its shapes, its exit codes, and B.67 — it
//! itself writes nothing, creates nothing and asks nothing, over SSH-like conditions included
//! (Review Focus 4). The `claude` it runs may make Claude Code's own start-up writes (Appendix
//! A.7); these tests run with no `claude` on `PATH`.
#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};
use tagteam_core::AccountId;
use tagteam_engine::service::{ServiceKind, render_unit};
use tagteam_engine::vault::SERVICE;
use tagteam_provider::{Env, FileKeychain, Keychain, ProfileMarker, profile_path};

/// `doctor` in the fixture, with `args`, stdin closed and no `claude` on `PATH`: the test
/// runner's own `PATH` may hold the real one, which no test runs (§15.1).
fn doctor(root: &Path, args: &[&str]) -> Output {
    std_cmd(root)
        .env("PATH", root.join("no-bin"))
        .arg("doctor")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// `found` (status, message) rows hold the `expected` statuses in order, each message naming its tokens.
fn assert_rows(found: &[(String, String)], expected: &[(&str, &[&str])]) {
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for ((status, message), (want, tokens)) in found.iter().zip(expected) {
        assert_eq!(status, want, "{found:?}");
        for token in *tokens {
            assert!(message.contains(token), "{token}: {message}");
        }
    }
}

fn report(root: &Path) -> (Value, i32) {
    let out = doctor(root, &["--json"]);
    let v: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)));
    (v, out.status.code().unwrap())
}

/// The checks with `id`.
fn with_id<'v>(v: &'v Value, id: &str) -> Vec<&'v Value> {
    v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["id"] == id)
        .collect()
}

fn status_of(v: &Value, id: &str) -> String {
    let all = with_id(v, id);
    assert_eq!(all.len(), 1, "{id}: {v:#}");
    all[0]["status"].as_str().unwrap().to_owned()
}

/// Every entry under `root` with its mode and a file's bytes; a `-shm` file without them
/// (Decision 3: it is SQLite's shared-memory index, which every reader updates).
fn tree(root: &Path) -> BTreeMap<PathBuf, (u32, Option<Vec<u8>>)> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, (u32, Option<Vec<u8>>)>) {
        let Ok(listing) = fs::read_dir(dir) else {
            return;
        };
        for entry in listing {
            let path = entry.unwrap().path();
            let m = fs::symlink_metadata(&path).unwrap();
            let mode = m.permissions().mode();
            if m.file_type().is_symlink() {
                let t = fs::read_link(&path).unwrap();
                out.insert(path, (mode, Some(t.into_os_string().into_encoded_bytes())));
            } else if m.is_dir() {
                out.insert(path.clone(), (mode, None));
                walk(&path, out);
            } else if path.to_string_lossy().ends_with("-shm") {
                out.insert(path, (mode, None));
            } else {
                out.insert(path.clone(), (mode, Some(fs::read(&path).unwrap())));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

/// The paths `after` adds, drops or changes against `before`.
fn changed(
    before: &BTreeMap<PathBuf, (u32, Option<Vec<u8>>)>,
    after: &BTreeMap<PathBuf, (u32, Option<Vec<u8>>)>,
) -> Vec<PathBuf> {
    let paths: std::collections::BTreeSet<&PathBuf> = before.keys().chain(after.keys()).collect();
    paths
        .into_iter()
        .filter(|p| before.get(*p) != after.get(*p))
        .cloned()
        .collect()
}

#[test]
fn over_ssh_with_no_store_and_no_claude_doctor_answers_at_once_and_creates_nothing() {
    // Review Focus 4: the login keychain locked (the file keychain's lock flag), no store, and
    // no `claude` on PATH.
    let d = tempfile::tempdir().unwrap();
    fs::create_dir_all(d.path().join("keychain")).unwrap();
    fs::write(d.path().join("keychain/LOCKED"), "").unwrap();
    let before = tree(d.path());
    let started = Instant::now();
    let out = doctor(d.path(), &["--json"]);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(changed(&before, &tree(d.path())), Vec::<PathBuf>::new());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("Unlock it now?"),
        "doctor asks nothing: {stderr}"
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status_of(&v, "store.present"), "info");
    assert_eq!(status_of(&v, "cc.keychain"), "warn");
    assert_eq!(status_of(&v, "cc.binary"), "warn");
    assert_eq!(out.status.code(), Some(0), "nothing fails: {v:#}");

    let human = doctor(d.path(), &[]);
    assert_eq!(
        changed(&before, &tree(d.path())),
        Vec::<PathBuf>::new(),
        "the human form writes nothing either"
    );
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("· tagteam has no state yet"), "{text}");
    assert!(text.contains("! the login keychain is locked"), "{text}");
    assert!(
        text.contains("    fix: `security unlock-keychain ~/Library/Keychains/login.keychain-db`"),
        "{text}"
    );
    assert!(text.lines().last().unwrap().ends_with(" fail"), "{text}");
}

#[test]
fn the_json_shape_of_a_fixture_with_two_accounts() {
    let d = tempfile::tempdir().unwrap();
    two_fresh_accounts(d.path());
    let (v, code) = report(d.path());
    assert_eq!(code, 0);
    let top: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(top, ["schemaVersion", "ok", "checks"]);
    assert_eq!(v["schemaVersion"], json!(1));
    assert_eq!(v["ok"], json!(true));
    let root = d.path().display().to_string();
    let shape: Vec<Value> = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let keys: Vec<&str> = c.as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(keys, ["id", "provider", "status", "message", "fix"], "{c}");
            assert!(!c["message"].as_str().unwrap().is_empty(), "{c}");
            json!({
                "id": c["id"],
                "provider": c["provider"],
                "status": c["status"],
                "fix": c["fix"].as_str().map(|f| f.replace(&root, "<root>")),
            })
        })
        .collect();
    let own =
        |id: &str, status: &str| json!({"id": id, "provider": null, "status": status, "fix": null});
    let cc = |id: &str, status: &str| json!({"id": id, "provider": "claude-code", "status": status, "fix": null});
    assert_eq!(
        shape,
        vec![
            own("store.integrity", "ok"),
            own("store.schema", "ok"),
            own("store.mode", "ok"),
            own("settings.file", "ok"),
            own("log.file", "info"),
            own("log.writable", "ok"),
            own("daemon.running", "info"),
            own("daemon.service", "info"),
            own("daemon.socket", "ok"),
            own("store.temp-files", "ok"),
            cc("accounts.vault", "ok"),
            cc("usage.state", "ok"),
            cc("switch.interrupted", "ok"),
            cc("auto.engine", "ok"),
            cc("sessions.unknown-entries", "ok"),
            json!({"id": "cc.binary", "provider": "claude-code", "status": "warn",
                "fix": "install Claude Code, or add its directory to PATH"}),
            cc("cc.paths", "info"),
            cc("cc.keychain", "ok"),
            cc("cc.keychain-account", "ok"),
            cc("cc.env", "ok"),
            json!({"id": "cc.env.account-dialog", "provider": "claude-code", "status": "info",
                "fix": "set CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG=1 in the shell that starts `claude`, or add \"CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG\": \"1\" (a string) under \"env\" in <root>/home/.claude/settings.json"}),
            cc("cc.locks", "ok"),
        ]
    );
}

#[test]
fn the_exported_account_dialog_switch_reaches_the_check() {
    let d = tempfile::tempdir().unwrap();
    two_fresh_accounts(d.path());
    let out = std_cmd(d.path())
        .env("PATH", d.path().join("no-bin"))
        .env("CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG", "1")
        .args(["doctor", "--json"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(with_id(&v, "cc.env").len() == 1, "{v}");
    assert!(with_id(&v, "cc.env.account-dialog").is_empty(), "{v}");
}

#[test]
fn doctor_exits_1_when_a_check_fails_and_names_the_fix_beneath_it() {
    let d = tempfile::tempdir().unwrap();
    let (a, _) = two_fresh_accounts(d.path());
    FileKeychain::new(d.path().join("keychain"))
        .delete(SERVICE, &a)
        .unwrap();
    let (v, code) = report(d.path());
    assert_eq!(code, 1);
    assert_eq!(v["ok"], json!(false));
    assert_eq!(status_of(&v, "accounts.vault"), "fail");
    let out = doctor(d.path(), &[]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("✗ account 1 has no vault entry")
            && text.contains("    fix: `tagteam remove 1` finishes deleting it"),
        "{text}"
    );
}

#[test]
fn doctor_over_a_full_fixture_home_leaves_every_byte_as_it_was() {
    let d = tempfile::tempdir().unwrap();
    let (a, b) = two_fresh_accounts(d.path());
    let env = Env::for_test(d.path());
    let data = env.data_dir();
    // A profile, a pending rescue, a displaced file, an engine record, a temp file, settings.
    let profile = profile_path(&env, &AccountId::from_string(&b));
    ProfileMarker {
        provider: tagteam_core::ProviderId::new("claude-code"),
        account_id: AccountId::from_string(&b),
        config_dir: profile.display().to_string(),
        outer: json!({"CLAUDE_CONFIG_DIR": null, "CLAUDE_SECURESTORAGE_CONFIG_DIR": null}),
    }
    .write(&profile)
    .unwrap();
    fs::create_dir_all(data.join("rescue")).unwrap();
    fs::write(data.join(format!("rescue/{a}-0-0123456789ab.json")), "{}").unwrap();
    fs::create_dir_all(data.join("displaced")).unwrap();
    fs::write(
        data.join("displaced/1790000000-0123456789ab-aaaaaa.json"),
        "x",
    )
    .unwrap();
    fs::create_dir_all(data.join("locks")).unwrap();
    fs::write(
        data.join("locks/autoswitch-claude-code.lock"),
        "{\"pid\":1,\"start\":1}\n",
    )
    .unwrap();
    fs::write(data.join(".tagteam.db.tagteam-4242-0a1b2c3d"), "s").unwrap();
    fs::create_dir_all(env.config_dir()).unwrap();
    fs::write(env.config_dir().join("config.toml"), "bogus = 1\n").unwrap();
    // D10: the daemon's lock record, a socket file it left, and its launchd agent, whose
    // program is gone.
    fs::write(
        data.join("locks/daemon.lock"),
        "{\"pid\":1,\"start\":1,\"version\":\"0\"}\n",
    )
    .unwrap();
    fs::write(data.join("daemon.sock"), "").unwrap();
    let agent = env
        .home
        .join("Library/LaunchAgents/io.github.michaelrigart.tagteam.plist");
    fs::create_dir_all(agent.parent().unwrap()).unwrap();
    fs::write(
        &agent,
        render_unit(ServiceKind::Launchd, Path::new("/opt/tagteam"), &[]).unwrap(),
    )
    .unwrap();
    let before = tree(d.path());
    for args in [&[][..], &["--json"], &["--json", "--online"]] {
        doctor(d.path(), args);
        assert_eq!(
            changed(&before, &tree(d.path())),
            Vec::<PathBuf>::new(),
            "{args:?}"
        );
    }
}

#[test]
fn doctor_runs_inside_a_run_shell_and_refuses_under_an_unreadable_marker() {
    let d = tempfile::tempdir().unwrap();
    let (a, _) = two_fresh_accounts(d.path());
    let env = Env::for_test(d.path());
    let profile = profile_path(&env, &AccountId::from_string(&a));
    ProfileMarker {
        provider: tagteam_core::ProviderId::new("claude-code"),
        account_id: AccountId::from_string(&a),
        config_dir: profile.display().to_string(),
        outer: json!({"CLAUDE_CONFIG_DIR": null, "CLAUDE_SECURESTORAGE_CONFIG_DIR": null}),
    }
    .write(&profile)
    .unwrap();
    let inside = std_cmd(d.path())
        .env("PATH", d.path().join("no-bin"))
        .env("CLAUDE_CONFIG_DIR", &profile)
        .args(["doctor", "--json"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        inside.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&inside.stdout)
    );
    let v: Value = serde_json::from_slice(&inside.stdout).unwrap();
    let paths = &with_id(&v, "cc.paths")[0]["message"];
    assert!(
        paths.as_str().unwrap().contains("/home/.claude,"),
        "the outer home's paths (§12.8): {paths}"
    );

    fs::write(profile.join(".tagteam-profile.json"), "not json").unwrap();
    let refused = std_cmd(d.path())
        .env("PATH", d.path().join("no-bin"))
        .env("CLAUDE_CONFIG_DIR", &profile)
        .args(["doctor", "--json"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(v["error"]["type"], json!("run-shell-unreadable"));
}

#[test]
fn the_daemon_s_checks_on_each_platform() {
    // D10 through the binary, on a machine with no daemon: the three checks, as JSON, with the
    // platform the test-support override names. `daemon.notify` waits for a daemon or a unit
    // (Review m1), so a machine that does not use the daemon carries no warning for it.
    for (platform, noun, unit) in [
        (
            "macos",
            "launchd agent",
            "home/Library/LaunchAgents/io.github.michaelrigart.tagteam.plist",
        ),
        (
            "linux",
            "systemd user unit",
            "home/.config/systemd/user/tagteam.service",
        ),
    ] {
        let d = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            std_cmd(d.path())
                .env("TAGTEAM_TEST_PLATFORM", platform)
                .env("PATH", d.path().join("no-bin"))
                .args(args)
                .stdin(Stdio::null())
                .output()
                .unwrap()
        };
        let v: Value = serde_json::from_slice(&run(&["doctor", "--json"]).stdout).unwrap();
        let (daemon, messages): (Vec<Value>, Vec<String>) = v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["id"].as_str().unwrap().starts_with("daemon."))
            .map(|c| {
                (
                    json!({"id": c["id"], "status": c["status"], "message": null, "fix": c["fix"]}),
                    c["message"].as_str().unwrap().to_owned(),
                )
            })
            .unzip();
        assert_eq!(
            daemon,
            vec![
                json!({"id": "daemon.running", "status": "info", "message": null, "fix": null}),
                json!({"id": "daemon.service", "status": "info", "message": null, "fix": null}),
                json!({"id": "daemon.socket", "status": "ok", "message": null, "fix": null}),
            ],
            "{platform}"
        );
        assert!(messages.iter().all(|m| !m.is_empty()), "{messages:?}");
        for token in [noun, &d.path().join(unit).display().to_string()] {
            assert!(
                messages[1].contains(token),
                "{platform}: {token}: {messages:?}"
            );
        }
        let human = String::from_utf8_lossy(&run(&["doctor"]).stdout).into_owned();
        assert!(
            human.contains(&format!("· {}\n", messages[0])),
            "{platform}: {human}"
        );
    }

    // A unit recording another data directory: a warning naming the variable, beside the
    // one for a launchctl that is not on PATH. Doctor still exits 0. Run with the data
    // directory the unit records, nothing differs. The data directory is short, so the
    // socket's length, judged once a unit is installed, passes.
    let d = tempfile::tempdir().unwrap();
    let short = short_tempdir();
    let data = short.path().join("d");
    let agent = d
        .path()
        .join("home/Library/LaunchAgents/io.github.michaelrigart.tagteam.plist");
    fs::create_dir_all(agent.parent().unwrap()).unwrap();
    let program = assert_cmd::cargo::cargo_bin("tagteam");
    let plant = |recorded: &str| {
        let env = [("XDG_DATA_HOME".to_owned(), recorded.to_owned())];
        fs::write(
            &agent,
            render_unit(ServiceKind::Launchd, &program, &env).unwrap(),
        )
        .unwrap();
    };
    let service = || {
        let out = std_cmd(d.path())
            .env("PATH", d.path().join("no-bin"))
            .env("XDG_DATA_HOME", &data)
            .args(["doctor", "--json"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        let found: Vec<(String, String)> = with_id(&v, "daemon.service")
            .iter()
            .map(|c| {
                (
                    c["status"].as_str().unwrap().to_owned(),
                    c["message"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        (found, out.status.code())
    };
    let agent = agent.display().to_string();
    let unknown: (&str, &[&str]) = ("warn", &[&agent, "launchd agent", "launchctl"]);
    plant("/elsewhere");
    let (found, code) = service();
    assert_eq!(code, Some(0));
    assert_rows(&found, &[unknown, ("warn", &[&agent, "XDG_DATA_HOME"])]);
    plant(data.to_str().unwrap());
    let (found, code) = service();
    assert_eq!(code, Some(0), "the same data directory");
    assert_rows(&found, &[unknown]);
}
