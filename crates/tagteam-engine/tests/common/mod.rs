#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tagteam_cc::CLAUDE_CODE;
use tagteam_cc::endpoints::Endpoints;
use tagteam_cc::live::{LiveStore, Platform};
use tagteam_cc::records::parse_lstart;
use tagteam_cc::shape::compose;
use tagteam_cc::{CcPaths, ClaudeCode, ItemKind, keychain_account, keychain_service};
use tagteam_core::{AccountId, PollBudget, PollPlan, ProviderId, Window, WindowKind};
use tagteam_engine::account_lock::AccountLock;
use tagteam_engine::auto::{AutoEvent, EventSink};
use tagteam_engine::lifecycle::{AddOptions, AddTokenOptions};
use tagteam_engine::login::dir::{SetUp, login_root};
use tagteam_engine::login::{LoginRequest, LoginStarted, Replace};
use tagteam_engine::oracle::Oracle;
use tagteam_engine::registry::ProviderRegistry;
use tagteam_engine::session::detect_run_shell;
use tagteam_engine::settings::Settings;
use tagteam_engine::store::{
    Activation, Eligibility, JournalRow, LoginMeta, NewAccount, Reserve, Store,
};
use tagteam_engine::switch::{SwitchOutcome, SwitchRequest, SwitchTarget};
use tagteam_engine::vault::{FileVault, KeychainVault, SERVICE, Vault, VaultBackend, VaultError};
use tagteam_engine::{Engine, EngineConfig, EngineError, EventSource};
use tagteam_fake::{FAKE_AGENT, FakeAgent};
use tagteam_provider::http::Method;
use tagteam_provider::keychain::Keychain;
use tagteam_provider::liveness::{FakeProcess, FakeProcessProbe, ProcessProbe};
use tagteam_provider::process::{Captured, ProcessSpawner, ScriptedSpawner};
use tagteam_provider::profile::{
    LAUNCH_DIR, ProfileMarker, RunShell, Seed, canonical_profile_path, profile_path,
};
use tagteam_provider::security::{LINE_LIMIT, RunResult, Runner, SecurityCli};
use tagteam_provider::splice::{get_top_level, remove_top_level, replace_top_level};
use tagteam_provider::{
    Cancel, Clock, Credential, Env, FakeClock, FakeKeychain, FlockGuard, Identity, IdentitySurface,
    ItemName, MutationGuard, ProcessStamp, Provider, Read, ScriptedHttp,
};

pub fn identity(email: &str) -> Identity {
    Identity {
        label: email.into(),
        email: Some(email.into()),
        org_uuid: String::new(),
        org_name: None,
        account_uuid: None,
        raw: json!({"emailAddress": email}),
    }
}

/// What the oracle answers for `email`'s login as `Fx::oauth_account` shapes it: `identity` with
/// the account uuid `uuid-{email}`.
pub fn owner(email: &str) -> Identity {
    Identity {
        account_uuid: Some(format!("uuid-{email}")),
        ..identity(email)
    }
}

/// Two accounts sharing `email` in one provider, told apart only by their identity keys, as
/// Claude Code's email-and-org identity makes them.
pub fn add_same_email(fx: &Fx, email: &str) {
    let store = fx.engine.store().unwrap();
    for (n, org) in [(1, "org-1"), (2, "org-2")] {
        let id = AccountId::from_string(format!("same-{n}"));
        let key = format!("{email}\n{org}");
        store
            .insert_account(&NewAccount {
                id: &id,
                provider: &cc(),
                position: n,
                identity_key: &key,
                identity: &identity(email),
                kind: "oauth",
                alias: None,
                login_expires_at: None,
                added_at: 1,
            })
            .unwrap();
    }
}

/// Inserts an account whose identity key is `"<email>\n"`.
pub fn add(s: &Store, p: &ProviderId, id: &str, email: &str, pos: u32) -> AccountId {
    let aid = AccountId::from_string(id);
    let key = format!("{email}\n");
    s.insert_account(&NewAccount {
        id: &aid,
        provider: p,
        position: pos,
        identity_key: &key,
        identity: &identity(email),
        kind: "oauth",
        alias: None,
        login_expires_at: None,
        added_at: 1,
    })
    .unwrap();
    aid
}

pub fn cc() -> ProviderId {
    ProviderId::new("claude-code")
}

/// An oracle that answers whatever the test sets.
#[derive(Default)]
pub struct FixedOracle(pub Mutex<Option<Identity>>);

impl FixedOracle {
    pub fn set(&self, id: Option<Identity>) {
        *self.0.lock().unwrap() = id;
    }
}

impl Oracle for FixedOracle {
    fn resolve(&self, _p: &dyn Provider, _c: &Credential) -> Option<Identity> {
        self.0.lock().unwrap().clone()
    }
}

pub const CLAUDE_JSON: &str = r#"{
  "numStartups": 12,
  "projects": {
    "/work/app": {
      "allowedTools": [],
      "history": ["x"]
    }
  },
  "mcpServers": {
    "local": { "command": "srv" }
  },
  "userID": "user-7",
  "someFutureKey": { "n": 1e400 }
}
"#;

/// An API key an account is added with (`Fx::add_api_key`).
pub const API_KEY: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz";
/// A managed key that no stored account holds.
pub const STRAY_API_KEY: &str = "sk-ant-api03-stray-key-that-no-vault-holds";
/// A second API key no stored account starts with.
pub const OTHER_API_KEY: &str = "sk-ant-api03-zyxwvutsrqponmlkjihgfedcba";
/// The unsuffixed OAuth item an explicit `CLAUDE_CONFIG_DIR=~/.claude` fell back to before
/// Claude Code 2.1.286. Inert since (Appendix A.2): nothing may read, write or clear it.
pub const INERT_ITEM: &str = "Claude Code-credentials";
/// The unsuffixed managed-key item, inert in the same way.
pub const INERT_MANAGED_ITEM: &str = "Claude Code";

/// Sets one top-level key of the config at `path`, changing nothing else. A free function, so
/// a `'static` race callback can call it without borrowing the fixture.
pub fn splice_config_key(path: &Path, key: &str, value: &Value) {
    let doc = fs::read(path).unwrap();
    fs::write(path, replace_top_level(&doc, key, value).unwrap()).unwrap();
}

/// Replaces `oauthAccount` in the config at `path`, as CC does on a login.
pub fn splice_oauth_account(path: &Path, oauth_account: &Value) {
    splice_config_key(path, "oauthAccount", oauth_account);
}

/// Whether tagteam's mutation lock is free right now; takes and drops it if so. It asks under a
/// token of its own: a test that set `env`'s token would otherwise read every lock as taken.
pub fn mutation_lock_free(env: &Env) -> bool {
    let mut probe = env.clone();
    probe.cancel = Cancel::new();
    MutationGuard::acquire(&probe, Duration::ZERO).is_ok()
}

/// Whether `id`'s account lock is free right now; takes and drops it if so.
pub fn account_lock_free(env: &Env, id: &AccountId) -> bool {
    AccountLock::try_acquire(env, id).unwrap().is_some()
}

/// The mutation lock, taken directly under a token of its own, as `mutation_lock_free` takes it.
/// A test that plants a journal row through `Store::insert_journal` needs the token, and
/// `Engine::mutation_guard` would recover the row it plants (§9.1).
pub fn held_guard(env: &Env) -> MutationGuard {
    let mut env = env.clone();
    env.cancel = Cancel::new();
    MutationGuard::acquire(&env, MutationGuard::TIMEOUT).unwrap()
}

/// `id`'s account lock, taken directly under a token of its own. `Engine::lock_account` would
/// reconcile the replacement a test plants through `Store::begin_replacement` (§12.5).
pub fn held_lock(env: &Env, id: &AccountId) -> AccountLock {
    let mut env = env.clone();
    env.cancel = Cancel::new();
    AccountLock::acquire(&env, id, AccountLock::WAIT).unwrap()
}

/// A process that is gone: its journal rows are recoverable (§12.6). Shared by `recover.rs`
/// and `invariant.rs`, which both need to plant a crashed switch's journal row. The pid is one
/// no process can hold (above any pid_max), so `is_live()` is false on macOS (ESRCH) and on
/// Linux (no `/proc` entry). It must not spawn: a child forked while another test holds an
/// account lock keeps a duplicate of that lock's file description and makes a re-lock Busy.
pub fn dead_holder() -> ProcessStamp {
    ProcessStamp {
        pid: i32::MAX as u32,
        start: 0,
    }
}

/// The vault's fingerprint of `id`'s stored generation.
pub fn vault_fp(fx: &Fx, id: &AccountId) -> String {
    fx.cc
        .fingerprint(&fx.vault_bytes(id).unwrap())
        .unwrap()
        .as_str()
        .to_owned()
}

/// The row a switch from `from` to `to` writes at step 6, held by a process that has died. It
/// journals the target's `login_epoch`, as the switch does (§9.4 step 6).
pub fn crash_row(fx: &Fx, from: &AccountId, to: &AccountId) -> JournalRow {
    let store = fx.engine.store().unwrap();
    let from_row = store.account(from).unwrap().unwrap();
    let to_row = store.account(to).unwrap().unwrap();
    JournalRow {
        provider: fx.provider(),
        holder: dead_holder(),
        from_id: Some(from.clone()),
        to_id: to.clone(),
        from_fp: Some(vault_fp(fx, from)),
        from_identity: Some(from_row.identity_json),
        to_fp: vault_fp(fx, to),
        to_epoch: Some(to_row.login_epoch),
        started_at: 1,
        prior: None,
    }
}

/// What step 7 leaves live: the target credential, composed with the live machine-shared keys.
pub fn write_target_credential(fx: &Fx, to: &AccountId) {
    let live: Value = fx.live_credential().unwrap();
    let composed = compose(&fx.vault_bytes(to).unwrap(), live.as_object()).unwrap();
    fx.set_live_credential(&composed);
}

/// Leaves a journal row as a switch from `from` to `to` that died after step 6.
pub fn crashed_switch(fx: &Fx, from: &AccountId, to: &AccountId) {
    let row = crash_row(fx, from, to);
    fx.engine
        .store()
        .unwrap()
        .insert_journal(&held_guard(&fx.env), &row)
        .unwrap();
}

/// The provider's current journal row, if any.
pub fn journal(fx: &Fx) -> Option<JournalRow> {
    fx.engine.store().unwrap().journal(&fx.provider()).unwrap()
}

/// Asserts the provider's journal is clear: recovery must always finish by clearing it.
pub fn assert_journal_cleared(fx: &Fx) {
    assert!(journal(fx).is_none(), "a journal row was left behind");
}

/// A Keychain vault that runs `on_read` with each key just before reading it: for observing
/// what holds while the engine reads the vault.
pub struct ProbeVault {
    inner: KeychainVault,
    on_read: Box<dyn Fn(&str) + Send + Sync>,
}

impl VaultBackend for ProbeVault {
    fn read(&self, key: &str) -> Read<Vec<u8>> {
        (self.on_read)(key);
        self.inner.read(key)
    }
    fn write(&self, key: &str, bytes: &[u8]) -> Result<(), VaultError> {
        self.inner.write(key, bytes)
    }
    fn delete(&self, key: &str) -> Result<(), VaultError> {
        self.inner.delete(key)
    }
}

pub struct Fx {
    pub dir: tempfile::TempDir,
    pub env: Env,
    pub platform: Platform,
    pub kc: Arc<FakeKeychain>,
    pub oracle: Arc<FixedOracle>,
    pub clock: Arc<FakeClock>,
    /// Every engine this fixture builds sends through this one scripted port.
    pub http: Arc<ScriptedHttp>,
    /// Judges every session record any engine of this fixture reads (§12.6); it never looks at a real process.
    pub process: Arc<FakeProcessProbe>,
    /// Answers every login check any engine of this fixture runs (§12.3 step 8); it starts no process.
    pub spawner: Arc<ScriptedSpawner>,
    pub cc: Arc<ClaudeCode>,
    pub engine: Engine,
}

