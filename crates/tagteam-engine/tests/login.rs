mod common;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{
    API_KEY, FakeFx, Fx, account_lock_free, crashed_switch, credential, held_lock, identity,
    mutation_lock_free, owner, vault_fp,
};
use serde_json::json;
use tagteam_cc::env::{CONFIG_DIR, SECURE_STORAGE_DIR};
use tagteam_cc::live::Platform;
use tagteam_core::AccountId;
use tagteam_engine::lifecycle::AddTokenOptions;
use tagteam_engine::login::dir::login_root;
use tagteam_engine::login::{ChildEnd, LoginOutcome, LoginRequest, LoginStarted, Replace};
use tagteam_engine::oracle::Oracle;
use tagteam_engine::settings::config_path;
use tagteam_engine::store::AccountRow;
use tagteam_engine::vault::SERVICE;
use tagteam_engine::{EngineError, EventKind, EventSource};
use tagteam_fake::FakeAgent;
use tagteam_provider::splice::remove_top_level;
use tagteam_provider::{Credential, Env, Identity, ItemName, Provider};

fn start(fx: &Fx, req: &LoginRequest) -> Result<LoginStarted, EngineError> {
    fx.engine.start_login(req, &mut Vec::new())
}

fn finish(fx: &Fx, started: LoginStarted) -> Result<LoginOutcome, EngineError> {
    fx.engine.finish_login(started, Ok(ChildEnd::Exited(0)))
}

/// `start_login`, the child logging in as `email` with `rt`, the oracle affirming that login,
/// then `finish_login`.
fn log_in(fx: &Fx, req: &LoginRequest, email: &str, rt: &str) -> Result<LoginOutcome, EngineError> {
    let started = begin(fx, req, &mut Vec::new());
    fx.child_logs_in(&started, email, rt);
    fx.oracle.set(Some(owner(email)));
    finish(fx, started)
}

fn refused_login(fx: &Fx, req: &LoginRequest, email: &str, rt: &str) -> EngineError {
    match log_in(fx, req, email, rt) {
        Err(e) => e,
        Ok(done) => panic!("the login was stored: {done:?}"),
    }
}

/// How many entries `login/` holds.
fn login_dirs(fx: &Fx) -> usize {
    fs::read_dir(login_root(&fx.env)).map_or(0, Iterator::count)
}

fn items_of(started: &LoginStarted) -> Vec<ItemName> {
    started.dir().record().unwrap().items.clone()
}

fn gone(fx: &Fx, items: &[ItemName]) -> bool {
    items
        .iter()
        .all(|i| fx.kc.get(&i.service, &i.account).is_none())
}

type Stored = (
    Vec<AccountRow>,
    Vec<Option<Vec<u8>>>,
    BTreeMap<(String, String), Vec<u8>>,
);

/// Every account row, each one's vault entry, and every current generation in the Keychain's
/// vault, whichever account it is under (a `.prev` is what the replacement path leaves).
fn stored(fx: &Fx) -> Stored {
    let rows = fx.engine.store().unwrap().all_accounts().unwrap();
    let vaults = rows.iter().map(|r| fx.vault_bytes(&r.id)).collect();
    let items = fx
        .kc
        .items()
        .into_iter()
        .filter(|((service, account), _)| service == SERVICE && !account.ends_with(".prev"))
        .collect();
    (rows, vaults, items)
}

fn row(fx: &Fx, id: &AccountId) -> AccountRow {
    fx.engine.store().unwrap().account(id).unwrap().unwrap()
}

/// An oracle that counts its calls and affirms `a@x.co`.
#[derive(Default)]
struct Counting(AtomicUsize);

impl Oracle for Counting {
    fn resolve(&self, _: &dyn Provider, _: &Credential) -> Option<Identity> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Some(owner("a@x.co"))
    }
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

    for var in [CONFIG_DIR, SECURE_STORAGE_DIR] {
        let fx = Fx::login_ready();
        let a = fx.add("a@x.co", "rt-a");
        let locks = fx.env.data_dir().join("locks");
        let _ = fs::remove_file(locks.join(format!("{a}.lock")));
        let mut env = fx.env.clone();
        env.homes.insert(var.into(), "relative/live".into());
        let engine = fx.engine_with_env(env);
        let (rows, names) = (stored(&fx), lock_names(&locks));
        for req in [fx.login_request(), for_account(&fx, &a)] {
            let err = match engine.start_login(&req, &mut Vec::new()) {
                Err(e) => e,
                Ok(_) => panic!("{var}: the login started"),
            };
            assert_eq!(err.kind(), "deletion-refused", "{var}: {err}");
            assert!(
                err.to_string().contains("nothing was started"),
                "{var}: {err}"
            );
            assert!(!login_root(&fx.env).exists(), "{var}");
            assert_eq!(stored(&fx), rows, "{var}");
            assert_eq!(lock_names(&locks), names, "{var}: a lock file was made");
        }
    }
}

