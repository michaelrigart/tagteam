//! §11.4: `tagteam auto` on the scheduler (D2). One `AutoJob` per provider wraps
//! `AutoEngine::tick`; the scheduler sleeps toward each one's wall-clock due time in slices of at
//! most a second that check the cancel token, re-reads `config.toml` when its mtime changed
//! (D4.2), and stops with exit 0 on a signal (§11.4, §14.1). `--once` runs one tick per provider
//! instead, without the scheduler.

use std::ops::RangeInclusive;

use tagteam_core::ProviderId;
use tagteam_core::autoswitch::{
    AutoConfig, AutoStrategy, Decision, NoSwitchReason, announces_sleep, most_severe, next_delay,
    once_exit_code,
};
use tagteam_engine::auto::{AutoEngine, AutoEvent, EventSink, TickOutcome};
use tagteam_engine::settings::{
    COOLDOWN_SECONDS_RANGE, DEFAULT_CEILING, INTERVAL_SECONDS_RANGE, Settings, THRESHOLD_RANGE,
    Value, pair_holds,
};
use tagteam_engine::{Engine, EngineError};

use crate::events::{AutoEvents, AutoOnly, DaemonEvent, StopReason};
use crate::scheduler::{Job, JobCx, Ran, Scheduler, Sleeper};

/// `--once`'s code for a tick that failed (§11.4).
const ONCE_ERROR: i32 = 1;

/// One invocation's flags (§11.4). Each overrides its setting for every provider, clamped to
/// the setting's range (§6.4), and still wins after a reload (Decision 9).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutoFlags {
    pub threshold: Option<f64>,
    pub interval_s: Option<i64>,
    pub cooldown_s: Option<i64>,
    pub strategy: Option<AutoStrategy>,
    pub models: Option<Vec<String>>,
    pub include_api_key_accounts: Option<bool>,
}

/// What one provider's engine decides with: its settings, the flags over them, and the
/// provider's long window (§4.5).
pub fn auto_config(s: &Settings, flags: &AutoFlags, long_window: Option<&str>) -> AutoConfig {
    let threshold = flags
        .threshold
        .map_or(s.threshold, |v| clamped(v, THRESHOLD_RANGE));
    AutoConfig {
        threshold,
        ceiling: if pair_holds(threshold, s.ceiling) {
            s.ceiling
        } else {
            DEFAULT_CEILING
        },
        hysteresis_pct: s.hysteresis_pct,
        cooldown_s: flags
            .cooldown_s
            .map_or(s.cooldown_seconds, |v| clamped(v, COOLDOWN_SECONDS_RANGE)),
        interval_s: flags
            .interval_s
            .map_or(s.interval_seconds, |v| clamped(v, INTERVAL_SECONDS_RANGE)),
        unhealthy_ticks: s.unhealthy_ticks,
        strategy: flags.strategy.unwrap_or(s.strategy),
        include_api_key_accounts: flags
            .include_api_key_accounts
            .unwrap_or(s.include_api_key_accounts),
        models: flags.models.clone().unwrap_or_else(|| s.models.clone()),
        long_window: long_window.map(str::to_owned),
    }
}

/// The `config-warning` for a `--threshold` that reaches the provider's ceiling setting, so the
/// provider runs with a ceiling of 100 (S§3.2). Only a flag can cause it: a pair the settings
/// themselves break is reset when they are read.
pub fn threshold_flag_warning(s: &Settings, cfg: &AutoConfig) -> Option<String> {
    (cfg.ceiling != s.ceiling).then(|| {
        format!(
            "--threshold {} is at or above `autoswitch.ceiling` ({}); using a ceiling of 100",
            Value::Float(cfg.threshold).display(),
            Value::Float(s.ceiling).display(),
        )
    })
}

/// `v` clamped into `range`, as §6.4 clamps a flag.
fn clamped<T: PartialOrd + Copy>(v: T, range: RangeInclusive<T>) -> T {
    let (lo, hi) = (*range.start(), *range.end());
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// What one `tagteam auto` invocation asks for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutoRun {
    /// `--provider`: only this one. Otherwise every provider with two switchable accounts.
    pub provider: Option<ProviderId>,
    pub flags: AutoFlags,
    pub once: bool,
    pub dry_run: bool,
}

/// How `auto` ends as a command error rather than with its own exit code.
#[derive(Debug)]
pub enum AutoError {
    /// Every provider's engine lock is held by another process (§11.1).
    AlreadyRuns(Vec<ProviderId>),
    /// No provider has two switchable accounts to switch between.
    NothingToSwitch,
    /// `--strategy consume-first` with `--provider` naming a provider that has no long window to
    /// rank by (§4.5): a usage error.
    NoLongWindow(ProviderId),
    /// An interrupted `--once` (128 + n, §14.1), or a failure before any tick.
    Engine(EngineError),
}

impl From<EngineError> for AutoError {
    fn from(e: EngineError) -> Self {
        AutoError::Engine(e)
    }
}

/// §11.1: `only`, or every registered provider with at least two switchable accounts, in
/// provider order. Switchable is read from the store, as the tick reads it: enabled, with an
/// identity. A quarantine does not count against an account here: failing over from it, or
/// releasing it, is the tick's work.
pub fn providers(
    engine: &Engine,
    only: Option<&ProviderId>,
) -> Result<Vec<ProviderId>, EngineError> {
    if let Some(p) = only {
        engine.provider(p)?;
        return Ok(vec![p.clone()]);
    }
    Ok(engine
        .switchable_providers()?
        .into_iter()
        .filter(|p| engine.provider(p).is_ok())
        .collect())
}

