//! `tagteam daemon` through the real binary (D8.1, D4.1, D4.6): its events, its exits, the run
//! shell's refusal, and a second daemon's wait. Every endpoint stays offline (`std_cmd`'s
//! default), and readings are recorded fresh, so a tick sends nothing. Notifications are off,
//! because the fixture says macOS, where they would run the real `/usr/bin/osascript`. Every
//! run is drained while it runs (`Running`). Needs `--features test-support`.
#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use common::{
    Running, cmd, now_epoch_s, record_reading, std_cmd, two_fresh_accounts, usage_window,
};
use serde_json::{Value, json};
use tagteam_cc::CLAUDE_CODE;
use tagteam_core::autoswitch::NoSwitchReason;
use tagteam_core::{AccountId, ProviderId, WindowKind};
use tagteam_engine::words::{self, NoSwitchFacts};
use tagteam_provider::Env;
use tagteam_provider::profile::{ProfileMarker, canonical_profile_path};

const INSIDE: &str = "this command cannot run inside a `tagteam run` session";

/// The no-switch sentence for b at 60 % (5h 10 %, 7d 60 %) under the default threshold.
fn staying_words() -> String {
    words::no_switch(
        NoSwitchReason::BelowThreshold,
        &NoSwitchFacts {
            detail: "",
            used_pct: None,
            windows: Some("5h 10% · 7d 60%◂"),
            threshold: 90.0,
            frees_at: None,
            display_name: "",
        },
    )
}

/// `a@x.co` at position 1 and `b@x.co` at 2, live. b is at 60 % of its 7d window and a at
/// 20 %, read now, so a tick stays. Notifications are off.
fn staying(root: &Path) -> (String, String) {
    let (a, b) = two_fresh_accounts(root);
    let now = now_epoch_s();
    for (id, seven) in [(&a, 20.0), (&b, 60.0)] {
        let windows = [
            usage_window(
                "5h",
                "5h",
                WindowKind::Short,
                10.0,
                Some(now + 9_630),
                Some(18_000),
            ),
            usage_window(
                "7d",
                "7d",
                WindowKind::Long,
                seven,
                Some(now + 291_630),
                Some(604_800),
            ),
        ];
        record_reading(root, id, now, &windows);
    }
    cmd(root)
        .args(["config", "set", "notify.enabled", "false"])
        .assert()
        .success();
    (a, b)
}