#[test]
fn a_login_refused_over_the_live_paths_never_opens_the_store() {
    for var in [CONFIG_DIR, SECURE_STORAGE_DIR] {
        let fx = Fx::login_ready();
        let store = fx.env.data_dir().join("tagteam.db");
        fs::create_dir_all(fx.env.data_dir()).unwrap();
        fs::write(&store, b"not a database").unwrap();
        let mut env = fx.env.clone();
        env.homes.insert(var.into(), "relative/live".into());
        let engine = fx.engine_with_env(env);
        let tree = || {
            let mut names: Vec<_> = fs::read_dir(fx.env.data_dir())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            names.sort();
            names
        };
        let before = tree();

        for req in [
            fx.login_request(),
            for_account(&fx, &AccountId::from_string("no-such-account")),
        ] {
            let err = match engine.start_login(&req, &mut Vec::new()) {
                Err(e) => e,
                Ok(_) => panic!("{var}: the login started"),
            };
            assert_eq!(err.kind(), "deletion-refused", "{var}: {err}");
            assert_eq!(fs::read(&store).unwrap(), b"not a database", "{var}");
            assert_eq!(tree(), before, "{var}: something was created");
        }
    }
}

/// The names in `locks/`, sorted; none when it is absent.
fn lock_names(locks: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(locks)
        .into_iter()
        .flatten()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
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

#[test]
fn finish_login_stores_the_login_as_an_explicit_replacement() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    fx.add("b@x.co", "rt-b");
    fx.quarantine(&a, "invalid_grant", &vault_fp(&fx, &a));
    let live = fx.live_credential();
    let config = fs::read(fx.paths().global_config).unwrap();
    let epoch = row(&fx, &a).login_epoch;

    let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
    let items = items_of(&started);
    fx.child_logs_in(&started, "a@x.co", "rt-new");
    fx.oracle.set(Some(owner("a@x.co")));
    let done = finish(&fx, started).unwrap();

    assert_eq!((&done.account.id, done.created), (&a, false));
    assert_eq!(fx.vault_refresh_token(&a).as_deref(), Some("rt-new"));
    let now = row(&fx, &a);
    assert_eq!(now.login_epoch, epoch + 1);
    assert_eq!(now.quarantine_reason, None);
    let event = fx.engine.store().unwrap().events().unwrap().pop().unwrap();
    assert_eq!(
        (event.kind, event.source, event.to_id),
        (EventKind::Login, EventSource::Cli, Some(a.clone()))
    );
    assert_eq!(fx.live_credential(), live);
    assert_eq!(fs::read(fx.paths().global_config).unwrap(), config);
    assert_eq!(login_dirs(&fx), 0);
    assert!(gone(&fx, &items));

    let done = log_in(&fx, &fx.login_request(), "c@x.co", "rt-c").unwrap();
    assert!(done.created);
    assert_eq!(done.account.position, 3);
    assert_eq!(done.account.email.as_deref(), Some("c@x.co"));
    assert_eq!(
        fx.vault_refresh_token(&done.account.id).as_deref(),
        Some("rt-c")
    );
    assert_eq!(login_dirs(&fx), 0);
}

