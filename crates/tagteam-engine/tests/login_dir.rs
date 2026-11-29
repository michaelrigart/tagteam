mod common;

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use common::{Fx, Plant, log_in, mutation_lock_free, set_up};
use tagteam_cc::live::Platform;
use tagteam_engine::login::dir::{LoginEnd, LoginRecord, login_root};
use tagteam_engine::vault::SERVICE;
use tagteam_engine::{Engine, EngineError};
use tagteam_provider::{ItemName, LockProbe, Provider, Read, probe_lock};

/// `engine`'s sweep on a thread of its own: one that blocks fails the test after 10 s.
fn sweep_by(engine: Engine) -> Vec<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(engine.sweep_login_dirs()));
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(swept) => swept.unwrap(),
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("the sweep blocked"),
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("the sweep panicked"),
    }
}

fn sweep(fx: &Fx) -> Vec<String> {
    sweep_by(fx.engine_with_env(fx.env.clone()))
}

fn gone(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err()
}

fn mkfifo(path: &Path) {
    let c = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c` is a NUL-terminated path that lives for the whole call.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
}

/// The one warning in `warnings`, which must name `dir`.
fn the_warning_naming<'w>(warnings: &'w [String], dir: &Path) -> &'w str {
    let naming: Vec<&String> = warnings
        .iter()
        .filter(|w| w.contains(&dir.display().to_string()))
        .collect();
    assert_eq!(naming.len(), 1, "{warnings:?}");
    naming[0]
}

/// The items a cleanup's warning lists right after `phrase`, inside the parentheses that follow.
fn listed_after<'w>(warning: &'w str, phrase: &str) -> &'w str {
    let start = warning.find(phrase).unwrap_or_else(|| panic!("{warning}")) + phrase.len();
    let rest = &warning[start..];
    let open = rest.find('(').unwrap() + 1;
    let close = open + rest[open..].find(')').unwrap();
    &rest[open..close]
}

fn assert_deleted(fx: &Fx, items: &[ItemName]) {
    for item in items {
        assert!(
            fx.kc.get(&item.service, &item.account).is_none(),
            "{item:?} is still there"
        );
    }
}

fn assert_kept(fx: &Fx, items: &[ItemName], bytes: &[u8]) {
    for item in items {
        assert_eq!(
            fx.kc.get(&item.service, &item.account).as_deref(),
            Some(bytes),
            "{item:?}"
        );
    }
}

#[test]
fn a_free_leftover_is_swept_with_its_items_and_credential() {
    for platform in [Platform::MacOs, Platform::Linux] {
        let fx = Fx::with_platform(platform);
        let planted = fx.plant_login(
            "0123456789abcdef",
            Plant {
                credential: true,
                ..Plant::default()
            },
        );
        assert_eq!(planted.items.is_empty(), platform == Platform::Linux);

        let warnings = sweep(&fx);

        assert!(warnings.is_empty(), "{warnings:?}");
        assert_deleted(&fx, &planted.items);
        assert!(gone(&planted.home));
        assert!(gone(&planted.dir));
        assert!(login_root(&fx.env).is_dir());
    }
}

#[test]
fn a_moved_leftover_is_cleaned_where_it_is_now() {
    let fx = Fx::new();
    let name = "00000000000000d1";
    let d1 = tempfile::tempdir().unwrap();
    let d1_home = d1.path().join("tagteam/login").join(name).join("home");
    fs::create_dir_all(&d1_home).unwrap();
    fs::write(d1_home.join(".credentials.json"), b"D1's file").unwrap();
    let spelling = fx.cc.profile_spelling(&fs::canonicalize(&d1_home).unwrap());
    let planted = fx.plant_login(
        name,
        Plant {
            spelling: Some(spelling.clone()),
            credential: true,
            ..Plant::default()
        },
    );
    assert_eq!(planted.items, fx.cc.home_items(&fx.env, &spelling));
    assert!(!planted.items.is_empty());

    let warnings = sweep(&fx);

    assert!(warnings.is_empty(), "{warnings:?}");
    assert_deleted(&fx, &planted.items);
    assert!(gone(&planted.dir));
    assert_eq!(
        fs::read(d1_home.join(".credentials.json")).unwrap(),
        b"D1's file"
    );
}

#[test]
fn a_sweep_by_another_user_deletes_the_recorded_item() {
    let fx = Fx::new();
    let planted = fx.plant_login(
        "00000000000000f0",
        Plant {
            credential: true,
            ..Plant::default()
        },
    );
    assert!(!planted.items.is_empty());
    assert!(planted.items.iter().all(|i| i.account == "tester"));
    for item in &planted.items {
        fx.kc.put(&item.service, "other", b"other's item");
    }
    // A session profile made while USER was `tester`: its items are `tester`'s, and a record
    // naming them is left by a sweep that names the profile's items for `other`.
    let profile = fx.env.data_dir().join("sessions/made-by-tester");
    fs::create_dir_all(&profile).unwrap();
    let profile_spelling = fx.cc.profile_spelling(&fs::canonicalize(&profile).unwrap());
    let names_the_profile = fx.plant_login(
        "00000000000000f1",
        Plant {
            spelling: Some(profile_spelling.clone()),
            credential: true,
            ..Plant::default()
        },
    );
    assert_eq!(
        names_the_profile.items,
        fx.cc.home_items(&fx.env, &profile_spelling)
    );
    let mut env = fx.env.clone();
    env.user = Some("other".into());

    let warnings = sweep_by(fx.engine_with_env(env));

    the_warning_naming(&warnings, &names_the_profile.dir);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_kept(&fx, &names_the_profile.items, &names_the_profile.credential);
    for item in &planted.items {
        assert!(fx.kc.get(&item.service, "tester").is_none(), "{item:?}");
        assert_eq!(
            fx.kc.get(&item.service, "other").as_deref(),
            Some(&b"other's item"[..])
        );
    }
    assert!(gone(&planted.dir));
}

#[test]
fn a_leftover_a_live_config_home_reaches_is_left() {
    let fx = Fx::with(Platform::Linux, |e| {
        let elsewhere = e.home.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        let cfg = e.home.join("cfg");
        symlink(&elsewhere, &cfg).unwrap();
        tagteam_cc::env::set_config_dir(e, Some(cfg.into_os_string()));
    });
    let planted = fx.plant_login(
        "00000000000000c0",
        Plant {
            credential: true,
            ..Plant::default()
        },
    );
    let cfg = fx.env.home.join("cfg");
    fs::remove_file(&cfg).unwrap();
    symlink(&planted.home, &cfg).unwrap();
    let live = fx.paths().credentials_file;
    assert_eq!(fs::read(&live).unwrap(), planted.credential);

    let warnings = sweep(&fx);

    the_warning_naming(&warnings, &planted.dir);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(fs::read(&live).unwrap(), planted.credential);
    assert!(planted.dir.join("record").is_file());
}

#[test]
fn a_home_that_is_a_link_is_left_and_its_target_untouched() {
    let fx = Fx::new();
    let planted = fx.plant_login(
        "00000000000000a5",
        Plant {
            credential: true,
            ..Plant::default()
        },
    );
    let other = fx.dir.path().join("other-home");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join(".credentials.json"), b"another home's login").unwrap();
    fs::remove_dir_all(&planted.home).unwrap();
    symlink(&other, &planted.home).unwrap();

    let warnings = sweep(&fx);

    the_warning_naming(&warnings, &planted.dir);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(
        fs::read(other.join(".credentials.json")).unwrap(),
        b"another home's login"
    );
    assert!(
        fs::symlink_metadata(&planted.home)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_kept(&fx, &planted.items, &planted.credential);
}

#[test]
fn a_record_that_does_not_read_is_left() {
    let fx = Fx::new();
    let planted = fx.plant_login(
        "00000000000000b0",
        Plant {
            record: Some(b"{".to_vec()),
            credential: true,
            ..Plant::default()
        },
    );
    assert!(!planted.items.is_empty());
    for item in &planted.items {
        fx.kc.set_panic_on_delete(&item.service, true);
    }

    let warnings = sweep(&fx);

    the_warning_naming(&warnings, &planted.dir);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_kept(&fx, &planted.items, &planted.credential);
    assert_eq!(
        fs::read(planted.home.join(".credentials.json")).unwrap(),
        planted.credential
    );
    assert_eq!(fs::read(planted.dir.join("record")).unwrap(), b"{");
}

#[test]
fn a_record_naming_items_its_provider_would_not_is_left() {
    let fx = Fx::new();
    let id = fx.add("a@x.co", "rt-a");
    let vault = fx.kc.get(SERVICE, id.as_str()).unwrap();
    let vault_item = ItemName {
        service: SERVICE.into(),
        account: id.as_str().into(),
    };
    let names_the_vault = fx.plant_login(
        "00000000000000a1",
        Plant {
            items: Some(vec![vault_item]),
            ..Plant::default()
        },
    );
    let other_items = fx.cc.home_items(&fx.env, "/elsewhere/login/home");
    for item in &other_items {
        fx.kc
            .put(&item.service, &item.account, b"another home's item");
    }
    let names_another_spelling = fx.plant_login(
        "00000000000000a2",
        Plant {
            items: Some(other_items.clone()),
            ..Plant::default()
        },
    );

    let warnings = sweep(&fx);

    assert_eq!(warnings.len(), 2, "{warnings:?}");
    the_warning_naming(&warnings, &names_the_vault.dir);
    the_warning_naming(&warnings, &names_another_spelling.dir);
    assert_eq!(fx.kc.get(SERVICE, id.as_str()), Some(vault));
    assert_kept(&fx, &other_items, b"another home's item");
    assert!(names_the_vault.dir.is_dir());
    assert!(names_another_spelling.dir.is_dir());
}

#[test]
fn nothing_under_login_is_followed() {
    // `login/` itself a link to an outside directory holding `x/`, which has no `record`.
    {
        let fx = Fx::new();
        let outside = fx.dir.path().join("outside");
        fs::create_dir_all(outside.join("x")).unwrap();
        fs::create_dir_all(fx.env.data_dir()).unwrap();
        let root = login_root(&fx.env);
        symlink(&outside, &root).unwrap();

        let warnings = sweep(&fx);

        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains(&root.display().to_string()),
            "{warnings:?}"
        );
        assert!(outside.join("x").is_dir());
    }
    // An entry that is a link to an outside directory that looks like a leftover.
    {
        let fx = Fx::new();
        let outside = fx.dir.path().join("outside");
        fs::create_dir_all(outside.join("home")).unwrap();
        fs::write(outside.join("lock"), b"").unwrap();
        fs::write(outside.join("home/.credentials.json"), b"outside").unwrap();
        let root = login_root(&fx.env);
        fs::create_dir_all(&root).unwrap();
        let entry = root.join("00000000000000e5");
        symlink(&outside, &entry).unwrap();

        let warnings = sweep(&fx);

        the_warning_naming(&warnings, &entry);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(
            fs::read(outside.join("home/.credentials.json")).unwrap(),
            b"outside"
        );
        assert!(outside.join("lock").is_file());
    }
    // A `lock` that is a FIFO, and one that is a link to an outside file.
    {
        let fx = Fx::new();
        let fifo = fx.plant_login(
            "00000000000000f1",
            Plant {
                credential: true,
                ..Plant::default()
            },
        );
        fs::remove_file(fifo.dir.join("lock")).unwrap();
        mkfifo(&fifo.dir.join("lock"));
        let linked = fx.plant_login(
            "00000000000000f2",
            Plant {
                credential: true,
                ..Plant::default()
            },
        );
        let outside = fx.dir.path().join("outside-lock");
        fs::write(&outside, b"an outside file").unwrap();
        fs::remove_file(linked.dir.join("lock")).unwrap();
        symlink(&outside, linked.dir.join("lock")).unwrap();

        let warnings = sweep(&fx);

        assert_eq!(warnings.len(), 2, "{warnings:?}");
        for planted in [&fifo, &linked] {
            the_warning_naming(&warnings, &planted.dir);
            assert_kept(&fx, &planted.items, &planted.credential);
            assert_eq!(
                fs::read(planted.home.join(".credentials.json")).unwrap(),
                planted.credential
            );
        }
        assert_eq!(fs::read(&outside).unwrap(), b"an outside file");
    }
    // A `record` that is a link to another entry's `record`: that entry is left too (its `lock`
    // is a link) and is no running login, so only the link keeps its items.
    {
        let fx = Fx::new();
        let target = fx.plant_login(
            "00000000000000a7",
            Plant {
                credential: true,
                ..Plant::default()
            },
        );
        let outside = fx.dir.path().join("outside-lock");
        fs::write(&outside, b"").unwrap();
        fs::remove_file(target.dir.join("lock")).unwrap();
        symlink(&outside, target.dir.join("lock")).unwrap();
        let linked = fx.plant_login("00000000000000a8", Plant::default());
        fs::remove_file(linked.dir.join("record")).unwrap();
        symlink(target.dir.join("record"), linked.dir.join("record")).unwrap();

        let warnings = sweep(&fx);

        the_warning_naming(&warnings, &linked.dir);
        the_warning_naming(&warnings, &target.dir);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_kept(&fx, &target.items, &target.credential);
        assert!(linked.home.is_dir());
    }
}

#[test]
fn a_copied_leftover_never_deletes_the_item_a_running_login_holds() {
    let fx = Fx::new();
    let running = fx.plant_login(
        "00000000000000c1",
        Plant {
            credential: true,
            held: true,
            ..Plant::default()
        },
    );
    let copy = fx.plant_login("00000000000000c2", Plant::default());
    fs::copy(running.dir.join("record"), copy.dir.join("record")).unwrap();

    let warnings = sweep(&fx);

    let warning = the_warning_naming(&warnings, &copy.dir);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warning.contains("it is kept, with its `home`"), "{warning}");
    let not_deleted = listed_after(warning, "with the Keychain items it names, not deleted");
    for item in &running.items {
        assert!(not_deleted.contains(&item.service), "{warning}");
    }
    assert_kept(&fx, &running.items, &running.credential);
    assert!(copy.dir.join("record").is_file());
    assert!(running.dir.join("record").is_file());
    drop(running);
}

#[test]
fn a_stopped_cleanup_says_what_it_did_to_each_item() {
    let fx = Fx::new();
    let planted = fx.plant_login(
        "00000000000000d2",
        Plant {
            credential: true,
            ..Plant::default()
        },
    );
    let [oauth, managed] = &planted.items[..] else {
        panic!("{:?}", planted.items);
    };
    assert!(oauth.service.starts_with("Claude Code-credentials-"));
    fx.kc.set_fail_delete(&managed.service, true);

    let warnings = sweep(&fx);

    let warning = the_warning_naming(&warnings, &planted.dir);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let unconfirmed = listed_after(warning, "whose deletion could not be confirmed");
    assert!(unconfirmed.contains(&managed.service), "{warning}");
    assert!(!unconfirmed.contains(&oauth.service), "{warning}");
    let deleted = listed_after(warning, ", its Keychain items");
    assert!(deleted.contains(&oauth.service), "{warning}");
    assert!(!deleted.contains(&managed.service), "{warning}");
    assert!(warning.contains("tries again"), "{warning}");
    assert_deleted(&fx, std::slice::from_ref(oauth));
    assert_kept(&fx, std::slice::from_ref(managed), &planted.credential);
    assert!(planted.dir.join("record").is_file());

    fx.kc.set_fail_delete(&managed.service, false);
    let warnings = sweep(&fx);

    assert!(warnings.is_empty(), "{warnings:?}");
    assert_deleted(&fx, std::slice::from_ref(managed));
    assert!(gone(&planted.dir));
}

#[test]
fn an_interruption_anywhere_is_finished_by_the_next_sweep() {
    let fx = Fx::new();
    let root = login_root(&fx.env);
    let empty = root.join("00000000000000e0");
    fs::create_dir_all(&empty).unwrap();
    let locked_only = root.join("00000000000000e1");
    fs::create_dir_all(&locked_only).unwrap();
    fs::write(locked_only.join("lock"), b"").unwrap();
    let stuck = fx.plant_login(
        "00000000000000e2",
        Plant {
            credential: true,
            ..Plant::default()
        },
    );
    assert!(!stuck.items.is_empty());
    let junk = stuck.dir.join("junk");
    fs::create_dir(&junk).unwrap();
    fs::write(junk.join("f"), b"x").unwrap();
    fs::set_permissions(&junk, fs::Permissions::from_mode(0o500)).unwrap();

    let warnings = sweep(&fx);

    let warning = the_warning_naming(&warnings, &stuck.dir).to_owned();
    fs::set_permissions(&junk, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(gone(&empty));
    assert!(gone(&locked_only));
    assert_deleted(&fx, &stuck.items);
    assert!(gone(&stuck.home));
    assert!(stuck.dir.join("record").is_file());
    assert!(stuck.dir.join("lock").is_file());
    assert!(warning.contains("its `home` removed"), "{warning}");
    let deleted = listed_after(&warning, ", its Keychain items");
    for item in &stuck.items {
        assert!(deleted.contains(&item.service), "{warning}");
    }
    assert!(warning.contains("tries again"), "{warning}");

    let warnings = sweep(&fx);

    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(gone(&stuck.dir));
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_login_directory_is_private_locked_and_recorded() {
    let fx = Fx::new();
    let leftover = fx.plant_login(
        "00000000000000b0",
        Plant {
            record: Some(b"{".to_vec()),
            ..Plant::default()
        },
    );
    let mut warnings = Vec::new();

    let set_up = fx
        .engine
        .set_up_login_dir(&*fx.cc, None, &mut warnings)
        .unwrap();

    let dir = &set_up.dir;
    assert_eq!(dir.path().parent().unwrap(), login_root(&fx.env));
    assert_eq!(mode(dir.path()), 0o700);
    assert_eq!(mode(&dir.home()), 0o700);
    assert_eq!(mode(&dir.path().join("record")), 0o600);
    let spelling = fx
        .cc
        .profile_spelling(&fs::canonicalize(dir.home()).unwrap());
    let Read::Present(record) = LoginRecord::read(dir.path()) else {
        panic!("the record does not read");
    };
    assert_eq!(Some(&record), dir.record());
    assert_eq!(record.provider, fx.provider());
    assert_eq!(record.spelling, spelling);
    assert_eq!(record.items, fx.cc.home_items(&fx.env, &spelling));
    assert!(!record.items.is_empty());
    let lock = dir.path().join("lock");
    assert_eq!(probe_lock(&lock).unwrap(), LockProbe::Held);
    assert!(set_up.launcher.is_none());
    assert!(!dir.path().join("open-url").exists());
    the_warning_naming(&warnings, &leftover.dir);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(mutation_lock_free(&fx.env));

    drop(set_up);

    assert_eq!(probe_lock(&lock).unwrap(), LockProbe::Free);
}

#[cfg(target_os = "linux")]
#[test]
fn a_home_its_spelling_does_not_name_is_never_used() {
    let fx = Fx::with(Platform::Linux, |e| {
        e.xdg_data_home = Some(e.home.join("cafe\u{0301}"));
    });

    let err = fx
        .engine
        .set_up_login_dir(&*fx.cc, None, &mut Vec::new())
        .unwrap_err();

    assert_eq!(err.kind(), "invalid-input", "{err}");
    assert!(entries(&login_root(&fx.env)).is_empty());
    assert!(!fx.env.home.join("caf\u{e9}").exists());
}

#[test]
fn a_login_root_that_is_not_a_directory_is_never_used() {
    let fx = Fx::new();
    let data = fx.env.data_dir();
    fs::create_dir_all(&data).unwrap();
    let root = login_root(&fx.env);
    let outside = fx.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, &root).unwrap();

    let err = fx
        .engine
        .set_up_login_dir(&*fx.cc, None, &mut Vec::new())
        .unwrap_err();

    assert_eq!(err.kind(), "io", "{err}");
    assert!(err.to_string().contains(&root.display().to_string()));
    assert!(entries(&outside).is_empty());

    fs::remove_file(&root).unwrap();
    fs::write(&root, b"a file").unwrap();
    let before = entries(&data);

    let err = fx
        .engine
        .set_up_login_dir(&*fx.cc, None, &mut Vec::new())
        .unwrap_err();

    assert_eq!(err.kind(), "io", "{err}");
    assert!(err.to_string().contains(&root.display().to_string()));
    assert_eq!(entries(&data), before);
    assert_eq!(fs::read(&root).unwrap(), b"a file");
}

#[test]
fn a_home_without_keychain_items_never_asks_who_holds_them() {
    for platform in [Platform::Linux, Platform::MacOs] {
        let fx = Fx::with_platform(platform);
        let sessions = fx.env.data_dir().join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        symlink("loop", sessions.join("loop")).unwrap();

        let made = fx.engine.set_up_login_dir(&*fx.cc, None, &mut Vec::new());

        match (platform, made) {
            (Platform::Linux, made) => assert!(made.is_ok(), "{:?}", made.err()),
            (Platform::MacOs, made) => {
                let err = made.expect_err("its items' claims cannot be listed");
                assert_eq!(err.kind(), "io", "{err}");
            }
        }
    }
}

#[test]
fn cleaning_up_removes_the_items_the_home_and_the_directory() {
    for platform in [Platform::MacOs, Platform::Linux] {
        let fx = Fx::with_platform(platform);
        let set_up = set_up(&fx);
        let dir = set_up.dir.path().to_path_buf();
        let home = set_up.dir.home();
        let items = log_in(&fx, &set_up);
        assert_eq!(items.is_empty(), platform == Platform::Linux);

        fx.engine
            .clean_up_login_dir(set_up.dir, LoginEnd::Stored)
            .unwrap();

        assert_deleted(&fx, &items);
        assert!(gone(&home));
        assert!(gone(&dir));
    }
}

#[test]
fn a_cleanup_after_a_signal_still_runs() {
    let fx = Fx::new();
    let set_up = set_up(&fx);
    let dir = set_up.dir.path().to_path_buf();
    let home = set_up.dir.home();
    let items = log_in(&fx, &set_up);
    fx.env.cancel.request(2);

    fx.engine
        .clean_up_login_dir(set_up.dir, LoginEnd::NotStored("x".into()))
        .unwrap();

    assert_deleted(&fx, &items);
    assert!(gone(&home));
    assert!(gone(&dir));
    assert_eq!(fx.env.cancel.requested(), Some(2));

    // A newer signal that arrives during the cleanup is the one that stays.
    #[cfg(feature = "test-hooks")]
    {
        let fx = Fx::new();
        let later = crate::set_up(&fx);
        let dir = later.dir.path().to_path_buf();
        let cancel = fx.env.cancel.clone();
        fx.engine.on_point(
            "login-credential-gone",
            Box::new(move || cancel.request(15)),
        );
        fx.env.cancel.request(2);

        fx.engine
            .clean_up_login_dir(later.dir, LoginEnd::NotStored("x".into()))
            .unwrap();

        assert!(gone(&dir));
        assert_eq!(fx.env.cancel.requested(), Some(15));
    }
}

#[test]
fn a_failed_cleanup_keeps_the_directory_and_the_next_sweep_finishes_it() {
    let fx = Fx::new();
    let set_up = set_up(&fx);
    let dir = set_up.dir.path().to_path_buf();
    let items = log_in(&fx, &set_up);
    fx.kc.set_fail_delete(&items[0].service, true);

    let err = fx
        .engine
        .clean_up_login_dir(set_up.dir, LoginEnd::NotStored("x".into()))
        .unwrap_err();

    assert_eq!(err.kind(), "login-cleanup-failed", "{err}");
    let text = err.to_string();
    for part in [
        dir.display().to_string(),
        items[0].service.clone(),
        "nothing was stored".into(),
        "tries again".into(),
    ] {
        assert!(text.contains(&part), "{text}");
    }
    assert!(dir.join("record").is_file());

    fx.kc.set_fail_delete(&items[0].service, false);
    let warnings = sweep(&fx);

    assert!(warnings.is_empty(), "{warnings:?}");
    assert_deleted(&fx, &items);
    assert!(gone(&dir));
}

#[test]
fn cleaning_up_a_directory_that_was_moved_reports_it() {
    let moved_text = |err: EngineError| {
        assert_eq!(err.kind(), "login-cleanup-failed", "{err}");
        let text = err.to_string();
        assert!(text.contains("nothing was stored"), "{text}");
        assert!(text.contains("no longer this login's directory"), "{text}");
        assert!(text.contains("credential file"), "{text}");
        assert!(text.contains("were deleted"), "{text}");
        assert!(!text.contains("tries again"), "{text}");
    };
    // Renamed away, and another directory put at its path.
    {
        let fx = Fx::new();
        let set_up = set_up(&fx);
        let dir = set_up.dir.path().to_path_buf();
        let items = log_in(&fx, &set_up);
        let away = fx.dir.path().join("moved-away");
        fs::rename(&dir, &away).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("other"), b"another directory's").unwrap();

        let err = fx
            .engine
            .clean_up_login_dir(set_up.dir, LoginEnd::NotStored("x".into()))
            .unwrap_err();

        moved_text(err);
        assert_deleted(&fx, &items);
        assert_eq!(
            fs::read(away.join("home/.credentials.json")).unwrap(),
            b"credential"
        );
        assert!(away.join("record").is_file());
        assert_eq!(fs::read(dir.join("other")).unwrap(), b"another directory's");
    }
    // `login/` itself removed while the browser was open.
    {
        let fx = Fx::new();
        let set_up = set_up(&fx);
        let dir = set_up.dir.path().to_path_buf();
        let items = log_in(&fx, &set_up);
        let away = fx.dir.path().join("login-away");
        fs::rename(login_root(&fx.env), &away).unwrap();

        let err = fx
            .engine
            .clean_up_login_dir(set_up.dir, LoginEnd::NotStored("x".into()))
            .unwrap_err();

        moved_text(err);
        assert_deleted(&fx, &items);
        let name = dir.file_name().unwrap();
        assert_eq!(
            fs::read(away.join(name).join("home/.credentials.json")).unwrap(),
            b"credential"
        );
        assert!(away.join(name).join("record").is_file());
    }
}

#[cfg(feature = "test-hooks")]
mod with_hooks {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use tagteam_core::AccountId;
    use tagteam_engine::login::browser::BrowserCommand;
    use tagteam_provider::profile::ProfileMarker;

    use super::*;

    fn browser(program: PathBuf, args: &[&str]) -> BrowserCommand {
        BrowserCommand {
            dotted: "test".into(),
            program,
            args: args.iter().map(|a| (*a).to_owned()).collect(),
        }
    }

    const FIRST: &str = "0000000000000001";
    const SECOND: &str = "0000000000000002";

    /// The `home` spelling and Keychain items a login directory called `name` would have.
    fn named(fx: &Fx, name: &str) -> (String, Vec<ItemName>) {
        let root = login_root(&fx.env);
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let home = fs::canonicalize(&root).unwrap().join(name).join("home");
        let spelling = fx.cc.profile_spelling(&home);
        let items = fx.cc.home_items(&fx.env, &spelling);
        (spelling, items)
    }

    fn marker_naming(fx: &Fx, profile: &Path, id: &AccountId, spelling: &str) {
        fs::create_dir_all(profile).unwrap();
        ProfileMarker {
            provider: fx.provider(),
            account_id: id.clone(),
            config_dir: spelling.to_owned(),
            outer: fx.cc.outer_home(&fx.env),
        }
        .write(profile)
        .unwrap();
    }

    fn the_second_is_used(fx: &Fx) {
        let made = set_up(fx);
        assert_eq!(made.dir.path(), login_root(&fx.env).join(SECOND));
        assert!(gone(&login_root(&fx.env).join(FIRST)));
    }

    #[test]
    fn a_name_whose_items_are_taken_is_never_used() {
        // A stored account's profile names the first home's spelling.
        {
            let fx = Fx::new();
            let (spelling, _) = named(&fx, FIRST);
            let id = fx.add("a@x.co", "rt-a");
            marker_naming(&fx, &fx.profile_dir(&id), &id, &spelling);
            fx.engine.queue_login_names(&[FIRST, SECOND]);

            the_second_is_used(&fx);
        }
        // An orphaned `sessions/<x>` does.
        {
            let fx = Fx::new();
            let (spelling, _) = named(&fx, FIRST);
            let orphan = fx.env.data_dir().join("sessions/orphan");
            marker_naming(&fx, &orphan, &AccountId::from_string("gone"), &spelling);
            fx.engine.queue_login_names(&[FIRST, SECOND]);

            the_second_is_used(&fx);
        }
        // An item exists under the first name's OAuth item.
        {
            let fx = Fx::new();
            let (_, items) = named(&fx, FIRST);
            fx.kc.put(&items[0].service, &items[0].account, b"not ours");
            fx.engine.queue_login_names(&[FIRST, SECOND]);

            the_second_is_used(&fx);

            assert_kept(&fx, &items[..1], b"not ours");
        }
        // A running login's record names those items.
        {
            let fx = Fx::new();
            let (spelling, _) = named(&fx, FIRST);
            let running = fx.plant_login(
                "00000000000000aa",
                Plant {
                    spelling: Some(spelling),
                    held: true,
                    ..Plant::default()
                },
            );
            fx.engine.queue_login_names(&[FIRST, SECOND]);

            the_second_is_used(&fx);

            assert!(running.dir.join("record").is_file());
        }
        // The Keychain cannot say whether the first name's item exists.
        {
            let fx = Fx::new();
            let (_, items) = named(&fx, FIRST);
            fx.kc
                .set_unreadable(&items[0].service, &items[0].account, true);
            let leftover = fx.plant_login(
                "00000000000000b0",
                Plant {
                    record: Some(b"{".to_vec()),
                    ..Plant::default()
                },
            );
            fx.engine.queue_login_names(&[FIRST, SECOND]);
            let mut warnings = Vec::new();

            let err = fx
                .engine
                .set_up_login_dir(&*fx.cc, None, &mut warnings)
                .unwrap_err();

            assert_eq!(err.kind(), "unreadable", "{err}");
            assert_eq!(entries(&login_root(&fx.env)), ["00000000000000b0"]);
            the_warning_naming(&warnings, &leftover.dir);
        }
        // Sixteen names in a row are taken.
        {
            let fx = Fx::new();
            let names: Vec<String> = (1..=17).map(|n| format!("{n:016x}")).collect();
            for name in &names[..16] {
                let (_, items) = named(&fx, name);
                fx.kc.put(&items[0].service, &items[0].account, b"taken");
            }
            let queued: Vec<&str> = names.iter().map(String::as_str).collect();
            fx.engine.queue_login_names(&queued);

            let err = fx
                .engine
                .set_up_login_dir(&*fx.cc, None, &mut Vec::new())
                .unwrap_err();

            assert_eq!(err.kind(), "io", "{err}");
            assert!(
                err.to_string()
                    .contains("no login directory name with new Keychain items in 16 tries"),
                "{err}"
            );
            assert!(entries(&login_root(&fx.env)).is_empty());
        }
    }

    #[test]
    fn a_second_login_leaves_a_directory_set_up_but_not_started() {
        let fx = Fx::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let at = |name: &'static str| -> Box<dyn Fn() + Send + Sync> {
            let (seen, env) = (seen.clone(), fx.env.clone());
            Box::new(move || seen.lock().unwrap().push((name, !mutation_lock_free(&env))))
        };
        fx.engine.on_point("login-dir-made", at("login-dir-made"));
        fx.engine
            .also_on_point("login-recorded", at("login-recorded"));
        let command = browser(PathBuf::from("/usr/bin/true"), &["--new"]);

        let first = fx
            .engine
            .set_up_login_dir(&*fx.cc, Some(&command), &mut Vec::new())
            .unwrap();

        assert_eq!(
            *seen.lock().unwrap(),
            [("login-dir-made", true), ("login-recorded", true)]
        );
        let record = fs::read(first.dir.path().join("record")).unwrap();
        let launcher = fs::read(first.launcher.as_ref().unwrap()).unwrap();
        let mut warnings = Vec::new();

        let second = fx
            .engine_with_env(fx.env.clone())
            .set_up_login_dir(&*fx.cc, None, &mut warnings)
            .unwrap();

        assert!(warnings.is_empty(), "{warnings:?}");
        assert_ne!(second.dir.path(), first.dir.path());
        assert_eq!(fs::read(first.dir.path().join("record")).unwrap(), record);
        assert_eq!(
            fs::read(first.launcher.as_ref().unwrap()).unwrap(),
            launcher
        );
        assert!(first.dir.home().is_dir());
    }

    #[test]
    fn a_set_up_that_fails_leaves_nothing() {
        let fx = Fx::new();
        let command = browser(PathBuf::from("/usr/bin/true"), &[]);
        for point in ["login-dir-made", "login-recorded"] {
            fx.engine.fail_at(Some(point));

            let err = fx
                .engine
                .set_up_login_dir(&*fx.cc, Some(&command), &mut Vec::new())
                .unwrap_err();

            assert!(err.to_string().contains(point), "{err}");
            assert!(entries(&login_root(&fx.env)).is_empty(), "{point}");
        }
    }

    #[test]
    fn a_set_up_whose_cleanup_fails_says_why_it_was_cleaned_up() {
        let fails_cleaning = |fx: &Fx, why: &str| {
            let err = fx
                .engine
                .set_up_login_dir(&*fx.cc, None, &mut Vec::new())
                .unwrap_err();
            let dir = login_root(&fx.env).join(FIRST);
            assert_eq!(err.kind(), "login-cleanup-failed", "{err}");
            let text = err.to_string();
            assert!(text.contains(&dir.display().to_string()), "{text}");
            assert!(text.contains(why), "{text}");
            assert!(dir.join("lock").is_file(), "{text}");
            dir
        };

        // Set-up fails once its record names an item the cleanup cannot delete.
        let fx = Fx::new();
        let (_, items) = named(&fx, FIRST);
        let (kc, item) = (fx.kc.clone(), items[0].clone());
        fx.engine.on_point(
            "login-recorded",
            Box::new(move || {
                kc.put(&item.service, &item.account, b"the child's");
                kc.set_fail_delete(&item.service, true);
            }),
        );
        fx.engine.fail_at(Some("login-recorded"));
        fx.engine.queue_login_names(&[FIRST]);
        let dir = fails_cleaning(&fx, "injected failure at login-recorded");
        assert!(dir.join("record").is_file());

        // The name's items are taken, and the cleanup of its directory stops.
        let fx = Fx::new();
        let (_, items) = named(&fx, FIRST);
        fx.kc.put(&items[0].service, &items[0].account, b"not ours");
        fx.engine.fail_at(Some("login-credential-gone"));
        fx.engine.queue_login_names(&[FIRST]);
        fails_cleaning(&fx, "Keychain items were taken");
        assert_kept(&fx, &items[..1], b"not ours");
    }

    #[test]
    fn the_lock_and_record_go_last_under_the_guard() {
        let fx = Fx::new();
        let set_up = set_up(&fx);
        let dir = set_up.dir.path().to_path_buf();
        let home = set_up.dir.home();
        let items = log_in(&fx, &set_up);
        let seen = Arc::new(Mutex::new(None));
        let (env, kc, probe) = (fx.env.clone(), fx.kc.clone(), seen.clone());
        let (watched_dir, watched_home, watched_items) = (dir.clone(), home.clone(), items);
        fx.engine.on_point(
            "login-credential-gone",
            Box::new(move || {
                *probe.lock().unwrap() = Some((
                    watched_items
                        .iter()
                        .all(|i| kc.get(&i.service, &i.account).is_none()),
                    gone(&watched_home),
                    watched_dir.join("lock").is_file(),
                    watched_dir.join("record").is_file(),
                    !mutation_lock_free(&env),
                ));
            }),
        );

        fx.engine
            .clean_up_login_dir(set_up.dir, LoginEnd::Stored)
            .unwrap();

        assert_eq!(*seen.lock().unwrap(), Some((true, true, true, true, true)));
        assert!(gone(&dir));
    }
}

#[test]
fn an_interrupted_set_up_is_removed_by_the_sweep_and_by_purge_without_a_keychain_call() {
    let fx = Fx::new();
    let interrupted = |fx: &Fx| {
        let root = login_root(&fx.env);
        let dir = root.join("00000000000000d7");
        fs::create_dir_all(dir.join("home")).unwrap();
        fs::write(dir.join("lock"), b"").unwrap();
        // The path as `login_root` spells it, and as it resolves: a cleanup that named either
        // one's items would be told by `calls_naming`.
        let spelled = dir.join("home");
        let resolved = fs::canonicalize(&dir).unwrap().join("home");
        let mut items = Vec::new();
        for path in [spelled, resolved] {
            let spelling = fx.cc.profile_spelling(&path);
            for item in fx.cc.home_items(&fx.env, &spelling) {
                if !items.contains(&item) {
                    items.push(item);
                }
            }
        }
        assert!(!items.is_empty());
        for item in &items {
            fx.kc.put(&item.service, &item.account, b"another login's");
        }
        (dir, items)
    };
    let untouched = |fx: &Fx, items: &[ItemName]| {
        assert_kept(fx, items, b"another login's");
        for item in items {
            assert_eq!(fx.kc.calls_naming(&item.service), 0, "{item:?}");
        }
    };

    let (dir, items) = interrupted(&fx);
    let warnings = sweep(&fx);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(gone(&dir));
    untouched(&fx, &items);

    let (dir, items) = interrupted(&fx);
    let report = fx
        .engine
        .purge(&fx.engine.purge_plan(None).unwrap())
        .unwrap();
    assert_eq!(report.logins, 1);
    assert_eq!(report.failures, Vec::<(String, String)>::new());
    assert!(gone(&dir));
    untouched(&fx, &items);
}
