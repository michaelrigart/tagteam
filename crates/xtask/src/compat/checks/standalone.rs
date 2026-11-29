//! The checks that need no account.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd as _;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::json;
use tagteam_cc::ItemKind;
use tagteam_provider::Cancel;
use tagteam_provider::atomic::write_atomic_private;
use tagteam_provider::keychain::Keychain as _;
use tagteam_provider::term::{self, Readiness};

use super::profile::read_name;
use super::{changes, snapshot};
use crate::compat::ctx::Ctx;
use crate::compat::keychain::ThrowawayKeychain;
use crate::compat::report::{Outcome, Probe};
use crate::compat::sys::{HarnessError, harness, interrupted, quiesce, wait_until};

/// Not a Claude Code service: B.70 does not reach it.
const PROBE_SERVICE: &str = "tagteam-compat-probe";

/// Appendix A.3: on a locked keychain file the existence probe (`find-generic-password` without
/// `-w`) answers rc 0 for a present item and rc 44 for an absent one, at once and without a
/// prompt, which is what lets a file-fallback activation commit. A throwaway keychain file.
/// The lock check on that locked file (`show-keychain-info`) is not made here: in a GUI session
/// it raises an unlock dialog, so it belongs to the opt-in `--locked-keychain` check.
pub fn locked_file_probe(ctx: &mut Ctx) -> Result<Outcome, HarnessError> {
    let mut p = Probe::new();
    let kc = ThrowawayKeychain::create(&ctx.layout.scratch.join("probe.keychain-db"))?;
    let cli = kc.cli();
    cli.upsert(PROBE_SERVICE, "present", b"x")
        .map_err(|e| harness(format!("writing the probe item: {e}")))?;
    kc.lock()?;
    for (account, want) in [("present", "present"), ("absent", "absent")] {
        let t = Instant::now();
        let r = cli.exists(PROBE_SERVICE, account);
        let seconds = t.elapsed().as_secs_f64();
        p.expect(
            &format!("the probe of an {want} item"),
            read_name(&r) == want && seconds < 5.0,
            json!({"read": read_name(&r), "seconds": seconds}),
        );
    }
    Ok(p.finish("rc 0 and rc 44 on a locked keychain file, without a prompt"))
}

/// The `BROWSER` command: it hands its arguments to the check through the FIFO beside it, and
/// keeps nothing.
const RECORDER: &str = "#!/bin/sh\nprintf '%s\\0' \"$#\" \"$@\" > \"$0.fifo\"\n";

/// How long one wait for the recorder lasts before the token and the clock are looked at again.
const SLICE_MS: u64 = 100;

/// A new FIFO at `path`, 0600, opened for reading and writing: the recorder never waits for a
/// reader, and nothing it writes outlives this descriptor.
fn open_fifo(path: &Path) -> Result<File, HarnessError> {
    let made = Command::new("/usr/bin/mkfifo")
        .args(["-m", "600"])
        .arg(path)
        .env_clear()
        .status()
        .map_err(|e| harness(format!("could not start mkfifo: {e}")))?;
    if !made.success() {
        return Err(harness(format!("mkfifo {} failed", path.display())));
    }
    Ok(OpenOptions::new().read(true).write(true).open(path)?)
}