#[test]
fn a_login_for_another_account_stores_nothing_and_names_what_it_got() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    write_config(
        &fx,
        "[provider.claude-code.login.browsers]\n\"a@x.co\" = [\"/bin/sh\"]\n",
    );
    let before = stored(&fx);

    let err = refused_login(&fx, &for_account(&fx, &a), "c@x.co", "rt-c");
    assert_eq!(err.kind(), "login-mismatch", "{err}");
    let text = err.to_string();
    assert!(text.contains("c@x.co"), "{text}");
    assert!(
        text.contains("provider.claude-code.login.browsers.\"a@x.co\""),
        "{text}"
    );
    assert_eq!(stored(&fx), before);
    assert_eq!(login_dirs(&fx), 0);

    let other_email = LoginRequest {
        email: Some("z@x.co".into()),
        ..fx.login_request()
    };
    let err = refused_login(&fx, &other_email, "c@x.co", "rt-c");
    assert_eq!(err.kind(), "login-mismatch", "{err}");
    assert_eq!(stored(&fx), before);
    assert_eq!(login_dirs(&fx), 0);

    let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
    fx.engine.remove(&a).unwrap();
    let before = stored(&fx);
    fx.child_logs_in(&started, "a@x.co", "rt-new");
    fx.oracle.set(Some(owner("a@x.co")));
    let err = finish(&fx, started).unwrap_err();
    assert_eq!(err.kind(), "no-such-account", "{err}");
    assert_eq!(stored(&fx), before);
    assert_eq!(login_dirs(&fx), 0);
}

#[test]
fn a_login_onto_an_api_key_account_is_refused_under_its_lock() {
    let fx = Fx::login_ready();
    let k = fx
        .engine
        .add_token(AddTokenOptions {
            email: Some("k@x.co".into()),
            ..fx.add_token_options(API_KEY)
        })
        .unwrap()
        .account;
    let key = fx.vault_bytes(&k.id).unwrap();
    for email in [None, Some("k@x.co")] {
        let req = LoginRequest {
            email: email.map(Into::into),
            ..fx.login_request()
        };
        let err = refused_login(&fx, &req, "k@x.co", "rt-k");
        assert_eq!(err.kind(), "api-key-account", "{err}");
        assert_eq!(fx.vault_bytes(&k.id).unwrap(), key);
        assert_eq!(login_dirs(&fx), 0);
    }

    for finished in [true, false] {
        let fx = Fx::login_ready();
        let a = fx.add("a@x.co", "rt-a");
        let key = fx.vault_bytes(&fx.add_api_key(API_KEY)).unwrap();
        let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
        if finished {
            fx.replace_login(&a, &key, "api_key");
        } else {
            fx.begin_replacement_with(&a, &key, &Fx::oauth_account("a@x.co"), "api_key", false);
        }
        fx.child_logs_in(&started, "a@x.co", "rt-new");
        fx.oracle.set(Some(owner("a@x.co")));
        let err = finish(&fx, started).unwrap_err();
        assert_eq!(err.kind(), "api-key-account", "finished {finished}: {err}");
        assert_eq!(fx.vault_bytes(&a).unwrap(), key);
        assert_eq!(login_dirs(&fx), 0);
    }
}

#[test]
fn a_confirmed_occupant_that_changed_while_the_browser_was_open_is_refused() {
    let at_2 = |fx: &Fx| LoginRequest {
        position: Some(2),
        replace: Replace::Any,
        ..fx.login_request()
    };

    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    fx.add("b@x.co", "rt-b");
    let started = begin(&fx, &at_2(&fx), &mut Vec::new());
    fx.child_logs_in(&started, "c@x.co", "rt-c");
    fx.oracle.set(Some(owner("c@x.co")));
    fx.engine.move_to(&a, 2).unwrap();
    let before = stored(&fx);
    match finish(&fx, started) {
        Err(EngineError::NeedsConfirmation {
            position: 2, id, ..
        }) => assert_eq!(id, a),
        other => panic!("{other:?}"),
    }
    assert_eq!(stored(&fx), before);
    assert_eq!(login_dirs(&fx), 0);

    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let b = fx.add("b@x.co", "rt-b");
    let done = log_in(&fx, &at_2(&fx), "b@x.co", "rt-new").unwrap();
    assert_eq!((&done.account.id, done.created), (&b, false));
    assert_eq!(fx.vault_refresh_token(&b).as_deref(), Some("rt-new"));
    let positions: Vec<(u32, AccountId)> = stored(&fx)
        .0
        .into_iter()
        .map(|r| (r.position, r.id))
        .collect();
    assert_eq!(positions, [(1, a), (2, b)]);
}

