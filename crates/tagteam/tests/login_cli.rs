//! `tagteam login` through the real binary, and the fake `claude` it runs. Needs
//! `--features test-support`.
#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use common::{
    FAKE_LOGIN_URL, browser_recorder, cc_item_file, fake_claude, fake_claude_calls, recorded,
    short_tempdir,
};
use tagteam_cc::ClaudeCode;
use tagteam_cc::live::Platform;
use tagteam_provider::{Env, FileKeychain, Identity, Provider, Read};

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