/// Appends to `into` what `fifo` holds now, until nothing is left or `cutoff` has passed.
fn take_readable(fifo: &File, cutoff: Instant, into: &mut Vec<u8>) -> Result<bool, HarnessError> {
    let fd = fifo.as_raw_fd();
    let mut took = false;
    while Instant::now() < cutoff && term::wait_readable(fd, 0) == Readiness::Ready {
        let mut buf = [0u8; 4096];
        match term::read_some(fd, &mut buf) {
            Ok(n) => {
                into.extend_from_slice(&buf[..n]);
                took = true;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(harness(format!("reading the recorder's FIFO: {e}"))),
        }
    }
    Ok(took)
}

/// What the recorder wrote into `fifo`, when it was whole before `cutoff`; `Ok(None)` when
/// `cutoff` passed, or `gone()` held with nothing more to read. Nothing is read once `cutoff`
/// has passed. A signal recorded in `token` is the interruption error.
fn read_recording(
    fifo: &File,
    cutoff: Instant,
    token: &Cancel,
    mut gone: impl FnMut() -> bool,
) -> Result<Option<Vec<u8>>, HarnessError> {
    let mut got = Vec::new();
    loop {
        if let Some(n) = token.requested() {
            return Err(interrupted(n));
        }
        let left = cutoff.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        let took = take_readable(fifo, cutoff, &mut got)?;
        if whole(&got) {
            return Ok(Some(got));
        }
        if !took && gone() {
            if Instant::now() >= cutoff {
                return Ok(None);
            }
            take_readable(fifo, cutoff, &mut got)?;
            return Ok(whole(&got).then_some(got));
        }
        let slice = left.min(Duration::from_millis(SLICE_MS));
        term::wait_readable(fifo.as_raw_fd(), slice.as_millis() as i32);
    }
}

/// What of a credential `spelling` holds, by name: its `.credentials.json` and, on macOS, its
/// two Keychain items. Never their contents.
fn credential_found(ctx: &Ctx, spelling: &str) -> Result<Vec<&'static str>, HarnessError> {
    let mut found = Vec::new();
    if fs::symlink_metadata(ctx.paths(spelling).credentials_file).is_ok() {
        found.push(".credentials.json");
    }
    for (kind, name) in [
        (ItemKind::OAuth, "the OAuth item"),
        (ItemKind::ManagedKey, "the managed-key item"),
    ] {
        if (ctx.items)(&ctx.roots, spelling, kind)? {
            found.push(name);
        }
    }
    Ok(found)
}

/// Makes the FIFO and the recorder, starts `claude auth login` in `home` with the recorder as
/// `BROWSER`, takes the recording, stops the child with a typed Ctrl-C and judges what the
/// browser command got. The child and the FIFO's descriptor are dropped on return, however it
/// returns.
fn record_login(
    ctx: &Ctx,
    home: &str,
    deadline: Duration,
    patience: Duration,
    probe: &mut Probe,
) -> Result<(), HarnessError> {
    let recorder = ctx.layout.scratch.join("login-env-browser");
    let fifo = open_fifo(&ctx.layout.scratch.join("login-env-browser.fifo"))?;
    write_atomic_private(&recorder, RECORDER.as_bytes(), 0o700)?;
    let mut pty = ctx
        .claude(home, &LOGIN_ARGS)
        .var("BROWSER", &recorder)
        .pty(&ctx.roots)?;
    let recording = read_recording(&fifo, Instant::now() + deadline, &ctx.cancel, || {
        pty.finished()
    })?;
    let running = !pty.finished();
    let code = if running {
        let _ = pty.interrupt();
        let ended = wait_until(patience, || pty.finished());
        if let Some(n) = ctx.cancel.requested() {
            return Err(interrupted(n));
        }
        if ended {
            pty.finish(Duration::ZERO)?
        } else {
            None
        }
    } else {
        None
    };
    probe.note("claude's exit after Ctrl-C", json!(code));
    probe.note("claude was still running", running);
    let opened = recording.as_deref().and_then(judge);
    let right = opened
        == Some(Opened {
            arguments: 1,
            https: true,
            redirect_uris: 1,
            on_localhost: true,
        });
    probe.expect(
        "the browser command got the login URL as its one argument",
        right,
        opened.map_or(json!("nothing recorded"), |o| {
            json!({"arguments": o.arguments, "https": o.https,
                   "redirectUris": o.redirect_uris, "onLocalhost": o.on_localhost})
        }),
    );
    Ok(())
}

/// What is left to do once nothing runs: judges the two homes when the child's part passed,
/// then forgets what the child made. Every step runs; the failures are joined. The default
/// home is the run's own (claimed in setup) and nothing has been activated yet, so it is
/// forgotten whatever the lookups answered, and never once it is active.
fn settle_homes(
    ctx: &Ctx,
    home: &str,
    before: &BTreeMap<String, String>,
    judged: bool,
    probe: &mut Probe,
) -> Result<(), HarnessError> {
    let live = ctx.live();
    let mut failed = Vec::new();
    let mut step = |result: Result<(), HarnessError>| {
        if let Err(e) = result {
            failed.push(e.0);
        }
    };
    if judged {
        step(credential_found(ctx, home).map(|found| {
            probe.expect(
                "the scratch home holds no credential",
                found.is_empty(),
                json!({"found": found}),
            );
        }));
        step(
            credential_found(ctx, &live)
                .and_then(|found| Ok((found, snapshot(&ctx.layout.live())?)))
                .map(|(found, after)| {
                    let moved = changes(before, &after);
                    let count = |verb: &str| moved.iter().filter(|c| c.starts_with(verb)).count();
                    probe.expect(
                        "the default home did not change",
                        found.is_empty() && moved.is_empty(),
                        json!({"found": found, "changes": {
                            "created": count("created "),
                            "changed": count("changed "),
                            "removed": count("removed "),
                        }}),
                    );
                }),
        );
    }
    step(ctx.forget_claimed(home));
    step(if ctx.live_active {
        Err(harness(
            "the default home is active: auth-login-env runs before anything is activated",
        ))
    } else {
        ctx.forget_claimed(&live)
    });
    if failed.is_empty() {
        Ok(())
    } else {
        Err(harness(failed.join("; ")))
    }
}