#[test]
fn a_login_whose_directory_was_replaced_never_reads_it() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let oracle = Arc::new(Counting::default());
    let engine = fx.engine_with_oracle(oracle.clone());
    let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
    let items = items_of(&started);
    fx.child_logs_in(&started, "a@x.co", "rt-new");
    let other = fx.dir.path().join("other-home");
    fs::create_dir(&other).unwrap();
    fs::write(
        other.join(".claude.json"),
        json!({"oauthAccount": Fx::oauth_account("a@x.co")}).to_string(),
    )
    .unwrap();
    let theirs = Fx::credential_json("a@x.co", "rt-other").to_string();
    fs::write(other.join(".credentials.json"), &theirs).unwrap();
    let home = started.dir().home();
    fs::remove_dir_all(&home).unwrap();
    symlink(&other, &home).unwrap();
    let before = stored(&fx);

    let err = engine
        .finish_login(started, Ok(ChildEnd::Exited(0)))
        .unwrap_err();
    assert_eq!(err.kind(), "login-cleanup-failed", "{err}");
    assert!(err.to_string().contains("nothing was stored"), "{err}");
    assert_eq!(oracle.0.load(Ordering::SeqCst), 0);
    assert_eq!(stored(&fx), before);
    assert!(gone(&fx, &items));
    assert_eq!(
        fs::read_to_string(other.join(".credentials.json")).unwrap(),
        theirs
    );

    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let oracle = Arc::new(Counting::default());
    let engine = fx.engine_with_oracle(oracle.clone());
    let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
    let items = items_of(&started);
    fx.child_logs_in(&started, "a@x.co", "rt-new");
    let root = login_root(&fx.env);
    let moved = fx.dir.path().join("login-moved");
    fs::rename(&root, &moved).unwrap();
    symlink(&moved, &root).unwrap();
    let before = stored(&fx);

    let err = engine
        .finish_login(started, Ok(ChildEnd::Exited(0)))
        .unwrap_err();
    assert_eq!(err.kind(), "login-cleanup-failed", "{err}");
    let text = err.to_string();
    assert!(text.contains("nothing was stored"), "{text}");
    assert!(text.contains("were not deleted"), "{text}");
    assert!(text.contains(&items[0].service), "{text}");
    assert_eq!(oracle.0.load(Ordering::SeqCst), 0);
    assert_eq!(stored(&fx), before);
    assert!(fx.kc.get(&items[0].service, &items[0].account).is_some());
}

#[test]
fn a_live_credential_linked_to_the_account_s_vault_file_is_never_written_through() {
    let fx = Fx::login_ready_on(Platform::Linux);
    let a = fx.add("a@x.co", "rt-a");
    let vault_file = fx.env.data_dir().join(format!("vault/{a}.json"));
    let live = fx.paths().credentials_file;
    fs::remove_file(&live).unwrap();
    symlink(&vault_file, &live).unwrap();
    let (live_bytes, vault) = (fs::read(&live).unwrap(), fx.vault_bytes(&a));

    let err = refused_login(&fx, &for_account(&fx, &a), "a@x.co", "rt-new");
    assert_eq!(err.kind(), "deletion-refused", "{err}");
    assert_eq!(fs::read(&live).unwrap(), live_bytes);
    assert_eq!(fx.vault_bytes(&a), vault);
    assert_eq!(login_dirs(&fx), 0);
}

/// Login spec §3.4 "Ownership": only the login directory's `lock` is held while the oracle
/// answers. This one moves the directory away before it answers.
struct MovesTheDirectory {
    env: Env,
    account: AccountId,
    dir: PathBuf,
    to: PathBuf,
}

impl Oracle for MovesTheDirectory {
    fn resolve(&self, _: &dyn Provider, _: &Credential) -> Option<Identity> {
        assert!(mutation_lock_free(&self.env));
        assert!(account_lock_free(&self.env, &self.account));
        fs::rename(&self.dir, &self.to).unwrap();
        Some(owner("a@x.co"))
    }
}

#[test]
fn a_login_whose_directory_went_while_the_oracle_answered_stores_nothing() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
    let items = items_of(&started);
    let dir = started.dir().path().to_path_buf();
    fx.child_logs_in(&started, "a@x.co", "rt-new");
    let engine = fx.engine_with_oracle(Arc::new(MovesTheDirectory {
        env: fx.env.clone(),
        account: a.clone(),
        dir: dir.clone(),
        to: fx.dir.path().join("went"),
    }));
    let before = stored(&fx);

    let err = engine
        .finish_login(started, Ok(ChildEnd::Exited(0)))
        .unwrap_err();
    assert_eq!(err.kind(), "login-cleanup-failed", "{err}");
    let text = err.to_string();
    assert_eq!(text.matches("nothing was stored").count(), 1, "{text}");
    assert!(text.contains(&dir.display().to_string()), "{text}");
    assert_eq!(stored(&fx), before);
    assert!(gone(&fx, &items));
}

