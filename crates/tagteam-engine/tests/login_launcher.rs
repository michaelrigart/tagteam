//! The launcher a login's set-up writes (login spec §3.3), run. Its own test binary: a child
//! forked here holds a copy of every lock descriptor another test thread has open until it
//! execs, and the lock probes of `login_dir`'s tests would read it as held.

mod common;

use std::ffi::OsStr;
use std::fs;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use common::Fx;
use tagteam_engine::login::browser::BrowserCommand;

/// `install_script` of `crates/tagteam/tests/common/mod.rs`, against Linux's ETXTBSY: the body
/// goes to a scratch file that is never run, and a short-lived `install` child, waited for
/// before this returns, is the only process to open `path`.
fn install_script(path: &Path, body: &str) {
    let scratch = path.with_extension("src");
    fs::write(&scratch, body).unwrap();
    let status = Command::new("install")
        .args(["-m", "755"])
        .arg(&scratch)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "install {}: {status}", path.display());
    fs::remove_file(&scratch).unwrap();
}

/// A space and a `*`, so a launcher that passed its argument unquoted would split and expand it.
const URL: &str = "https://x/y?a=1&b=2 * z";

fn check_launcher(program_dir: &OsStr) {
    let fx = Fx::new();
    let out = fx.dir.path().join("recorded");
    let dir = fx.dir.path().join(program_dir);
    fs::create_dir_all(&dir).unwrap();
    let recorder = dir.join("recorder");
    install_script(
        &recorder,
        "#!/bin/sh\nprintf '%s\\0' \"$@\" > \"$RECORDED\"\n",
    );
    let words = ["a b", "it's", "\"q\"", "$HOME", "*"];
    let command = BrowserCommand {
        dotted: "test".into(),
        program: recorder,
        args: words.iter().map(|w| (*w).to_owned()).collect(),
    };

    let set_up = fx
        .engine
        .set_up_login_dir(&*fx.cc, Some(&command), &mut Vec::new())
        .unwrap();

    let launcher = set_up.launcher.clone().unwrap();
    assert_eq!(launcher.parent().unwrap(), set_up.dir.path());
    assert_eq!(
        fs::metadata(&launcher).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(
        fs::read(&launcher)
            .unwrap()
            .starts_with(b"#!/bin/sh\nexec '")
    );
    let status = Command::new("/bin/sh")
        .arg(&launcher)
        .arg(URL)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("RECORDED", &out)
        .status()
        .unwrap();
    assert!(status.success());
    let recorded = fs::read(&out).unwrap();
    let got: Vec<&[u8]> = recorded
        .strip_suffix(b"\0")
        .unwrap()
        .split(|b| *b == 0)
        .collect();
    let mut want: Vec<&[u8]> = words.iter().map(|w| w.as_bytes()).collect();
    want.push(URL.as_bytes());
    assert_eq!(got, want);
}

#[test]
fn the_launcher_passes_each_word_unchanged_and_the_url_last() {
    check_launcher(OsStr::new("bin"));
    #[cfg(target_os = "linux")]
    check_launcher(OsStr::from_bytes(b"r\xff'"));
}