/// `tagteam auto`: `--once`'s exit code (§11.1), or the loop's 0 once a signal stops it (§11.4).
/// A loop skips a provider whose engine runs elsewhere, with a `no-switch engine-running`
/// event, and fails with `AlreadyRuns` when that leaves it none. Consume-first named for a
/// provider without a long window fails with `NoLongWindow` before any engine starts (§4.5).
/// `jitter` draws in [-1, 1). The loop is the scheduler with one `AutoJob` per provider; `sink`
/// sees only §11.4's kinds, as before (D2).
pub fn run_loop(
    engine: &Engine,
    run: &AutoRun,
    sink: &dyn EventSink,
    sleeper: &dyn Sleeper,
    jitter: &mut dyn FnMut() -> f64,
) -> Result<i32, AutoError> {
    let providers = providers(engine, run.provider.as_ref())?;
    if providers.is_empty() {
        return Err(AutoError::NothingToSwitch);
    }
    // §4.5: from the settings, or with no `--provider`, such a provider's engine runs `best`
    // with a `config-warning` instead.
    if let (Some(p), Some(AutoStrategy::ConsumeFirst)) = (&run.provider, run.flags.strategy)
        && engine.provider(p)?.primary_long_window().is_none()
    {
        return Err(AutoError::NoLongWindow(p.clone()));
    }
    // Before the settings are read, so a write landing meanwhile still counts as a change.
    let mtime = Settings::mtime(engine.env());
    if run.once {
        return once(engine, &providers, run, sink);
    }
    let mut scheduler = Scheduler::new().with_settings_mtime(mtime);
    let mut driving = 0;
    let mut held = Vec::new();
    for provider in providers {
        let (cfg, long_window) = configured(engine, &provider, &run.flags, sink)?;
        match engine.auto(&provider, cfg.clone(), run.dry_run)? {
            Some(auto) => {
                let job = AutoJob {
                    provider,
                    long_window,
                    flags: run.flags.clone(),
                    auto,
                    cfg,
                };
                scheduler.add(Box::new(job), engine.now_ms());
                driving += 1;
            }
            None => held.push(provider),
        }
    }
    if driving == 0 {
        return Err(AutoError::AlreadyRuns(held));
    }
    for provider in held {
        sink.emit(&engine_running(provider));
    }
    let only = AutoOnly(sink);
    let mut cx = JobCx {
        engine,
        sink: &only,
        jitter,
    };
    // An auto job stops the scheduler only for a signal, which ends the loop with exit 0.
    scheduler.run(&mut cx, sleeper);
    Ok(0)
}

/// One provider the loop drives: its engine, what it decides with, and the flags that still win
/// after a reload.
struct AutoJob<'e> {
    provider: ProviderId,
    long_window: Option<String>,
    flags: AutoFlags,
    auto: AutoEngine<'e>,
    cfg: AutoConfig,
}

impl Job for AutoJob<'_> {
    fn name(&self) -> String {
        format!("auto:{}", self.provider)
    }

    /// One tick, then its next delay, `next_delay` after now (§11.4), with a `sleep` event when
    /// the delay is long. A failed tick keeps the normal cadence; a signal met inside the tick
    /// stops the scheduler as cleanly as one between ticks.
    fn run(&mut self, cx: &mut JobCx<'_>) -> Ran {
        let events = AutoEvents(cx.sink);
        let ticked = self.auto.tick(&events);
        let Ok((_, decision)) = settle(&self.provider, ticked, &events) else {
            return Ran::Stop(StopReason::Signal);
        };
        let jitter = (cx.jitter)();
        let now = cx.engine.now_s();
        let delay = next_delay(
            &decision,
            &self.cfg,
            now,
            self.auto.active_next_poll_at(),
            jitter,
        );
        if announces_sleep(delay, &self.cfg) {
            events.emit(&AutoEvent::Sleep {
                provider: self.provider.clone(),
                seconds: delay as f64,
                until: now + delay,
            });
        }
        Ran::After(delay * 1000)
    }

    /// §6.4, §11.4: the provider's settings read again, with the flags applied over them, since
    /// they still win. Each warning the read gives is a `config-warning`, and so is a
    /// `--threshold` that still reaches the ceiling.
    fn settings_changed(&mut self, cx: &mut JobCx<'_>) {
        let (settings, warnings) = Settings::load(cx.engine.env(), &self.provider);
        for message in warnings {
            cx.sink.emit(&DaemonEvent::Auto(AutoEvent::ConfigWarning {
                provider: self.provider.clone(),
                message,
            }));
        }
        self.cfg = auto_config(&settings, &self.flags, self.long_window.as_deref());
        if let Some(message) = threshold_flag_warning(&settings, &self.cfg) {
            cx.sink.emit(&DaemonEvent::Auto(AutoEvent::ConfigWarning {
                provider: self.provider.clone(),
                message,
            }));
        }
        self.auto.set_config(self.cfg.clone());
    }
}

/// `--once` (§11.1): one tick per provider, in order, each holding its engine lock only for its
/// tick. A provider whose engine runs elsewhere reports `engine-running`. The exit code is the
/// most severe. A signal ends it at the next tick's opening cancellation point (§14.1).
fn once(
    engine: &Engine,
    providers: &[ProviderId],
    run: &AutoRun,
    sink: &dyn EventSink,
) -> Result<i32, AutoError> {
    let mut codes = Vec::new();
    for provider in providers {
        let (cfg, _) = configured(engine, provider, &run.flags, sink)?;
        let code = match engine.auto(provider, cfg, run.dry_run)? {
            Some(mut auto) => settle(provider, auto.tick(sink), sink)?.0,
            None => {
                sink.emit(&engine_running(provider.clone()));
                once_exit_code(&no_switch(NoSwitchReason::EngineRunning))
            }
        };
        codes.push(code);
    }
    Ok(most_severe(&codes))
}

/// A provider's settings, flags over them, and its long window. The command printed the
/// settings file's warnings when it started, so they are not repeated here; a `--threshold`
/// that reaches the ceiling is a `config-warning` on `sink`.
fn configured(
    engine: &Engine,
    provider: &ProviderId,
    flags: &AutoFlags,
    sink: &dyn EventSink,
) -> Result<(AutoConfig, Option<String>), EngineError> {
    let long_window = engine
        .provider(provider)?
        .primary_long_window()
        .map(str::to_owned);
    let (settings, _) = Settings::load(engine.env(), provider);
    let cfg = auto_config(&settings, flags, long_window.as_deref());
    if let Some(message) = threshold_flag_warning(&settings, &cfg) {
        sink.emit(&AutoEvent::ConfigWarning {
            provider: provider.clone(),
            message,
        });
    }
    Ok((cfg, long_window))
}