/// a, quarantined, and a login for it whose child logged in as a with `rt-new`; the recorded
/// item cannot be deleted, so the cleanup fails and its error says what the store step read.
#[cfg(feature = "test-hooks")]
fn stuck_login(vault: Option<&[u8]>) -> (Fx, AccountId, LoginStarted) {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    if let Some(bytes) = vault {
        fx.put_vault(&a, bytes);
    }
    fx.quarantine(&a, "invalid_grant", &vault_fp(&fx, &a));
    let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
    fx.kc.set_fail_delete(&items_of(&started)[0].service, true);
    fx.child_logs_in(&started, "a@x.co", "rt-new");
    fx.oracle.set(Some(owner("a@x.co")));
    (fx, a, started)
}

#[cfg(feature = "test-hooks")]
fn cleanup_says(fx: &Fx, started: LoginStarted) -> String {
    let err = finish(fx, started).unwrap_err();
    assert_eq!(err.kind(), "login-cleanup-failed", "{err}");
    err.to_string()
}

#[cfg(feature = "test-hooks")]
#[test]
fn whether_the_login_was_stored_is_what_reconciliation_made_true() {
    let (fx, a, started) = stuck_login(None);
    fx.engine.fail_at(Some("commit-after-vault"));
    let text = cleanup_says(&fx, started);
    assert!(text.starts_with("the login was stored"), "{text}");
    assert_eq!(fx.vault_refresh_token(&a).as_deref(), Some("rt-new"));

    let (fx, a, started) = stuck_login(None);
    let (was, vault) = (row(&fx, &a), fx.vault_bytes(&a));
    fx.kc.set_fail_write(SERVICE, true);
    let text = cleanup_says(&fx, started);
    assert!(text.starts_with("nothing was stored"), "{text}");
    assert_eq!(row(&fx, &a), was);
    assert_eq!(fx.vault_bytes(&a), vault);

    let mut same = Fx::credential_json("a@x.co", "rt-new");
    same["claudeAiOauth"]["accessToken"] = json!("at-other");
    let same = same.to_string().into_bytes();

    let (fx, a, started) = stuck_login(Some(&same));
    let epoch = row(&fx, &a).login_epoch;
    fx.kc.set_fail_write(SERVICE, true);
    let text = cleanup_says(&fx, started);
    assert!(text.starts_with("the login was stored"), "{text}");
    let now = row(&fx, &a);
    assert_eq!((now.login_epoch, now.quarantine_reason), (epoch + 1, None));

    let (fx, a, started) = stuck_login(Some(&same));
    let was = row(&fx, &a);
    fx.engine.fail_at(Some("commit-before-write"));
    let text = cleanup_says(&fx, started);
    assert!(text.starts_with("nothing was stored"), "{text}");
    assert_eq!(row(&fx, &a), was);
    assert_eq!(fx.vault_bytes(&a).unwrap(), same);

    let (fx, a, started) = stuck_login(None);
    fx.kc.set_unreadable(SERVICE, a.as_str(), true);
    let text = cleanup_says(&fx, started);
    assert!(text.starts_with("the login may have been stored"), "{text}");

    let fx = Fx::login_ready();
    fx.add("a@x.co", "rt-a");
    let started = begin(&fx, &fx.login_request(), &mut Vec::new());
    fx.kc.set_fail_delete(&items_of(&started)[0].service, true);
    fx.child_logs_in(&started, "c@x.co", "rt-c");
    fx.oracle.set(Some(owner("c@x.co")));
    fx.kc.set_misread(SERVICE, true);
    fx.kc.set_fail_delete(SERVICE, true);
    let text = cleanup_says(&fx, started);
    assert!(text.starts_with("the login may have been stored"), "{text}");
    assert!(!text.contains("nothing was stored"), "{text}");
    let rows = stored(&fx).0;
    assert!(rows.iter().all(|r| r.email.as_deref() != Some("c@x.co")));
    assert!(
        fx.kc
            .items()
            .keys()
            .any(|(service, account)| service == SERVICE
                && !account.ends_with(".prev")
                && rows.iter().all(|r| r.id.as_str() != account))
    );
}