impl Fx {
    pub fn new() -> Self {
        Self::with_platform(Platform::MacOs)
    }

    pub fn with_platform(platform: Platform) -> Self {
        Self::with(platform, |_| {})
    }

    /// A fixture whose Env is adjusted before anything is created in it.
    pub fn with(platform: Platform, adjust: impl FnOnce(&mut Env)) -> Self {
        Self::build(platform, adjust, |cc| cc)
    }

    /// A macOS fixture with an explicit `CLAUDE_CONFIG_DIR=~/.claude`. Claude Code names only
    /// the suffixed items for it (Appendix A.2), so `INERT_ITEM` and `INERT_MANAGED_ITEM` are
    /// another spelling's items, which no command may touch.
    pub fn with_explicit_default_config_dir() -> Self {
        Self::with(Platform::MacOs, |e| {
            let dir = e.home.join(".claude").into_os_string();
            tagteam_cc::env::set_config_dir(e, Some(dir));
        })
    }

    /// Plants both inert items with secrets no vault holds; returns what each holds.
    pub fn put_inert_items(&self) -> (Vec<u8>, Vec<u8>) {
        let acct = keychain_account(&self.env);
        let oauth = Self::credential_json("old@x.co", "rt-inert")
            .to_string()
            .into_bytes();
        let managed = STRAY_API_KEY.as_bytes().to_vec();
        self.kc.put(INERT_ITEM, &acct, &oauth);
        self.kc.put(INERT_MANAGED_ITEM, &acct, &managed);
        (oauth, managed)
    }

