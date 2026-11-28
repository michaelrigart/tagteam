use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tagteam_core::Fingerprint;
use tagteam_core::pace::ProjectionMethod;
use tagteam_core::usage::WindowKind;
use tagteam_fake::{
    FAKE_AGENT, FakeAgent, FakePaths, KIND_STATIC, KIND_TOKEN, LOGIN_EXPIRES, credential_json,
    identity_json, login, session_record,
};
use tagteam_provider::http::{HttpError, HttpResponse, Method, RecordedRequest, ScriptedHttp};
use tagteam_provider::provider::{TransientKind, ValidateRequest};
use tagteam_provider::{
    Capabilities, Credential, EntryKind, Env, Fallback, LiveChange, LockError, MustShare,
    MutationGuard, Pace, PollBudget, ProcStart, Provenance, Provider, ProviderError, Read,
    SecretStore, SessionRecord, SharePolicy, StoredLogin, UsageResult, Window, Written,
};

struct Fx {
    _d: tempfile::TempDir,
    env: Env,
    fake: FakeAgent,
}

fn fx() -> Fx {
    let d = tempfile::tempdir().unwrap();
    let env = Env::for_test(d.path());
    Fx {
        _d: d,
        env,
        fake: FakeAgent::new().with_lock_budget(Duration::from_secs(1)),
    }
}