#[test]
fn a_login_keeps_the_account_uuid_the_oracle_confirmed() {
    let fx = Fx::login_ready();
    let child = |started: &LoginStarted, rt: &str| {
        fx.child_logs_in(started, "c@x.co", rt);
        let oauth = json!({"emailAddress": "c@x.co", "organizationUuid": "org-1"});
        fs::write(
            started.dir().home().join(".claude.json"),
            json!({"oauthAccount": oauth}).to_string(),
        )
        .unwrap();
    };
    let confirmed = |uuid: &str| Identity {
        org_uuid: "org-1".into(),
        account_uuid: Some(uuid.into()),
        ..identity("c@x.co")
    };

    let started = begin(&fx, &fx.login_request(), &mut Vec::new());
    child(&started, "rt-c");
    fx.oracle.set(Some(confirmed("uuid-a")));
    let c = finish(&fx, started).unwrap().account;
    assert_eq!(c.account_uuid.as_deref(), Some("uuid-a"));
    assert_eq!(row(&fx, &c.id).account_uuid.as_deref(), Some("uuid-a"));

    let (was, vault) = (row(&fx, &c.id), fx.vault_bytes(&c.id));
    let started = begin(&fx, &for_account(&fx, &c.id), &mut Vec::new());
    child(&started, "rt-other");
    fx.oracle.set(Some(confirmed("uuid-b")));
    let err = finish(&fx, started).unwrap_err();
    assert_eq!(err.kind(), "identity-conflict", "{err}");
    assert_eq!(row(&fx, &c.id), was);
    assert_eq!(fx.vault_bytes(&c.id), vault);
    assert_eq!(login_dirs(&fx), 0);
}

#[test]
fn a_failed_commit_says_what_it_stored() {
    let fails_to_write = |vault: Option<&[u8]>, unreadable: bool| {
        let fx = Fx::login_ready();
        let a = fx.add("a@x.co", "rt-a");
        if let Some(bytes) = vault {
            fx.put_vault(&a, bytes);
        }
        let epoch = row(&fx, &a).login_epoch;
        let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
        fx.child_logs_in(&started, "a@x.co", "rt-new");
        fx.oracle.set(Some(owner("a@x.co")));
        fx.kc.set_fail_write(SERVICE, true);
        fx.kc.set_unreadable(SERVICE, a.as_str(), unreadable);
        let err = finish(&fx, started).unwrap_err();
        assert_eq!(err.kind(), "vault", "{err}");
        assert_eq!(login_dirs(&fx), 0);
        (err.to_string(), row(&fx, &a).login_epoch - epoch)
    };
    let mut same = Fx::credential_json("a@x.co", "rt-new");
    same["claudeAiOauth"]["accessToken"] = json!("at-other");
    let same = same.to_string().into_bytes();

    let (text, moved) = fails_to_write(Some(&same), false);
    assert!(text.ends_with("; the login was stored"), "{text}");
    assert_eq!(moved, 1);
    let (text, _) = fails_to_write(None, true);
    assert!(text.ends_with("; the login may have been stored"), "{text}");
    let (text, moved) = fails_to_write(None, false);
    assert!(!text.contains("stored"), "{text}");
    assert_eq!(moved, 0);
}

#[test]
fn an_unverified_or_foreign_credential_is_never_stored() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let vault = fx.vault_bytes(&a);
    let unresolved = Identity {
        account_uuid: None,
        ..owner("a@x.co")
    };
    for (answer, kind) in [
        (None, "login-unverified"),
        (Some(unresolved), "login-unverified"),
        (Some(owner("c@x.co")), "owner-mismatch"),
    ] {
        let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
        fx.child_logs_in(&started, "a@x.co", "rt-new");
        fx.oracle.set(answer);
        let err = finish(&fx, started).unwrap_err();
        assert_eq!(err.kind(), kind, "{err}");
        assert!(err.to_string().contains("nothing was stored"), "{err}");
        if kind == "login-unverified" {
            assert!(err.to_string().contains("try again"), "{err}");
        }
        assert_eq!(fx.vault_bytes(&a), vault);
        assert_eq!(login_dirs(&fx), 0);
    }

    let engine = fx.engine_with_oracle(Arc::new(SignalledWhileAnswering(fx.env.clone())));
    let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
    fx.child_logs_in(&started, "a@x.co", "rt-new");
    let err = engine
        .finish_login(started, Ok(ChildEnd::Exited(0)))
        .unwrap_err();
    assert_eq!(
        (err.kind(), err.signal()),
        ("interrupted", Some(2)),
        "{err}"
    );
    assert_eq!(fx.vault_bytes(&a), vault);
    assert_eq!(login_dirs(&fx), 0);
}