    /// What the two inert items hold now.
    pub fn inert_items(&self) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
        let acct = keychain_account(&self.env);
        (
            self.kc.get(INERT_ITEM, &acct),
            self.kc.get(INERT_MANAGED_ITEM, &acct),
        )
    }

    /// A macOS fixture whose provider waits only `timeout` for CC's locks, so a held CC lock
    /// can be tested without the real 9 s wait.
    pub fn with_lock_timeout(timeout: Duration) -> Self {
        Self::build(Platform::MacOs, |_| {}, |cc| cc.with_lock_timeout(timeout))
    }

    /// `with_lock_timeout` with its own budget for the config lock, so a test can tell it from
    /// the credential locks' (§9.1).
    pub fn with_lock_budgets(locks: Duration, config: Duration) -> Self {
        Self::build(
            Platform::MacOs,
            |_| {},
            |cc| cc.with_lock_timeout(locks).with_config_lock_timeout(config),
        )
    }

    fn build(
        platform: Platform,
        adjust: impl FnOnce(&mut Env),
        tune: impl FnOnce(ClaudeCode) -> ClaudeCode,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut env = Env::for_test(dir.path());
        adjust(&mut env);
        let claude = env.home.join(".claude");
        fs::create_dir_all(claude.join("projects/-work-app/memory")).unwrap();
        fs::write(
            claude.join("projects/-work-app/memory/MEMORY.md"),
            "remember this\n",
        )
        .unwrap();
        fs::create_dir_all(claude.join("skills/s")).unwrap();
        fs::write(claude.join("skills/s/SKILL.md"), "skill\n").unwrap();
        fs::create_dir_all(claude.join("plugins")).unwrap();
        fs::write(claude.join("plugins/installed.json"), "{}\n").unwrap();
        fs::write(claude.join("CLAUDE.md"), "instructions\n").unwrap();
        fs::write(claude.join("history.jsonl"), "{\"display\":\"hi\"}\n").unwrap();
        fs::write(claude.join("settings.json"), "{\"theme\":\"dark\"}\n").unwrap();
        // Wherever this Env's global config resolves (Appendix A.1), not a hard-coded path.
        fs::write(CcPaths::resolve(&env).global_config, CLAUDE_JSON).unwrap();

        let kc = Arc::new(FakeKeychain::new());
        let oracle = Arc::new(FixedOracle::default());
        let clock = Arc::new(FakeClock::new(1_790_000_000_000));
        let http = Arc::new(ScriptedHttp::new());
        let process = Arc::new(FakeProcessProbe::new());
        let spawner = Arc::new(ScriptedSpawner::new());
        let cc = Arc::new(tune(ClaudeCode::with_store(
            LiveStore::new(kc.clone(), platform).with_retry_delay(Duration::ZERO),
        )));
        let vault = match platform {
            Platform::MacOs => Vault::new(Box::new(KeychainVault::new(kc.clone()))),
            Platform::Linux => Vault::new(Box::new(FileVault::new(env.data_dir().join("vault")))),
        };
        let engine = Engine::new(EngineConfig {
            env: env.clone(),
            registry: ProviderRegistry::new().with(cc.clone()),
            vault,
            oracle: oracle.clone(),
            clock: clock.clone(),
            http: http.clone(),
            default_provider: ProviderId::new(CLAUDE_CODE),
            settings: Settings::default(),
            process: process.clone(),
            spawner: spawner.clone(),
            run_shell: RunShell::Outside,
            source: EventSource::Cli,
        });
        Fx {
            dir,
            env,
            platform,
            kc,
            oracle,
            clock,
            http,
            process,
            spawner,
            cc,
            engine,
        }
    }

    pub fn provider(&self) -> ProviderId {
        ProviderId::new(CLAUDE_CODE)
    }

    pub fn paths(&self) -> CcPaths {
        CcPaths::resolve(&self.env)
    }

    pub fn credential_json(email: &str, rt: &str) -> Value {
        json!({
            "claudeAiOauth": {
                "accessToken": format!("at-{rt}"),
                "refreshToken": rt,
                "expiresAt": 1_790_003_600_000i64,
                "refreshTokenExpiresAt": 1_797_000_000_000i64,
                "scopes": ["user:inference", "user:profile"],
                "subscriptionType": if email.starts_with("team") { "team" } else { "max" }
            },
            "mcpOAuth": {"srv": {"token": "machine-shared"}}
        })
    }

    /// The endpoints the fixture's `ClaudeCode` sends to: production URLs, answered by
    /// `self.http` (a `ScriptedHttp`), so nothing leaves the machine.
    pub fn endpoints() -> Endpoints {
        Endpoints::production()
    }

    /// Queues a 200 profile reply naming `email`'s login as `Fx::oauth_account` shapes it
    /// (uuid `uuid-{email}`, personal org), built from the recorded reply so every field the
    /// real endpoint sends is present.
    pub fn script_profile(&self, email: &str) {
        let recorded: Value = serde_json::from_str(include_str!(
            "../../../tagteam-cc/tests/fixtures/endpoints/profile-200.json"
        ))
        .unwrap();
        let mut body = recorded["body"].clone();
        body["account"]["uuid"] = json!(format!("uuid-{email}"));
        body["account"]["email"] = json!(email);
        body["organization"]["uuid"] = json!("");
        self.http
            .push_json(Method::Get, &Self::endpoints().profile, 200, body);
    }

    /// Queues a 200 token reply: a new access token `at-<rt>` (or `at-same`), 8 h of validity,
    /// and the refresh token `new_rt` when `Some` (a reply without one keeps the lineage).
    pub fn script_refresh(&self, new_rt: Option<&str>) {
        let mut body = json!({
            "token_type": "Bearer",
            "access_token": format!("at-{}", new_rt.unwrap_or("same")),
            "expires_in": 28800,
            "scope": "user:inference user:profile",
        });
        if let Some(rt) = new_rt {
            body["refresh_token"] = json!(rt);
        }
        self.http
            .push_json(Method::Post, &Self::endpoints().token, 200, body);
    }

    /// Queues a token error reply, `{"error": error}` with `status`.
    pub fn script_token_error(&self, status: u16, error: &str) {
        self.http.push_json(
            Method::Post,
            &Self::endpoints().token,
            status,
            json!({"error": error}),
        );
    }

    pub fn oauth_account(email: &str) -> Value {
        json!({"emailAddress": email, "organizationUuid": "", "organizationName": null, "accountUuid": format!("uuid-{email}")})
    }

    /// What `claude /login` leaves behind: `oauthAccount` plus the live credential.
    pub fn login(&self, email: &str, rt: &str) {
        splice_oauth_account(&self.paths().global_config, &Self::oauth_account(email));
        self.set_live_credential(Self::credential_json(email, rt).to_string().as_bytes());
    }

    pub fn set_live_credential(&self, bytes: &[u8]) {
        match self.platform {
            Platform::MacOs => self.kc.put(
                &keychain_service(&self.env, ItemKind::OAuth),
                &keychain_account(&self.env),
                bytes,
            ),
            Platform::Linux => fs::write(self.paths().credentials_file, bytes).unwrap(),
        }
    }

    /// The (service, account) of the live Keychain item of `kind` that CC writes.
    pub fn live_item(&self, kind: ItemKind) -> (String, String) {
        (
            keychain_service(&self.env, kind),
            keychain_account(&self.env),
        )
    }

    pub fn put_managed_key(&self, key: &[u8]) {
        let (svc, acct) = self.live_item(ItemKind::ManagedKey);
        self.kc.put(&svc, &acct, key);
    }

    pub fn managed_key(&self) -> Option<Vec<u8>> {
        let (svc, acct) = self.live_item(ItemKind::ManagedKey);
        self.kc.get(&svc, &acct)
    }

    /// The contents of every file in `displaced/`.
    pub fn displaced(&self) -> Vec<Vec<u8>> {
        fs::read_dir(self.env.data_dir().join("displaced"))
            .map(|d| d.map(|e| fs::read(e.unwrap().path()).unwrap()).collect())
            .unwrap_or_default()
    }

    /// A manual `switch <id>` from the CLI, optionally forced.
    pub fn switch_request(&self, id: &AccountId, force: bool) -> SwitchRequest {
        SwitchRequest {
            provider: self.provider(),
            target: SwitchTarget::Account(id.clone()),
            force,
            auto: None,
        }
    }

    /// Writes `keychain.file_fallback` to `config.toml` and reloads the engine's settings.
    pub fn set_keychain_file_fallback(&self, on: bool) {
        fs::create_dir_all(self.env.config_dir()).unwrap();
        fs::write(
            self.env.config_dir().join("config.toml"),
            format!("[keychain]\nfile_fallback = {on}\n"),
        )
        .unwrap();
        assert!(self.engine.reload_settings(&self.provider()).is_empty());
    }

    pub fn switch_to(&self, id: &AccountId, force: bool) -> Result<SwitchOutcome, EngineError> {
        self.engine.switch(self.switch_request(id, force))
    }

    /// A manual `switch --rotate` from the CLI, optionally forced.
    pub fn rotation_request(&self, force: bool) -> SwitchRequest {
        SwitchRequest {
            provider: self.provider(),
            target: SwitchTarget::Rotation,
            force,
            auto: None,
        }
    }

    pub fn live_credential(&self) -> Option<Value> {
        let bytes = match self.platform {
            Platform::MacOs => self.kc.get(
                &keychain_service(&self.env, ItemKind::OAuth),
                &keychain_account(&self.env),
            ),
            Platform::Linux => fs::read(self.paths().credentials_file).ok(),
        }?;
        serde_json::from_slice(&bytes).ok()
    }

    /// CC rotating the live refresh token in place.
    pub fn rotate_live(&self, new_rt: &str) {
        let mut v = self.live_credential().unwrap();
        v["claudeAiOauth"]["refreshToken"] = json!(new_rt);
        self.set_live_credential(v.to_string().as_bytes());
    }

    pub fn live_refresh_token(&self) -> Option<String> {
        self.live_credential()?["claudeAiOauth"]["refreshToken"]
            .as_str()
            .map(str::to_owned)
    }

    pub fn live_email(&self) -> Option<String> {
        match self.cc.live_identity(&self.env) {
            Read::Present(i) => i.email,
            _ => None,
        }
    }

    pub fn vault_bytes(&self, id: &AccountId) -> Option<Vec<u8>> {
        self.engine_vault_read(id)
    }

    fn engine_vault_read(&self, id: &AccountId) -> Option<Vec<u8>> {
        match self.platform {
            Platform::MacOs => self.kc.get(SERVICE, id.as_str()),
            Platform::Linux => {
                fs::read(self.env.data_dir().join("vault").join(format!("{id}.json"))).ok()
            }
        }
    }

    pub fn vault_refresh_token(&self, id: &AccountId) -> Option<String> {
        let v: Value = serde_json::from_slice(&self.vault_bytes(id)?).ok()?;
        v["claudeAiOauth"]["refreshToken"]
            .as_str()
            .map(str::to_owned)
    }

    /// Leaves a rescue file for `id` exactly as a gate whose vault write failed would (§6.3):
    /// the envelope names the generation that was sent (`predecessor_fp`) and holds
    /// `successor` verbatim. Written directly, as another tagteam process's gate would have.
    pub fn plant_rescue(&self, id: &AccountId, predecessor_fp: &str, successor: &[u8]) -> PathBuf {
        let epoch = self
            .engine
            .store()
            .unwrap()
            .account(id)
            .unwrap()
            .expect("a rescue belongs to a stored account")
            .login_epoch;
        let dir = self.env.data_dir().join("rescue");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let fp = self.cc.fingerprint(successor).unwrap();
        let path = dir.join(format!("{id}-{epoch}-{}.json", fp.short12()));
        let envelope = json!({
            "format": "tagteam-rescue",
            "version": 1,
            "accountId": id.as_str(),
            "loginEpoch": epoch,
            "predecessorFp": predecessor_fp,
            "credential": String::from_utf8(successor.to_vec()).unwrap(),
        });
        fs::write(&path, envelope.to_string()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
    }

    /// Replaces `id`'s current vault generation directly, as another tagteam process would.
    pub fn put_vault(&self, id: &AccountId, bytes: &[u8]) {
        match self.platform {
            Platform::MacOs => self.kc.put(SERVICE, id.as_str(), bytes),
            Platform::Linux => {
                let dir = self.env.data_dir().join("vault");
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join(format!("{id}.json")), bytes).unwrap();
            }
        }
    }

    /// Moves `id`'s stored access token to expire one minute from the fixture clock's now:
    /// inside the 10-minute freshen window (§7.2), and already "expired" by §7.2's 5-minute
    /// buffer. The refresh token, and so the fingerprint, are unchanged.
    pub fn expire_access(&self, id: &AccountId) {
        let mut v: Value = serde_json::from_slice(&self.vault_bytes(id).unwrap()).unwrap();
        v["claudeAiOauth"]["expiresAt"] = json!(self.clock.now_ms() + 60_000);
        self.put_vault(id, v.to_string().as_bytes());
    }

    /// The `AddOptions` every plain `add_live` call in these tests starts from — shared by
    /// `Fx::add` and by `add.rs`'s own `add_opts` (Task 18's review, item 8).
    pub fn add_options(&self) -> AddOptions {
        AddOptions {
            provider: self.provider(),
            position: None,
            alias: None,
            yes: false,
        }
    }

    /// The `AddTokenOptions` every plain `add_token` call in these tests starts from.
    pub fn add_token_options(&self, token: &str) -> AddTokenOptions {
        AddTokenOptions {
            provider: self.provider(),
            token: token.into(),
            position: None,
            email: None,
            alias: None,
            yes: false,
        }
    }

    /// Stores an API-key account (§10.2) without touching the live login.
    pub fn add_api_key(&self, key: &str) -> AccountId {
        self.engine
            .add_token(self.add_token_options(key))
            .unwrap()
            .account
            .id
    }

    /// Logs a fresh account in and captures it (§10.1). Tasks 19-21 each need only the
    /// resulting id, so this is the one place that repeats `fx.login` + `add_live`.
    pub fn add(&self, email: &str, rt: &str) -> AccountId {
        self.login(email, rt);
        self.engine.add_live(self.add_options()).unwrap().account.id
    }

    /// A pending replacement whose vault write landed but whose last transaction never did:
    /// an `add` that died (§12.5), which `finish_replacement`/`rollback_replacement` exist for.
    /// `identity_json` is the raw `oauthAccount`-shaped object the replacement claims to be.
    pub fn begin_replacement(
        &self,
        id: &AccountId,
        new_bytes: &[u8],
        identity_json: &Value,
        kind: &str,
    ) {
        self.begin_replacement_with(id, new_bytes, identity_json, kind, true);
    }

    /// `begin_replacement` for either kind of replacer. With `from_live`, it is an `add`: its
    /// login is the live one, so the live identity names the account by construction. Without,
    /// it is a replacer that does not take the live login (`add-token`, M5's `import`), whose
    /// evidence comes from the live identity as `add_token` reads it (`Fx::live_names`).
    pub fn begin_replacement_with(
        &self,
        id: &AccountId,
        new_bytes: &[u8],
        identity_json: &Value,
        kind: &str,
        from_live: bool,
    ) {
        let identity = self.cc.parse_identity(identity_json).unwrap();
        let identity_key = self.cc.identity_key(&identity);
        self.put_vault(id, new_bytes);
        let meta = LoginMeta {
            identity_key: identity_key.as_str(),
            identity: &identity,
            kind,
            login_expires_at: None,
            from_live,
        };
        let live_names_account = from_live || self.live_names(id);
        self.engine
            .store()
            .unwrap()
            .begin_replacement(
                &held_lock(&self.env, id),
                self.cc.fingerprint(new_bytes).unwrap().as_str(),
                &meta,
                live_names_account,
            )
            .unwrap();
    }

    /// Whether the live identity names `id`, as `add_token` decides it (§12.5). An identity
    /// that cannot be read has no answer, and `add_token` refuses it, so a fixture that reaches
    /// one is a broken test.
    pub fn live_names(&self, id: &AccountId) -> bool {
        let row = self.engine.store().unwrap().account(id).unwrap().unwrap();
        match self.cc.live_identity(&self.env) {
            Read::Present(live) => self.cc.identity_key(&live).as_str() == row.identity_key,
            Read::Absent => false,
            Read::Unreadable(e) => panic!("fixture: the live identity cannot be read: {e:?}"),
        }
    }

    /// An explicit replacement of `id`'s login with `new_bytes` by a replacer that does not
    /// take the live login, carried out as `add_token` does it and M5's `import` will
    /// (§12.5 steps 1–3):
    /// - under the mutation lock and the account lock;
    /// - the marker with its evidence;
    /// - the vault write, after which the old generation is `.prev`;
    /// - then the marker cleared.
    ///
    /// The identity stays the account's own. Claude Code keeps whatever it holds.
    pub fn replace_login(&self, id: &AccountId, new_bytes: &[u8], kind: &str) {
        let _guard = self.engine.mutation_guard().unwrap();
        let lock = self.engine.lock_account(id).unwrap();
        let store = self.engine.store().unwrap();
        let row = store.account(id).unwrap().unwrap();
        let identity = self.cc.parse_identity(&row.identity_json).unwrap();
        let meta = LoginMeta {
            identity_key: &row.identity_key,
            identity: &identity,
            kind,
            login_expires_at: self.cc.login_expires_at(new_bytes),
            from_live: false,
        };
        let fp = self.cc.fingerprint(new_bytes).unwrap();
        store
            .begin_replacement(&lock, fp.as_str(), &meta, self.live_names(id))
            .unwrap();
        self.fixture_vault()
            .store(&lock, new_bytes, self.cc.as_ref())
            .unwrap();
        store
            .finish_replacement(&lock, EventSource::Cli, self.clock.now_ms())
            .unwrap();
    }

    /// A vault over the fixture's own backend: the Keychain on macOS, files on Linux, as the
    /// fixture's engine has it.
    fn fixture_vault(&self) -> Vault {
        match self.platform {
            Platform::MacOs => self.keychain_vault(),
            Platform::Linux => {
                Vault::new(Box::new(FileVault::new(self.env.data_dir().join("vault"))))
            }
        }
    }

    /// Quarantines an account row directly, bound to `fp` (§7.4).
    pub fn quarantine(&self, id: &AccountId, reason: &str, fp: &str) {
        self.engine
            .store()
            .unwrap()
            .set_quarantine(id, reason, fp, 1)
            .unwrap();
    }

    /// The provider's active account and its activation epoch (§12.5).
    pub fn activation(&self) -> Option<Activation> {
        self.engine
            .store()
            .unwrap()
            .activation(&self.provider())
            .unwrap()
    }

    /// Whether the live store is stale-marked for `id` (§12.5).
    pub fn live_store_stale(&self, id: &AccountId) -> bool {
        let store = self.engine.store().unwrap();
        let row = store.account(id).unwrap().unwrap();
        store.live_store_stale(&row).unwrap()
    }

    /// A second engine over this fixture's provider and clock, as another tagteam process.
    fn engine_over(&self, env: Env, vault: Vault, oracle: Arc<dyn Oracle>) -> Engine {
        self.engine_in(env, RunShell::Outside, vault, oracle)
    }

    /// `engine_over`, for a process that stands where `run_shell` says (§12.8).
    fn engine_in(
        &self,
        env: Env,
        run_shell: RunShell,
        vault: Vault,
        oracle: Arc<dyn Oracle>,
    ) -> Engine {
        self.engine_spawning(
            env,
            run_shell,
            vault,
            oracle,
            self.spawner.clone(),
            EventSource::Cli,
        )
    }

    /// `engine_in`, whose login checks spawn through `spawner` (§12.3 step 8).
    fn engine_spawning(
        &self,
        env: Env,
        run_shell: RunShell,
        vault: Vault,
        oracle: Arc<dyn Oracle>,
        spawner: Arc<dyn ProcessSpawner>,
        source: EventSource,
    ) -> Engine {
        Engine::new(EngineConfig {
            env,
            registry: ProviderRegistry::new().with(self.cc.clone()),
            vault,
            oracle,
            clock: self.clock.clone(),
            http: self.http.clone(),
            default_provider: ProviderId::new(CLAUDE_CODE),
            settings: Settings::default(),
            process: self.process.clone(),
            spawner,
            run_shell,
            source,
        })
    }

    /// An engine over this fixture's Env, vault, oracle, clock and scripted ports, recording
    /// `source`: another command's process (review refactor §8.7).
    pub fn engine_as(&self, source: EventSource) -> Engine {
        self.engine_spawning(
            self.env.clone(),
            RunShell::Outside,
            self.fixture_vault(),
            self.oracle.clone(),
            self.spawner.clone(),
            source,
        )
    }

    /// An engine over this fixture's Env, vault, oracle and clock whose login checks spawn
    /// through `spawner` rather than the fixture's scripted one: for a check a signal lands in.
    pub fn engine_with_spawner(&self, spawner: Arc<dyn ProcessSpawner>) -> Engine {
        self.engine_spawning(
            self.env.clone(),
            RunShell::Outside,
            self.fixture_vault(),
            self.oracle.clone(),
            spawner,
            EventSource::Cli,
        )
    }

    fn keychain_vault(&self) -> Vault {
        Vault::new(Box::new(KeychainVault::new(self.kc.clone())))
    }

    /// An engine over the same Keychain, oracle and clock, but a different Env.
    pub fn engine_with_env(&self, env: Env) -> Engine {
        self.engine_over(env, self.keychain_vault(), self.oracle.clone())
    }

    /// An engine over the same Env, Keychain, oracle and clock whose session records are judged
    /// by `process` rather than the fixture's probe: for a probe that does something while it
    /// answers.
    pub fn engine_with_process(&self, process: Arc<dyn ProcessProbe>) -> Engine {
        Engine::new(EngineConfig {
            env: self.env.clone(),
            registry: ProviderRegistry::new().with(self.cc.clone()),
            vault: self.keychain_vault(),
            oracle: self.oracle.clone(),
            clock: self.clock.clone(),
            http: self.http.clone(),
            default_provider: ProviderId::new(CLAUDE_CODE),
            settings: Settings::default(),
            process,
            spawner: self.spawner.clone(),
            run_shell: RunShell::Outside,
            source: EventSource::Cli,
        })
    }

    /// An engine over the same Keychain, clock and Env, but a caller-supplied oracle — for
    /// exercising the oracle-call race between the pre-lock read and the locks (Task 18's
    /// review, item 2).
    pub fn engine_with_oracle(&self, oracle: Arc<dyn Oracle>) -> Engine {
        self.engine_over(self.env.clone(), self.keychain_vault(), oracle)
    }

    /// An engine over the same Env, Keychain, oracle and clock whose vault runs `on_read`
    /// before every read (see `ProbeVault`).
    pub fn engine_with_vault_probe(
        &self,
        on_read: impl Fn(&str) + Send + Sync + 'static,
    ) -> Engine {
        let vault = Vault::new(Box::new(ProbeVault {
            inner: KeychainVault::new(self.kc.clone()),
            on_read: Box::new(on_read),
        }));
        self.engine_over(self.env.clone(), vault, self.oracle.clone())
    }

    /// An engine over the same Env, Keychain, oracle, clock and HTTP port, with a
    /// caller-supplied vault: for making the vault itself misbehave.
    pub fn engine_with_vault(&self, vault: Vault) -> Engine {
        self.engine_over(self.env.clone(), vault, self.oracle.clone())
    }
}