/// `claude auth login` in a scratch home runs the `BROWSER` command with one https URL whose
/// redirect is on localhost, and writes no credential (login spec §1.3, §4). It needs no
/// account: the child is stopped before any login completes.
pub fn auth_login_env(ctx: &mut Ctx) -> Result<Outcome, HarnessError> {
    auth_login_env_within(ctx, Duration::from_secs(60), Duration::from_secs(10))
}

/// `deadline`: how long the browser command has; `patience`: how long a typed Ctrl-C has.
fn auth_login_env_within(
    ctx: &mut Ctx,
    deadline: Duration,
    patience: Duration,
) -> Result<Outcome, HarnessError> {
    let home = ctx.claimed_home("login-env")?;
    let before = snapshot(&ctx.layout.live())?;
    let mut probe = Probe::new();
    let ran = record_login(ctx, &home, deadline, patience, &mut probe);
    let left = quiesce().and_then(|()| settle_homes(ctx, &home, &before, ran.is_ok(), &mut probe));
    match (ran, left) {
        (Ok(()), Ok(())) => Ok(probe.finish(
            "`claude auth login` honours `CLAUDE_CONFIG_DIR` and `BROWSER`: one https URL with a localhost redirect, and no credential written",
        )),
        (Err(e), Ok(())) | (Ok(()), Err(e)) => Err(e),
        (Err(first), Err(then)) => Err(harness(format!("{first}; {then}"))),
    }
}

/// What `claude auth login` is started with: the provider's `login_args` without an email.
const LOGIN_ARGS: [&str; 3] = ["auth", "login", "--claudeai"];

/// What the browser command was given, as counts and booleans: the URL itself is never kept.
#[derive(Debug, PartialEq, Eq)]
struct Opened {
    arguments: usize,
    https: bool,
    redirect_uris: usize,
    on_localhost: bool,
}

/// The arguments of a recording: its count, then that many arguments, each ended by a NUL.
fn arguments(recorded: &[u8]) -> Option<Vec<&[u8]>> {
    let mut parts = recorded.split_inclusive(|b| *b == 0);
    let count = parts.next()?.strip_suffix(&[0])?;
    if count.is_empty() || !count.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let count: usize = std::str::from_utf8(count).ok()?.parse().ok()?;
    let args: Vec<&[u8]> = parts
        .take(count)
        .map_while(|part| part.strip_suffix(&[0]))
        .collect();
    (args.len() == count).then_some(args)
}

/// Whether `recorded` is whole: its count, then that many arguments, each ended by a NUL.
fn whole(recorded: &[u8]) -> bool {
    arguments(recorded).is_some()
}

/// The host and port of `authority` (`[userinfo@]host[:port]`): `None` for a host that is
/// empty or holds anything but ASCII letters, digits, `-` and `.`, or a port that is not a
/// decimal number from 1 to 65535.
fn host_port(authority: &str) -> Option<(&str, Option<u16>)> {
    let hostport = authority
        .rsplit_once('@')
        .map_or(authority, |(_, rest)| rest);
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (hostport, None),
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return None;
    }
    let port = match port {
        Some(port) if port.bytes().all(|b| b.is_ascii_digit()) => {
            Some(port.parse::<u16>().ok().filter(|p| *p > 0)?)
        }
        Some(_) => return None,
        None => None,
    };
    Some((host, port))
}

/// What follows a scheme's `://` up to the first `/` or `?`.
fn authority_of(rest: &str) -> &str {
    &rest[..rest.find(['/', '?']).unwrap_or(rest.len())]
}

/// `text` with its `%XX` escapes decoded and `+` left alone; a bad escape, or a result that is
/// not UTF-8, decodes to nothing.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = bytes.get(at + 1..at + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Whether the redirect `value` is an `http` URL on `localhost`.
fn on_localhost(value: &str) -> bool {
    value.strip_prefix("http://").is_some_and(|rest| {
        let authority = authority_of(rest);
        !authority.contains('@') && matches!(host_port(authority), Some(("localhost", _)))
    })
}