fn file_json(path: &std::path::Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// A fallback hook that saves nothing: FakeAgent never falls back, so it is never called.
fn save_nothing(_: &[u8]) -> Result<(), ProviderError> {
    Ok(())
}

#[test]
fn its_identity_has_no_email_and_its_shapes_are_its_own() {
    let f = fx();
    assert_eq!(f.fake.id().as_str(), FAKE_AGENT);
    assert!(
        matches!(f.fake.live_identity(&f.env), Read::Absent),
        "no login yet"
    );
    login(&f.env, "alice", "ws", "tok-a", "renew-a");
    let id = f.fake.live_identity(&f.env).present().unwrap();
    assert_eq!(
        (
            id.label.as_str(),
            id.email.as_deref(),
            id.org_uuid.as_str(),
            id.account_uuid.as_deref()
        ),
        ("alice@ws", None, "ws", Some("uid-alice"))
    );
    assert_eq!(id.raw, identity_json("alice", "ws", "uid-alice"));
    assert_eq!(f.fake.identity_key(&id).as_str(), "alice\nws");

    let auth = f.fake.read_live_auth(&f.env);
    assert!(
        matches!(auth.managed_key, Read::Absent),
        "no managed-key axis"
    );
    let bytes = auth.credential.present().unwrap().bytes().to_vec();
    assert_eq!(f.fake.classify(&bytes), KIND_TOKEN);
    assert_eq!(
        f.fake.fingerprint(&bytes),
        Some(Fingerprint::of_secret(b"renew-a"))
    );
    assert_eq!(
        f.fake.access_fingerprint(&bytes),
        Some(Fingerprint::of_secret(b"tok-a"))
    );
    assert_eq!(f.fake.access_expires_at(&bytes), Some(LOGIN_EXPIRES));
    assert_eq!(f.fake.login_expires_at(&bytes), None);
    assert!(f.fake.has_refresh_token(&bytes));

    let (kind, secret) = f.fake.token_secret("  static-1 ");
    assert_eq!(kind, KIND_STATIC);
    assert_eq!(f.fake.classify(&secret), KIND_STATIC);
    assert_eq!(
        f.fake.fingerprint(&secret),
        Some(Fingerprint::of_secret(b"static-1"))
    );
    assert!(!f.fake.has_refresh_token(&secret));
    assert!(f.fake.is_wiped(br#"{"fa":{"token":"","renew":""}}"#));
    assert!(!f.fake.is_wiped(&secret));
    let t = f.fake.token_identity("fa-static-3@token.local");
    assert_eq!(
        (
            t.label.as_str(),
            t.email.as_deref(),
            t.account_uuid.as_deref()
        ),
        ("fa-static-3@token.local", None, None)
    );
}

#[test]
fn kinds_capabilities_endpoints_and_surface() {
    let f = fx();
    assert_eq!(f.fake.credential_kinds(), &[KIND_TOKEN, KIND_STATIC]);
    assert_eq!(
        f.fake.capabilities(),
        Capabilities {
            usage: true,
            refresh: true,
            sessions: true,
            transcripts: true,
            ..Capabilities::default()
        }
    );
    assert!(f.fake.kind_traits(KIND_TOKEN).refreshable);
    let st = f.fake.kind_traits(KIND_STATIC);
    assert_eq!(
        (
            st.refreshable,
            st.managed_key_axis,
            st.default_email_prefix,
            st.display
        ),
        (false, false, Some("fa-static"), Some("static"))
    );
    let s = f.fake.identity_surface(&f.env);
    let p = FakePaths::resolve(&f.env);
    assert_eq!(
        s.json_keys,
        vec![(p.identity.clone(), vec!["identity".to_string()])]
    );
    assert_eq!(s.credential_files, vec![p.credential.clone()]);
    assert!(s.credential_items.is_empty() && s.owned_items.is_empty());
    assert_eq!(s.machine_shared_keys, vec!["device"]);
    assert_eq!(s.create_only, vec![p.dir.join("journal.log")]);
    assert_eq!(f.fake.renew_url(), "https://fake-agent.invalid/fa/renew");
    assert_eq!(f.fake.usage_url(), "https://fake-agent.invalid/usage");
    assert_eq!(
        FakeAgent::new()
            .with_endpoint_base("http://127.0.0.1:9/")
            .whoami_url(),
        "http://127.0.0.1:9/fa/whoami"
    );
}

#[test]
fn a_write_keeps_the_machines_device_key_and_undoes_exactly() {
    let f = fx();
    login(&f.env, "alice", "ws", "tok-a", "renew-a");
    let p = FakePaths::resolve(&f.env);
    // The machine's device key moved on since any stored credential was captured.
    let mut live = file_json(&p.credential);
    live["device"] = json!({"id": "machine-2"});
    fs::write(&p.credential, serde_json::to_vec(&live).unwrap()).unwrap();
    let before_cred = fs::read(&p.credential).unwrap();
    let before_identity = fs::read(&p.identity).unwrap();

    let g = MutationGuard::acquire(&f.env, Duration::from_secs(1)).unwrap();
    let locks = f.fake.lock_live(&f.env, &g).unwrap();
    assert!(p.lock.is_dir(), "its one live lock");
    let bob = StoredLogin {
        kind: KIND_TOKEN.into(),
        secret: serde_json::to_vec(&credential_json("tok-b", Some("renew-b"), Some(1))).unwrap(),
        identity: f
            .fake
            .parse_identity(&identity_json("bob", "ws", "uid-bob"))
            .unwrap(),
    };
    let doomed = f.fake.doomed(&f.env, &locks, LiveChange::Write(KIND_TOKEN));
    assert_eq!(
        doomed.len(),
        1,
        "the credential file, and nothing on another axis"
    );
    assert_eq!(doomed[0].bytes.clone().present(), Some(before_cred.clone()));
    assert!(
        f.fake
            .doomed(&f.env, &locks, LiveChange::ClearOther(KIND_TOKEN))
            .is_empty()
    );

    let Written { undo, stored_in } = f
        .fake
        .write_credential(&f.env, &locks, &bob, Fallback::Allow(&mut save_nothing))
        .unwrap();
    assert_eq!(stored_in, SecretStore::File(p.credential.clone()));
    let identity_undo = f
        .fake
        .write_identity(&f.env, &locks, Some(&bob.identity))
        .unwrap();
    assert_eq!(
        file_json(&p.credential),
        json!({"fa": {"token": "tok-b", "renew": "renew-b", "expires": 1}, "device": {"id": "machine-2"}})
    );
    assert_eq!(
        fs::metadata(&p.credential).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let doc = file_json(&p.identity);
    assert_eq!(doc["identity"], identity_json("bob", "ws", "uid-bob"));
    assert_eq!(
        doc["prefs"],
        json!({"theme": "x"}),
        "the rest of identity.json stays"
    );
    assert_eq!(
        f.fake.live_identity(&f.env).present().unwrap().label,
        "bob@ws"
    );

    f.fake
        .clear_other_axis(&f.env, &locks, KIND_TOKEN)
        .unwrap()
        .undo(&locks)
        .unwrap();
    identity_undo.undo(&locks).unwrap();
    undo.undo(&locks).unwrap();
    assert_eq!(fs::read(&p.credential).unwrap(), before_cred);
    assert_eq!(fs::read(&p.identity).unwrap(), before_identity);
    drop(locks);
    assert!(!p.lock.exists(), "released on drop");
}

#[test]
fn an_unreadable_live_credential_is_never_overwritten() {
    let f = fx();
    login(&f.env, "alice", "ws", "tok-a", "renew-a");
    let p = FakePaths::resolve(&f.env);
    fs::remove_file(&p.credential).unwrap();
    fs::create_dir(&p.credential).unwrap(); // reading it fails: neither present nor absent
    let g = MutationGuard::acquire(&f.env, Duration::from_secs(1)).unwrap();
    let locks = f.fake.lock_live(&f.env, &g).unwrap();
    let bob = StoredLogin {
        kind: KIND_TOKEN.into(),
        secret: serde_json::to_vec(&credential_json("tok-b", Some("renew-b"), None)).unwrap(),
        identity: f
            .fake
            .parse_identity(&identity_json("bob", "ws", "uid-bob"))
            .unwrap(),
    };
    assert!(matches!(
        f.fake
            .write_credential(&f.env, &locks, &bob, Fallback::Allow(&mut save_nothing)),
        Err(ProviderError::Unreadable(_))
    ));
    assert!(p.credential.is_dir(), "left exactly as found");
}

#[test]
fn its_one_live_lock_times_out_within_its_budget_and_is_left_alone() {
    let f = fx();
    login(&f.env, "alice", "ws", "tok-a", "renew-a");
    let p = FakePaths::resolve(&f.env);
    fs::create_dir(&p.lock).unwrap(); // another FakeAgent process holds it, freshly
    let g = MutationGuard::acquire(&f.env, Duration::from_secs(1)).unwrap();
    let start = Instant::now();
    assert!(matches!(
        f.fake.lock_live(&f.env, &g),
        Err(ProviderError::Lock(LockError::Timeout(_)))
    ));
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(p.lock.is_dir());
}

/// Any signal number: the token only carries it.
const SIGTERM: i32 = 15;

#[test]
fn its_live_lock_wait_ends_when_the_token_is_set() {
    // §14.1: FakeAgent's lock wait is a cancellation point like Claude Code's.
    let f = fx();
    login(&f.env, "alice", "ws", "tok-a", "renew-a");
    let p = FakePaths::resolve(&f.env);
    fs::create_dir(&p.lock).unwrap(); // another FakeAgent process holds it, freshly
    let g = MutationGuard::acquire(&f.env, Duration::from_secs(1)).unwrap();
    f.env.cancel.request(SIGTERM);
    let start = Instant::now();
    assert!(matches!(
        f.fake.lock_live(&f.env, &g),
        Err(ProviderError::Lock(LockError::Interrupted {
            signal: SIGTERM,
            ..
        }))
    ));
    assert!(
        start.elapsed() < Duration::from_millis(100),
        "not the 1 s budget"
    );
    assert!(p.lock.is_dir(), "the other holder's lock is left alone");
}

#[test]
fn a_torn_identity_file_is_unreadable_and_never_replaced() {
    let f = fx();
    login(&f.env, "alice", "ws", "tok-a", "renew-a");
    let p = FakePaths::resolve(&f.env);
    fs::write(&p.identity, b"{\"identity\": {\"handle\": ").unwrap();
    assert!(matches!(f.fake.live_identity(&f.env), Read::Unreadable(_)));
    let g = MutationGuard::acquire(&f.env, Duration::from_secs(1)).unwrap();
    let locks = f.fake.lock_live(&f.env, &g).unwrap();
    let id = f
        .fake
        .parse_identity(&identity_json("bob", "ws", "uid-bob"))
        .unwrap();
    match f.fake.write_identity(&f.env, &locks, Some(&id)) {
        Err(e @ ProviderError::ConfigUnsplicable { .. }) => {
            assert!(e.to_string().contains("repair or remove it"), "{e}")
        }
        other => panic!("expected ConfigUnsplicable, got {:?}", other.err()),
    }
    assert_eq!(
        fs::read(&p.identity).unwrap(),
        b"{\"identity\": {\"handle\": ".to_vec()
    );
}

/// A day and 30 days after 1_790_000_000 s: FakeAgent's `renews` are epoch seconds.
const RENEWS_DAY: i64 = 1_790_086_400;
const RENEWS_MONTH: i64 = 1_792_592_000;

fn meter_window(key: &str, kind: WindowKind, pct: f64, renews: i64, period_s: i64) -> Window {
    Window {
        key: key.into(),
        label: key.into(),
        kind,
        pct,
        resets_at: Some(renews),
        period_s: Some(period_s),
        detail: None,
    }
}

/// One usage fetch with `fa-tok`, against a fresh `ScriptedHttp` that answers with `reply`.
fn fetch_once(reply: Result<HttpResponse, HttpError>) -> (UsageResult, Vec<RecordedRequest>) {
    fetch_with_expiry(None, reply)
}

/// As `fetch_once`, with the credential's `expires` (epoch ms) set.
fn fetch_with_expiry(
    expires: Option<i64>,
    reply: Result<HttpResponse, HttpError>,
) -> (UsageResult, Vec<RecordedRequest>) {
    let fake = FakeAgent::new();
    let http = ScriptedHttp::new();
    http.push(Method::Get, &fake.usage_url(), reply);
    let token = Credential::fresh(
        credential_json("fa-tok", Some("fa-renew"), expires)
            .to_string()
            .into_bytes(),
    );
    (fake.fetch_usage(&http, &token), http.requests())
}

#[test]
fn fake_agent_meters_are_fractions_under_its_own_keys() {
    let body = json!({"meters": [
        {"id": "daily", "used": 0.42, "renews": RENEWS_DAY},
        {"id": "monthly", "used": 0.1, "renews": RENEWS_MONTH},
        {"id": "hourly", "used": 0.9, "renews": RENEWS_DAY}
    ]});
    let (r, sent) = fetch_once(Ok(HttpResponse::json_body(200, &body)));
    assert_eq!(
        r,
        UsageResult::Windows(vec![
            meter_window("daily", WindowKind::Short, 42.0, RENEWS_DAY, 86_400),
            meter_window("monthly", WindowKind::Long, 10.0, RENEWS_MONTH, 2_592_000),
        ]),
        "an unknown meter is ignored"
    );
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].method, sent[0].url.as_str()),
        (Method::Get, "https://fake-agent.invalid/usage")
    );
    assert_eq!(
        sent[0].headers,
        vec![("authorization".to_owned(), "Fake fa-tok".to_owned())]
    );
    assert!(
        !format!("{:?}", sent[0]).contains("fa-tok"),
        "the token never reaches Debug"
    );
}

#[test]
fn fake_agent_usage_verdicts() {
    let failed = |kind, retry_after_s| UsageResult::Failed {
        kind,
        retry_after_s,
    };
    assert_eq!(
        fetch_once(Ok(HttpResponse::json_body(401, &json!({})))).0,
        UsageResult::Unauthorized
    );
    let limited = HttpResponse {
        status: 429,
        headers: vec![("retry-after".into(), "60".into())],
        body: vec![],
    };
    assert_eq!(
        fetch_once(Ok(limited)).0,
        failed(TransientKind::Http(429), Some(60.0))
    );
    assert_eq!(
        fetch_once(Ok(HttpResponse::json_body(200, &json!({"meters": "none"})))).0,
        failed(TransientKind::BadResponse, None)
    );
    assert_eq!(
        fetch_once(Ok(HttpResponse::json_body(200, &json!({"meters": []})))).0,
        UsageResult::Windows(vec![])
    );
    assert_eq!(
        fetch_once(Err(HttpError::Ambiguous("reset".into()))).0,
        failed(TransientKind::Ambiguous, None)
    );
    // The same table as Claude Code's, since both delegate to `UsageResult::from_reply`.
    assert_eq!(
        fetch_once(Err(HttpError::PreSend("no route".into()))).0,
        failed(TransientKind::PreSend, None)
    );
    let html = HttpResponse {
        status: 200,
        headers: vec![],
        body: b"<html>not json</html>".to_vec(),
    };
    assert_eq!(
        fetch_once(Ok(html)).0,
        failed(TransientKind::BadResponse, None),
        "a 200 that is not JSON"
    );
    assert_eq!(
        fetch_once(Ok(HttpResponse::json_body(500, &json!({})))).0,
        failed(TransientKind::Http(500), None)
    );
    let busy = HttpResponse {
        status: 503,
        headers: vec![("retry-after".into(), "7".into())],
        body: vec![],
    };
    assert_eq!(
        fetch_once(Ok(busy)).0,
        failed(TransientKind::Http(503), Some(7.0))
    );
}

#[test]
fn fake_agent_fetches_with_an_expired_token_and_never_refreshes() {
    // §8.1: the usage fetch ignores expiry; a stale token is the gate's and the 401's business.
    let fake = FakeAgent::new();
    let body = json!({"meters": [{"id": "daily", "used": 0.5, "renews": RENEWS_DAY}]});
    let (r, sent) = fetch_with_expiry(Some(1), Ok(HttpResponse::json_body(200, &body)));
    assert_eq!(
        r,
        UsageResult::Windows(vec![meter_window(
            "daily",
            WindowKind::Short,
            50.0,
            RENEWS_DAY,
            86_400
        )])
    );
    assert_eq!(sent.len(), 1, "one request, and nothing else");
    assert_eq!(
        (sent[0].method, sent[0].url.as_str()),
        (Method::Get, fake.usage_url().as_str())
    );
    assert_ne!(
        sent[0].url,
        fake.renew_url(),
        "the renew endpoint is never called"
    );
    assert_eq!(
        sent[0].headers,
        vec![("authorization".to_owned(), "Fake fa-tok".to_owned())],
        "the expired token is sent as it is"
    );
}

#[test]
fn fake_agent_without_a_token_sends_nothing() {
    let fake = FakeAgent::new();
    let http = ScriptedHttp::new();
    let renew_only = Credential::fresh(br#"{"fa": {"renew": "r"}}"#.to_vec());
    assert_eq!(
        fake.fetch_usage(&http, &renew_only),
        UsageResult::NoAccessToken
    );
    assert!(http.requests().is_empty());
}

#[test]
fn fake_agent_renders_its_own_shape_and_names_its_identity_file() {
    let f = fx();
    let paced = Pace {
        rate_per_hour: Some(2.0),
        method: Some(ProjectionMethod::Regression),
        ..Pace::default()
    };
    let windows = vec![
        (
            meter_window("daily", WindowKind::Short, 42.0, RENEWS_DAY, 86_400),
            Pace::default(),
        ),
        (
            meter_window("monthly", WindowKind::Long, 10.0, RENEWS_MONTH, 2_592_000),
            paced,
        ),
    ];
    assert_eq!(
        f.fake.render_usage(&windows),
        json!({"meters": {"daily": 42.0, "monthly": 10.0}})
    );
    assert_eq!(f.fake.poll_budget(), PollBudget::STANDARD);
    assert_eq!(
        f.fake.live_identity_source(&f.env),
        Some(FakePaths::resolve(&f.env).identity)
    );
}

#[test]
fn fake_agent_describes_its_own_meter_keys() {
    let f = fx();
    let bare = |key: &str, kind, period_s| {
        Some(Window {
            key: key.into(),
            label: key.into(),
            kind,
            pct: 0.0,
            resets_at: None,
            period_s: Some(period_s),
            detail: None,
        })
    };
    assert_eq!(
        f.fake.describe_window("daily"),
        bare("daily", WindowKind::Short, 86_400)
    );
    assert_eq!(
        f.fake.describe_window("monthly"),
        bare("monthly", WindowKind::Long, 2_592_000)
    );
    for key in ["hourly", "Daily", "", "5h", "7d", "spend", "scoped:Fable"] {
        assert_eq!(f.fake.describe_window(key), None, "{key:?}");
    }
}

#[test]
fn fake_agent_offers_consume_first_no_long_window() {
    // §4.5, §11.5: without a primary long window a consume-first strategy runs `best`, and
    // FakeAgent is the provider that exercises that path. Its `monthly` meter is a `Long`
    // window for pace (§8.7), but it is not offered for ranking.
    let f = fx();
    assert_eq!(f.fake.primary_long_window(), None);
    assert_eq!(
        f.fake.describe_window("monthly").map(|w| w.kind),
        Some(WindowKind::Long)
    );
}

/// `f.env` with `FAKEAGENT_HOME` set to `v`.
fn with_home(f: &Fx, v: &str) -> Env {
    let mut env = f.env.clone();
    env.vars.insert("FAKEAGENT_HOME".into(), v.into());
    env
}

#[test]
fn fakeagent_home_moves_its_state_and_an_empty_one_is_unset() {
    let f = fx();
    let home = f.env.home.join("elsewhere");
    let p = FakePaths::resolve(&with_home(&f, home.to_str().unwrap()));
    assert_eq!(
        (p.dir.clone(), p.credential, p.identity, p.lock),
        (
            home.clone(),
            home.join("credential.json"),
            home.join("identity.json"),
            home.join(".live.lock")
        )
    );
    assert_eq!(
        FakePaths::resolve(&with_home(&f, "")).dir,
        f.env.home.join(".fakeagent")
    );
    assert_eq!(
        FakePaths::resolve(&f.env).dir,
        f.env.home.join(".fakeagent")
    );
}

#[test]
fn its_session_facts_are_deliberately_unlike_claude_code_s() {
    let f = fx();
    assert_eq!(f.fake.launch_command(), "fakeagent");
    assert_eq!(f.fake.session_dir_var(), Some("FAKEAGENT_HOME"));
    assert_eq!(f.fake.session_dir(&f.env), None);
    assert_eq!(f.fake.session_dir(&with_home(&f, "")), None);
    assert_eq!(
        f.fake.session_dir(&with_home(&f, "/p/0193")),
        Some(std::path::PathBuf::from("/p/0193"))
    );
    assert_eq!(
        f.fake.session_records_dir(std::path::Path::new("/p/0193")),
        std::path::Path::new("/p/0193/procs")
    );
    assert_eq!(
        f.fake
            .profile_spelling(std::path::Path::new("/p/cafe\u{301}")),
        "/p/cafe\u{301}",
        "the path as it is: no NFC"
    );
    let mut cc_shaped = with_home(&f, "/p/0193");
    cc_shaped.vars.insert("CLAUDECODE".into(), "1".into());
    cc_shaped
        .homes
        .insert("CLAUDE_CONFIG_DIR".into(), "/p/0193".into());
    assert!(!f.fake.invoked_by(&cc_shaped));
    assert_eq!(
        f.fake.share_policy(&f.env),
        SharePolicy {
            source: f.env.home.join(".fakeagent"),
            shared: vec!["notes", "prefs.json"],
            must_share: vec![MustShare {
                name: "journal.log",
                kind: EntryKind::File
            }],
            private: vec![
                "credential.json",
                "identity.json",
                "procs",
                ".live.lock",
                ".tagteam-*"
            ],
        }
    );
}

#[test]
fn its_outer_home_round_trips_unset_set_and_empty() {
    let f = fx();
    let inside = with_home(&f, "/data/sessions/0193");
    for home in [None, Some("/h/.fakeagent-custom"), Some("")] {
        let outer_env = match home {
            Some(h) => with_home(&f, h),
            None => f.env.clone(),
        };
        let outer = f.fake.outer_home(&outer_env);
        assert_eq!(outer, json!({"FAKEAGENT_HOME": home}), "{home:?}");
        let restored = f.fake.apply_outer_home(&inside, &outer).unwrap();
        assert_eq!(
            restored.var("FAKEAGENT_HOME"),
            home.map(std::ffi::OsStr::new),
            "{home:?}"
        );
    }
    for outer in [
        json!({}),
        json!({"FAKEAGENT_HOME": 7}),
        json!({"CLAUDE_CONFIG_DIR": "SENTINEL"}),
    ] {
        match f.fake.apply_outer_home(&inside, &outer) {
            Err(ProviderError::Invalid(msg)) => assert!(!msg.contains("SENTINEL"), "{msg}"),
            other => panic!("{outer}: {other:?}"),
        }
    }
}

#[test]
fn its_profile_credential_and_identity_are_read_in_the_profile_s_directory() {
    let f = fx();
    let profile = f.env.data_dir().join("sessions/0193");
    fs::create_dir_all(&profile).unwrap();
    let spelling = profile.to_str().unwrap();
    // Decision 19: a spelling the data directory has moved away from names nothing FakeAgent
    // reads, since it keeps no item.
    let gone = f.env.home.join("moved-from/sessions/0193");
    let gone = gone.to_str().unwrap();
    login(&f.env, "alice", "ws", "tok-live", "renew-live");
    assert!(matches!(
        f.fake.read_profile_credential(&f.env, &profile, spelling),
        Read::Absent
    ));
    assert!(matches!(
        f.fake.profile_identity(&f.env, &profile),
        Read::Absent
    ));
    login(&with_home(&f, spelling), "bob", "ws2", "tok-p", "renew-p");
    for recorded in [spelling, gone] {
        let c = f
            .fake
            .read_profile_credential(&f.env, &profile, recorded)
            .present()
            .unwrap();
        assert_eq!(c.provenance(), Provenance::Fresh, "{recorded}");
        assert_eq!(
            f.fake.fingerprint(c.bytes()),
            Some(tagteam_core::Fingerprint::of_secret(b"renew-p")),
            "{recorded}"
        );
    }
    assert!(
        f.fake
            .read_profile_credential(&f.env, std::path::Path::new(gone), gone)
            .present()
            .is_none(),
        "nothing is where the profile was"
    );
    let id = f.fake.profile_identity(&f.env, &profile).present().unwrap();
    assert_eq!(id.label, "bob@ws2");
    f.fake
        .delete_profile_credential(&f.env, &profile, spelling)
        .unwrap();
    assert!(
        profile.join("credential.json").exists(),
        "FakeAgent keeps nothing outside the directory to delete"
    );
    fs::write(profile.join("identity.json"), b"{\"identity\": {").unwrap();
    assert!(matches!(
        f.fake.profile_identity(&f.env, &profile),
        Read::Unreadable(_)
    ));
}

mod seed_and_merge_back {
    //! §12.4 in FakeAgent's shape: the flat `prefs` of its private `identity.json`.

    use super::*;
    use std::path::{Path, PathBuf};

    use tagteam_provider::splice::{get_top_level, remove_top_level, replace_top_level};
    use tagteam_provider::{Cancel, Identity, MergeReport};

    fn profile(f: &Fx) -> (PathBuf, String) {
        let dir = f.env.data_dir().join("sessions/0193");
        fs::create_dir_all(&dir).unwrap();
        let spelling = dir.to_str().unwrap().to_owned();
        (dir, spelling)
    }

    fn bob(f: &Fx) -> Identity {
        f.fake
            .parse_identity(&identity_json("bob", "ws2", "uid-bob"))
            .unwrap()
    }

    fn set_prefs(path: &Path, prefs: Value) {
        let doc = fs::read(path).unwrap();
        fs::write(path, replace_top_level(&doc, "prefs", &prefs).unwrap()).unwrap();
    }

    #[test]
    fn a_seed_copies_the_outer_prefs_and_sets_the_account_s_identity() {
        let f = fx();
        login(&f.env, "alice", "ws", "tok-a", "renew-a");
        let (dir, _) = profile(&f);
        assert!(!f.fake.has_baseline(&dir));

        f.fake.seed_profile(&f.env, &dir, &bob(&f)).unwrap();

        assert_eq!(
            file_json(&dir.join("identity.json")),
            json!({"prefs": {"theme": "x"}, "identity": identity_json("bob", "ws2", "uid-bob")})
        );
        assert_eq!(
            f.fake
                .profile_identity(&f.env, &dir)
                .present()
                .unwrap()
                .label,
            "bob@ws2"
        );
        assert!(f.fake.has_baseline(&dir));
        let baseline = dir.join(".tagteam-baseline.json");
        assert_eq!(
            file_json(&baseline),
            json!({"format": "tagteam-baseline", "version": 1, "prefs": {"theme": "x"}})
        );
        assert_eq!(
            fs::metadata(&baseline).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn a_profile_identity_that_is_a_link_refuses_the_seed_and_leaves_its_target_as_it_was() {
        // As Claude Code's `.claude.json`: FakeAgent's `identity.json` is the profile's own, and
        // the write would follow a link to the outer one.
        let f = fx();
        login(&f.env, "alice", "ws", "tok-a", "renew-a");
        let (dir, _) = profile(&f);
        let outer = FakePaths::resolve(&f.env).identity;
        let before = fs::read(&outer).unwrap();
        let file = dir.join("identity.json");
        std::os::unix::fs::symlink(&outer, &file).unwrap();

        let err = f.fake.seed_profile(&f.env, &dir, &bob(&f)).unwrap_err();

        assert!(
            err.to_string()
                .contains(&format!("{} is a link", file.display())),
            "{err}"
        );
        assert_eq!(fs::read(&outer).unwrap(), before, "byte for byte");
        assert_eq!(fs::read_link(&file).unwrap(), outer);
        assert!(!f.fake.has_baseline(&dir));
    }

    #[test]
    fn a_merge_back_applies_the_profile_s_prefs_and_keeps_the_outer_where_both_changed() {
        let f = fx();
        login(&f.env, "alice", "ws", "tok-a", "renew-a");
        let (dir, _) = profile(&f);
        f.fake.seed_profile(&f.env, &dir, &bob(&f)).unwrap();
        let outer = FakePaths::resolve(&f.env).identity;
        set_prefs(&outer, json!({"theme": "y", "font": "mono"}));
        set_prefs(
            &dir.join("identity.json"),
            json!({"theme": "z", "lang": "nl"}),
        );
        let before = fs::read(&outer).unwrap();

        let report = f.fake.merge_back(&f.env, &dir, &Cancel::new()).unwrap();

        assert_eq!(
            report,
            MergeReport {
                applied: 1,
                conflicts: vec![r#"prefs["theme"]"#.to_owned()],
            }
        );
        let after = fs::read(&outer).unwrap();
        assert_eq!(
            get_top_level(&after, "prefs").unwrap(),
            Some(json!({"theme": "y", "font": "mono", "lang": "nl"}))
        );
        assert_eq!(
            remove_top_level(&after, "prefs").unwrap(),
            remove_top_level(&before, "prefs").unwrap(),
            "the outer identity stays byte for byte"
        );
        assert!(!f.fake.has_baseline(&dir));
    }

    #[test]
    fn a_torn_outer_file_fails_the_merge_back_and_keeps_the_baseline() {
        let f = fx();
        login(&f.env, "alice", "ws", "tok-a", "renew-a");
        let (dir, _) = profile(&f);
        f.fake.seed_profile(&f.env, &dir, &bob(&f)).unwrap();
        set_prefs(&dir.join("identity.json"), json!({}));
        let outer = FakePaths::resolve(&f.env).identity;
        fs::write(&outer, b"{\"identity\": ").unwrap();

        assert!(matches!(
            f.fake.merge_back(&f.env, &dir, &Cancel::new()),
            Err(ProviderError::ConfigUnsplicable { path, .. }) if path == outer
        ));
        assert_eq!(fs::read(&outer).unwrap(), b"{\"identity\": ");
        assert!(f.fake.has_baseline(&dir));
    }

    #[test]
    fn a_baseline_that_is_a_dangling_link_fails_the_merge_back_and_stays() {
        // M4a's own-file rule (T5-a): a link at tagteam's own file that resolves to nothing
        // is unreadable, never absent.
        let f = fx();
        login(&f.env, "alice", "ws", "tok-a", "renew-a");
        let (dir, _) = profile(&f);
        let outer = FakePaths::resolve(&f.env).identity;
        let before = fs::read(&outer).unwrap();
        let baseline = dir.join(".tagteam-baseline.json");
        let target = dir.join("nowhere/baseline.json");
        std::os::unix::fs::symlink(&target, &baseline).unwrap();
        fs::write(
            dir.join("identity.json"),
            b"{\n  \"prefs\": {\"theme\": \"z\"}\n}\n",
        )
        .unwrap();

        assert!(f.fake.has_baseline(&dir));
        assert!(matches!(
            f.fake.merge_back(&f.env, &dir, &Cancel::new()),
            Err(ProviderError::Unreadable(_))
        ));
        assert_eq!(fs::read_link(&baseline).unwrap(), target, "it stays");
        assert!(f.fake.has_baseline(&dir));
        assert_eq!(
            fs::read(&outer).unwrap(),
            before,
            "the outer file is untouched"
        );

        assert!(!target.exists(), "nothing was written through the link");
    }
}

mod profile_credential {
    //! §12.3 step 4 in FakeAgent's shape: the `device` key is its machine-shared one.

    use super::*;

    fn vault() -> Vec<u8> {
        serde_json::to_vec(
            &json!({"fa": {"token": "tok-v", "renew": "renew-v"}, "device": {"id": "stale-elsewhere"}}),
        )
        .unwrap()
    }

    #[test]
    fn the_composition_takes_the_device_key_from_the_profile_and_its_absence_too() {
        let f = fx();
        let new: Value =
            serde_json::from_slice(&f.fake.compose_profile_credential(&vault(), None).unwrap())
                .unwrap();
        assert_eq!(new, json!({"fa": {"token": "tok-v", "renew": "renew-v"}}));
        let own = serde_json::to_vec(&credential_json("tok-p", Some("renew-p"), None)).unwrap();
        let kept: Value = serde_json::from_slice(
            &f.fake
                .compose_profile_credential(&vault(), Some(&own))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            kept,
            json!({"fa": {"token": "tok-v", "renew": "renew-v"}, "device": {"id": "machine-shared"}})
        );
        assert!(matches!(
            f.fake.compose_profile_credential(&vault(), Some(b"[1]")),
            Err(ProviderError::Invalid(_))
        ));
    }

    #[test]
    fn the_write_is_the_profile_s_file_at_0600_under_its_own_lock() {
        let f = fx();
        let profile = f.env.data_dir().join("sessions/0193");
        fs::create_dir_all(&profile).unwrap();
        let spelling = profile.to_str().unwrap();
        // The outer home's lock stays held: a write that took it would time out.
        fs::create_dir_all(FakePaths::resolve(&f.env).lock).unwrap();
        let file = profile.join("credential.json");
        fs::write(
            &file,
            serde_json::to_vec(
                &json!({"fa": {"token": "old"}, "device": {"id": "profile-device"}}),
            )
            .unwrap(),
        )
        .unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let g = MutationGuard::acquire(&f.env, Duration::from_secs(1)).unwrap();
        let bytes = f.fake.compose_profile_credential(&vault(), None).unwrap();

        f.fake
            .write_profile_credential(&f.env, spelling, &g, &bytes)
            .unwrap();

        assert_eq!(
            file_json(&file),
            json!({"fa": {"token": "tok-v", "renew": "renew-v"}, "device": {"id": "profile-device"}}),
            "the device key the profile holds now"
        );
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!profile.join(".live.lock").exists(), "its lock is released");
        // Its own lock held: the write waits for it, then gives up.
        fs::create_dir(profile.join(".live.lock")).unwrap();
        assert!(matches!(
            f.fake
                .write_profile_credential(&f.env, spelling, &g, &bytes),
            Err(ProviderError::Lock(LockError::Timeout(_)))
        ));
    }

    #[test]
    fn a_credential_file_that_is_a_link_is_refused_and_its_target_left_alone() {
        // §12.3 step 4: the atomic write would follow the link and put the vault's account keys
        // wherever it points, such as the outer home's credential file.
        let f = fx();
        let profile = f.env.data_dir().join("sessions/0193");
        fs::create_dir_all(&profile).unwrap();
        let spelling = profile.to_str().unwrap();
        let elsewhere = FakePaths::resolve(&f.env).credential;
        fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
        let theirs = serde_json::to_vec(&json!({"fa": {"token": "theirs"}})).unwrap();
        fs::write(&elsewhere, &theirs).unwrap();
        let file = profile.join("credential.json");
        std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
        let g = MutationGuard::acquire(&f.env, Duration::from_secs(1)).unwrap();
        let bytes = f.fake.compose_profile_credential(&vault(), None).unwrap();

        let err = f
            .fake
            .write_profile_credential(&f.env, spelling, &g, &bytes)
            .unwrap_err();

        assert!(
            err.to_string()
                .contains(&format!("{} is a link", file.display())),
            "{err}"
        );
        assert_eq!(fs::read(&elsewhere).unwrap(), theirs);
        assert_eq!(fs::read_link(&file).unwrap(), elsewhere);
    }
}

mod validation {
    //! FakeAgent's session environment, and its login check from its profile files.

    use super::*;
    use std::ffi::OsString;
    use std::path::Path;

    use tagteam_provider::process::ScriptedSpawner;
    use tagteam_provider::{Cancel, SessionEnv, Validity};

    #[test]
    fn its_session_sets_its_home_and_scrubs_its_token() {
        let f = fx();
        assert_eq!(
            f.fake.session_env("/p/0193"),
            SessionEnv {
                set: vec![(OsString::from("FAKEAGENT_HOME"), OsString::from("/p/0193"))],
                remove: vec![OsString::from("FAKEAGENT_TOKEN")],
            }
        );
    }

    #[test]
    fn it_validates_from_its_profile_files_without_spawning() {
        let f = fx();
        let profile = f.env.data_dir().join("sessions/0193");
        fs::create_dir_all(&profile).unwrap();
        let spelling = profile.to_str().unwrap();
        let spawner = ScriptedSpawner::new();
        let identity = |handle: &str| {
            f.fake
                .parse_identity(&identity_json(handle, "ws2", &format!("uid-{handle}")))
                .unwrap()
        };
        let check = |who: &str, cancel: &Cancel| {
            f.fake.validate_profile(
                &ValidateRequest {
                    env: &f.env,
                    spelling,
                    cwd: &profile,
                    program: Path::new("/opt/fakeagent/bin/fakeagent"),
                    expect: &identity(who),
                },
                &spawner,
                cancel,
            )
        };

        assert_eq!(
            check("bob", &Cancel::new()),
            Validity::Invalid("not logged in".into())
        );
        login(&with_home(&f, spelling), "bob", "ws2", "tok-p", "renew-p");
        assert_eq!(check("bob", &Cancel::new()), Validity::Valid);
        assert_eq!(
            check("carol", &Cancel::new()),
            Validity::Invalid("logged in as another identity".into())
        );
        let cancel = Cancel::new();
        cancel.request(2);
        assert_eq!(
            check("bob", &cancel),
            Validity::Unknown("interrupted".into())
        );
        fs::write(profile.join("identity.json"), b"{\"identity\": {").unwrap();
        assert!(matches!(check("bob", &Cancel::new()), Validity::Unknown(_)));
        assert!(spawner.specs().is_empty(), "FakeAgent never spawns");
    }

    #[test]
    fn a_credential_without_a_token_is_not_logged_in() {
        let f = fx();
        let profile = f.env.data_dir().join("sessions/0194");
        fs::create_dir_all(&profile).unwrap();
        let spelling = profile.to_str().unwrap();
        login(&with_home(&f, spelling), "bob", "ws2", "tok-p", "renew-p");
        for bytes in [&br#"{"fa": {"renew": "renew-p"}}"#[..], b"{}"] {
            fs::write(profile.join("credential.json"), bytes).unwrap();
            let got = f.fake.validate_profile(
                &ValidateRequest {
                    env: &f.env,
                    spelling,
                    cwd: &profile,
                    program: Path::new("/opt/fakeagent/bin/fakeagent"),
                    expect: &f
                        .fake
                        .parse_identity(&identity_json("bob", "ws2", "uid-bob"))
                        .unwrap(),
                },
                &ScriptedSpawner::new(),
                &Cancel::new(),
            );
            assert_eq!(got, Validity::Invalid("not logged in".into()));
        }
    }
}

/// A stored FakeAgent login: a renewable token, and the machine-shared `device` key.
fn fake_login(f: &Fx) -> StoredLogin {
    StoredLogin {
        kind: KIND_TOKEN.into(),
        secret: serde_json::to_vec(&credential_json("tok-a", Some("renew-a"), Some(9))).unwrap(),
        identity: f
            .fake
            .parse_identity(&identity_json("alice", "ws", "uid-alice"))
            .unwrap(),
    }
}

#[test]
fn its_export_payload_is_its_own_shape_with_no_claude_code_field() {
    // §13.3, B.45: the payload is the provider's; nothing in FakeAgent's is Claude Code's.
    let f = fx();
    let l = fake_login(&f);
    let (identity, slim) = f.fake.export_login(&l, false).unwrap();
    let (_, full) = f.fake.export_login(&l, true).unwrap();
    assert_eq!(identity, identity_json("alice", "ws", "uid-alice"));
    assert_eq!(
        slim,
        json!({"fa": {"token": "tok-a", "renew": "renew-a", "expires": 9}})
    );
    assert_eq!(full, slim);
    for payload in [&identity, &slim, &full] {
        let text = payload.to_string();
        for cc_field in ["email", "claudeAiOauth", "oauthAccount", "organizationUuid"] {
            assert!(!text.contains(cc_field), "{cc_field} in {text}");
        }
    }
    let back = f.fake.import_login(&identity, &slim).unwrap();
    assert_eq!(back.kind, KIND_TOKEN);
    assert_eq!(back.identity.label, "alice@ws");
    assert_eq!(back.identity.email, None);
    assert_eq!(
        f.fake.fingerprint(&back.secret),
        f.fake.fingerprint(&l.secret)
    );
}

#[test]
fn its_import_refuses_an_identity_without_a_handle_or_a_credential_without_a_token() {
    let f = fx();
    let good = json!({"fa": {"token": "tok-SENTINEL"}});
    for (identity, credential, want) in [
        (
            json!({"workspace": "ws"}),
            good.clone(),
            "the FakeAgent identity has no handle",
        ),
        (
            identity_json("alice", "ws", "u"),
            json!({"claudeAiOauth": {"accessToken": "SENTINEL"}}),
            "the FakeAgent credential has no fa object",
        ),
        (
            identity_json("alice", "ws", "u"),
            json!({"fa": {"token": ""}}),
            "the FakeAgent credential holds no token",
        ),
    ] {
        match f.fake.import_login(&identity, &credential) {
            Err(ProviderError::Invalid(m)) => assert_eq!(m, want),
            other => panic!("expected {want:?}, got {other:?}"),
        }
    }
    assert_eq!(
        f.fake
            .import_login(&identity_json("bob", "", "u"), &good)
            .unwrap()
            .kind,
        KIND_STATIC
    );
}

#[test]
fn a_settled_profile_read_waits_out_the_profile_s_own_lock() {
    // §13.3: FakeAgent's one lock, in the profile's directory.
    let f = fx();
    let profile = f.env.data_dir().join("sessions/0194");
    let spelling = profile.to_str().unwrap().to_owned();
    login(&with_home(&f, &spelling), "bob", "ws", "tok-p", "renew-p");
    let lock = profile.join(".live.lock");
    fs::create_dir(&lock).unwrap();
    let (home, held) = (with_home(&f, &spelling), lock.clone());
    let session = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        login(&home, "bob", "ws", "tok-p2", "renew-p2");
        fs::remove_dir(&held).unwrap();
    });
    let guard = MutationGuard::acquire(&f.env, Duration::from_millis(100)).unwrap();

    let read = f
        .fake
        .read_profile_credential_settled(&f.env, &profile, &spelling, &guard)
        .unwrap();
    session.join().unwrap();

    let c = read.present().unwrap();
    assert_eq!(
        f.fake.fingerprint(c.bytes()),
        Some(Fingerprint::of_secret(b"renew-p2"))
    );
    assert!(!lock.exists(), "released on return");
}

#[test]
fn its_session_records_are_its_own_format() {
    let f = fx();
    assert_eq!(f.fake.session_record_ext(), "rec");
    assert_eq!(
        f.fake.supervisor_lock(std::path::Path::new("/p/0193")),
        Some(std::path::PathBuf::from("/p/0193/procs/keeper.lock"))
    );
    let parse = |v: &Value| f.fake.parse_session_record(v.to_string().as_bytes());

    let keeper = session_record(7, 1_790_858_096, "s-7", "keeper");
    assert_eq!(
        parse(&keeper),
        Ok(SessionRecord {
            pid: 7,
            start: ProcStart::EpochS(1_790_858_096),
            started_at_ms: Some(1_790_858_096_000),
            session_id: Some("s-7".into()),
            background: true,
        })
    );
    let driver = session_record(7, 1_790_858_096, "s-7", "driver");
    assert!(!parse(&driver).unwrap().background);

    for bare in [
        json!({"process": {"id": 7}}),
        json!({"process": {"id": 7, "since": "soon"}}),
    ] {
        assert_eq!(
            parse(&bare),
            Ok(SessionRecord {
                pid: 7,
                start: ProcStart::Unknown,
                started_at_ms: None,
                session_id: None,
                background: false,
            }),
            "{bare}"
        );
    }

    let refused = [
        json!({"pid": 7, "procStart": "SENTINEL"}).to_string(),
        json!({"process": {"id": 0}}).to_string(),
        json!({"process": {"id": -1}}).to_string(),
        json!({"process": {"id": 2_147_483_648_i64}}).to_string(),
        json!({"process": {"id": "SENTINEL"}}).to_string(),
        json!(["SENTINEL"]).to_string(),
        "SENTINEL{".to_owned(),
    ];
    for bytes in &refused {
        let err = f.fake.parse_session_record(bytes.as_bytes()).unwrap_err();
        assert!(!err.contains("SENTINEL"), "{bytes}: {err}");
    }
}

#[test]
fn fake_agent_logs_in_by_login_unless_built_without_one() {
    let f = fx();
    let args = |fake: &FakeAgent, email| -> Option<Vec<String>> {
        fake.login_args(email)
            .map(|v| v.into_iter().map(|a| a.into_string().unwrap()).collect())
    };
    assert_eq!(
        args(&f.fake, Some("a@x.co")),
        Some(vec!["login".into(), "--email".into(), "a@x.co".into()])
    );
    assert_eq!(args(&f.fake, None), Some(vec!["login".into()]));
    assert!(f.fake.home_items(&f.env, "/d/home").is_empty());
    assert!(matches!(f.fake.items_exist(&[]), Read::Present(false)));
    f.fake.delete_items(&[]).unwrap();
    assert_eq!(FakeAgent::new().without_login().login_args(None), None);
}