/// A path's kind, for the snapshot comparison. A symlink records its `read_link` target
/// rather than following it: the walk never reads or descends through a link.
#[derive(Clone, PartialEq, Eq)]
enum EntryKind {
    File(Vec<u8>),
    Dir,
    Symlink(PathBuf),
}

/// A lossy UTF-8 rendering of a file's bytes, so a violation message shows readable JSON
/// instead of a raw byte-array dump.
impl std::fmt::Debug for EntryKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EntryKind::File(bytes) => f
                .debug_tuple("File")
                .field(&String::from_utf8_lossy(bytes))
                .finish(),
            EntryKind::Dir => write!(f, "Dir"),
            EntryKind::Symlink(target) => f.debug_tuple("Symlink").field(target).finish(),
        }
    }
}

/// One path's kind, permission bits, and content (for a file) — everything the invariant
/// compares. Two snapshots' entries at the same path are equal only if all three match, so a
/// mode change, a kind swap (a symlink replaced by a regular file, say), or a new directory
/// are all differences, not just a changed file's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    mode: u32,
    kind: EntryKind,
}

/// Every file, directory and symlink under HOME except tagteam's own data dir, plus every
/// Keychain item except the vault's.
pub struct HomeSnapshot {
    files: BTreeMap<PathBuf, Entry>,
    items: BTreeMap<(String, String), Vec<u8>>,
}

/// Records every entry under `dir` except under `skip`, without ever following a symlink into
/// its target. Any I/O failure here is a bug in the fixture or the walk, not a state to
/// tolerate silently: it panics rather than treating a path as absent or empty.
///
/// A bare ancestor directory of `skip` (`~/.local`, say, above `~/.local/share/tagteam`) is
/// walked through — so a sibling of the excluded subtree is still found — and IS recorded like
/// any other entry. Its lazy first creation (a side effect of creating the excluded subtree) is
/// tolerated by the comparison, not by omitting it here: once it exists, a later change to it
/// (a mode change, say) must still be caught, which excluding it from the walk entirely could
/// never do.
fn walk(dir: &Path, skip: Option<&Path>, out: &mut BTreeMap<PathBuf, Entry>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if skip.is_some_and(|s| path.starts_with(s)) {
            continue;
        }
        let meta = fs::symlink_metadata(&path).unwrap();
        let mode = meta.permissions().mode() & 0o7777;
        let is_plain_dir = meta.is_dir() && !meta.file_type().is_symlink();
        if is_plain_dir {
            walk(&path, skip, out);
        }
        let kind = if meta.file_type().is_symlink() {
            EntryKind::Symlink(fs::read_link(&path).unwrap())
        } else if is_plain_dir {
            EntryKind::Dir
        } else {
            EntryKind::File(fs::read(&path).unwrap())
        };
        out.insert(path, Entry { mode, kind });
    }
}

/// Every file, directory and link under `dir`, with its mode and content, never following a
/// link: equal before and after exactly when nothing under `dir` was written.
#[derive(Debug, PartialEq, Eq)]
pub struct DirTree(BTreeMap<PathBuf, Entry>);

pub fn dir_tree(dir: &Path) -> DirTree {
    let mut out = BTreeMap::new();
    walk(dir, None, &mut out);
    DirTree(out)
}

/// §3: `customApiKeyResponses.approved` may only grow by appending; nothing else in that
/// object may change.
fn check_api_key_responses(
    before: Option<&Vec<u8>>,
    after: Option<&Vec<u8>>,
    step: &str,
    path: &Path,
) {
    let get = |d: Option<&Vec<u8>>| {
        d.and_then(|d| get_top_level(d, "customApiKeyResponses").unwrap())
            .unwrap_or_else(|| json!({}))
    };
    let (mut b, mut a) = (get(before), get(after));
    let approved = |v: &mut Value| {
        v.as_object_mut()
            .and_then(|o| o.remove("approved"))
            .and_then(|x| x.as_array().cloned())
            .unwrap_or_default()
    };
    let (b_list, a_list) = (approved(&mut b), approved(&mut a));
    assert!(
        a_list.starts_with(&b_list),
        "{step}: customApiKeyResponses.approved lost or reordered entries in {}",
        path.display()
    );
    assert_eq!(
        b,
        a,
        "{step}: customApiKeyResponses changed beyond appending to approved in {}",
        path.display()
    );
}