fn daemon(root: &Path, args: &[&str]) -> std::process::Command {
    let mut c = std_cmd(root);
    c.arg("daemon").args(args);
    c
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn events(bytes: &[u8]) -> Vec<Value> {
    text(bytes)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Each stdout line after its `HH:MM:SS  ` time.
fn untimed(bytes: &[u8]) -> Vec<String> {
    text(bytes)
        .lines()
        .map(|l| {
            let (time, rest) = l.split_at(10);
            assert!(time.ends_with("  ") && time.as_bytes()[2] == b':', "{l}");
            rest.to_owned()
        })
        .collect()
}

fn lock(root: &Path, name: &str) -> PathBuf {
    Env::for_test(root).data_dir().join("locks").join(name)
}

#[test]
fn json_prints_its_events_and_a_signal_stops_it_with_exit_0_and_both_records_emptied() {
    // D8.1, D4.6: SIGTERM and SIGINT each end it at the next cancellation point. `stopping`
    // is the last event and the exit is 0. The records of `daemon.lock` and of the engine lock
    // it held are emptied before the locks go.
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let d = tempfile::tempdir().unwrap();
        staying(d.path());
        let mut running = Running::spawn(daemon(d.path(), &["--json"]));
        running.wait_for(Duration::from_secs(20), "its first tick", |out| {
            out.contains(r#""event":"no-switch""#)
        });
        let record: Value =
            serde_json::from_slice(&fs::read(lock(d.path(), "daemon.lock")).unwrap()).unwrap();
        assert_eq!(record["pid"], json!(running.child.id()), "{signal}");
        assert_eq!(record["version"], json!(env!("CARGO_PKG_VERSION")));
        running.signal(signal);
        let out = running.finish(Duration::from_secs(10));
        assert_eq!(
            out.status.code(),
            Some(0),
            "{signal}: {}",
            text(&out.stderr)
        );
        assert_eq!(text(&out.stderr), "", "{signal}");
        let events = events(&out.stdout);
        let modes: Vec<&Value> = events.iter().filter(|e| e["event"] == "mode").collect();
        assert_eq!(
            (modes[0]["provider"].as_str(), modes[0]["mode"].as_str()),
            (Some("claude-code"), Some("auto")),
            "{signal}"
        );
        let last = events.last().unwrap();
        assert_eq!(
            (last["event"].as_str(), last["reason"].as_str()),
            (Some("stopping"), Some("signal"))
        );
        for name in ["daemon.lock", "autoswitch-claude-code.lock"] {
            assert_eq!(
                fs::read(lock(d.path(), name)).unwrap(),
                b"",
                "{signal}: {name}"
            );
        }
    }
}

#[test]
fn human_output_has_auto_s_tick_lines_and_the_daemon_s_own() {
    // D8.1: `auto`'s line per tick, and the daemon's lines for its start, modes and stop.
    let d = tempfile::tempdir().unwrap();
    staying(d.path());
    let mut running = Running::spawn(daemon(d.path(), &[]));
    running.wait_for(Duration::from_secs(20), "its first tick", |out| {
        out.contains("#2 b@x.co  60%")
    });
    let pid = running.child.id();
    running.signal(libc::SIGTERM);
    let out = running.finish(Duration::from_secs(10));
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), "");
    let lines = untimed(&out.stdout);
    assert!(
        lines[0].contains(&format!("pid {pid}")) && lines[0].contains("Ctrl-C"),
        "{}",
        lines[0]
    );
    assert!(lines.contains(&"mode auto".to_owned()), "{lines:?}");
    assert!(
        lines.contains(&format!("#2 b@x.co  60%  {}", staying_words())),
        "{lines:?}"
    );
    assert_eq!(lines.last().unwrap(), "stopped");
}

#[test]
fn inside_a_run_shell_it_refuses_with_exit_1_and_takes_no_lock() {
    // D4.1 step 1, D8.1.
    let d = tempfile::tempdir().unwrap();
    let (a, _) = staying(d.path());
    let session = Env::for_test(d.path()).data_dir().join("sessions").join(&a);
    fs::create_dir_all(&session).unwrap();
    ProfileMarker {
        provider: ProviderId::new(CLAUDE_CODE),
        account_id: AccountId::from_string(&a),
        config_dir: canonical_profile_path(&session)
            .unwrap()
            .display()
            .to_string(),
        outer: json!({"CLAUDE_CONFIG_DIR": null, "CLAUDE_SECURESTORAGE_CONFIG_DIR": null}),
    }
    .write(&session)
    .unwrap();
    let in_shell = |args: &[&str]| {
        let mut c = daemon(d.path(), args);
        c.env("CLAUDE_CONFIG_DIR", &session);
        Running::spawn(c).finish(Duration::from_secs(20))
    };
    let out = in_shell(&[]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(text(&out.stderr), format!("tagteam: {INSIDE}\n"));
    assert_eq!(out.stdout, b"");
    let out = in_shell(&["--json"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"schemaVersion": 1, "error": {"type": "inside-run-shell", "message": INSIDE}})
    );
    assert!(!lock(d.path(), "daemon.lock").exists());
}