/// An oracle that gives no answer because a signal arrived while it was asked.
struct SignalledWhileAnswering(Env);

impl Oracle for SignalledWhileAnswering {
    fn resolve(&self, _: &dyn Provider, _: &Credential) -> Option<Identity> {
        self.0.cancel.request(2);
        None
    }
}

#[test]
fn login_onto_a_session_owned_occupant_is_refused_before_anything_is_written() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let b = fx.add("b@x.co", "rt-b");
    let _held = fx.hold_reservation(&fx.make_profile(&a));
    let over_a = LoginRequest {
        position: Some(1),
        replace: Replace::Any,
        ..fx.login_request()
    };

    let err = refused_login(&fx, &over_a, "c@x.co", "rt-c");
    assert_eq!(err.kind(), "session-owned", "{err}");
    let positions: Vec<(u32, AccountId)> = stored(&fx)
        .0
        .into_iter()
        .map(|r| (r.position, r.id))
        .collect();
    assert_eq!(positions, [(1, a.clone()), (2, b)]);
    assert!(fx.vault_bytes(&a).is_some());
    assert_eq!(login_dirs(&fx), 0);
}

#[test]
fn a_new_account_for_the_unmanaged_live_login_is_never_captured_over() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    fx.login("x@x.co", "rt-old");

    let x = log_in(&fx, &fx.login_request(), "x@x.co", "rt-new")
        .unwrap()
        .account
        .id;
    assert!(fx.live_store_stale(&x));
    fx.switch_to(&a, false).unwrap();
    assert_eq!(fx.vault_refresh_token(&x).as_deref(), Some("rt-new"));
}

#[test]
fn what_login_says_follows_the_live_identity() {
    let fx = Fx::login_ready();
    fx.add("a@x.co", "rt-a");
    let b = fx.add("b@x.co", "rt-b");
    let done = log_in(&fx, &for_account(&fx, &b), "b@x.co", "rt-new").unwrap();
    assert!(
        done.warnings
            .iter()
            .any(|w| w.contains("keeps its old login until you run `tagteam switch 2 --force`")),
        "{done:?}"
    );
    fx.switch_to(&b, true).unwrap();
    assert_eq!(fx.live_refresh_token().as_deref(), Some("rt-new"));

    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let config = fx.paths().global_config;
    let without = remove_top_level(&fs::read(&config).unwrap(), "oauthAccount").unwrap();
    fs::write(&config, without).unwrap();
    let done = log_in(&fx, &for_account(&fx, &a), "a@x.co", "rt-new").unwrap();
    assert_eq!(
        done.notes,
        ["`tagteam switch 1` starts using it"],
        "{done:?}"
    );
    assert!(done.warnings.is_empty(), "{done:?}");
    fx.switch_to(&a, false).unwrap();
    assert_eq!(fx.live_refresh_token().as_deref(), Some("rt-new"));

    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    fx.login("x@x.co", "rt-x");
    let done = log_in(&fx, &for_account(&fx, &a), "a@x.co", "rt-new").unwrap();
    assert_eq!(
        done.notes,
        ["`tagteam switch 1` starts using it"],
        "{done:?}"
    );
    assert!(
        done.warnings
            .iter()
            .chain(&done.notes)
            .all(|t| !t.contains("--force")),
        "{done:?}"
    );

    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let _held = fx.hold_reservation(&fx.make_profile(&a));
    let done = log_in(&fx, &for_account(&fx, &a), "a@x.co", "rt-new").unwrap();
    assert!(
        done.warnings
            .iter()
            .any(|w| w.contains("keeps its login until it exits")),
        "{done:?}"
    );
}

#[test]
fn an_unreadable_live_identity_stores_nothing_and_cleans_up() {
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let started = begin(&fx, &for_account(&fx, &a), &mut Vec::new());
    let items = items_of(&started);
    fx.child_logs_in(&started, "a@x.co", "rt-new");
    fs::write(fx.paths().global_config, "{").unwrap();
    fx.oracle.set(Some(owner("a@x.co")));
    let before = stored(&fx);

    let err = finish(&fx, started).unwrap_err();
    assert_eq!(err.kind(), "unreadable", "{err}");
    assert_eq!(stored(&fx), before);
    assert_eq!(login_dirs(&fx), 0);
    assert!(gone(&fx, &items));
}