fn shared_keys(bytes: Option<&Vec<u8>>, keys: &[&str]) -> Map<String, Value> {
    let v: Value = bytes
        .and_then(|b| serde_json::from_slice(b).ok())
        .unwrap_or(Value::Null);
    v.as_object()
        .map(|o| {
            o.iter()
                .filter(|(k, _)| keys.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// The bytes of `path`'s entry, for a path declared in the identity surface. `None` when it
/// does not exist yet (a credential file created on first use). Panics if it exists as
/// something other than a plain file: a declared surface path swapping kind is itself a
/// violation this comparison must not silently wave through.
fn surface_file_bytes<'e>(
    entry: Option<&'e Entry>,
    step: &str,
    path: &Path,
) -> Option<&'e Vec<u8>> {
    match entry {
        None => None,
        Some(Entry {
            kind: EntryKind::File(bytes),
            ..
        }) => Some(bytes),
        Some(_) => panic!(
            "{step}: {} is declared in the identity surface but is no longer a plain file",
            path.display()
        ),
    }
}

/// Collapses `.`/`..` components lexically (no filesystem access): a relative symlink target
/// joined to its link's parent directory needs this before it can match one of the snapshot's
/// own keys, which are always built without `..` segments.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The real path a declared surface path's writes actually land at: the pre-mutation
/// snapshot's `read_link` target when the surface path is itself a symlink (§9.5's
/// write-through) — a relative target resolved against its link's own directory, and a chain of
/// links followed up to 40 hops, matching `tagteam_provider::atomic::resolve_target`'s own limit
/// — or the path itself when it is not a symlink. Resolving from `before` — never `after` —
/// means the literal surface path is then left to the default byte-for-byte rule below, so a
/// link that gets replaced, or repointed, is still caught: it is no longer a surface path once
/// resolved away from, so any change to it at all is a violation.
fn resolve(snapshot: &HomeSnapshot, path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    for _ in 0..40 {
        let Some(Entry {
            kind: EntryKind::Symlink(target),
            ..
        }) = snapshot.files.get(&current)
        else {
            return current;
        };
        let next = if target.is_absolute() {
            target.clone()
        } else {
            current.parent().unwrap_or(Path::new("/")).join(target)
        };
        current = normalize(&next);
    }
    current
}

impl Fx {
    pub fn snapshot(&self) -> HomeSnapshot {
        let mut files = BTreeMap::new();
        walk(&self.env.home, Some(&self.env.data_dir()), &mut files);
        let items = self
            .kc
            .items()
            .into_iter()
            .filter(|((svc, _), _)| svc != SERVICE)
            .collect();
        HomeSnapshot { files, items }
    }

    /// §15.3: every byte, mode, and kind outside the identity surface is identical; inside it,
    /// only the declared keys moved, and the machine-shared credential keys kept their values.
    /// A declared path's rules apply to its resolved target, not its literal name, so a
    /// symlinked surface file is checked correctly while the link itself is held to the same
    /// byte-for-byte rule as everything else.
    pub fn assert_only_surface_changed(
        &self,
        before: &HomeSnapshot,
        after: &HomeSnapshot,
        step: &str,
    ) {
        let surface = self.cc.identity_surface(&self.env);
        self.assert_only_surface_changed_for(&surface, before, after, step);
    }

    /// `assert_only_surface_changed` for any provider's declared surface. Since the walk covers
    /// all of HOME and every Keychain item, one provider's surface also proves that its
    /// commands left every other provider's state untouched (§15.3). A create-only entry (§3)
    /// may appear where there was none, empty, and a source home that did not exist may appear
    /// with it; once either exists, it is held to the byte-for-byte rule like anything else.
    pub fn assert_only_surface_changed_for(
        &self,
        surface: &IdentitySurface,
        before: &HomeSnapshot,
        after: &HomeSnapshot,
        step: &str,
    ) {
        let data_dir = self.env.data_dir();
        let json_keys: BTreeMap<PathBuf, Vec<String>> = surface
            .json_keys
            .iter()
            .map(|(p, keys)| (resolve(before, p), keys.clone()))
            .collect();
        let cred_files: BTreeSet<PathBuf> = surface
            .credential_files
            .iter()
            .map(|p| resolve(before, p))
            .collect();
        // Each resolved through a linked parent directory, as the walk records it.
        let create_only: BTreeSet<PathBuf> = surface
            .create_only
            .iter()
            .map(|p| match (p.parent(), p.file_name()) {
                (Some(dir), Some(name)) => resolve(before, dir).join(name),
                _ => p.clone(),
            })
            .collect();
        let paths: BTreeSet<&PathBuf> = before.files.keys().chain(after.files.keys()).collect();
        for path in paths {
            let (b, a) = (before.files.get(path), after.files.get(path));
            if b.is_none() && data_dir.starts_with(path) {
                // A bare ancestor of tagteam's own data dir, created lazily just now: tolerated
                // only on its first appearance. Once it exists in `before` too, it falls through
                // to the rules below like any other path, so a later change to it is still caught.
                continue;
            }
            if b.is_none() && create_only.contains(path) {
                // §3's create-only row: created where there was none, and only ever empty, a
                // directory or a file, never a link.
                let empty = match a.map(|e| &e.kind) {
                    Some(EntryKind::Dir) => true,
                    Some(EntryKind::File(bytes)) => bytes.is_empty(),
                    _ => false,
                };
                assert!(
                    empty,
                    "{step}: the create-only {} was created with content, or as a link",
                    path.display()
                );
                continue;
            }
            if b.is_none()
                && matches!(a.map(|e| &e.kind), Some(EntryKind::Dir))
                && create_only.iter().any(|c| c.starts_with(path))
            {
                // A source home that did not exist, created for its create-only entries.
                continue;
            }
            if let Some(keys) = json_keys.get(path) {
                let (bb, ab) = (
                    surface_file_bytes(b, step, path),
                    surface_file_bytes(a, step, path),
                );
                if let (Some(bm), Some(am)) = (b.map(|e| e.mode), a.map(|e| e.mode)) {
                    assert_eq!(bm, am, "{step}: {} changed mode", path.display());
                }
                if keys.iter().any(|k| k == "customApiKeyResponses") {
                    check_api_key_responses(bb, ab, step, path);
                }
                let strip = |doc: Option<&Vec<u8>>| {
                    doc.map(|d| {
                        keys.iter()
                            .fold(d.clone(), |acc, k| remove_top_level(&acc, k).unwrap())
                    })
                };
                assert_eq!(
                    strip(bb),
                    strip(ab),
                    "{step}: {} changed outside {keys:?}",
                    path.display()
                );
            } else if cred_files.contains(path) {
                let (bb, ab) = (
                    surface_file_bytes(b, step, path),
                    surface_file_bytes(a, step, path),
                );
                if let (Some(bm), Some(am)) = (b.map(|e| e.mode), a.map(|e| e.mode)) {
                    // A credential file is forced to 0600 on every write (never preserved,
                    // never chmod'ed to anything else), so a mode change is only ever
                    // allowed when it lands exactly there.
                    assert!(
                        bm == am || am == 0o600,
                        "{step}: {} changed mode from {bm:o} to {am:o}",
                        path.display()
                    );
                }
                assert_eq!(
                    shared_keys(bb, &surface.machine_shared_keys),
                    shared_keys(ab, &surface.machine_shared_keys),
                    "{step}: machine-shared keys changed in {}",
                    path.display()
                );
            } else {
                assert_eq!(b, a, "{step}: {} changed", path.display());
            }
        }
        let owned: BTreeSet<(String, String)> = surface.owned_items.iter().cloned().collect();
        let creds: BTreeSet<(String, String)> = surface.credential_items.iter().cloned().collect();
        let keys: BTreeSet<&(String, String)> =
            before.items.keys().chain(after.items.keys()).collect();
        for key in keys {
            let (b, a) = (before.items.get(key), after.items.get(key));
            if owned.contains(key) {
                continue;
            }
            if creds.contains(key) {
                assert_eq!(
                    shared_keys(b, &surface.machine_shared_keys),
                    shared_keys(a, &surface.machine_shared_keys),
                    "{step}: machine-shared keys changed in Keychain item {key:?}"
                );
            } else {
                assert_eq!(b, a, "{step}: Keychain item {key:?} changed");
            }
        }
    }
}

/// What `Fx::plant_login` leaves under `login/` (login spec §3.3). `Plant::default()` is a set-up
/// that finished: `lock`, `home/` and a `record` naming `home`'s own items, none of them held.
#[derive(Default)]
pub struct Plant {
    /// The spelling `record` names; `None` is `home`'s own, as set-up spells it.
    pub spelling: Option<String>,
    /// The items `record` names; `None` is the spelling's `home_items` in `fx.env`.
    pub items: Option<Vec<ItemName>>,
    /// `record`'s bytes as they are, in place of the one built from `spelling` and `items`.
    pub record: Option<Vec<u8>>,
    /// Each item put in `fx.kc`, and `home/.credentials.json` written, all holding
    /// `Planted::credential`.
    pub credential: bool,
    /// `lock` held in `Planted`, as a running login holds it.
    pub held: bool,
}

/// A login directory `Fx::plant_login` made.
pub struct Planted {
    pub dir: PathBuf,
    pub home: PathBuf,
    pub spelling: String,
    pub items: Vec<ItemName>,
    /// What each item and the credential file hold when planted with them.
    pub credential: Vec<u8>,
    pub lock: Option<FlockGuard>,
}

impl Fx {
    /// `<data_dir>/login/<name>/` as a set-up would leave it, adjusted by `plant`.
    pub fn plant_login(&self, name: &str, plant: Plant) -> Planted {
        let root = login_root(&self.env);
        let dir = root.join(name);
        let home = dir.join("home");
        fs::create_dir_all(&home).unwrap();
        for d in [&root, &dir, &home] {
            fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let lock = FlockGuard::try_lock(&dir.join("lock")).unwrap().unwrap();
        let spelling = plant
            .spelling
            .unwrap_or_else(|| self.cc.profile_spelling(&fs::canonicalize(&home).unwrap()));
        let items = plant
            .items
            .unwrap_or_else(|| self.cc.home_items(&self.env, &spelling));
        let record = plant.record.unwrap_or_else(|| {
            json!({
                "format": "tagteam-login",
                "version": 1,
                "provider": self.provider().as_str(),
                "spelling": spelling,
                "items": items
                    .iter()
                    .map(|i| json!({"service": i.service, "account": i.account}))
                    .collect::<Vec<_>>(),
            })
            .to_string()
            .into_bytes()
        });
        fs::write(dir.join("record"), record).unwrap();
        fs::set_permissions(dir.join("record"), fs::Permissions::from_mode(0o600)).unwrap();
        let credential = Self::credential_json("login@x.co", &format!("rt-{name}"))
            .to_string()
            .into_bytes();
        if plant.credential {
            for item in &items {
                self.kc.put(&item.service, &item.account, &credential);
            }
            fs::write(home.join(".credentials.json"), &credential).unwrap();
        }
        Planted {
            dir,
            home,
            spelling,
            items,
            credential,
            lock: plant.held.then_some(lock),
        }
    }
}

/// A login directory set up and held, as `tagteam login` makes one.
pub fn set_up(fx: &Fx) -> SetUp {
    fx.engine
        .set_up_login_dir(&*fx.cc, None, &mut Vec::new())
        .unwrap()
}

/// Puts the items `set_up` recorded in the Keychain and a credential in its `home`, as a login
/// that ran leaves them; returns the items.
pub fn log_in(fx: &Fx, set_up: &SetUp) -> Vec<ItemName> {
    let items = set_up.dir.record().unwrap().items.clone();
    for item in &items {
        fx.kc.put(&item.service, &item.account, b"credential");
    }
    fs::write(set_up.dir.home().join(".credentials.json"), b"credential").unwrap();
    items
}

/// One engine with Claude Code and the test-only `FakeAgent` registered over one Env, Keychain,
/// store and `ScriptedHttp` (§15.2). `fx` is the Claude Code fixture it is built on: `fx.engine`
/// sees Claude Code alone but shares this engine's store and vault, so `fx.add` and
/// `fx.login` still set up Claude Code logins.
pub struct FakeFx {
    pub fx: Fx,
    pub fake: Arc<FakeAgent>,
    pub engine: Engine,
}

impl FakeFx {
    pub fn new() -> Self {
        Self::with_fake(FakeAgent::new().with_lock_budget(Duration::from_secs(2)))
    }

    /// `new` over `fake`, as the test built it.
    pub fn with_fake(fake: FakeAgent) -> Self {
        let fx = Fx::new();
        let fake = Arc::new(fake);
        let engine = Self::build(&fx, &fake, EventSource::Cli);
        FakeFx { fx, fake, engine }
    }

    fn build(fx: &Fx, fake: &Arc<FakeAgent>, source: EventSource) -> Engine {
        Engine::new(EngineConfig {
            env: fx.env.clone(),
            registry: ProviderRegistry::new()
                .with(fx.cc.clone())
                .with(fake.clone()),
            vault: Vault::new(Box::new(KeychainVault::new(fx.kc.clone()))),
            oracle: fx.oracle.clone(),
            clock: fx.clock.clone(),
            default_provider: ProviderId::new(CLAUDE_CODE),
            http: fx.http.clone(),
            settings: Settings::default(),
            process: fx.process.clone(),
            spawner: fx.spawner.clone(),
            run_shell: RunShell::Outside,
            source,
        })
    }

    /// An engine over what `FakeFx::new` builds its own over (registry, vault, oracle, clock,
    /// port), recording `source` (review refactor §8.7).
    pub fn engine_as(&self, source: EventSource) -> Engine {
        Self::build(&self.fx, &self.fake, source)
    }

    pub fn fake_provider(&self) -> ProviderId {
        ProviderId::new(FAKE_AGENT)
    }

    /// An engine for a process whose environment is `env`, over the registry `FakeFx::new` builds
    /// (Claude Code, then FakeAgent), located as the CLI locates one: `detect_run_shell` decides
    /// the run shell and the environment the engine runs on (§12.8). Everything else is as
    /// `FakeFx::new` builds its engine, including the fixture's process probe.
    pub fn engine_located(&self, env: Env) -> Engine {
        let registry = ProviderRegistry::new()
            .with(self.fx.cc.clone())
            .with(self.fake.clone());
        let (run_shell, env) = detect_run_shell(&env, &registry);
        Engine::new(EngineConfig {
            env,
            registry,
            vault: Vault::new(Box::new(KeychainVault::new(self.fx.kc.clone()))),
            oracle: self.fx.oracle.clone(),
            clock: self.fx.clock.clone(),
            default_provider: ProviderId::new(CLAUDE_CODE),
            http: self.fx.http.clone(),
            settings: Settings::default(),
            process: self.fx.process.clone(),
            spawner: self.fx.spawner.clone(),
            run_shell,
            source: EventSource::Cli,
        })
    }

    /// What logging in to FakeAgent as `handle`, in workspace `ws`, leaves behind.
    pub fn fake_login(&self, handle: &str, token: &str, renew: &str) {
        tagteam_fake::login(&self.fx.env, handle, "ws", token, renew);
    }

    pub fn fake_add_options(&self) -> AddOptions {
        AddOptions {
            provider: self.fake_provider(),
            position: None,
            alias: None,
            yes: false,
        }
    }

    /// Logs in to FakeAgent as `handle` and captures the login (§10.1).
    pub fn fake_add(&self, handle: &str, token: &str, renew: &str) -> AccountId {
        self.fake_login(handle, token, renew);
        self.engine
            .add_live(self.fake_add_options())
            .unwrap()
            .account
            .id
    }

    /// A manual `switch` to a FakeAgent account.
    pub fn switch_fake(&self, id: &AccountId) -> SwitchOutcome {
        self.engine
            .switch(SwitchRequest {
                provider: self.fake_provider(),
                target: SwitchTarget::Account(id.clone()),
                force: false,
                auto: None,
            })
            .unwrap()
    }

    /// The label of FakeAgent's live login, if any.
    pub fn fake_live_label(&self) -> Option<String> {
        self.fake
            .live_identity(&self.fx.env)
            .present()
            .map(|i| i.label)
    }
}

/// How many token-endpoint requests the fixture's scripted port has seen.
pub fn token_requests(fx: &Fx) -> usize {
    fx.http.count(Method::Post, &Fx::endpoints().token)
}

/// `a` stored and inactive, with an access token that is due; `b` is the live login.
pub fn due(fx: &Fx) -> AccountId {
    let a = fx.add("a@x.co", "rt-a");
    fx.add("b@x.co", "rt-b");
    fx.expire_access(&a);
    a
}

/// `id`'s quarantine reason and the fingerprint it is bound to.
pub fn quarantine_of(fx: &Fx, id: &AccountId) -> (Option<String>, Option<String>) {
    let row = fx.engine.store().unwrap().account(id).unwrap().unwrap();
    (row.quarantine_reason, row.quarantine_fp)
}

/// A `rescue/` that lists fine but cannot be written to (0500). The gate's step 3 still finds
/// no rescue, so the request is sent; only the write after the response fails. (A plain file
/// in its place would make step 3 report `rescue-unreadable` before any request.)
pub fn block_rescue(fx: &Fx) {
    let dir = fx.env.data_dir().join("rescue");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
}

/// Undoes `block_rescue`, so the temporary directory can be cleaned up.
pub fn unblock_rescue(fx: &Fx) {
    let dir = fx.env.data_dir().join("rescue");
    if dir.is_dir() {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

/// `Fx::credential_json` as the bytes a vault stores.
pub fn credential(email: &str, rt: &str) -> Vec<u8> {
    Fx::credential_json(email, rt).to_string().into_bytes()
}

/// `a` at position 1 (`rt-a`), `b` at position 2 and live (`rt-b`).
pub fn two_accounts(fx: &Fx) -> AccountId {
    let a = fx.add("a@x.co", "rt-a");
    fx.add("b@x.co", "rt-b");
    a
}

/// How many files `rescue/` holds; 0 when it does not exist.
pub fn rescue_files(fx: &Fx) -> usize {
    fs::read_dir(fx.env.data_dir().join("rescue")).map_or(0, |d| d.count())
}

/// The refresh token inside `id`'s `.prev` vault generation, if there is one.
pub fn prev_refresh_token(fx: &Fx, id: &AccountId) -> Option<String> {
    let v: Value = serde_json::from_slice(&fx.kc.get(SERVICE, &format!("{id}.prev"))?).ok()?;
    v["claudeAiOauth"]["refreshToken"]
        .as_str()
        .map(str::to_owned)
}

/// Usage collection (§8), shared by `collect.rs`, `collect_active.rs` and `switch.rs`.
impl Fx {
    /// Queues a reply from the usage endpoint (§8.1): `status` with a JSON `body`.
    pub fn script_usage(&self, status: u16, body: Value) {
        self.http
            .push_json(Method::Get, &Self::endpoints().usage, status, body);
    }

    /// Queues a 429 whose `Retry-After` header is `retry_after`, verbatim (§8.1, §8.5).
    pub fn script_usage_429(&self, retry_after: &str) {
        let mut reply = tagteam_provider::HttpResponse::json_body(
            429,
            &json!({"type": "error", "error": {"type": "rate_limit_error", "message": "Rate limited"}}),
        );
        reply
            .headers
            .push(("retry-after".to_owned(), retry_after.to_owned()));
        self.http
            .push(Method::Get, &Self::endpoints().usage, Ok(reply));
    }

    /// `list`'s on-demand collection of `ids` through the fixture's engine (§8.3).
    pub fn collect(&self, ids: &[&AccountId]) -> tagteam_engine::collect::CollectReport {
        self.engine
            .collect_usage(tagteam_engine::collect::CollectMode::OnDemand {
                accounts: ids.iter().map(|id| (*id).clone()).collect(),
            })
            .unwrap()
    }

    /// `id`'s `usage_state` row, if it has one.
    pub fn usage_state(&self, id: &AccountId) -> Option<tagteam_engine::store::UsageStateRow> {
        self.engine.store().unwrap().usage_state(id).unwrap()
    }

    /// An engine over this fixture's Env, Keychain, oracle and clock whose requests go to
    /// `http` rather than to the fixture's scripted port.
    pub fn engine_with_http(&self, http: Arc<dyn tagteam_provider::Http>) -> Engine {
        self.engine_over_http(http, Settings::default())
    }

    /// An engine over this fixture's Env, Keychain, oracle, clock and scripted port with
    /// `settings`, as the CLI builds one after reading `config.toml`.
    pub fn engine_with_settings(&self, settings: Settings) -> Engine {
        self.engine_over_http(self.http.clone(), settings)
    }

    fn engine_over_http(
        &self,
        http: Arc<dyn tagteam_provider::Http>,
        settings: Settings,
    ) -> Engine {
        Engine::new(EngineConfig {
            env: self.env.clone(),
            registry: ProviderRegistry::new().with(self.cc.clone()),
            vault: self.keychain_vault(),
            oracle: self.oracle.clone(),
            clock: self.clock.clone(),
            http,
            default_provider: ProviderId::new(CLAUDE_CODE),
            settings,
            process: self.process.clone(),
            spawner: self.spawner.clone(),
            run_shell: RunShell::Outside,
            source: EventSource::Cli,
        })
    }
}

/// The usage body recorded from the live endpoint (Appendix A.5).
pub fn usage_fixture() -> Value {
    let recorded: Value = serde_json::from_str(include_str!(
        "../../../tagteam-cc/tests/fixtures/endpoints/usage-200.json"
    ))
    .unwrap();
    recorded["body"].clone()
}

/// The access tokens Claude Code's usage requests carried, in the order they were sent.
pub fn usage_bearers(fx: &Fx) -> Vec<String> {
    let usage = Fx::endpoints().usage;
    fx.http
        .requests()
        .iter()
        .filter(|r| r.method == Method::Get && r.url == usage)
        .filter_map(|r| {
            r.headers
                .iter()
                .find(|(name, _)| name == "authorization")
                .and_then(|(_, value)| value.strip_prefix("Bearer "))
                .map(str::to_owned)
        })
        .collect()
}

/// When each slot the hourly budget counts was reserved, in epoch seconds, oldest first (§8.6).
pub fn slot_times(fx: &Fx) -> Vec<i64> {
    let conn = rusqlite::Connection::open(fx.env.data_dir().join("tagteam.db")).unwrap();
    let mut rows = conn
        .prepare("SELECT at FROM usage_requests ORDER BY at")
        .unwrap();
    rows.query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// How many slots the hourly budget counts: every request sent, and any reserved but unsent.
pub fn usage_requests(fx: &Fx) -> usize {
    slot_times(fx).len()
}

/// Plans `id`'s next poll for `at`, directly, as a recorded reading would (§8.6).
pub fn plan_poll(fx: &Fx, id: &AccountId, at: i64) {
    rusqlite::Connection::open(fx.env.data_dir().join("tagteam.db"))
        .unwrap()
        .execute(
            "INSERT INTO usage_state (account_id, next_poll_at) VALUES (?1, ?2) \
             ON CONFLICT(account_id) DO UPDATE SET next_poll_at = excluded.next_poll_at",
            rusqlite::params![id.as_str(), at],
        )
        .unwrap();
}

/// The access-token fingerprint `rejected_fp` holds for `secret` (§8.1).
pub fn access_fp(fx: &Fx, secret: &[u8]) -> String {
    fx.cc
        .access_fingerprint(secret)
        .unwrap()
        .as_str()
        .to_owned()
}

/// A usage collection that recorded `kind` as its failure.
pub fn failed(kind: &str) -> tagteam_engine::collect::Collected {
    tagteam_engine::collect::Collected::Failed {
        kind: tagteam_engine::failure::FailureKind::parse(kind),
    }
}

/// The usage endpoint refusing the token.
pub fn refused() -> Value {
    json!({"type": "error", "error": {"type": "authentication_error", "message": "Invalid bearer token"}})
}

/// The method of every request the fixture's scripted port has seen, in order.
pub fn methods(fx: &Fx) -> Vec<Method> {
    fx.http.requests().iter().map(|r| r.method).collect()
}

/// A `tracing` writer that appends to a shared buffer.
#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;

    fn make_writer(&'a self) -> LogBuffer {
        self.clone()
    }
}

/// A dispatcher that wants nothing, registered once and alive for the whole test process.
///
/// tracing caches each callsite's interest process-wide, from every registered dispatcher. While
/// only one is registered, it asks just the subscriber of the thread that reaches a callsite
/// first. A capture is scoped to its own thread, so another test's thread, with no capture,
/// could reach a callsite first, cache it as never wanted, and the capture would lose its event.
/// With this one registered too, there are always two, and every capture is asked.
static ALWAYS_TWO: OnceLock<tracing::Dispatch> = OnceLock::new();

/// Runs `f` with every `tracing` event this thread emits captured, and returns `f`'s result
/// with the captured lines: one per event, level first (`ERROR`, `WARN`, ...), then the
/// message and its fields, without colour or timestamps.
pub fn capture_logs<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    capture(f, false)
}

/// `capture_logs` with each line's target kept: level, then target, then the message.
pub fn capture_logs_with_targets<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    capture(f, true)
}

fn capture<T>(f: impl FnOnce() -> T, with_target: bool) -> (T, Vec<String>) {
    ALWAYS_TWO.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .without_time()
        .with_target(with_target)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let result = tracing::subscriber::with_default(subscriber, f);
    let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    (result, text.lines().map(str::to_owned).collect())
}

/// The thread `cc_holds_storage_write_from` starts; it returns the instant just before CC let go
/// of its storage-write lock.
#[cfg(feature = "test-hooks")]
pub type CcWrite = Arc<Mutex<Option<std::thread::JoinHandle<std::time::Instant>>>>;

/// Claude Code holding its storage-write lock (§9.1) from the engine's hook `point` on: it takes
/// the lock there; then, on another thread, it sets the engine's cancel token to SIGINT after
/// `ctrl_c` when given, applies `cc_write` to the live OAuth item 300 ms in, and lets go.
#[cfg(feature = "test-hooks")]
pub fn cc_holds_storage_write_from(
    fx: &Fx,
    point: &'static str,
    ctrl_c: Option<Duration>,
    cc_write: impl Fn(&mut Value) + Send + Sync + 'static,
) -> CcWrite {
    let (svc, _) = fx.live_item(ItemKind::OAuth);
    writer_holds_storage_write_from(fx, point, ctrl_c, &svc, cc_write)
}

/// `cc_holds_storage_write_from` for the Keychain item `svc`, which need not be the one Claude
/// Code reads first: what another writer holding the storage-write lock does to it.
#[cfg(feature = "test-hooks")]
pub fn writer_holds_storage_write_from(
    fx: &Fx,
    point: &'static str,
    ctrl_c: Option<Duration>,
    svc: &str,
    cc_write: impl Fn(&mut Value) + Send + Sync + 'static,
) -> CcWrite {
    let lock = fx.paths().storage_write_lock;
    let (kc, svc, acct) = (fx.kc.clone(), svc.to_owned(), keychain_account(&fx.env));
    let cancel = fx.engine.cancel().clone();
    let cc_write = Arc::new(cc_write);
    let cc: CcWrite = Arc::new(Mutex::new(None));
    let started = cc.clone();
    fx.engine.on_point(
        point,
        Box::new(move || {
            fs::create_dir(&lock).unwrap();
            let (lock, kc, svc, acct) = (lock.clone(), kc.clone(), svc.clone(), acct.clone());
            let (cancel, cc_write) = (cancel.clone(), cc_write.clone());
            *started.lock().unwrap() = Some(std::thread::spawn(move || {
                let begun = std::time::Instant::now();
                if let Some(after) = ctrl_c {
                    std::thread::sleep(after);
                    cancel.request(libc::SIGINT);
                }
                std::thread::sleep(Duration::from_millis(300).saturating_sub(begun.elapsed()));
                let mut live: Value =
                    serde_json::from_slice(&kc.get(&svc, &acct).unwrap()).unwrap();
                cc_write(&mut live);
                kc.put(&svc, &acct, live.to_string().as_bytes());
                let at = std::time::Instant::now();
                fs::remove_dir(&lock).unwrap();
                at
            }));
        }),
    );
    cc
}

/// The instant CC let go of its storage-write lock (`cc_holds_storage_write_from`).
#[cfg(feature = "test-hooks")]
pub fn cc_released(cc: &CcWrite) -> std::time::Instant {
    cc.lock()
        .unwrap()
        .take()
        .expect("the hook point was reached")
        .join()
        .unwrap()
}

/// CC's dead-token marking (Appendix A.3): both tokens empty and `expiresAt` 0, a write CC
/// makes without its credential locks. It is no conflict (§9.1).
pub fn cc_marks_dead(live: &mut Value) {
    live["claudeAiOauth"]["accessToken"] = json!("");
    live["claudeAiOauth"]["refreshToken"] = json!("");
    live["claudeAiOauth"]["expiresAt"] = json!(0);
}

/// A marking together with another account-scoped change, a new `trustedDeviceToken`: not a
/// marking alone, so a write that finds it aborts (§9.1).
pub fn cc_marks_dead_and_more(live: &mut Value) {
    cc_marks_dead(live);
    live["trustedDeviceToken"] = json!("cc-device");
}

/// An auto-switch event sink that keeps every event it is given, in order (§11.4).
#[derive(Default)]
pub struct Recorded(Mutex<Vec<AutoEvent>>);

impl EventSink for Recorded {
    fn emit(&self, e: &AutoEvent) {
        self.0.lock().unwrap().push(e.clone());
    }
}

impl Recorded {
    /// The events emitted since the last call, oldest first.
    pub fn take(&self) -> Vec<AutoEvent> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// A usage window of `kind` at `pct` that resets at `resets_at`, labelled as Claude Code
/// labels its windows (`scoped:Fable` is `Fable`).
pub fn usage_window(key: &str, kind: WindowKind, pct: f64, resets_at: i64) -> Window {
    Window {
        key: key.into(),
        label: key.strip_prefix("scoped:").unwrap_or(key).into(),
        kind,
        pct,
        resets_at: Some(resets_at),
        period_s: match kind {
            WindowKind::Short => Some(18_000),
            WindowKind::Spend => None,
            _ => Some(604_800),
        },
        detail: None,
    }
}

/// Records `windows` as `id`'s reading taken at `at` (epoch seconds), its next poll planned at
/// `next_poll_at`, through `engine`'s store as the collector records one: reserve (§8.3 phase
/// 1, which counts a slot of the hourly budget and leaves a 90 s lease), then record (phase 3).
pub fn record_reading(
    engine: &Engine,
    id: &AccountId,
    windows: &[Window],
    at: i64,
    next_poll_at: i64,
) {
    let store = engine.store().unwrap();
    let row = store.account(id).unwrap().unwrap();
    let r = match store
        .reserve_usage(
            &row,
            at * 1000,
            Eligibility::Scheduled,
            &PollBudget::STANDARD,
        )
        .unwrap()
    {
        Reserve::Reserved(r) => r,
        other => panic!("not reserved at {at}: {other:?}"),
    };
    let plan = PollPlan {
        interval_s: next_poll_at - at,
        next_poll_at,
    };
    assert!(store.record_usage(&r, windows, at, &plan, 180).unwrap());
}

/// Session profiles (§12.2) and the run shells they make (§12.8).
impl Fx {
    /// `<data_dir>/sessions/<id>`: where `run` puts `id`'s profile (§5).
    pub fn profile_dir(&self, id: &AccountId) -> PathBuf {
        profile_path(&self.env, id)
    }

    /// Writes `id`'s profile marker into `dir`, created 0700 if absent, as a first launch from
    /// `outer`'s home would (§12.2): `configDir` is `dir`'s canonical spelling, and `outer` is
    /// Claude Code's record of that home.
    pub fn write_marker(&self, dir: &Path, id: &AccountId, outer: &Env) -> ProfileMarker {
        fs::create_dir_all(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        let marker = ProfileMarker {
            provider: self.provider(),
            account_id: id.clone(),
            config_dir: self
                .cc
                .profile_spelling(&canonical_profile_path(dir).unwrap()),
            outer: self.cc.outer_home(outer),
        };
        marker.write(dir).unwrap();
        marker
    }

    /// `id`'s profile in its place under `sessions/`, launched from the fixture's own home: a
    /// marker, and the account's login as the profile's `oauthAccount` (§12.4). Nothing runs in
    /// it and it has no seed. Returns its directory.
    pub fn make_profile(&self, id: &AccountId) -> PathBuf {
        let dir = self.profile_dir(id);
        self.write_marker(&dir, id, &self.env);
        let row = self.engine.store().unwrap().account(id).unwrap().unwrap();
        fs::write(
            dir.join(".claude.json"),
            json!({"oauthAccount": row.identity_json}).to_string(),
        )
        .unwrap();
        dir
    }

    /// `id`'s profile for any provider `p` with sessions, in its place under `sessions/`, as a
    /// first launch leaves it before its sync: `profile_dir(id)`, 0700, holding only a marker
    /// that names `p`, `id`, the exported spelling of the canonical path (§12.2 "One spelling")
    /// and `p`'s record of the fixture's home (§4.5 `outer_home`). No identity, no seed, nothing
    /// running. Returns its directory.
    pub fn make_profile_for(&self, p: &dyn Provider, id: &AccountId) -> PathBuf {
        let dir = self.profile_dir(id);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        ProfileMarker {
            provider: p.id(),
            account_id: id.clone(),
            config_dir: p.profile_spelling(&canonical_profile_path(&dir).unwrap()),
            outer: p.outer_home(&self.env),
        }
        .write(&dir)
        .unwrap();
        dir
    }

    /// The environment every process in `profile`'s run shell inherits (§12.8):
    /// `CLAUDE_CONFIG_DIR` names the profile and `CLAUDE_SECURESTORAGE_CONFIG_DIR` is scrubbed
    /// (§12.5); everything else is the fixture's.
    pub fn shell_env(&self, profile: &Path) -> Env {
        let mut env = self.env.clone();
        tagteam_cc::env::set_config_dir(&mut env, Some(profile.as_os_str().to_owned()));
        tagteam_cc::env::set_securestorage_dir(&mut env, None);
        env
    }

    /// An engine for a process whose environment is `env`, located as the CLI locates one:
    /// `detect_run_shell` decides the run shell and the environment the engine runs on (§12.8).
    pub fn engine_located(&self, env: Env) -> Engine {
        let registry = ProviderRegistry::new().with(self.cc.clone());
        let (run_shell, env) = detect_run_shell(&env, &registry);
        self.engine_in(env, run_shell, self.keychain_vault(), self.oracle.clone())
    }
}

/// A session record's `procStart` as CC 2.1.286 writes it (§12.6), for `Fx::live_record`.
pub const LSTART: &str = "Thu Oct  1 12:34:56 2026";

/// A session record as CC 2.1.286 writes it (Appendix A.7), with `LSTART` as its `procStart`.
pub fn record_json(pid: u32, kind: &str) -> String {
    json!({
        "pid": pid,
        "procStart": LSTART,
        "startedAt": 1_790_000_000_000i64,
        "kind": kind,
        "sessionId": "s-1"
    })
    .to_string()
}

/// What runs in a profile, and what it holds (§12.5, §12.6).
impl Fx {
    /// Records `seed_fp` as the generation `profile` last agreed on with the vault, under
    /// `login_epoch` (§12.5), as a bootstrap would.
    pub fn write_seed(&self, profile: &Path, login_epoch: i64, seed_fp: &str) {
        Seed {
            login_epoch,
            seed_fp: seed_fp.to_owned(),
            needs_bootstrap: false,
        }
        .write(profile)
        .unwrap();
    }

    /// Leaves `bytes` as the profile's `.credentials.json` (0600), the file Claude Code reads
    /// when the profile's hashed Keychain item is absent (§12.2).
    pub fn set_profile_credential(&self, profile: &Path, bytes: &[u8]) {
        let path = profile.join(".credentials.json");
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// The (service, account) of the hashed OAuth Keychain item Claude Code names from
    /// `spelling` (Appendix A.2), in the profile's environment: secure storage undefined.
    pub fn item_for_spelling(&self, spelling: &str) -> (String, String) {
        let mut env = self.env.clone();
        tagteam_cc::env::set_config_dir(&mut env, Some(spelling.into()));
        tagteam_cc::env::set_securestorage_dir(&mut env, None);
        (
            keychain_service(&env, ItemKind::OAuth),
            keychain_account(&env),
        )
    }

    /// `item_for_spelling` for the spelling `profile`'s marker records.
    pub fn profile_item(&self, profile: &Path) -> (String, String) {
        let Read::Present(marker) = ProfileMarker::read(profile) else {
            panic!("{} has no readable marker", profile.display())
        };
        self.item_for_spelling(&marker.config_dir)
    }

    /// A live launch reservation in `profile` (§12.5): a file under `.tagteam-launch/` this
    /// test holds an exclusive `flock` on until it drops the guard.
    pub fn hold_reservation(&self, profile: &Path) -> FlockGuard {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "{}-{}.lock",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        );
        FlockGuard::try_lock(&profile.join(LAUNCH_DIR).join(name))
            .unwrap()
            .expect("a fresh reservation file is free")
    }

    /// Writes `record` as `<name>.json` in `profile`'s session-records directory (CC:
    /// `<profile>/sessions`, §12.6). Returns its path.
    pub fn plant_record(&self, profile: &Path, name: &str, record: &[u8]) -> PathBuf {
        let dir = self.cc.session_records_dir(profile);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}.json"));
        fs::write(&path, record).unwrap();
        path
    }

    /// A `kind` record for `pid`, whose process the fixture's probe says still runs, started at
    /// exactly `LSTART`: live (§12.6).
    pub fn live_record(&self, profile: &Path, pid: u32, kind: &str) -> PathBuf {
        self.process.set(
            pid,
            FakeProcess {
                exists: Some(true),
                start_time_s: parse_lstart(LSTART),
                ..FakeProcess::default()
            },
        );
        self.plant_record(profile, &pid.to_string(), record_json(pid, kind).as_bytes())
    }

    /// A record for `pid`, which the fixture's probe has never heard of: dead (§12.6).
    pub fn dead_record(&self, profile: &Path, pid: u32) -> PathBuf {
        self.plant_record(
            profile,
            &pid.to_string(),
            record_json(pid, "interactive").as_bytes(),
        )
    }

    /// Writes `profile`'s `.claude.json` with `email`'s `oauthAccount`, where Claude Code reads
    /// the profile's identity (§12.5). `make_profile` already wrote the stored row's own login
    /// there; this replaces it.
    pub fn set_profile_identity(&self, profile: &Path, email: &str) {
        fs::write(
            profile.join(".claude.json"),
            json!({"oauthAccount": Self::oauth_account(email)}).to_string(),
        )
        .unwrap();
    }

    /// What Claude Code's profile credential holds, if anything: the profile's hashed Keychain
    /// item on macOS (`profile_item`), `<profile>/.credentials.json` on Linux.
    pub fn profile_credential(&self, profile: &Path) -> Option<Vec<u8>> {
        match self.platform {
            Platform::MacOs => {
                let (svc, acct) = self.profile_item(profile);
                self.kc.get(&svc, &acct)
            }
            Platform::Linux => fs::read(profile.join(".credentials.json")).ok(),
        }
    }
}

/// Profile provenance (§12.5), shared by `provenance.rs` and `auto_tick.rs`.
///
/// `rt`'s credential for a@x.co, its access token expiring at `expires_at`.
pub fn cred_at(rt: &str, expires_at: i64) -> Vec<u8> {
    let mut v = Fx::credential_json("a@x.co", rt);
    v["claudeAiOauth"]["expiresAt"] = json!(expires_at);
    v.to_string().into_bytes()
}

/// The generation fingerprint of refresh token `rt` (§2).
pub fn fp(fx: &Fx, rt: &str) -> String {
    fx.cc
        .fingerprint(&credential("a@x.co", rt))
        .unwrap()
        .as_str()
        .to_owned()
}

/// A quiescent, bootstrapped profile for `id`: a marker, the account's login in its
/// `.claude.json`, a seed of `seed_rt`'s generation under the account's current epoch, and
/// `profile` as the credential Claude Code reads there. Returns its directory.
pub fn quiescent(fx: &Fx, id: &AccountId, seed_rt: &str, profile: &[u8]) -> PathBuf {
    let dir = fx.make_profile(id);
    let epoch = fx
        .engine
        .store()
        .unwrap()
        .account(id)
        .unwrap()
        .unwrap()
        .login_epoch;
    fx.write_seed(&dir, epoch, &fp(fx, seed_rt));
    fx.set_profile_credential(&dir, profile);
    dir
}

/// The refresh token each token request carried, in order.
pub fn sent_refresh_tokens(fx: &Fx) -> Vec<String> {
    let token = Fx::endpoints().token;
    fx.http
        .requests()
        .iter()
        .filter(|r| r.method == Method::Post && r.url == token)
        .map(|r| {
            let body: Value = serde_json::from_slice(r.body.as_deref().unwrap()).unwrap();
            body["refresh_token"].as_str().unwrap().to_owned()
        })
        .collect()
}

/// `tagteam run` (§12): its launch command on `PATH`, and the directories it starts in.
impl Fx {
    /// A `bin/` directory under the fixture, holding an executable `/bin/sh` stub named `name`
    /// for `PATH` lookups (§12.1). Nothing ever runs it. Returns the directory.
    pub fn fake_bin(&self, name: &str) -> PathBuf {
        let bin = self.dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let path = bin.join(name);
        fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    /// `env` with `PATH` set to `dir` alone, in `Env.vars`, where the CLI captures it (Task 8).
    pub fn with_path(env: &Env, dir: &Path) -> Env {
        let mut env = env.clone();
        env.vars.insert("PATH".into(), dir.as_os_str().to_owned());
        env
    }

    /// An engine for this fixture's own home whose `PATH` is `dir`.
    pub fn engine_on_path(&self, dir: &Path) -> Engine {
        self.engine_with_env(Self::with_path(&self.env, dir))
    }

    /// A fixture whose `PATH` is `<root>/bin`, holding a `claude` that no engine test runs.
    pub fn login_ready() -> Self {
        Self::login_ready_on(Platform::MacOs)
    }

    pub fn login_ready_on(platform: Platform) -> Self {
        let fx = Self::with(platform, |e| {
            let bin = e.home.parent().unwrap().join("bin");
            e.vars.insert("PATH".into(), bin.into_os_string());
        });
        fx.fake_bin("claude");
        fx
    }

    /// What `claude auth login` leaves in `started`'s directory: `email`'s `oauthAccount` in
    /// `home/.claude.json`, and its credential with refresh token `rt` in the recorded OAuth item
    /// (macOS) or `home/.credentials.json` (Linux).
    pub fn child_logs_in(&self, started: &LoginStarted, email: &str, rt: &str) {
        let home = started.dir().home();
        fs::write(
            home.join(".claude.json"),
            json!({"oauthAccount": Self::oauth_account(email)}).to_string(),
        )
        .unwrap();
        let credential = Self::credential_json(email, rt).to_string();
        match self.platform {
            Platform::MacOs => {
                let item = &started.dir().record().unwrap().items[0];
                self.kc
                    .put(&item.service, &item.account, credential.as_bytes());
            }
            Platform::Linux => fs::write(home.join(".credentials.json"), credential).unwrap(),
        }
    }

    /// A login of Claude Code that names no account, email, position or alias.
    pub fn login_request(&self) -> LoginRequest {
        LoginRequest {
            provider: self.provider(),
            account: None,
            email: None,
            position: None,
            alias: None,
            replace: Replace::Ask,
        }
    }

    /// `~/<rel>` under `~/work`, created: a directory `run` starts in (§12.1).
    pub fn work_dir(&self, rel: &str) -> PathBuf {
        let dir = self.env.home.join("work").join(rel);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}

/// `claude auth status --json` (Appendix A.7) for a `claude.ai` login as `email`, whose config
/// dir is `spelling`: §12.3's `valid` for that account, when `spelling` is its profile's.
pub fn auth_status(spelling: &str, email: &str) -> Value {
    json!({
        "loggedIn": true,
        "authMethod": "claude.ai",
        "apiProvider": "firstParty",
        "analyticsDisabled": false,
        "projectsDirectory": format!("{spelling}/projects"),
        "configDirectory": spelling,
        "email": email,
        "orgName": "Personal",
        "subscriptionType": "max"
    })
}

/// `claude auth status --json` logged out (`authMethod` `none`): §12.3's `invalid`.
pub fn auth_logged_out(spelling: &str) -> Value {
    json!({
        "loggedIn": false,
        "authMethod": "none",
        "apiProvider": "firstParty",
        "analyticsDisabled": false,
        "projectsDirectory": format!("{spelling}/projects"),
        "configDirectory": spelling
    })
}

/// `claude auth status --json` logged in through an `apiKeyHelper` in the settings:
/// §12.3's `overridden`.
pub fn auth_helper(spelling: &str) -> Value {
    json!({
        "loggedIn": true,
        "authMethod": "api_key_helper",
        "apiKeySource": "apiKeyHelper",
        "apiProvider": "firstParty",
        "analyticsDisabled": false,
        "projectsDirectory": format!("{spelling}/projects"),
        "configDirectory": spelling
    })
}

/// The login check's process exiting `code`, with `stdout` captured.
pub fn auth_reply(code: i32, stdout: &[u8]) -> Captured {
    Captured::Exited {
        code: Some(code),
        signal: None,
        stdout: stdout.to_vec(),
        stderr: Vec::new(),
    }
}

/// A profile's credential and its login check (§12.3).
impl Fx {
    /// The spelling a bootstrap records for `profile` (§12.2): its canonical path, NFC. It works
    /// before the profile exists, by resolving `sessions/`, which it creates 0700.
    pub fn spelling_for(&self, profile: &Path) -> String {
        let parent = profile.parent().unwrap();
        fs::create_dir_all(parent).unwrap();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
        let canonical = canonical_profile_path(parent)
            .unwrap()
            .join(profile.file_name().unwrap());
        self.cc.profile_spelling(&canonical)
    }

    /// Queues the next login check's reply: `claude auth status --json` exiting `code`, with
    /// `body` on stdout.
    pub fn script_auth(&self, code: i32, body: &Value) {
        self.spawner
            .push(auth_reply(code, body.to_string().as_bytes()));
    }

    /// Queues a `valid` reply for `email`'s session in `profile`.
    pub fn script_valid(&self, profile: &Path, email: &str) {
        self.script_auth(0, &auth_status(&self.spelling_for(profile), email));
    }

    /// The credential `profile` holds (§12.3 steps 2 and 6, Decision 22): the hashed item for
    /// the spelling its marker records, then `.credentials.json` where the profile is.
    pub fn held_credential(&self, profile: &Path) -> Option<Value> {
        let Read::Present(marker) = ProfileMarker::read(profile) else {
            return None;
        };
        match self
            .cc
            .read_profile_credential(&self.env, profile, &marker.config_dir)
        {
            Read::Present(c) => serde_json::from_slice(c.bytes()).ok(),
            _ => None,
        }
    }

    pub fn held_refresh_token(&self, profile: &Path) -> Option<String> {
        self.held_credential(profile)?["claudeAiOauth"]["refreshToken"]
            .as_str()
            .map(str::to_owned)
    }

    /// Claude Code in a session at `profile` writing its credential as `edit` changes it. On
    /// macOS the write lands in the profile's hashed item and the file it migrated from goes
    /// (Appendix A.3 "Plaintext migration"); on Linux it rewrites the file.
    pub fn cc_writes_profile(&self, profile: &Path, edit: impl FnOnce(&mut Value)) {
        let mut v = self
            .held_credential(profile)
            .expect("the profile holds a credential");
        edit(&mut v);
        let bytes = v.to_string().into_bytes();
        match self.platform {
            Platform::MacOs => {
                let (svc, acct) = self.profile_item(profile);
                self.kc.put(&svc, &acct, &bytes);
                let _ = fs::remove_file(profile.join(".credentials.json"));
            }
            Platform::Linux => self.set_profile_credential(profile, &bytes),
        }
    }

    /// Claude Code in a session at `profile` refreshing its login to `new_rt`.
    pub fn rotate_profile(&self, profile: &Path, new_rt: &str) {
        self.cc_writes_profile(profile, |v| {
            v["claudeAiOauth"]["refreshToken"] = json!(new_rt);
            v["claudeAiOauth"]["accessToken"] = json!(format!("at-{new_rt}"));
        });
    }

    /// An explicit replacement of `id`'s login that landed (§12.5 "Explicit replacements"): the
    /// vault holds `rt`'s generation and the account's `login_epoch` moved on, so every profile
    /// bootstrapped before it is stale-marked.
    pub fn land_replacement(&self, id: &AccountId, rt: &str) {
        let label = self
            .engine
            .store()
            .unwrap()
            .account(id)
            .unwrap()
            .unwrap()
            .label;
        self.put_vault(id, &credential(&label, rt));
        rusqlite::Connection::open(self.env.data_dir().join("tagteam.db"))
            .unwrap()
            .execute(
                "UPDATE accounts SET login_epoch = login_epoch + 1 WHERE id = ?1",
                [id.as_str()],
            )
            .unwrap();
    }
}

/// The launch command a `Session` plan resolved (§12.1), as `launch`, a bootstrap's check and
/// the per-launch check are given it (Decision 20). The scripted spawner records it and never
/// runs it.
pub fn claude_bin() -> &'static Path {
    Path::new("/opt/claude/bin/claude")
}

/// `path` at `mode` until dropped, then back at the mode it had, so a test that makes a path
/// unreadable leaves its temp directory removable whatever it asserts.
pub struct Chmod {
    path: PathBuf,
    mode: u32,
}

impl Chmod {
    pub fn new(path: &Path, mode: u32) -> Self {
        let was = fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        Chmod {
            path: path.to_owned(),
            mode: was,
        }
    }
}

impl Drop for Chmod {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(self.mode));
    }
}

/// A runner that stands in for `/usr/bin/security`: an `add-generic-password` on argv stores its
/// `-w` text, and a `find-generic-password` returns what was stored.
#[derive(Default)]
pub struct EchoSecurity(Mutex<Vec<u8>>);

impl Runner for EchoSecurity {
    fn run(
        &self,
        _program: &str,
        args: &[String],
        _stdin: Option<&[u8]>,
        _timeout: Duration,
        _cancel: Option<&Cancel>,
    ) -> RunResult {
        let mut stored = self.0.lock().unwrap();
        let mut stdout = vec![];
        if args.first().map(String::as_str) == Some("add-generic-password") {
            let w = args.iter().position(|a| a == "-w").unwrap();
            *stored = args[w + 1].clone().into_bytes();
        } else {
            stdout = [stored.as_slice(), b"\n"].concat();
        }
        RunResult::Exited {
            code: 0,
            stdout,
            stderr: vec![],
        }
    }
    fn run_attached(&self, _program: &str, _args: &[String]) -> RunResult {
        RunResult::SpawnFailed("not used".into())
    }
}

/// The byte length of the value `argv_upsert` writes: past the `security -i` line limit.
pub const ARGV_BYTES: usize = LINE_LIMIT + 100;

/// A real `SecurityCli` over `EchoSecurity`: its `upsert` takes the argv fallback, and so logs
/// (or holds) the argv WARN, for a value past the line limit. The engine tests' FakeKeychain
/// never goes through `SecurityCli`, so this stands in for a Keychain writer that does.
pub fn argv_cli() -> SecurityCli {
    SecurityCli::with_runner(Box::<EchoSecurity>::default(), None)
}

/// One over-long upsert through `cli`: the argv WARN, with `bytes = ARGV_BYTES`.
pub fn argv_upsert(cli: &SecurityCli, account: &str) {
    cli.upsert("tagteam-test", account, "x".repeat(ARGV_BYTES).as_bytes())
        .expect("the stand-in security accepts the write");
}