/// A tick's `--once` code and the decision its delay follows. `Err` only for an interruption.
/// Any other `Err` the tick returns (a store that failed) is reported here as an `error` event,
/// since the engine reports every other failure itself, and the loop keeps its normal cadence
/// (§11.4).
fn settle(
    provider: &ProviderId,
    ticked: Result<(TickOutcome, Decision), EngineError>,
    sink: &dyn EventSink,
) -> Result<(i32, Decision), EngineError> {
    match ticked {
        Ok((TickOutcome::Error, decision)) => Ok((ONCE_ERROR, decision)),
        Ok((_, decision)) => Ok((once_exit_code(&decision), decision)),
        Err(e) if e.signal().is_some() => Err(e),
        Err(e) => {
            sink.emit(&AutoEvent::Error {
                provider: provider.clone(),
                message: e.to_string(),
                transient: false,
            });
            let normal = no_switch(NoSwitchReason::NoActiveAccount);
            Ok((ONCE_ERROR, normal))
        }
    }
}

/// A `no-switch` with no detail, as `decide` would return it.
pub(crate) fn no_switch(reason: NoSwitchReason) -> Decision {
    Decision::NoSwitch {
        reason,
        outcome: reason.outcome(),
        detail: String::new(),
        earliest_reset: None,
        exhausted: None,
    }
}

