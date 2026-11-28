mod common;

use std::ffi::OsString;
use std::fs;

use common::{API_KEY, FakeFx, Fx, crashed_switch, credential, held_lock, mutation_lock_free};
use tagteam_core::AccountId;
use tagteam_engine::EngineError;
use tagteam_engine::login::dir::login_root;
use tagteam_engine::login::{LoginRequest, LoginStarted, Replace};
use tagteam_engine::settings::config_path;
use tagteam_engine::vault::SERVICE;
use tagteam_fake::FakeAgent;
use tagteam_provider::Provider;

fn start(fx: &Fx, req: &LoginRequest) -> Result<LoginStarted, EngineError> {
    fx.engine.start_login(req, &mut Vec::new())
}

fn refused(fx: &Fx, req: &LoginRequest) -> EngineError {
    match start(fx, req) {
        Err(e) => e,
        Ok(_) => panic!("the login started"),
    }
}

fn begin(fx: &Fx, req: &LoginRequest, warnings: &mut Vec<String>) -> LoginStarted {
    match fx.engine.start_login(req, warnings) {
        Ok(started) => started,
        Err(e) => panic!("the login did not start: {e}"),
    }
}

fn for_account(fx: &Fx, id: &AccountId) -> LoginRequest {
    LoginRequest {
        account: Some(id.clone()),
        ..fx.login_request()
    }
}

fn write_config(fx: &Fx, body: &str) {
    let path = config_path(&fx.env);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn a_vault_that_refuses_the_probe_refuses_login_n_before_the_child_starts() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let stored = fx.vault_bytes(&a);
    fx.kc.set_fail_write(SERVICE, true);
    for setting in [None, Some(false)] {
        if let Some(on) = setting {
            fx.set_keychain_file_fallback(on);
        }
        let err = refused(&fx, &for_account(&fx, &a));
        assert_eq!(err.kind(), "vault-unwritable", "{err}");
        assert!(!login_root(&fx.env).exists());
    }
    fx.kc.set_fail_write(SERVICE, false);
    assert_eq!(fx.vault_bytes(&a), stored);
}

#[test]
fn an_unresolved_journal_refuses_login_before_the_child_starts() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let b = fx.add("b@x.co", "rt-b");
    crashed_switch(&fx, &b, &a);
    fx.set_live_credential(&credential("x@x.co", "rt-x"));
    let (vault_a, vault_b) = (fx.vault_bytes(&a), fx.vault_bytes(&b));

    let err = refused(&fx, &fx.login_request());
    assert_eq!(err.kind(), "interrupted-switch", "{err}");
    assert!(!login_root(&fx.env).exists());
    assert_eq!((fx.vault_bytes(&a), fx.vault_bytes(&b)), (vault_a, vault_b));
}

#[test]
fn start_login_refuses_before_anything_exists() {
    let kind = |fx: &Fx, req: &LoginRequest| {
        let err = refused(fx, req);
        assert!(!login_root(&fx.env).exists(), "{err}");
        err.kind()
    };

    let both = FakeFx::with_fake(FakeAgent::new().without_login());
    let req = LoginRequest {
        provider: both.fake_provider(),
        ..both.fx.login_request()
    };
    let err = match both.engine.start_login(&req, &mut Vec::new()) {
        Err(e) => e,
        Ok(_) => panic!("the login started"),
    };
    assert_eq!(err.kind(), "login-unsupported");
    assert!(
        err.to_string()
            .ends_with("then run `tagteam add --provider fake-agent`"),
        "{err}"
    );
    assert!(!login_root(&both.fx.env).exists());

    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let key = fx.add_api_key(API_KEY);
    assert_eq!(kind(&fx, &for_account(&fx, &key)), "api-key-account");

    let landed = fx.vault_bytes(&key).unwrap();
    fx.begin_replacement_with(&a, &landed, &Fx::oauth_account("a@x.co"), "api_key", false);
    assert_eq!(kind(&fx, &for_account(&fx, &a)), "api-key-account");

    let bad_email = LoginRequest {
        email: Some("nope".into()),
        ..fx.login_request()
    };
    assert_eq!(kind(&fx, &bad_email), "invalid-input");

    let over_a = LoginRequest {
        position: Some(1),
        ..fx.login_request()
    };
    assert_eq!(kind(&fx, &over_a), "needs-confirmation");

    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    write_config(
        &fx,
        "[provider.claude-code.login.browsers]\n\"a@x.co\" = []\n",
    );
    assert_eq!(kind(&fx, &for_account(&fx, &a)), "invalid-input");

    let fx = Fx::new();
    let a = fx.add("a@x.co", "rt-a");
    assert_eq!(kind(&fx, &for_account(&fx, &a)), "launch-command-missing");
}

#[test]
fn a_confirmation_names_the_occupant_it_was_given_for() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let b = fx.add("b@x.co", "rt-b");
    let at = |replace| LoginRequest {
        position: Some(2),
        replace,
        ..fx.login_request()
    };
    let occupant = |err: EngineError| match err {
        EngineError::NeedsConfirmation {
            position: 2, id, ..
        } => id,
        other => panic!("{other:?}"),
    };

    assert_eq!(occupant(refused(&fx, &at(Replace::Ask))), b);

    fx.engine.move_to(&a, 2).unwrap();
    assert_eq!(occupant(refused(&fx, &at(Replace::Account(b)))), a);
    assert!(!login_root(&fx.env).exists());

    assert!(start(&fx, &at(Replace::Account(a.clone()))).is_ok());
    let own_position = LoginRequest {
        account: Some(a),
        ..at(Replace::Ask)
    };
    assert!(start(&fx, &own_position).is_ok());
}

#[test]
fn start_login_sets_up_the_login_command() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    fx.add("b@x.co", "rt-b");
    write_config(
        &fx,
        "[provider.claude-code.login.browsers]\n\"a@x.co\" = [\"/bin/sh\"]\n\"b@x.co\" = []\n",
    );
    let mut warnings = Vec::new();
    let started = begin(&fx, &for_account(&fx, &a), &mut warnings);

    assert!(
        warnings.iter().any(|w| w.contains("\"b@x.co\"")),
        "{warnings:?}"
    );
    let spelling = &started.dir().record().unwrap().spelling;
    let session = fx.cc.session_env(spelling);
    let spec = started.spec();
    assert_eq!(spec.program, fx.dir.path().join("bin/claude"));
    assert_eq!(spec.args, fx.cc.login_args(Some("a@x.co")).unwrap());
    let mut set = session.set.clone();
    set.push((
        OsString::from("BROWSER"),
        started.dir().path().join("open-url").into_os_string(),
    ));
    assert_eq!(spec.set, set);
    assert!(
        spec.set
            .contains(&("CLAUDE_CONFIG_DIR".into(), spelling.into()))
    );
    assert_eq!(spec.remove, session.remove);
    assert_eq!(spec.cwd, None);
    assert!(mutation_lock_free(&fx.env));
    drop(held_lock(&fx.env, &a));

    fs::remove_file(config_path(&fx.env)).unwrap();
    let plain = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
    assert!(plain.spec().set.iter().all(|(name, _)| name != "BROWSER"));

    let token = fx
        .engine
        .add_token(fx.add_token_options("sk-ant-oat01-setup"))
        .unwrap()
        .account;
    assert_eq!(token.email.as_deref(), Some("setup-token-3@token.local"));
    let placeholder = begin(&fx, &for_account(&fx, &token.id), &mut Vec::new());
    assert_eq!(placeholder.spec().args, fx.cc.login_args(None).unwrap());
}
