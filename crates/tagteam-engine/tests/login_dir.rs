mod common;

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use common::{Fx, Plant};
use tagteam_cc::live::Platform;
use tagteam_engine::Engine;
use tagteam_engine::login::dir::login_root;
use tagteam_engine::vault::SERVICE;
use tagteam_provider::{ItemName, Provider};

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