/// Starts a login for `req`, lets `child` stand for the child, and ends it as `end`: it fails as
/// `kind`, leaving nothing stored, no directory and no item under its record.
fn fails(
    fx: &Fx,
    req: &LoginRequest,
    child: impl FnOnce(&LoginStarted),
    end: ChildEnd,
    kind: &str,
) -> EngineError {
    let started = begin(fx, req, &mut Vec::new());
    let items = items_of(&started);
    child(&started);
    let before = stored(fx);
    let err = fx.engine.finish_login(started, Ok(end)).unwrap_err();
    assert_eq!(err.kind(), kind, "{err}");
    assert_eq!(stored(fx), before, "{err}");
    assert_eq!(login_dirs(fx), 0, "{err}");
    assert!(gone(fx, &items), "{err}");
    err
}

#[test]
fn a_failed_login_changes_nothing_and_leaves_no_directory() {
    const DONE: ChildEnd = ChildEnd::Exited(0);
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    let req = for_account(&fx, &a);
    fx.oracle.set(Some(owner("a@x.co")));
    let logs_in = |started: &LoginStarted| fx.child_logs_in(started, "a@x.co", "rt-new");

    fails(&fx, &req, logs_in, ChildEnd::Exited(3), "login-failed");
    fails(&fx, &req, logs_in, ChildEnd::Signalled(2), "interrupted");

    let identity_only = |started: &LoginStarted| {
        fs::write(
            started.dir().home().join(".claude.json"),
            json!({"oauthAccount": Fx::oauth_account("a@x.co")}).to_string(),
        )
        .unwrap();
    };
    let err = fails(&fx, &req, identity_only, DONE, "login-failed");
    assert!(err.to_string().contains("it wrote no credential"), "{err}");

    let credential_only = |started: &LoginStarted| {
        let item = &items_of(started)[0];
        let bytes = Fx::credential_json("a@x.co", "rt-new").to_string();
        fx.kc.put(&item.service, &item.account, bytes.as_bytes());
    };
    let err = fails(&fx, &req, credential_only, DONE, "login-failed");
    assert!(err.to_string().contains("it wrote no identity"), "{err}");

    let degraded = |started: &LoginStarted| {
        logs_in(started);
        let item = &items_of(started)[0];
        fx.kc
            .set_unreadable_secret(&item.service, &item.account, true);
        let bytes = Fx::credential_json("a@x.co", "rt-file").to_string();
        fs::write(started.dir().home().join(".credentials.json"), bytes).unwrap();
    };
    fails(&fx, &req, degraded, DONE, "degraded-read");

    let no_token = |started: &LoginStarted| {
        identity_only(started);
        let item = &items_of(started)[0];
        let empty = json!({"claudeAiOauth": {"accessToken": "", "refreshToken": ""}});
        fx.kc
            .put(&item.service, &item.account, empty.to_string().as_bytes());
    };
    let err = fails(&fx, &req, no_token, DONE, "login-failed");
    assert!(
        err.to_string().contains("its credential holds no token"),
        "{err}"
    );

    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    fx.oracle.set(Some(owner("a@x.co")));
    let signalled = |started: &LoginStarted| {
        fx.child_logs_in(started, "a@x.co", "rt-new");
        let item = &items_of(started)[0];
        fx.kc
            .set_unreadable_secret(&item.service, &item.account, true);
        fx.env.cancel.request(2);
    };
    fails(&fx, &for_account(&fx, &a), signalled, DONE, "interrupted");

    let fails_to_write = |fx: &Fx, req: &LoginRequest, email: &str| {
        fx.oracle.set(Some(owner(email)));
        let child = |started: &LoginStarted| {
            fx.child_logs_in(started, email, "rt-new");
            fx.kc.set_fail_write(SERVICE, true);
        };
        fails(fx, req, child, DONE, "vault");
        fx.kc.set_fail_write(SERVICE, false);
    };
    let fx = Fx::login_ready();
    let a = fx.add("a@x.co", "rt-a");
    fails_to_write(&fx, &for_account(&fx, &a), "a@x.co");
    assert_eq!(row(&fx, &a).replacing_fp, None);

    let recorded = fx.activation();
    assert_eq!(recorded.as_ref().map(|r| &r.account), Some(&a));
    fails_to_write(&fx, &fx.login_request(), "c@x.co");
    assert_eq!(fx.activation(), recorded);
    fx.login("x@x.co", "rt-old");
    fails_to_write(&fx, &fx.login_request(), "x@x.co");
    assert_eq!(fx.activation(), recorded);
}
