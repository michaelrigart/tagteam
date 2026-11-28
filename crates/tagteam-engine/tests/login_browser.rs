mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::{Fx, cc};
use tagteam_core::AccountId;
use tagteam_engine::EngineError;
use tagteam_engine::login::browser::{BrowserChoice, BrowserTarget};
use tagteam_engine::settings::config_path;
use tagteam_provider::Platform;

struct Accounts {
    fx: Fx,
    a: AccountId,
    b: AccountId,
    c: AccountId,
}

fn on_path(path: &str) -> Accounts {
    let path = path.to_owned();
    let fx = Fx::with(Platform::MacOs, move |e| {
        e.vars.insert("PATH".into(), path.into());
    });
    let a = fx.add("a@x.co", "rt-a");
    let b = fx.add("b@x.co", "rt-b");
    let c = fx.add("c@x.co", "rt-c");
    fx.engine.set_alias(&a, Some("work")).unwrap();
    Accounts { fx, a, b, c }
}

fn write_config(fx: &Fx, body: &str) {
    let path = config_path(&fx.env);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn choose(accounts: &Accounts, target: BrowserTarget) -> Result<BrowserChoice, EngineError> {
    accounts.fx.engine.login_browser(&cc(), &target)
}

fn refusal(result: Result<BrowserChoice, EngineError>) -> String {
    let err = result.unwrap_err();
    assert_eq!(err.kind(), "invalid-input", "{err}");
    err.to_string()
}

fn executable(path: &Path) {
    fs::write(path, "#!/bin/sh\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_entry_for_the_account_applies_by_alias_or_email() {
    let t = on_path("/bin");
    write_config(
        &t.fx,
        r#"
[provider.claude-code.login]
browser = ["sh", "default"]

[provider.claude-code.login.browsers]
"work" = ["/bin/sh", "w"]
"b@x.co" = ["/bin/sh", "e"]
"#,
    );
    let args = |target| {
        let choice = choose(&t, target).unwrap();
        assert!(choice.warnings.is_empty(), "{:?}", choice.warnings);
        let command = choice.command.unwrap();
        assert_eq!(command.program, Path::new("/bin/sh"));
        command.args
    };
    assert_eq!(args(BrowserTarget::Account(t.a.clone())), ["w"]);
    assert_eq!(args(BrowserTarget::Account(t.b.clone())), ["e"]);
    assert_eq!(args(BrowserTarget::Account(t.c.clone())), ["default"]);
    assert_eq!(args(BrowserTarget::Email("B@X.CO".into())), ["e"]);
    assert_eq!(args(BrowserTarget::Anyone), ["default"]);

    fs::remove_file(config_path(&t.fx.env)).unwrap();
    assert_eq!(choose(&t, BrowserTarget::Anyone).unwrap().command, None);
}

#[test]
fn a_relative_program_is_made_absolute() {
    let t = on_path("/bin");
    let dir = tempfile::tempdir().unwrap();
    let program = fs::canonicalize(dir.path()).unwrap().join("br");
    executable(&program);
    let cwd = fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
    let up = "../".repeat(cwd.components().count() - 1);
    let relative = format!(
        "{up}{}",
        program.strip_prefix("/").unwrap().to_str().unwrap()
    );
    write_config(
        &t.fx,
        &format!("[provider.claude-code.login.browsers]\n\"work\" = [{relative:?}]\n"),
    );
    let command = choose(&t, BrowserTarget::Account(t.a.clone()))
        .unwrap()
        .command
        .unwrap();
    assert!(command.program.is_absolute(), "{:?}", command.program);
    assert_eq!(
        fs::canonicalize(&command.program).unwrap(),
        fs::canonicalize(&program).unwrap()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_under_a_path_that_is_not_utf8_keeps_its_bytes() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let root = tempfile::tempdir().unwrap();
    let mut name = b"d".to_vec();
    name.push(0xff);
    let bin = root.path().join(OsString::from_vec(name));
    fs::create_dir(&bin).unwrap();
    executable(&bin.join("br"));
    let fx = Fx::with(Platform::Linux, |e| {
        e.vars.insert("PATH".into(), bin.clone().into_os_string());
    });
    let a = fx.add("a@x.co", "rt-a");
    fx.engine.set_alias(&a, Some("work")).unwrap();
    write_config(
        &fx,
        "[provider.claude-code.login.browsers]\n\"work\" = [\"br\"]\n",
    );
    let command = fx
        .engine
        .login_browser(&cc(), &BrowserTarget::Account(a))
        .unwrap()
        .command
        .unwrap();
    assert_eq!(command.program, bin.join("br"));
}

#[test]
fn a_position_key_never_applies() {
    let t = on_path("/bin");
    write_config(
        &t.fx,
        "[provider.claude-code.login.browsers]\n\"1\" = [\"sh\"]\n",
    );
    assert_eq!(
        choose(&t, BrowserTarget::Account(t.a.clone()))
            .unwrap()
            .command,
        None
    );
}

#[test]
fn a_bad_entry_refuses_only_the_login_it_applies_to() {
    let t = on_path("/bin");
    write_config(
        &t.fx,
        r#"
[provider.claude-code.login]
browser = ["sh", "default"]

[provider.claude-code.login.browsers]
"work" = []
"b@x.co" = ["sh", "b"]
"#,
    );
    let text = refusal(choose(&t, BrowserTarget::Account(t.a.clone())));
    assert!(
        text.contains("provider.claude-code.login.browsers.\"work\""),
        "{text}"
    );
    assert!(
        text.contains(&config_path(&t.fx.env).display().to_string()),
        "{text}"
    );
    assert!(text.ends_with(", so this login was not started"), "{text}");
    let b = choose(&t, BrowserTarget::Account(t.b.clone())).unwrap();
    assert_eq!(b.command.unwrap().args, ["b"]);
    assert_eq!(b.warnings.len(), 1, "{:?}", b.warnings);
    assert!(
        b.warnings[0].contains("provider.claude-code.login.browsers.\"work\""),
        "{:?}",
        b.warnings
    );
}

#[test]
fn entries_that_differ_conflict_and_equal_ones_are_one_command() {
    let t = on_path("/bin");
    write_config(
        &t.fx,
        r#"
[provider.claude-code.login.browsers]
"C@x.co" = ["sh", "1"]
"c@x.co" = ["sh", "2"]
"work" = ["sh", "w"]
"a@x.co" = ["sh", "other"]
"#,
    );
    let text = refusal(choose(&t, BrowserTarget::Email("c@x.co".into())));
    assert!(text.contains("browsers.\"C@x.co\""), "{text}");
    assert!(text.contains("browsers.\"c@x.co\""), "{text}");
    let text = refusal(choose(&t, BrowserTarget::Account(t.a.clone())));
    assert!(text.contains("browsers.\"work\""), "{text}");
    assert!(text.contains("browsers.\"a@x.co\""), "{text}");

    write_config(
        &t.fx,
        r#"
[provider.claude-code.login.browsers]
"C@x.co" = ["sh", "same"]
"c@x.co" = ["sh", "same"]
"work" = ["sh", "same"]
"a@x.co" = ["sh", "same"]
"#,
    );
    for target in [
        BrowserTarget::Email("c@x.co".into()),
        BrowserTarget::Account(t.a.clone()),
    ] {
        let command = choose(&t, target).unwrap().command.unwrap();
        assert_eq!(command.args, ["same"]);
    }
}

#[test]
fn a_program_not_on_path_is_refused() {
    let t = on_path("/bin");
    write_config(
        &t.fx,
        "[provider.claude-code.login]\nbrowser = [\"no-such-browser\"]\n",
    );
    let text = refusal(choose(&t, BrowserTarget::Anyone));
    assert!(text.contains("no-such-browser"), "{text}");
    assert!(text.contains("not on PATH"), "{text}");
    assert!(text.ends_with(", so this login was not started"), "{text}");

    write_config(
        &t.fx,
        "[provider.claude-code.login]\nbrowser = [\"/no/such/dir/firefox\", \"x\"]\n",
    );
    let text = refusal(choose(&t, BrowserTarget::Anyone));
    assert!(text.contains("`/no/such/dir/firefox`"), "{text}");
    assert!(text.contains("which is not an executable file"), "{text}");
    assert!(!text.contains("PATH"), "{text}");
    assert!(text.ends_with(", so this login was not started"), "{text}");
}

#[test]
fn a_malformed_fallback_refuses_a_login_with_no_entry_of_its_own() {
    let t = on_path("/bin");
    write_config(
        &t.fx,
        "[provider.claude-code.login]\nbrowser = []\n[provider.claude-code.login.browsers]\n\"work\" = [\"sh\", \"w\"]\n",
    );
    for target in [
        BrowserTarget::Anyone,
        BrowserTarget::Account(t.b.clone()),
        BrowserTarget::Email("b@x.co".into()),
    ] {
        let text = refusal(choose(&t, target));
        assert!(
            text.contains("provider.claude-code.login.browser`"),
            "{text}"
        );
        assert!(text.ends_with(", so this login was not started"), "{text}");
    }
    let own = choose(&t, BrowserTarget::Account(t.a.clone())).unwrap();
    assert_eq!(own.command.unwrap().args, ["w"]);
}