/// §11.1: the `no-switch` a provider whose engine lock another process holds reports.
fn engine_running(provider: ProviderId) -> AutoEvent {
    AutoEvent::NoSwitch {
        provider,
        reason: NoSwitchReason::EngineRunning.as_str().to_owned(),
        detail: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::time::Duration;

    use serde_json::json;
    use tagteam_core::AccountId;
    use tagteam_engine::store::NewAccount;
    use tagteam_engine::vault::SERVICE;
    use tagteam_provider::{Clock, FakeClock, Identity, Method};

    use super::*;
    use crate::testutil::{CC_USAGE, FAR_MS, Fx, Slices, T0, cc, fake, two};

    /// Whether `message` is the out-of-range interval warning for `file`: the file, the key, the
    /// bounds and that the value is ignored.
    fn names_the_interval_bounds(message: &str, file: &std::path::Path) -> bool {
        message.starts_with(&format!("{}: ", file.display()))
            && ["autoswitch.interval_seconds", "15", "3600", "ignored"]
                .iter()
                .all(|token| message.contains(token))
    }

    /// Every event, with the fixture clock's time it was emitted at, in seconds after `T0`.
    struct Recorded<'a> {
        clock: &'a FakeClock,
        events: RefCell<Vec<(i64, AutoEvent)>>,
    }

    impl<'a> Recorded<'a> {
        fn new(clock: &'a FakeClock) -> Self {
            Recorded {
                clock,
                events: RefCell::new(Vec::new()),
            }
        }

        fn events(&self) -> Vec<(i64, AutoEvent)> {
            self.events.borrow().clone()
        }

        /// When `provider` polled: one per tick that reached §11.2 step 3.
        fn polls(&self, of: &ProviderId) -> Vec<i64> {
            self.events
                .borrow()
                .iter()
                .filter_map(|(at, e)| match e {
                    AutoEvent::Poll { provider, .. } if provider == of => Some(*at),
                    _ => None,
                })
                .collect()
        }

        /// Each `no-switch` as (seconds after `T0`, reason, detail).
        fn no_switches(&self) -> Vec<(i64, String, String)> {
            self.events
                .borrow()
                .iter()
                .filter_map(|(at, e)| match e {
                    AutoEvent::NoSwitch { reason, detail, .. } => {
                        Some((*at, reason.clone(), detail.clone()))
                    }
                    _ => None,
                })
                .collect()
        }
    }

    impl EventSink for Recorded<'_> {
        fn emit(&self, e: &AutoEvent) {
            let at = self.clock.now_ms().div_euclid(1000) - T0;
            self.events.borrow_mut().push((at, e.clone()));
        }
    }

    fn looping() -> AutoRun {
        AutoRun::default()
    }

    #[test]
    fn a_threshold_flag_at_or_above_the_ceiling_runs_with_a_ceiling_of_100() {
        let settings = Settings {
            threshold: 90.0,
            ceiling: 95.0,
            ..Settings::default()
        };
        let run = |settings: &Settings, threshold: Option<f64>| {
            let flags = AutoFlags {
                threshold,
                ..AutoFlags::default()
            };
            let cfg = auto_config(settings, &flags, None);
            let warning = threshold_flag_warning(settings, &cfg);
            (cfg.threshold, cfg.ceiling, warning)
        };
        assert_eq!(run(&settings, None), (90.0, 95.0, None));
        assert_eq!(run(&settings, Some(94.5)), (94.5, 95.0, None));
        let reaches =
            "--threshold 95 is at or above `autoswitch.ceiling` (95); using a ceiling of 100";
        assert_eq!(
            run(&settings, Some(95.0)),
            (95.0, 100.0, Some(reaches.into())),
            "a flag reaches it"
        );
        let clamped =
            "--threshold 99.9 is at or above `autoswitch.ceiling` (95); using a ceiling of 100";
        assert_eq!(
            run(&settings, Some(120.0)),
            (99.9, 100.0, Some(clamped.into())),
            "clamped, then above"
        );
        let broken = Settings {
            threshold: 96.0,
            ..settings
        };
        let cfg = auto_config(&broken, &AutoFlags::default(), None);
        assert_eq!(cfg.ceiling, 100.0, "a broken pair runs at 100");
    }

    #[test]
    fn flags_override_the_settings_clamped_to_their_ranges() {
        let settings = Settings {
            threshold: 80.0,
            interval_seconds: 120,
            cooldown_seconds: 600,
            hysteresis_pct: 5.0,
            strategy: AutoStrategy::ConsumeFirst,
            include_api_key_accounts: true,
            unhealthy_ticks: 7,
            models: vec!["Fable".into()],
            ..Settings::default()
        };
        let from_file = auto_config(&settings, &AutoFlags::default(), Some("7d"));
        assert_eq!(
            from_file,
            AutoConfig {
                threshold: 80.0,
                ceiling: 100.0,
                hysteresis_pct: 5.0,
                cooldown_s: 600,
                interval_s: 120,
                unhealthy_ticks: 7,
                strategy: AutoStrategy::ConsumeFirst,
                include_api_key_accounts: true,
                models: vec!["Fable".into()],
                long_window: Some("7d".into()),
            }
        );
        let flags = AutoFlags {
            threshold: Some(120.0),
            interval_s: Some(5),
            cooldown_s: Some(-1),
            strategy: Some(AutoStrategy::Best),
            models: Some(Vec::new()),
            include_api_key_accounts: Some(false),
        };
        let flagged = auto_config(&settings, &flags, None);
        assert_eq!(
            flagged,
            AutoConfig {
                threshold: 99.9,
                cooldown_s: 0,
                interval_s: 15,
                strategy: AutoStrategy::Best,
                include_api_key_accounts: false,
                models: Vec::new(),
                long_window: None,
                ..from_file
            }
        );
        let high = AutoFlags {
            threshold: Some(10.0),
            interval_s: Some(7_200),
            cooldown_s: Some(100_000),
            ..AutoFlags::default()
        };
        let c = auto_config(&settings, &high, None);
        assert_eq!(
            (c.threshold, c.interval_s, c.cooldown_s),
            (50.0, 3_600, 86_400)
        );
    }

    #[test]
    fn auto_runs_every_provider_with_two_switchable_accounts_or_the_one_named() {
        let fx = Fx::new();
        assert_eq!(
            providers(&fx.engine, None).unwrap(),
            Vec::<ProviderId>::new()
        );
        let (a, _b) = two(&fx);
        fx.add_fake("alice");
        assert_eq!(providers(&fx.engine, None).unwrap(), [cc()]);
        let bob = fx.add_fake("bob");
        assert_eq!(providers(&fx.engine, None).unwrap(), [cc(), fake()]);
        // A quarantine is the tick's to fail over from or release; a disabled account is out.
        let store = fx.engine.store().unwrap();
        store
            .set_quarantine(&a, "invalid_grant", "sha256:x", 1)
            .unwrap();
        store.set_disabled(&bob, true).unwrap();
        assert_eq!(providers(&fx.engine, None).unwrap(), [cc()]);
        assert_eq!(providers(&fx.engine, Some(&fake())).unwrap(), [fake()]);
        assert!(matches!(
            providers(&fx.engine, Some(&ProviderId::new("nope"))),
            Err(EngineError::UnknownProvider(_))
        ));
    }

    #[test]
    fn rows_of_a_provider_this_build_does_not_register_never_make_auto_run_it() {
        let fx = Fx::new();
        two(&fx);
        let newer = ProviderId::new("newer-agent");
        let store = fx.engine.store().unwrap();
        for n in 1..=2 {
            let id = AccountId::from_string(format!("newer-{n}"));
            let email = format!("n{n}@x.co");
            let key = format!("{email}\n");
            let identity = Identity {
                label: email.clone(),
                email: Some(email.clone()),
                org_uuid: String::new(),
                org_name: None,
                account_uuid: None,
                raw: json!({"emailAddress": email}),
            };
            store
                .insert_account(&NewAccount {
                    id: &id,
                    provider: &newer,
                    position: n,
                    identity_key: &key,
                    identity: &identity,
                    kind: "oauth",
                    alias: None,
                    login_expires_at: None,
                    added_at: 1,
                })
                .unwrap();
        }
        assert_eq!(
            fx.engine.switchable_providers().unwrap(),
            [cc(), newer.clone()]
        );
        assert_eq!(providers(&fx.engine, None).unwrap(), [cc()]);
    }

    #[test]
    fn with_no_provider_to_switch_on_auto_fails_before_any_tick() {
        let fx = Fx::new();
        fx.add("a@x.co");
        let sink = Recorded::new(&fx.clock);
        let none = Slices::none(&fx.clock);
        for run in [
            looping(),
            AutoRun {
                once: true,
                ..looping()
            },
        ] {
            let ended = run_loop(&fx.engine, &run, &sink, &none, &mut || 0.0);
            assert!(
                matches!(ended, Err(AutoError::NothingToSwitch)),
                "{ended:?}"
            );
        }
        assert!(sink.events().is_empty());
    }

    #[test]
    fn each_provider_ticks_on_its_own_wall_clock_schedule_in_slices_of_a_second() {
        // Claude Code keeps the default 60 s; FakeAgent's own table says 20 s. The jitter is
        // pinned at +1, so the delays are 66 s and 22 s (§11.4: interval × 1.1).
        let fx = Fx::new();
        let (a, b) = two(&fx);
        let (alice, bob) = (fx.add_fake("alice"), fx.add_fake("bob"));
        for (id, long) in [(&a, 10.0), (&b, 50.0), (&alice, 10.0), (&bob, 50.0)] {
            fx.read(id, 10.0, long, T0, T0 + 300);
        }
        fx.settings(
            "[provider.fake-agent.autoswitch]\ninterval_seconds = 20\n",
            1,
        );
        let cancel = fx.engine.cancel().clone();
        let clock = fx.clock.clone();
        let slices = Slices::new(&fx.clock, move |_| {
            if clock.now_ms() >= (T0 + 120) * 1000 {
                cancel.request(libc::SIGTERM);
            }
        });
        let sink = Recorded::new(&fx.clock);
        let code = run_loop(&fx.engine, &looping(), &sink, &slices, &mut || 1.0).unwrap();
        assert_eq!(code, 0, "a signal stops the loop cleanly");
        assert_eq!(sink.polls(&cc()), [0, 66]);
        assert_eq!(sink.polls(&fake()), [0, 22, 44, 66, 88, 110]);
        let taken = slices.taken.borrow();
        assert!(taken.iter().all(|d| *d <= Duration::from_secs(1)));
        assert_eq!(taken.iter().sum::<Duration>(), Duration::from_secs(120));
        assert!(fx.http.requests().is_empty(), "nothing was due");
    }

    #[test]
    fn the_next_tick_comes_no_later_than_the_live_account_s_next_poll() {
        // §11.4: a 300 s interval is shortened to the live account's next poll, 100 s out.
        let fx = Fx::new();
        let (a, b) = two(&fx);
        fx.read(&a, 10.0, 10.0, T0, T0 + 300);
        fx.read(&b, 20.0, 50.0, T0, T0 + 100);
        let (clock, cancel) = (fx.clock.clone(), fx.engine.cancel().clone());
        let slices = Slices::new(&fx.clock, move |_| {
            if clock.now_ms() > (T0 + 100) * 1000 {
                cancel.request(libc::SIGTERM);
            }
        });
        let run = AutoRun {
            flags: AutoFlags {
                interval_s: Some(300),
                ..AutoFlags::default()
            },
            ..looping()
        };
        let sink = Recorded::new(&fx.clock);
        assert_eq!(
            run_loop(&fx.engine, &run, &sink, &slices, &mut || 0.0).unwrap(),
            0
        );
        assert_eq!(sink.polls(&cc()), [0, 100]);
    }

    #[test]
    fn a_long_delay_is_announced_with_a_sleep_event() {
        // Every candidate exhausted sleeps until the earliest recovery plus 60 s, capped at 600 s,
        // and says so.
        let fx = Fx::new();
        let (a, b) = two(&fx);
        fx.read(&a, 100.0, 50.0, T0, T0 + 300);
        fx.read(&b, 95.0, 50.0, T0, T0 + 300);
        let cancel = fx.engine.cancel().clone();
        let slices = Slices::new(&fx.clock, move |_| cancel.request(libc::SIGINT));
        let sink = Recorded::new(&fx.clock);
        let code = run_loop(&fx.engine, &looping(), &sink, &slices, &mut || 0.0).unwrap();
        assert_eq!(code, 0);
        let events = sink.events();
        assert_eq!(
            events[events.len() - 2..],
            [
                (
                    0,
                    AutoEvent::AllExhausted {
                        provider: cc(),
                        earliest_reset_at: Some(T0 + 9_630),
                    }
                ),
                (
                    0,
                    AutoEvent::Sleep {
                        provider: cc(),
                        seconds: 600.0,
                        until: T0 + 600,
                    }
                ),
            ]
        );
    }

    #[test]
    fn a_suspend_past_the_deadline_ticks_on_waking_and_never_on_the_old_readings() {
        // The laptop sleeps for an hour during the first slice after a tick.
        // The loop's deadline is wall clock, so it ticks the moment it wakes, not 59 s of
        // awake time later. The readings are then over an hour old: past even §8.4's extended
        // trust. The tick fetches each account once, finds nothing (every request fails here),
        // and reports the usage unknown rather than deciding on the old readings.
        let fx = Fx::new();
        let (a, b) = two(&fx);
        fx.read(&a, 10.0, 10.0, T0 - 60, T0 + 240);
        fx.read(&b, 20.0, 50.0, T0 - 60, T0 + 240);
        let (clock, cancel) = (fx.clock.clone(), fx.engine.cancel().clone());
        let slices = Slices::new(&fx.clock, move |n| match n {
            0 => clock.advance_ms(3_600_000),
            _ => cancel.request(libc::SIGTERM),
        });
        let sink = Recorded::new(&fx.clock);
        let code = run_loop(&fx.engine, &looping(), &sink, &slices, &mut || 0.0).unwrap();
        assert_eq!(code, 0);
        assert_eq!(sink.polls(&cc()), [0, 3_601], "one slice, then the tick");
        assert_eq!(slices.taken.borrow().len(), 2);
        let headroom: Vec<BTreeMap<u32, Option<f64>>> = sink
            .events()
            .into_iter()
            .filter_map(|(_, e)| match e {
                AutoEvent::Poll { headroom_pct, .. } => Some(headroom_pct),
                _ => None,
            })
            .collect();
        assert_eq!(
            headroom,
            [
                BTreeMap::from([(1, Some(90.0)), (2, Some(50.0))]),
                BTreeMap::from([(1, None), (2, None)]),
            ]
        );
        assert_eq!(
            sink.no_switches(),
            [
                (0, "below-threshold".into(), String::new()),
                (3_601, "active-usage-unknown".into(), "1/3".into()),
            ]
        );
        // No burst: one usage request per account, all of them after waking.
        let requests = fx.http.requests();
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(
            requests
                .iter()
                .all(|r| r.method == Method::Get && r.url == CC_USAGE)
        );
    }

    #[test]
    fn a_wall_clock_set_back_never_stretches_the_wait_past_the_delay() {
        // The clock is set back an hour during the first slice after a tick. The next tick
        // still comes the 60 s delay after that, by the clock as it now reads, not an hour
        // later.
        let fx = Fx::new();
        let (a, b) = two(&fx);
        fx.read(&a, 10.0, 10.0, T0, T0 + 300);
        fx.read(&b, 20.0, 50.0, T0, T0 + 300);
        let (clock, cancel) = (fx.clock.clone(), fx.engine.cancel().clone());
        let slices = Slices::new(&fx.clock, move |n| {
            if n == 0 {
                clock.set(clock.now_ms() - 3_600_000);
            } else if clock.now_ms() > (T0 - 3_539) * 1000 {
                cancel.request(libc::SIGTERM);
            }
        });
        let sink = Recorded::new(&fx.clock);
        let code = run_loop(&fx.engine, &looping(), &sink, &slices, &mut || 0.0).unwrap();
        assert_eq!(code, 0);
        assert_eq!(sink.polls(&cc()), [0, -3_539]);
        let taken = slices.taken.borrow();
        assert_eq!(
            taken[..61].iter().sum::<Duration>(),
            Duration::from_secs(61)
        );
    }

    #[test]
    fn changed_settings_are_read_again_before_the_next_tick_and_flags_still_win() {
        // b at 70 % stays below the default 90. During the first sleep the file lowers the
        // threshold to 60 (and gives an interval out of range, which warns and keeps the
        // default). The next tick runs with 60 and switches, unless `--threshold 95` holds. The
        // scheduler reads the file again in the slice after the write (D4.2), so its
        // warning comes at 1 s, still before that tick.
        for (flag, threshold) in [(None, 60.0), (Some(95.0), 95.0)] {
            let fx = Fx::new();
            let (a, b) = two(&fx);
            fx.read(&a, 10.0, 10.0, T0, T0 + 300);
            fx.read(&b, 20.0, 70.0, T0, T0 + 300);
            let env = fx.env.clone();
            let file = env.config_dir().join("config.toml");
            let (clock, cancel) = (fx.clock.clone(), fx.engine.cancel().clone());
            let slices = Slices::new(&fx.clock, |n| {
                if n == 0 {
                    fx.settings("[autoswitch]\nthreshold = 60\ninterval_seconds = 5\n", 2);
                }
                if clock.now_ms() > (T0 + 60) * 1000 {
                    cancel.request(libc::SIGTERM);
                }
            });
            let sink = Recorded::new(&fx.clock);
            let run = AutoRun {
                flags: AutoFlags {
                    threshold: flag,
                    ..AutoFlags::default()
                },
                ..looping()
            };
            assert_eq!(
                run_loop(&fx.engine, &run, &sink, &slices, &mut || 0.0).unwrap(),
                0
            );
            let thresholds: Vec<f64> = sink
                .events()
                .into_iter()
                .filter_map(|(_, e)| match e {
                    AutoEvent::Poll { threshold, .. } => Some(threshold),
                    _ => None,
                })
                .collect();
            assert_eq!(thresholds, [flag.unwrap_or(90.0), threshold], "{flag:?}");
            assert!(
                sink.events().iter().any(|(at, e)| *at == 1
                    && matches!(e, AutoEvent::ConfigWarning { provider, message }
                        if *provider == cc() && names_the_interval_bounds(message, &file))),
                "{:?}",
                sink.events()
            );
            let switched = sink
                .events()
                .iter()
                .any(|(_, e)| matches!(e, AutoEvent::Switch { from: 2, to: 1, .. }));
            assert_eq!(switched, flag.is_none(), "{flag:?}");
        }
    }

    #[test]
    fn the_threshold_flag_warning_comes_at_start_and_after_each_reload_that_keeps_it() {
        // The file's ceiling is 95, which `--threshold 96` reaches: a warning at start naming
        // (95). The first sleep's write raises it to 96, still reached (a warning naming (96)),
        // and the second's to 98, which the flag no longer reaches (none). The second write also
        // gives an interval out of range, whose warning shows that reload ran.
        let fx = Fx::new();
        let (a, b) = two(&fx);
        fx.read(&a, 10.0, 10.0, T0, T0 + 300);
        fx.read(&b, 20.0, 10.0, T0, T0 + 300);
        fx.settings("[autoswitch]\nceiling = 95\n", 1);
        let (clock, cancel) = (fx.clock.clone(), fx.engine.cancel().clone());
        let second_written = std::cell::Cell::new(false);
        let slices = Slices::new(&fx.clock, |n| {
            if n == 0 {
                fx.settings("[autoswitch]\nceiling = 96\n", 2);
            }
            if clock.now_ms() > (T0 + 70) * 1000 && !second_written.replace(true) {
                fx.settings("[autoswitch]\nceiling = 98\ninterval_seconds = 5\n", 3);
            }
            if clock.now_ms() > (T0 + 140) * 1000 {
                cancel.request(libc::SIGTERM);
            }
        });
        let sink = Recorded::new(&fx.clock);
        let run = AutoRun {
            flags: AutoFlags {
                threshold: Some(96.0),
                ..AutoFlags::default()
            },
            ..looping()
        };
        assert_eq!(
            run_loop(&fx.engine, &run, &sink, &slices, &mut || 0.0).unwrap(),
            0
        );
        let warnings = |sink: &Recorded<'_>| -> Vec<String> {
            sink.events()
                .into_iter()
                .filter_map(|(_, e)| match e {
                    AutoEvent::ConfigWarning { message, .. } => Some(message),
                    _ => None,
                })
                .collect()
        };
        let warning = |ceiling: &str| {
            format!(
                "--threshold 96 is at or above `autoswitch.ceiling` ({ceiling}); using a ceiling of 100"
            )
        };
        let got = warnings(&sink);
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[..2], [warning("95"), warning("96")]);
        assert!(
            names_the_interval_bounds(&got[2], &fx.env.config_dir().join("config.toml")),
            "{}",
            got[2]
        );

        let fx = Fx::new();
        two(&fx);
        fx.settings("[autoswitch]\nceiling = 95\n", 1);
        let once = AutoRun { once: true, ..run };
        let sink = Recorded::new(&fx.clock);
        run_loop(
            &fx.engine,
            &once,
            &sink,
            &Slices::none(&fx.clock),
            &mut || 0.0,
        )
        .unwrap();
        assert_eq!(warnings(&sink), [warning("95")]);
    }

    #[test]
    fn a_failed_tick_is_reported_and_the_loop_keeps_its_normal_cadence() {
        // b at 95 % decides to switch to a, whose access token needs a refresh that cannot be
        // sent: §11.2 step 12's error. The next tick comes after the normal 60 s, not after a
        // blocked tick's 300 s, and no sleep is announced.
        let fx = Fx::new();
        let (a, b) = two(&fx);
        fx.read(&a, 10.0, 10.0, T0, T0 + 300);
        fx.read(&b, 20.0, 95.0, T0, T0 + 300);
        let near = json!({"claudeAiOauth": {"accessToken": "at-a", "refreshToken": "rt-a", "expiresAt": T0 * 1000 + 60_000, "refreshTokenExpiresAt": FAR_MS}});
        fx.kc.put(SERVICE, a.as_str(), near.to_string().as_bytes());
        let (clock, cancel) = (fx.clock.clone(), fx.engine.cancel().clone());
        let slices = Slices::new(&fx.clock, move |_| {
            if clock.now_ms() > (T0 + 60) * 1000 {
                cancel.request(libc::SIGTERM);
            }
        });
        let sink = Recorded::new(&fx.clock);
        let code = run_loop(&fx.engine, &looping(), &sink, &slices, &mut || 0.0).unwrap();
        assert_eq!(code, 0);
        assert_eq!(sink.polls(&cc()), [0, 60]);
        let errors: Vec<(i64, bool)> = sink
            .events()
            .into_iter()
            .filter_map(|(at, e)| match e {
                AutoEvent::Error { transient, .. } => Some((at, transient)),
                _ => None,
            })
            .collect();
        assert_eq!(errors, [(0, true), (60, true)]);
        assert!(
            !sink
                .events()
                .iter()
                .any(|(_, e)| matches!(e, AutoEvent::Sleep { .. }))
        );
    }

    #[test]
    fn a_tick_that_fails_with_an_error_is_an_error_event_and_an_interruption_is_not() {
        // The engine reports every failure but a store's (and an interruption) itself.
        let fx = Fx::new();
        let sink = Recorded::new(&fx.clock);
        let failed = Err(EngineError::Io(std::io::Error::other("disk I/O error")));
        let (code, decision) = settle(&cc(), failed, &sink).unwrap();
        assert_eq!(code, 1);
        let cfg = auto_config(&Settings::default(), &AutoFlags::default(), None);
        assert_eq!(
            next_delay(&decision, &cfg, T0, None, 0.0),
            60,
            "the normal cadence"
        );
        assert_eq!(
            sink.events(),
            [(
                0,
                AutoEvent::Error {
                    provider: cc(),
                    message: "disk I/O error".into(),
                    transient: false,
                }
            )]
        );
        let interrupted = settle(&cc(), Err(EngineError::Interrupted(15)), &sink);
        assert_eq!(interrupted.unwrap_err().signal(), Some(15));
        assert_eq!(sink.events().len(), 1);
    }

    /// Decision 8: a signal that lands inside a tick, at its collection's cancellation point,
    /// ends the loop with exit 0 as one between ticks does.
    #[cfg(feature = "test-hooks")]
    #[test]
    fn a_signal_met_inside_a_tick_stops_the_loop_with_exit_0() {
        let fx = Fx::new();
        two(&fx); // b is live and never read: the tick's collection reserves a fetch for it
        let cancel = fx.engine.cancel().clone();
        fx.engine.on_point(
            "usage-reserved",
            Box::new(move || cancel.request(libc::SIGINT)),
        );
        let sink = Recorded::new(&fx.clock);
        let none = Slices::new(&fx.clock, |_| panic!("the loop slept after the signal"));
        let code = run_loop(&fx.engine, &looping(), &sink, &none, &mut || 0.0).unwrap();
        assert_eq!(code, 0);
        assert!(sink.events().is_empty(), "the tick stopped before its poll");
        assert!(fx.http.requests().is_empty());
    }

    #[test]
    fn a_loop_skips_a_provider_whose_engine_runs_elsewhere_and_fails_when_none_is_left() {
        // A provider whose engine runs elsewhere reports `engine-running` and is never polled; with
        // none left to run, the loop fails (§11.1).
        let fx = Fx::new();
        let (a, b) = two(&fx);
        let (alice, bob) = (fx.add_fake("alice"), fx.add_fake("bob"));
        for id in [&a, &b, &alice, &bob] {
            fx.read(id, 10.0, 10.0, T0, T0 + 300);
        }
        let cfg = |p: &ProviderId| {
            let quiet = Recorded::new(&fx.clock);
            configured(&fx.engine, p, &AutoFlags::default(), &quiet)
                .unwrap()
                .0
        };
        let held_cc = fx.engine.auto(&cc(), cfg(&cc()), false).unwrap().unwrap();
        let cancel = fx.engine.cancel().clone();
        let slices = Slices::new(&fx.clock, move |_| cancel.request(libc::SIGTERM));
        let sink = Recorded::new(&fx.clock);
        let code = run_loop(&fx.engine, &looping(), &sink, &slices, &mut || 0.0).unwrap();
        assert_eq!(code, 0);
        let events = sink.events();
        assert_eq!(
            events[0],
            (
                0,
                AutoEvent::NoSwitch {
                    provider: cc(),
                    reason: "engine-running".into(),
                    detail: String::new(),
                }
            )
        );
        assert!(sink.polls(&cc()).is_empty());
        assert_eq!(sink.polls(&fake()), [0]);
        fx.engine
            .cancel()
            .cell()
            .store(0, std::sync::atomic::Ordering::SeqCst);
        let held_fake = fx
            .engine
            .auto(&fake(), cfg(&fake()), false)
            .unwrap()
            .unwrap();
        let quiet = Recorded::new(&fx.clock);
        let ended = run_loop(
            &fx.engine,
            &looping(),
            &quiet,
            &Slices::none(&fx.clock),
            &mut || 0.0,
        );
        assert!(
            matches!(&ended, Err(AutoError::AlreadyRuns(p)) if *p == [cc(), fake()]),
            "{ended:?}"
        );
        assert!(quiet.events().is_empty());
        drop((held_cc, held_fake));
    }

    #[test]
    fn once_ticks_each_provider_once_and_exits_with_the_most_severe_code() {
        // Claude Code switches (0); FakeAgent has every candidate exhausted (3). With Claude
        // Code's engine running elsewhere, it reports `engine-running` (2) instead.
        let fx = Fx::new();
        let (a, b) = two(&fx);
        let (alice, bob) = (fx.add_fake("alice"), fx.add_fake("bob"));
        fx.read(&a, 10.0, 10.0, T0, T0 + 300);
        fx.read(&b, 20.0, 95.0, T0, T0 + 300);
        fx.read(&alice, 100.0, 50.0, T0, T0 + 300);
        fx.read(&bob, 95.0, 50.0, T0, T0 + 300);
        let once = AutoRun {
            once: true,
            ..looping()
        };
        let none = Slices::none(&fx.clock);
        let cfg = configured(
            &fx.engine,
            &cc(),
            &AutoFlags::default(),
            &Recorded::new(&fx.clock),
        )
        .unwrap()
        .0;
        let held = fx.engine.auto(&cc(), cfg, false).unwrap().unwrap();
        let sink = Recorded::new(&fx.clock);
        assert_eq!(
            run_loop(&fx.engine, &once, &sink, &none, &mut || 0.0).unwrap(),
            3
        );
        assert_eq!(
            sink.no_switches(),
            [
                (0, "engine-running".into(), String::new()),
                (0, "all-exhausted".into(), "2h40m".into()),
            ]
        );
        drop(held);
        let sink = Recorded::new(&fx.clock);
        assert_eq!(
            run_loop(&fx.engine, &once, &sink, &none, &mut || 0.0).unwrap(),
            0
        );
        assert!(
            sink.events()
                .iter()
                .any(|(_, e)| matches!(e, AutoEvent::Switch { provider, from: 2, to: 1, .. } if *provider == cc()))
        );
        assert!(
            sink.events()
                .iter()
                .all(|(_, e)| !matches!(e, AutoEvent::Sleep { .. }))
        );
    }

    #[test]
    fn an_interrupted_once_is_the_command_s_interruption() {
        // §14.1: `--once` exits 128 + n, unlike the loop.
        let fx = Fx::new();
        two(&fx);
        fx.engine.cancel().request(libc::SIGTERM);
        let once = AutoRun {
            once: true,
            ..looping()
        };
        let sink = Recorded::new(&fx.clock);
        let ended = run_loop(
            &fx.engine,
            &once,
            &sink,
            &Slices::none(&fx.clock),
            &mut || 0.0,
        );
        assert!(
            matches!(&ended, Err(AutoError::Engine(e)) if e.signal() == Some(libc::SIGTERM)),
            "{ended:?}"
        );
        assert!(sink.events().is_empty());
    }

    #[test]
    fn consume_first_named_for_a_provider_without_a_long_window_is_refused_before_any_engine() {
        // §4.5: `--strategy consume-first` with `--provider` naming FakeAgent, which names no
        // long window. Neither a loop nor `--once` ticks, and no engine lock is taken.
        let fx = Fx::new();
        fx.add_fake("alice");
        fx.add_fake("bob");
        let named = AutoRun {
            provider: Some(fake()),
            flags: AutoFlags {
                strategy: Some(AutoStrategy::ConsumeFirst),
                ..AutoFlags::default()
            },
            ..looping()
        };
        for once in [false, true] {
            let run = AutoRun {
                once,
                ..named.clone()
            };
            let sink = Recorded::new(&fx.clock);
            let ended = run_loop(
                &fx.engine,
                &run,
                &sink,
                &Slices::none(&fx.clock),
                &mut || 0.0,
            );
            assert!(
                matches!(&ended, Err(AutoError::NoLongWindow(p)) if *p == fake()),
                "{ended:?}"
            );
            assert!(sink.events().is_empty());
        }
        let lock = fx
            .env
            .data_dir()
            .join(format!("locks/autoswitch-{}.lock", fake()));
        assert!(!lock.exists());
    }

    #[test]
    fn consume_first_from_the_settings_or_without_provider_runs_best_with_one_warning() {
        // §4.5's two fallbacks, neither an error: `autoswitch.strategy` with `--provider` naming
        // FakeAgent, and `--strategy consume-first` with no `--provider`. FakeAgent's engine
        // decides as `best` (below the threshold, it stays) and says so once.
        let fx = Fx::new();
        let (alice, bob) = (fx.add_fake("alice"), fx.add_fake("bob"));
        fx.read(&alice, 10.0, 10.0, T0, T0 + 300);
        fx.read(&bob, 20.0, 50.0, T0, T0 + 300);
        let once = AutoRun {
            once: true,
            ..looping()
        };
        let best = |sink: &Recorded| {
            let warnings: Vec<AutoEvent> = sink
                .events()
                .into_iter()
                .filter(|(_, e)| matches!(e, AutoEvent::ConfigWarning { .. }))
                .map(|(_, e)| e)
                .collect();
            assert!(
                matches!(&warnings[..], [AutoEvent::ConfigWarning { provider, message }]
                    if *provider == fake()
                        && message.contains("FakeAgent")
                        && message.contains("consume-first")
                        && message.contains("best")),
                "{warnings:?}"
            );
            assert_eq!(
                sink.no_switches(),
                [(0, "below-threshold".into(), String::new())]
            );
        };
        fx.settings("[autoswitch]\nstrategy = \"consume-first\"\n", 1);
        let from_settings = AutoRun {
            provider: Some(fake()),
            ..once.clone()
        };
        let sink = Recorded::new(&fx.clock);
        let none = Slices::none(&fx.clock);
        assert_eq!(
            run_loop(&fx.engine, &from_settings, &sink, &none, &mut || 0.0).unwrap(),
            2
        );
        best(&sink);
        fx.settings("", 2);
        let flagged = AutoRun {
            flags: AutoFlags {
                strategy: Some(AutoStrategy::ConsumeFirst),
                ..AutoFlags::default()
            },
            ..once
        };
        let sink = Recorded::new(&fx.clock);
        assert_eq!(
            run_loop(&fx.engine, &flagged, &sink, &none, &mut || 0.0).unwrap(),
            2
        );
        best(&sink);
    }
}