#[test]
fn a_second_daemon_says_it_waits_and_takes_over_when_the_first_stops() {
    // D4.1 step 2: one daemon per data directory. The second says so once on stderr, runs
    // nothing while it waits, and tries again every 5 s.
    let d = tempfile::tempdir().unwrap();
    staying(d.path());
    let mut first = Running::spawn(daemon(d.path(), &["--json"]));
    first.wait_for(Duration::from_secs(20), "its first tick", |out| {
        out.contains(r#""event":"no-switch""#)
    });
    let mut second = Running::spawn(daemon(d.path(), &["--json"]));
    let first_pid = format!("pid {}", first.child.id());
    second.wait_for_stderr(Duration::from_secs(20), "its notice", |err| {
        err.contains(&first_pid) && err.ends_with('\n')
    });
    let notice = second.stderr();
    assert!(
        notice.starts_with("note: ") && notice.matches('\n').count() == 1,
        "{notice:?}"
    );
    assert_eq!(second.stdout(), "", "nothing ran while it waited");
    first.signal(libc::SIGTERM);
    assert_eq!(first.finish(Duration::from_secs(10)).status.code(), Some(0));
    second.wait_for(Duration::from_secs(20), "its first tick", |out| {
        out.contains(r#""event":"no-switch""#)
    });
    let record: Value =
        serde_json::from_slice(&fs::read(lock(d.path(), "daemon.lock")).unwrap()).unwrap();
    assert_eq!(record["pid"], json!(second.child.id()));
    second.signal(libc::SIGTERM);
    let out = second.finish(Duration::from_secs(10));
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        text(&out.stderr),
        notice,
        "the notice once, and nothing else"
    );
}

#[test]
fn an_unknown_flag_is_a_usage_error() {
    // D8.1: exit 2.
    let d = tempfile::tempdir().unwrap();
    cmd(d.path()).args(["daemon", "--once"]).assert().code(2);
}

/// Connects to `sock` once the daemon has bound it. It fails the test, killing the daemon,
/// after `within`.
fn connect_socket_within(
    daemon: &mut common::Running,
    sock: &Path,
    within: Duration,
) -> UnixStream {
    let deadline = Instant::now() + within;
    loop {
        match UnixStream::connect(sock) {
            Ok(stream) => return stream,
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = daemon.child.kill();
                panic!("the daemon never served {}: {e}", sock.display());
            }
        }
    }
}

/// The next line, as JSON.
fn next_json(reader: &mut BufReader<UnixStream>) -> Value {
    let mut line = String::new();
    assert!(
        reader.read_line(&mut line).unwrap() > 0,
        "the connection ended"
    );
    serde_json::from_str(&line).unwrap()
}

#[test]
fn the_daemon_serves_its_socket_until_a_signal_and_then_removes_it() {
    // D4.1 step 5, D4.6, D5.1: the socket is bound before the scheduler starts and answers
    // from the board. On SIGTERM a subscriber hears `stopping` before its connection ends;
    // then the file is gone, and the daemon exits 0. Notifications are off, as in every test
    // of this file.
    let root = common::short_tempdir();
    common::seed_home(&Env::for_test(root.path()));
    cmd(root.path())
        .args(["config", "set", "notify.enabled", "false"])
        .assert()
        .success();
    let sock = root.path().join("home/.local/share/tagteam/daemon.sock");
    let mut cmd = common::std_cmd(root.path());
    cmd.arg("daemon").stdin(Stdio::null());
    let mut daemon = common::Running::spawn(cmd);

    let stream = connect_socket_within(&mut daemon, &sock, Duration::from_secs(10));
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let hello = next_json(&mut reader);
    assert_eq!(hello["event"], "hello", "{hello}");
    assert_eq!(hello["protocol"], 1);
    assert_eq!(hello["pid"], json!(daemon.child.id()));

    (&stream)
        .write_all(b"{\"id\":1,\"op\":\"status\"}\n")
        .unwrap();
    let status = next_json(&mut reader);
    assert_eq!(status["id"], 1, "{status}");
    assert_eq!(status["ok"], true, "{status}");
    let result = &status["result"];
    assert_eq!(result["daemon"]["pid"], json!(daemon.child.id()));
    assert_eq!(
        result["daemon"]["socket"],
        "~/.local/share/tagteam/daemon.sock"
    );
    assert_eq!(result["subscribers"], 0);

    (&stream)
        .write_all(b"{\"id\":2,\"op\":\"subscribe\"}\n")
        .unwrap();
    assert_eq!(next_json(&mut reader)["ok"], true);
    daemon.signal(libc::SIGTERM);
    let mut last = Value::Null;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        last = serde_json::from_str(&line).unwrap();
    }
    assert_eq!(last["event"], "stopping", "{last}");
    assert_eq!(last["reason"], "signal");
    let out = daemon.finish(Duration::from_secs(10));
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!sock.exists(), "the socket file was left behind");
}