/// What the browser command was given, from the recorder's bytes; `None` for a recording that
/// is not whole. The one argument is judged only when there is exactly one.
fn judge(recorded: &[u8]) -> Option<Opened> {
    let args = arguments(recorded)?;
    let mut opened = Opened {
        arguments: args.len(),
        https: false,
        redirect_uris: 0,
        on_localhost: false,
    };
    if let [arg] = args[..]
        && let Ok(url) = std::str::from_utf8(arg)
    {
        let url = url.split('#').next().unwrap_or_default();
        opened.https = url
            .strip_prefix("https://")
            .is_some_and(|rest| host_port(authority_of(rest)).is_some());
        let query = url.split_once('?').map_or("", |(_, query)| query);
        let values: Vec<Option<String>> = query
            .split('&')
            .filter_map(|param| {
                let (name, value) = param.split_once('=').unwrap_or((param, ""));
                (percent_decode(name).as_deref() == Some("redirect_uri"))
                    .then(|| percent_decode(value))
            })
            .collect();
        opened.redirect_uris = values.len();
        opened.on_localhost = matches!(values.as_slice(), [Some(value)] if on_localhost(value));
    }
    Some(opened)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;

    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;
    use std::thread;

    use serde_json::Value;
    use tagteam_cc::ClaudeCode;
    use tagteam_provider::{FakeKeychain, Platform, Provider as _};

    use super::*;
    use crate::compat::ctx::ItemLookup;
    use crate::compat::keychain::random_hex;
    use crate::compat::layout::make_scratch;
    use crate::compat::report::{Redactor, Status};
    use crate::compat::sys::{interrupted, serial, shell_quote};

    const U: &str = "https://claude.ai/oauth/authorize?code=true&client_id=c&redirect_uri=";

    /// What the recorder writes for `args`: the count, then each argument, each ended by a NUL.
    fn recorded(args: &[&str]) -> Vec<u8> {
        let mut out = format!("{}\0", args.len()).into_bytes();
        for a in args {
            out.extend_from_slice(a.as_bytes());
            out.push(0);
        }
        out
    }

    fn opened(https: bool, redirect_uris: usize, on_localhost: bool) -> Option<Opened> {
        Some(Opened {
            arguments: 1,
            https,
            redirect_uris,
            on_localhost,
        })
    }

    #[test]
    fn what_the_browser_got_is_judged_without_keeping_it() {
        let local = "http%3A%2F%2Flocalhost%2F";
        let mut rows: Vec<(String, Option<Opened>)> = Vec::new();
        let mut row = |url: String, want: Option<Opened>| rows.push((url, want));
        for redirect in [
            "http%3A%2F%2Flocalhost%3A54545%2Fcallback&state=s",
            "http%3A%2F%2Flocalhost%3A54545",
            "http%3A%2F%2Flocalhost%2Fcallback",
            "http%3A%2F%2Flocalhost%3A65535%2F",
        ] {
            row(format!("{U}{redirect}"), opened(true, 1, true));
        }
        for redirect in [
            "http%3A%2F%2Flocalhost.example%2Fcallback",
            "http%3A%2F%2Fuser%40localhost%2Fcallback",
            "https%3A%2F%2Flocalhost%2Fcallback",
            "http%3A%2F%2Flocalhost%3A999999%2F",
            "http%3A%2F%2Flocalhost%3A99999%2F",
            "http%3A%2F%2Flocalhost%3A0%2F",
            "http%3A%2F%2Flocalhost%3A1%2F%ZZ",
            "http%3A%2F%2F%5B%3A%3A1%5D%3A80%2F",
            "http%3A%2F%2Flocalhost%3Ax%3A80%2F",
        ] {
            row(format!("{U}{redirect}"), opened(true, 1, false));
        }
        for second in [
            format!("redirect_uri={local}"),
            "redirect%5Furi=https%3A%2F%2Fexample.org%2F".to_owned(),
        ] {
            row(format!("{U}{local}&{second}"), opened(true, 2, false));
        }
        row(
            format!("https://claude.ai/#?redirect_uri={local}"),
            opened(true, 0, false),
        );
        row(
            format!("http://claude.ai/?redirect_uri={local}"),
            opened(false, 1, true),
        );
        for authority in [
            "",
            ":443",
            "user@",
            "claude.ai:bad",
            "claude.ai:0",
            "claude.ai:65536",
            "claude.ai:",
            "claude.ai:bad:443",
            "[::1]:443",
            "bad host",
            "a_b",
            "a%20b",
        ] {
            let slash = if authority.is_empty() { "" } else { "/" };
            row(
                format!("https://{authority}{slash}?redirect_uri={local}"),
                opened(false, 1, true),
            );
        }
        row(
            format!("https://claude.ai:443/?redirect_uri={local}"),
            opened(true, 1, true),
        );
        for (i, (url, want)) in rows.iter().enumerate() {
            assert_eq!(judge(&recorded(&[url])), *want, "row {i}");
        }

        assert_eq!(
            judge(&recorded(&["a", "b"])),
            Some(Opened {
                arguments: 2,
                https: false,
                redirect_uris: 0,
                on_localhost: false
            })
        );
        assert_eq!(
            judge(b"0\0"),
            Some(Opened {
                arguments: 0,
                https: false,
                redirect_uris: 0,
                on_localhost: false
            })
        );
        for partial in [&b""[..], b"x\0", b"1\0"] {
            assert_eq!(judge(partial), None);
        }

        assert!(!whole(b"") && !whole(b"1\0") && !whole(b"1\0abc"));
        assert!(whole(b"0\0") && whole(b"1\0abc\0"));
    }

    #[test]
    fn the_login_arguments_are_the_provider_s() {
        let cc = ClaudeCode::new(Arc::new(FakeKeychain::new()), Platform::Linux);
        let provider: Vec<String> = cc
            .login_args(None)
            .unwrap()
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        assert_eq!(provider, LOGIN_ARGS);
    }

    /// A new FIFO in `dir`, opened as the check opens its own.
    fn fifo(dir: &Path, name: &str) -> (PathBuf, File) {
        let path = dir.join(name);
        let file = open_fifo(&path).unwrap();
        (path, file)
    }

    fn write_later(path: &Path, after: Duration, bytes: &'static [u8]) -> thread::JoinHandle<()> {
        let path = path.to_path_buf();
        thread::spawn(move || {
            thread::sleep(after);
            let mut end = OpenOptions::new().write(true).open(path).unwrap();
            end.write_all(bytes).unwrap();
        })
    }

    #[test]
    fn the_recording_is_read_only_before_its_cutoff() {
        let _serial = serial();
        let dir = make_scratch().unwrap();
        let token = Cancel::new();
        let within = |ms: u64| Instant::now() + Duration::from_millis(ms);
        let never = || false;

        let (path, file) = fifo(&dir, "a.fifo");
        let writer = write_later(&path, Duration::from_millis(100), b"1\0abc\0");
        assert_eq!(
            read_recording(&file, within(2000), &token, never),
            Ok(Some(b"1\0abc\0".to_vec()))
        );
        writer.join().unwrap();

        let (_, file) = fifo(&dir, "b.fifo");
        let cutoff = within(300);
        let after = || {
            while Instant::now() < cutoff + Duration::from_millis(50) {
                thread::sleep(Duration::from_millis(10));
            }
            (&file).write_all(b"1\0abc\0").unwrap();
            true
        };
        assert_eq!(read_recording(&file, cutoff, &token, after), Ok(None));

        let (path, file) = fifo(&dir, "c.fifo");
        let writer = write_later(&path, Duration::ZERO, b"1\0");
        let started = Instant::now();
        assert_eq!(read_recording(&file, within(300), &token, never), Ok(None));
        assert!(
            started.elapsed() >= Duration::from_millis(250),
            "not before the cutoff"
        );
        writer.join().unwrap();

        let (_, file) = fifo(&dir, "d.fifo");
        let asked = Cell::new(0);
        assert_eq!(
            read_recording(&file, within(5000), &token, || {
                asked.set(asked.get() + 1);
                true
            }),
            Ok(None)
        );
        assert_eq!(asked.get(), 1, "gone is asked once, and that ends it");

        let (_, file) = fifo(&dir, "e.fifo");
        (&file).write_all(b"1\0abc\0").unwrap();
        assert_eq!(
            read_recording(&file, within(5000), &token, || true),
            Ok(Some(b"1\0abc\0".to_vec()))
        );

        let (_, file) = fifo(&dir, "f.fifo");
        let late = || {
            (&file).write_all(b"1\0abc\0").unwrap();
            true
        };
        assert_eq!(
            read_recording(&file, within(5000), &token, late),
            Ok(Some(b"1\0abc\0".to_vec()))
        );

        let (_, file) = fifo(&dir, "g.fifo");
        token.request(2);
        assert_eq!(
            read_recording(&file, within(5000), &token, never),
            Err(interrupted(2))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    const URL: &str = "https://claude.ai/oauth/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A1%2Fcallback&state=SECRETSTATE";

    /// A `Ctx` over a new scratch directory whose `claude` is `body`, a `/bin/sh` script in a
    /// directory of its own; `@URL@`, `@LIVE@` and `@TOOLS@` in it are the login URL, the
    /// default home and that directory, the last two shell-quoted. Its default home is claimed as `prepare` claims it.
    fn rig(body: &str) -> (Ctx, PathBuf) {
        let scratch = make_scratch().unwrap();
        let tools = std::env::temp_dir().join(format!("xtask-login-env-{}", random_hex().unwrap()));
        fs::create_dir(&tools).unwrap();
        let mut ctx = Ctx::offline(
            &scratch,
            Path::new("/nonexistent/state"),
            PathBuf::from("/nonexistent/tagteam"),
            Redactor::default(),
        );
        let script = format!("#!/bin/sh\n{body}")
            .replace("@URL@", URL)
            .replace("@LIVE@", &shell_quote(&ctx.live()))
            .replace("@TOOLS@", &shell_quote(&tools.to_string_lossy()));
        ctx.claude = tools.join("claude");
        fs::write(&ctx.claude, script).unwrap();
        fs::set_permissions(&ctx.claude, fs::Permissions::from_mode(0o755)).unwrap();
        ctx.claim(&ctx.live()).unwrap();
        (ctx, tools)
    }

    fn check(ctx: &mut Ctx) -> Result<Outcome, HarnessError> {
        auth_login_env_within(ctx, Duration::from_secs(3), Duration::from_secs(2))
    }

    /// Whether a regular file under `dir` holds `needle`.
    fn holds(dir: &Path, needle: &str) -> bool {
        fs::read_dir(dir).unwrap().flatten().any(|entry| {
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                holds(&path, needle)
            } else {
                meta.is_file()
                    && String::from_utf8_lossy(&fs::read(&path).unwrap()).contains(needle)
            }
        })
    }

    fn note<'a>(outcome: &'a Outcome, label: &str) -> Option<&'a Value> {
        outcome
            .evidence
            .iter()
            .find(|e| e.label == label)
            .map(|e| &e.value)
    }

    fn done(ctx: &Ctx, tools: &Path) {
        fs::remove_dir_all(&ctx.layout.scratch).unwrap();
        fs::remove_dir_all(tools).unwrap();
    }

    const OPENS: &str = "the browser command got the login URL as its one argument";

    #[test]
    fn the_check_passes_on_a_claude_that_opens_the_browser_command() {
        let _serial = serial();
        let (mut ctx, tools) = rig(
            "[ \"$#\" -eq 3 ] && [ \"$1\" = auth ] && [ \"$2\" = login ] && [ \"$3\" = --claudeai ] || exit 2\ntrap 'exit 130' INT\necho '@URL@'\n\"$BROWSER\" '@URL@'\n/bin/sleep 30 &\nwait\n",
        );
        let started = Instant::now();
        let outcome = check(&mut ctx).unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(outcome.status, Status::Pass, "{}", outcome.summary);
        let shown = format!("{outcome:?}");
        assert!(
            !shown.contains("SECRETSTATE") && !shown.contains("oauth/authorize"),
            "the outcome holds the login URL"
        );
        assert_eq!(
            note(&outcome, "claude's exit after Ctrl-C"),
            Some(&json!(130))
        );
        let home = ctx.layout.homes().join("login-env");
        assert!(!home.join(".credentials.json").exists());
        assert!(
            !holds(&ctx.layout.scratch, "SECRETSTATE"),
            "a file holds the login URL"
        );
        done(&ctx, &tools);
    }

    #[test]
    fn the_check_fails_on_a_claude_that_opens_nothing() {
        let _serial = serial();
        let (mut ctx, tools) = rig("/bin/sleep 30\n");
        let started = Instant::now();
        let outcome = check(&mut ctx).unwrap();
        let took = started.elapsed();
        assert_eq!(outcome.status, Status::Fail);
        assert!(outcome.summary.contains(OPENS), "{}", outcome.summary);
        assert!(
            took >= Duration::from_millis(2500) && took < Duration::from_secs(15),
            "{took:?}"
        );
        done(&ctx, &tools);

        let (mut ctx, tools) = rig("exit 1\n");
        let started = Instant::now();
        let outcome = check(&mut ctx).unwrap();
        assert_eq!(outcome.status, Status::Fail);
        assert!(started.elapsed() < Duration::from_secs(2), "at once");
        done(&ctx, &tools);

        let (mut ctx, tools) = rig(
            "opens() { \"$BROWSER\" '@URL@'; exit 130; }\ntrap opens INT\n/bin/sleep 30 &\nwait\n",
        );
        let outcome = check(&mut ctx).unwrap();
        assert_eq!(outcome.status, Status::Fail);
        assert!(
            !holds(&ctx.layout.scratch, "SECRETSTATE"),
            "a file holds the login URL"
        );
        done(&ctx, &tools);
    }

    #[test]
    fn an_exit_the_harness_forced_is_not_noted_as_ctrl_c_s() {
        let _serial = serial();
        let (mut ctx, tools) =
            rig("trap '' INT\ntrap 'exit 0' TERM\n\"$BROWSER\" '@URL@'\n/bin/sleep 30 &\nwait\n");
        let outcome = check(&mut ctx).unwrap();
        assert_eq!(outcome.status, Status::Pass, "{}", outcome.summary);
        assert_eq!(
            note(&outcome, "claude's exit after Ctrl-C"),
            Some(&Value::Null)
        );
        done(&ctx, &tools);
    }

    #[test]
    fn the_check_fails_when_a_credential_or_the_default_home_changed() {
        let _serial = serial();
        let opens = "trap 'exit 130' INT\n\"$BROWSER\" '@URL@'\n/bin/sleep 30 &\nwait\n";
        let (mut ctx, tools) = rig(&format!(
            "echo '{{}}' > \"$CLAUDE_CONFIG_DIR/.credentials.json\"\n{opens}"
        ));
        let outcome = check(&mut ctx).unwrap();
        assert_eq!(outcome.status, Status::Fail);
        assert!(
            outcome
                .summary
                .contains("the scratch home holds no credential"),
            "{}",
            outcome.summary
        );
        let home = ctx.layout.homes().join("login-env");
        assert!(!home.join(".credentials.json").exists(), "forgotten");
        done(&ctx, &tools);

        let (mut ctx, tools) = rig(&format!(": > @LIVE@/SECRETSTATE.txt\n{opens}"));
        let outcome = check(&mut ctx).unwrap();
        assert_eq!(outcome.status, Status::Fail);
        assert!(
            outcome.summary.contains("the default home did not change"),
            "{}",
            outcome.summary
        );
        assert!(
            !format!("{outcome:?}").contains("SECRETSTATE"),
            "the outcome holds a name the child chose"
        );
        let counts = &note(&outcome, "the default home did not change").unwrap()["changes"];
        assert_eq!(counts["created"], 1, "{counts}");
        assert_eq!(counts["removed"], 0, "{counts}");
        done(&ctx, &tools);

        let (mut ctx, tools) = rig(&format!("echo '{{}}' > @LIVE@/.credentials.json\n{opens}"));
        let outcome = check(&mut ctx).unwrap();
        assert_eq!(outcome.status, Status::Fail);
        assert!(
            outcome.summary.contains("the default home did not change"),
            "{}",
            outcome.summary
        );
        assert!(
            !ctx.layout.live().join(".credentials.json").exists(),
            "forgotten"
        );
        done(&ctx, &tools);
    }

    const OPEN_AND_WAIT: &str =
        "trap 'exit 130' INT\n\"$BROWSER\" '@URL@'\n/bin/sleep 30 &\nwait\n";

    /// An `items` stand-in that answers `Ok(false)` until `ran` exists, and from then on
    /// `answer()` for `kind` in `home` and `Ok(false)` for every other item.
    fn after_the_child(
        ran: PathBuf,
        home: String,
        kind: ItemKind,
        answer: fn() -> Result<bool, HarnessError>,
    ) -> ItemLookup {
        Box::new(move |_, spelling, asked| {
            if ran.exists() && spelling == home && asked == kind {
                answer()
            } else {
                Ok(false)
            }
        })
    }

    #[test]
    fn a_lookup_error_does_not_skip_the_default_home_s_cleanup() {
        let _serial = serial();
        let (mut ctx, tools) = rig(&format!(
            "echo '{{}}' > @LIVE@/.credentials.json\n: > @TOOLS@/ran\n{OPEN_AND_WAIT}"
        ));
        ctx.items = after_the_child(tools.join("ran"), ctx.live(), ItemKind::ManagedKey, || {
            Err(harness("unreadable"))
        });
        let error = check(&mut ctx).unwrap_err();
        assert!(error.0.contains("unreadable"), "{error:?}");
        assert!(
            !ctx.layout.live().join(".credentials.json").exists(),
            "forgotten"
        );
        done(&ctx, &tools);
    }

    #[test]
    fn an_active_default_home_is_never_forgotten() {
        let _serial = serial();
        let (mut ctx, tools) = rig(OPEN_AND_WAIT);
        ctx.live_active = true;
        let credentials = ctx.layout.live().join(".credentials.json");
        fs::write(&credentials, "{}").unwrap();
        let error = check(&mut ctx).unwrap_err();
        assert!(error.0.contains("the default home is active"), "{error:?}");
        assert!(credentials.exists(), "kept");
        done(&ctx, &tools);
    }

    #[test]
    fn a_keychain_item_the_child_left_fails_the_check() {
        let _serial = serial();
        let mut wrong = Vec::new();
        for kind in [ItemKind::OAuth, ItemKind::ManagedKey] {
            for default_home in [false, true] {
                let (mut ctx, tools) = rig(&format!(": > @TOOLS@/ran\n{OPEN_AND_WAIT}"));
                let home = if default_home {
                    ctx.live()
                } else {
                    ctx.layout
                        .homes()
                        .join("login-env")
                        .to_string_lossy()
                        .into_owned()
                };
                ctx.items = after_the_child(tools.join("ran"), home, kind, || Ok(true));
                let outcome = check(&mut ctx).unwrap();
                let (named, other) = if default_home {
                    (
                        "the default home did not change",
                        "the scratch home holds no credential",
                    )
                } else {
                    (
                        "the scratch home holds no credential",
                        "the default home did not change",
                    )
                };
                let what = format!("{kind:?}, default home {default_home}");
                if outcome.status != Status::Fail
                    || !outcome.summary.contains(named)
                    || outcome.summary.contains(other)
                {
                    wrong.push(format!("{what}: {:?} {}", outcome.status, outcome.summary));
                }
                done(&ctx, &tools);
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn the_probe_home_is_forgotten_when_the_check_is_cancelled() {
        let _serial = serial();
        let (mut ctx, tools) = rig(
            "echo '{}' > \"$CLAUDE_CONFIG_DIR/.credentials.json\"\n: > @TOOLS@/ready\ni=0\nwhile [ ! -e @TOOLS@/go ] && [ $i -lt 50 ]; do /bin/sleep 0.1; i=$((i+1)); done\n\"$BROWSER\" '@URL@'\n/bin/sleep 30 &\nwait\n",
        );
        let token = ctx.cancel.clone();
        let signaller = {
            let tools = tools.clone();
            thread::spawn(move || {
                while !tools.join("ready").exists() {
                    thread::sleep(Duration::from_millis(20));
                }
                token.request(2);
                fs::write(tools.join("go"), "").unwrap();
            })
        };
        assert_eq!(check(&mut ctx).unwrap_err(), interrupted(2));
        signaller.join().unwrap();
        let home = ctx.layout.homes().join("login-env");
        assert!(!home.join(".credentials.json").exists(), "forgotten");
        assert!(
            !holds(&ctx.layout.scratch, "SECRETSTATE"),
            "a file holds the login URL"
        );
        done(&ctx, &tools);
    }

    #[test]
    fn a_signal_while_claude_is_given_time_to_exit_is_the_interruption() {
        let _serial = serial();
        let (mut ctx, tools) = rig(
            "held() { : > @TOOLS@/ready; while :; do /bin/sleep 1; done; }\ntrap held INT\n\"$BROWSER\" '@URL@'\n/bin/sleep 30 &\nwait\n",
        );
        let token = ctx.cancel.clone();
        let signaller = {
            let tools = tools.clone();
            thread::spawn(move || {
                while !tools.join("ready").exists() {
                    thread::sleep(Duration::from_millis(20));
                }
                token.request(2);
            })
        };
        assert_eq!(check(&mut ctx).unwrap_err(), interrupted(2));
        signaller.join().unwrap();
        done(&ctx, &tools);
    }
}
