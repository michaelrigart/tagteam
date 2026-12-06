//! Live mode (spec §6.3, §8): the daemon's link as the state machine sees it. What the live
//! thread learns, and the daemon lane's `status` replies, arrive as messages; what they ask for
//! leaves as commands. The store stays the source of truth: an event is a reason to read the
//! views again, and only `status` says what the daemon does (§7.4, §8). Auto's decisions show
//! on the auto line (redesign §5.3).

pub mod words;

use std::collections::BTreeMap;

use tagteam_core::autoswitch::NoSwitchReason;
use tagteam_core::{AccountId, ProviderId, WindowKind};
use tagteam_daemon::events::StopReason;
use tagteam_daemon::protocol::{
    Event, PollPayload, Status, StatusProvider, Wire, parse_token_index,
};
use tagteam_daemon::tokens::TOKEN_INDEX;
use tagteam_engine::views::ProviderAccounts;

use crate::live::{Live, StatusError};
use crate::msg::{Cmd, LaneReport};
use crate::screens;
use crate::state::{Reread, Screen, State, ToastKind};

/// Spec §6.3: what an event asks for is read this long after it, and the events that come
/// meanwhile share that read.
pub const REREAD_MS: i64 = 250;
/// Spec §6.3: while linked, `status` is fetched this often, and in live mode `accounts` read.
pub const POLL_MS: i64 = 60_000;
/// Spec §8: after `stopping`, the header names its reason this long, unless a link comes up.
pub const STOPPING_MS: i64 = 30_000;
/// C-R19: a `status` asked for and not answered this long after is given up on, and the link
/// with it. The daemon lane bounds one fetch at 2.25 s (D5.7), and another link's fetch may sit
/// in the lane ahead of this one, so the wait covers two of them (2 x 2.25 s).
pub const STATUS_WAIT_MS: i64 = 5_000;
/// C-R20: the first collection waits at most this long for the daemon's first `status`, no
/// longer than the daemon lane's own bound.
pub const SETTLE_MS: i64 = 2_000;
/// Spec §7.4: `status` is fetched again this long after `P`'s setting was written. The daemon
/// applies a setting within about a second (D4.2).
pub const RECHECK_MS: i64 = 2_000;

/// The daemon's latest decision for a provider on this link (spec §5.3's rank 2).
#[derive(Debug, Clone)]
pub(crate) struct Noted {
    pub(crate) at_ms: i64,
    pub(crate) what: NotedWhat,
}

#[derive(Debug, Clone)]
pub(crate) enum NotedWhat {
    /// A `no-switch`, with the usage of the account in use at the link's last `poll`, and for
    /// `all-exhausted` the earliest reset its `all-exhausted` event names.
    NoSwitch {
        reason: NoSwitchReason,
        detail: String,
        used_pct: Option<f64>,
        /// That poll's windows of the account in use, the one that counts marked.
        windows: Option<String>,
        frees_at_ms: Option<i64>,
    },
    /// An `error`'s message.
    Error(String),
    /// A `config-warning`'s message.
    Warning(String),
}

/// Where the auto lane is, as its reports say (S§3.3, S§3.4).
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum LaneLife {
    /// The TUI has no lane.
    #[default]
    None,
    /// The lane is configured and has reported nothing yet: it reports only once a provider
    /// has a line.
    Starting,
    /// The lane has reported a board and not ended.
    Running,
    /// The lane ended `Off` or `Upgraded`: it runs nothing.
    Ended,
}

/// The daemon as the TUI knows it (spec §8).
#[derive(Default)]
pub struct DaemonState {
    /// The link followed now, by the live thread's name for it (C-R21): a `status` reply asked
    /// for under another link is dropped, and a link given up on is ended by its name.
    link: Option<u64>,
    /// This link's last `status`. Live mode is a link with one (spec §8).
    status: Option<Status>,
    /// `stopping`'s reason, and until when the header names it.
    stopping: Option<(Wire<StopReason>, i64)>,
    /// The protocol of a daemon this TUI does not speak.
    mismatch: Option<u32>,
    /// When the next 60 s fetch of `status` is due.
    next_poll_ms: i64,
    /// When `P`'s fetch of `status` is due, whether or not a link was up when the setting was
    /// written. It is made on whichever link is up then: a new link's own fetch can come before
    /// the daemon applies the setting. A link that comes up after it fetches at once, which
    /// serves (C-R21).
    recheck_ms: Option<i64>,
    /// When the reads the last events asked for are made, all at once.
    reread_ms: Option<i64>,
    /// They read the views: an account's reading or state changed.
    reread_views: bool,
    /// They read every view shown, the token report among them: the link came up.
    reread_all: bool,
    /// They read History's timeline at once, not paced (T4-19): a `switch` or a quarantine
    /// event, or the link came up.
    reread_timeline: bool,
    /// They fetch `status`: a provider job ran, and publishes its state as the run ends.
    reread_status: bool,
    /// When the `status` out now, the link's only one, is given up on (C-R19, C-R22).
    status_due_ms: Option<i64>,
    /// `status` was asked for again while one was out: it is asked once that one is answered
    /// (C-R22).
    status_again: bool,
    /// C-R20: until when the first collection waits to know who collects: no daemon, or the
    /// daemon's first `status`. `None` once known, and for a TUI that follows no daemon.
    unsettled_until: Option<i64>,
    /// The same wait for the auto lane's first report (Ruling 9). `None` once it came, and for a
    /// TUI with no lane.
    lane_unsettled_until: Option<i64>,
    /// The auto lane's last board: its jobs, which run here while no daemon does (S§3.3).
    hosted: Option<Status>,
    /// Whether the lane has not reported, runs, or ended.
    lane: LaneLife,
    /// The lane found the store newer than this build and stopped (S§3.7).
    upgraded: bool,
    /// Each provider's latest decision on this link (spec §5.3's rank 2).
    noted: BTreeMap<String, Noted>,
    /// Each provider's last `poll` on this link, whose usage a `no-switch` of the same tick
    /// reads. A link can miss events before it, so a new one starts with none (C-R21).
    polls: BTreeMap<String, PollPayload>,
    /// A live link was lost in this session, and none has answered since (T2-10): the first
    /// `status` after it says the daemon is back.
    lost: bool,
}

impl DaemonState {
    /// Live mode: subscribed, and the daemon's `status` has come since (spec §8).
    pub fn live(&self) -> bool {
        self.link.is_some() && self.status.is_some()
    }

    /// The daemon's last `status`, in live mode.
    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref().filter(|_| self.link.is_some())
    }

    /// `provider`'s job: in live mode, the one in the daemon's last `status`; otherwise the
    /// lane's. A live daemon's `status` is the whole story, so a job it does not list is none,
    /// whatever the lane last said.
    pub fn job(&self, provider: &ProviderId) -> Option<&StatusProvider> {
        match self.status() {
            Some(status) => job_in(status, provider),
            None => self.hosted_job(provider),
        }
    }

    /// `provider`'s job on the auto lane's last board.
    pub fn hosted_job(&self, provider: &ProviderId) -> Option<&StatusProvider> {
        job_in(self.hosted.as_ref()?, provider)
    }

    /// The lane is configured and has reported nothing yet.
    pub(crate) fn lane_starting(&self) -> bool {
        self.lane == LaneLife::Starting
    }

    /// The lane is configured and has not ended `Off` or `Upgraded`: it runs, or is starting.
    pub(crate) fn lane_can_run(&self) -> bool {
        matches!(self.lane, LaneLife::Starting | LaneLife::Running)
    }

    /// The lane stopped for a store newer than this build, until the TUI restarts.
    pub fn upgraded(&self) -> bool {
        self.upgraded
    }

    /// Whether the lane's last board lists a job.
    fn hosts_jobs(&self) -> bool {
        self.hosted
            .as_ref()
            .is_some_and(|s| !s.providers.is_empty())
    }

    /// The reason the daemon gave for stopping, while the header names it.
    pub fn stopping(&self) -> Option<&str> {
        self.stopping.as_ref().map(|(reason, _)| reason.as_str())
    }

    /// The protocol of a daemon that speaks another.
    pub fn mismatch(&self) -> Option<u32> {
        self.mismatch
    }

    /// C-R20: whether the TUI knows who collects: no daemon answered, the daemon's first
    /// `status` came, or `SETTLE_MS` passed; and, for a TUI with a lane, its first report came
    /// or `SETTLE_MS` passed.
    pub fn settled(&self) -> bool {
        self.unsettled_until.is_none() && self.lane_unsettled_until.is_none()
    }

    /// C-R20: a TUI that follows a daemon, started at `now_ms`, waits for it before its first
    /// collection.
    pub(crate) fn await_daemon(&mut self, now_ms: i64) {
        self.unsettled_until = Some(now_ms + SETTLE_MS);
    }

    /// A TUI with an auto lane, started at `now_ms`, waits for its first report before its first
    /// collection too (Ruling 9).
    pub(crate) fn await_lane(&mut self, now_ms: i64) {
        self.lane_unsettled_until = Some(now_ms + SETTLE_MS);
        self.lane = LaneLife::Starting;
    }

    /// The daemon's latest decision for `provider` on this link (spec §5.3's rank 2).
    pub(crate) fn noted(&self, provider: &str) -> Option<&Noted> {
        self.noted.get(provider)
    }
}

fn job_in<'a>(status: &'a Status, provider: &ProviderId) -> Option<&'a StatusProvider> {
    status
        .providers
        .iter()
        .find(|p| p.provider == provider.as_str())
}

/// The provider the header follows and `P` acts on (spec §7.4): the selected account's, else
/// `--provider`'s, else the default, which Tokens reports on.
pub(crate) fn focus(state: &State) -> ProviderId {
    state
        .accounts
        .selected()
        .map(|a| a.provider)
        .or_else(|| state.provider.clone())
        .unwrap_or_else(|| state.tokens.provider().clone())
}

/// What the live thread learned (spec §8).
pub(crate) fn on_live(state: &mut State, live: Live, now_ms: i64) -> Vec<Cmd> {
    match live {
        Live::Up { link } => up(state, link, now_ms),
        Live::Down => {
            down(state, now_ms);
            vec![]
        }
        Live::Mismatch { server } => {
            down(state, now_ms);
            state.daemon.stopping = None;
            state.daemon.mismatch = Some(server);
            state.dirty = true;
            vec![]
        }
        Live::Event(event) => on_event(state, event, now_ms),
    }
}

/// Spec §8, "Connecting": link `link` is up. `status` is fetched at once. Every view shown is
/// read again `REREAD_MS` later, so that its snapshot follows the subscription and no change
/// falls between the two, while the first frame's read (§6.1) is left to finish.
fn up(state: &mut State, link: u64, now_ms: i64) -> Vec<Cmd> {
    let d = &mut state.daemon;
    d.link = Some(link);
    d.status = None;
    d.status_due_ms = None;
    d.status_again = false;
    d.polls.clear();
    d.noted.clear();
    d.stopping = None;
    d.mismatch = None;
    d.next_poll_ms = now_ms + POLL_MS;
    // The link's own fetch comes after `P`'s, if that is due, and serves for it (C-R21).
    if d.recheck_ms.is_some_and(|at| now_ms >= at) {
        d.recheck_ms = None;
    }
    d.reread_ms = Some(now_ms + REREAD_MS);
    d.reread_views = true;
    d.reread_all = true;
    d.reread_timeline = true;
    d.reread_status = false;
    state.dirty = true;
    fetch(state, now_ms).into_iter().collect()
}

/// The link is down, or none came up: timer mode (spec §8), and the TUI knows who collects
/// (C-R20). A mismatch seen before is gone too, since no daemon answered this time. A live link
/// lost toasts it, once (T2-10).
fn down(state: &mut State, now_ms: i64) {
    screens::tokens::index::on_link_down(state);
    let d = &mut state.daemon;
    if d.mismatch.take().is_some() {
        state.dirty = true;
    }
    if d.unsettled_until.take().is_some() {
        state.dirty = true;
    }
    if d.link.take().is_none() {
        return;
    }
    let was_live = d.status.is_some();
    d.status = None;
    d.status_due_ms = None;
    d.status_again = false;
    d.noted.clear();
    d.reread_ms = None;
    d.reread_views = false;
    d.reread_all = false;
    d.reread_timeline = false;
    d.reread_status = false;
    state.dirty = true;
    if was_live && state.quitting.is_none() {
        state.daemon.lost = true;
        let words = "lost the daemon; tagteam updates on its own every 30 s";
        state.toast(ToastKind::Warn, words, now_ms);
    }
}

/// Spec §7.4: `P`'s setting was written; `status` is fetched `RECHECK_MS` from now, whether or
/// not a link is up now (C-R21).
pub(crate) fn recheck(state: &mut State, now_ms: i64) {
    state.daemon.recheck_ms = Some(now_ms + RECHECK_MS);
}

/// `status`, on the daemon lane, for this link. One is out at a time (C-R22): one asked for
/// while another is out is asked once that one is answered, so that it reads what came after
/// it. The one out is answered within `STATUS_WAIT_MS`, or the link is given up on (C-R19).
/// Nothing is asked once the shutdown has begun.
fn fetch(state: &mut State, now_ms: i64) -> Option<Cmd> {
    let d = &mut state.daemon;
    let link = d.link.filter(|_| state.quitting.is_none())?;
    if d.status_due_ms.is_some() {
        d.status_again = true;
        return None;
    }
    d.status_due_ms = Some(now_ms + STATUS_WAIT_MS);
    Some(Cmd::FetchStatus { link })
}

/// C-R19: link `link` does not work. Timer mode, and the live thread is told to end that link,
/// if it still holds it (C-R21), which it then connects again with backoff.
fn broken(state: &mut State, link: u64, now_ms: i64) -> Vec<Cmd> {
    down(state, now_ms);
    vec![Cmd::DropLink { link }]
}

/// Spec §8, "What each event does". An account's change re-reads the views; `mode` fetches
/// `status`, whose words the header shows; `stopping` names its reason. Every event of a
/// provider job's run (auto's kinds, `usage`) also fetches `status`, since the daemon publishes
/// a job's state when its run ends, after its events (D5.4): `mode`'s own fetch can read the
/// state from before the run (C-R5). All but `mode`'s are debounced. An account's change other
/// than a `poll` reads History's timeline at once; `poll`, `usage` and `changed` pace it (T4-19).
/// A kind this TUI does not know reads nothing.
fn on_event(state: &mut State, event: Event, now_ms: i64) -> Vec<Cmd> {
    if state.daemon.link.is_none() || state.quitting.is_some() {
        return vec![];
    }
    apply_event(state, event, now_ms, true)
}

/// What an event does. `socket`: it came over the daemon's link, which `status`, `stopping` and
/// the token index belong to. A lane's events (S§3.3) are auto's and `usage`'s only: its board
/// arrives by itself, the lane has no link to end, and it hosts no token jobs.
fn apply_event(state: &mut State, event: Event, now_ms: i64, socket: bool) -> Vec<Cmd> {
    note(state, &event, now_ms);
    match event {
        Event::Auto { .. } => {
            let views = event.changes_an_account();
            reread(state, now_ms, views, socket);
            state.daemon.reread_timeline |= views && event.poll().is_none();
        }
        Event::Usage { .. } => reread(state, now_ms, true, socket),
        Event::Changed => reread(state, now_ms, true, false),
        Event::Mode { .. } if socket => return fetch(state, now_ms).into_iter().collect(),
        // C-R18: the link ends here, whether or not the daemon goes on to close it; the live
        // thread drops it and connects again with backoff.
        Event::Stopping { reason } if socket => {
            down(state, now_ms);
            state.daemon.stopping = Some((reason, now_ms + STOPPING_MS));
            state.dirty = true;
        }
        Event::TokenIndex { provider, raw } if socket => {
            let index = parse_token_index(&raw);
            return screens::tokens::index::on_token_index(state, &provider, &index, now_ms);
        }
        Event::Mode { .. } | Event::Stopping { .. } | Event::TokenIndex { .. } => {}
        Event::Unknown { .. } => {}
    }
    vec![]
}

/// What the auto lane reported (S§3.3). A board is kept as the lane's jobs; when its jobs start
/// or stop the views are read again, so the header's daemon pid and holders follow within one
/// read (Ruling 8). Any first report says who collects (Ruling 9). Its events act as a socket's
/// do, bar what belongs to a link.
pub(crate) fn on_lane(state: &mut State, report: LaneReport, now_ms: i64) -> Vec<Cmd> {
    if state.quitting.is_some() {
        return vec![];
    }
    let hosted_before = state.daemon.hosts_jobs();
    match report {
        LaneReport::Event(event) => return apply_event(state, event, now_ms, false),
        LaneReport::Status(status) => {
            state.daemon.hosted = Some(status);
            state.daemon.lane = LaneLife::Running;
        }
        LaneReport::Off => {
            state.daemon.hosted = None;
            state.daemon.lane = LaneLife::Ended;
        }
        LaneReport::Upgraded => {
            state.daemon.hosted = None;
            state.daemon.upgraded = true;
            state.daemon.lane = LaneLife::Ended;
        }
    }
    state.daemon.lane_unsettled_until = None;
    state.dirty = true;
    if hosted_before == state.daemon.hosts_jobs() {
        return vec![];
    }
    state.reload_views(now_ms)
}

/// Auto's decisions, for the auto line (spec §5.3): a `no-switch`, `error` or `config-warning`
/// at its `ts`, or now when it has none. A `poll` is kept for the `no-switch` of its tick, and an
/// `all-exhausted` gives the `no-switch all-exhausted` before it its earliest reset.
fn note(state: &mut State, event: &Event, now_ms: i64) {
    let Event::Auto { provider, .. } = event else {
        return;
    };
    let windows = event.no_switch().and_then(|_| {
        let poll = state.daemon.polls.get(provider)?;
        windows(poll, state.view_of(&ProviderId::new(provider)))
    });
    let d = &mut state.daemon;
    if let Some(poll) = event.poll() {
        d.polls.insert(provider.clone(), poll);
        return;
    }
    if let Some(exhausted) = event.all_exhausted() {
        if let Some(Noted {
            what:
                NotedWhat::NoSwitch {
                    reason: NoSwitchReason::AllExhausted,
                    frees_at_ms,
                    ..
                },
            ..
        }) = d.noted.get_mut(provider)
        {
            *frees_at_ms = exhausted
                .earliest_reset_at
                .as_deref()
                .and_then(words::iso_ms);
            state.dirty = true;
        }
        return;
    }
    let what = if let Some(no_switch) = event.no_switch() {
        let Some(reason) = no_switch.reason.known() else {
            return;
        };
        NotedWhat::NoSwitch {
            reason,
            detail: no_switch.detail,
            used_pct: d.polls.get(provider).and_then(used_pct),
            windows,
            frees_at_ms: None,
        }
    } else if let Some(message) = event.error() {
        NotedWhat::Error(message)
    } else if let Some(message) = event.config_warning() {
        NotedWhat::Warning(message)
    } else {
        return;
    };
    let at_ms = event.at().and_then(words::iso_ms).unwrap_or(now_ms);
    d.noted.insert(provider.clone(), Noted { at_ms, what });
    state.dirty = true;
}

/// The usage of the account in use at `poll`: a binding window's (T3-29), which any window at
/// that usage gives. None when the poll names no window near the account's own usage.
fn used_pct(poll: &PollPayload) -> Option<f64> {
    let active = poll.active.as_ref()?.number;
    poll.binding_usage(active).map(|usage| usage as f64)
}

/// How far a window's polled percentage may be from the poll's usage, `100 - headroomPct`, for the
/// window to be a candidate for the one auto counted: `100 - (100 - p)` is not exactly `p`, so the
/// two differ by float error.
const SAME_READING: f64 = 1e-9;

/// The windows of the account in use at `poll`, as `tagteam list` names them, the one auto counts
/// marked (`words::windows_said`). The wire does not carry which window that is, so it is worked
/// out from `view`, the last accounts view, and the poll. The view gives the windows' keys, kinds
/// and labels, and their order, which is the stored reading's and decides ties; the provider lists
/// its windows in a stable order. The poll gives their percentages, which the view, always older
/// than the tick, may have moved on from.
///
/// The view's `autoswitch.models` is not used, because it can lag the daemon's. The windows at the
/// account's usage (`100 - headroomPct`, spend left out) are the candidates, and the first is
/// marked when the daemon's setting cannot change which it counted: when it is the only one, or
/// when it is a 5h or 7d window, which always count, and the polled readings (exact, so compared
/// without a tolerance) put it at or above every other candidate. Several candidates led by a
/// scoped window are ambiguous, and so are none.
///
/// None, so no window is marked and the sentence reads as it does without windows, when the poll
/// names no windows of the account, when `view` lacks the account or its windows or has other keys
/// than the poll, when the poll gives the account no `headroomPct`, and when the choice is
/// ambiguous or no window is at the usage.
fn windows(poll: &PollPayload, view: Option<&ProviderAccounts>) -> Option<String> {
    let active = poll.active.as_ref()?.number;
    let polled = poll.windows_pct.get(&active)?;
    let view = view?;
    let read = view
        .accounts
        .iter()
        .find(|a| a.row.position == active)?
        .usage
        .windows
        .as_deref()?;
    if polled.len() != read.len() {
        return None;
    }
    let usage = 100.0 - (*poll.headroom_pct.get(&active)?)?;
    let mut at_usage = Vec::new();
    for (w, _) in read {
        let (_, pct) = polled.iter().find(|(key, _)| key == &w.key)?;
        if w.kind != WindowKind::Spend && (pct - usage).abs() < SAME_READING {
            at_usage.push((w, *pct));
        }
    }
    let counting = match at_usage.as_slice() {
        [(only, _)] => only,
        [(first, pct), rest @ ..]
            if matches!(first.kind, WindowKind::Short | WindowKind::Long)
                && rest.iter().all(|(_, other)| pct >= other) =>
        {
            first
        }
        _ => return None,
    };
    tagteam_engine::words::windows_said(
        polled.iter().map(|(k, pct)| (k.as_str(), *pct)),
        Some(&counting.key),
    )
}

/// What an event asks for is read `REREAD_MS` from the first event that asks, once for every
/// event until then: the views, `status`, or both.
fn reread(state: &mut State, now_ms: i64, views: bool, status: bool) {
    let d = &mut state.daemon;
    d.reread_ms.get_or_insert(now_ms + REREAD_MS);
    d.reread_views |= views;
    d.reread_status |= status;
}

/// The daemon lane's `status` for link `link` (spec §8): the link's one out (C-R22). A reply
/// asked for under another link is dropped (C-R21). A link's first reply starts live mode, and
/// says who collects (C-R20); the `status` asked for meanwhile is asked now. One that failed
/// ends the link (C-R19): the daemon holds it but does not answer.
pub(crate) fn on_status(
    state: &mut State,
    link: u64,
    result: Result<Status, StatusError>,
    now_ms: i64,
) -> Vec<Cmd> {
    let d = &mut state.daemon;
    if d.link != Some(link) {
        return vec![];
    }
    d.status_due_ms = None;
    match result {
        Ok(status) => {
            d.status = Some(status);
            d.unsettled_until = None;
            state.dirty = true;
            if std::mem::take(&mut d.lost) {
                state.toast(ToastKind::Done, "connected to the daemon", now_ms);
            }
            if keeps_index(state) {
                screens::tokens::index::on_daemon_index(state);
            }
            if !std::mem::take(&mut state.daemon.status_again) {
                return vec![];
            }
            fetch(state, now_ms).into_iter().collect()
        }
        Err(_) => broken(state, link, now_ms),
    }
}

/// Spec §6.4, C-R12: whether the daemon keeps the Tokens provider's index current. In live
/// mode, the daemon runs a job for that provider (its index job serves the providers it runs,
/// D13, which `status` names in `providers`), and its `status.jobs` has the index job, whose
/// last run did not fail for this provider or for the store (its `lastError` names one or the
/// other, as `<provider>: …` or `store…`). A daemon that runs other providers only, or whose job
/// fails, leaves the TUI to refresh on its timer, which shows its own refresh's failure.
pub(crate) fn keeps_index(state: &State) -> bool {
    let provider = state.tokens.provider();
    let Some(status) = state.daemon.status() else {
        return false;
    };
    // C-R8: a job waiting for a newer binary (`schema`) runs no index job.
    let Some(job) = state.daemon.job(provider) else {
        return false;
    };
    if job.waits_for_upgrade() {
        return false;
    }
    status.jobs.iter().any(|job| {
        job.name == TOKEN_INDEX
            && job
                .last_error
                .as_deref()
                .is_none_or(|e| names_another_provider(e, provider))
    })
}

/// Whether the index job's `lastError` begins `<p>: ` for a provider `p` other than `provider`.
/// Any other wording, a store error among them, is not known to leave this provider's index
/// current.
fn names_another_provider(error: &str, provider: &ProviderId) -> bool {
    error.split_once(": ").is_some_and(|(p, _)| {
        !p.is_empty()
            && p != provider.as_str()
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })
}

/// Spec §6.3, §7.4 and §8 on the UI's tick: the end of `stopping`'s words, and of the first
/// collection's wait (C-R20); a link whose `status` did not come (C-R19); the events' debounced
/// reads; `P`'s fetch of `status`; and every 60 s, `status`, and in live mode `accounts` (and
/// `history` when History is open, paced as T4-19 says).
pub(crate) fn on_tick(state: &mut State, now_ms: i64) -> Vec<Cmd> {
    let d = &mut state.daemon;
    if d.stopping
        .as_ref()
        .is_some_and(|(_, until)| now_ms >= *until)
    {
        d.stopping = None;
        state.dirty = true;
    }
    if d.unsettled_until.is_some_and(|until| now_ms >= until) {
        d.unsettled_until = None;
        state.dirty = true;
    }
    if d.lane_unsettled_until.is_some_and(|until| now_ms >= until) {
        d.lane_unsettled_until = None;
        state.dirty = true;
    }
    if state.quitting.is_some() {
        return vec![];
    }
    // The link's own timers: its `status` fetches, the 60 s poll and C-R19's wait.
    let link = d.link;
    if let Some(link) = link
        && d.status_due_ms.is_some_and(|due| now_ms >= due)
    {
        return broken(state, link, now_ms);
    }
    let (mut views, mut all, mut fetch_now) = (false, false, false);
    let mut timeline = Reread::Paced;
    // The events' reads, a lane's as well as the socket's, are made with or without a link.
    if d.reread_ms.is_some_and(|at| now_ms >= at) {
        d.reread_ms = None;
        views = std::mem::take(&mut d.reread_views);
        all = std::mem::take(&mut d.reread_all);
        fetch_now = std::mem::take(&mut d.reread_status);
        if std::mem::take(&mut d.reread_timeline) {
            timeline = Reread::Now;
        }
    }
    if link.is_some() {
        if d.recheck_ms.is_some_and(|at| now_ms >= at) {
            d.recheck_ms = None;
            fetch_now = true;
        }
        if now_ms >= d.next_poll_ms {
            d.next_poll_ms = now_ms + POLL_MS;
            fetch_now = true;
            views |= d.live();
        }
    }
    let mut cmds = Vec::new();
    if fetch_now {
        cmds.extend(fetch(state, now_ms));
    }
    if views {
        cmds.extend(state.reload_views_as(now_ms, timeline));
        if all && state.screen == Screen::Tokens {
            cmds.extend(screens::tokens::requery(state, now_ms));
        }
    }
    cmds
}

/// Spec §6.3: whether something else collects for `provider`. That is a job, a live daemon's or
/// the auto lane's, in `auto` or `collect`, or one waiting for another engine, which collects for
/// itself. A job that is `idle` or waits for a newer binary (`schema`), and a provider no job
/// runs for, leave it to the TUI.
pub(crate) fn collected_elsewhere(state: &State, provider: &ProviderId) -> bool {
    state
        .daemon
        .job(provider)
        .is_some_and(StatusProvider::collects_for_itself)
}

/// The accounts the timer offers the collector (spec §6.2, §6.3): those shown whose provider
/// nothing else collects for. In timer mode, every one shown. None once the store is newer than
/// this build: a collection writes it (S§3.7).
pub(crate) fn to_collect(state: &State) -> Vec<AccountId> {
    if state.daemon.upgraded() {
        return vec![];
    }
    let Some(snap) = state.accounts.snapshot() else {
        return vec![];
    };
    snap.providers
        .iter()
        .filter(|p| !collected_elsewhere(state, &p.provider))
        .flat_map(|p| p.accounts.iter().map(|v| v.row.id.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;
    use tagteam_core::Pace;
    use tagteam_daemon::client::ClientError;
    use tagteam_engine::views::{UsageStatus, UsageView};
    use tagteam_engine::words::{self, NoSwitchFacts};

    use super::*;
    use crate::msg::{LaneReport, Msg};
    use crate::testutil::*;
    use crate::update::{drawn, update};

    fn event(e: Event) -> Msg {
        Msg::Live(Live::Event(e))
    }

    /// One of auto's kinds (§11.4), for Claude Code.
    fn auto(kind: &str) -> Event {
        Event::Auto {
            kind: kind.into(),
            provider: "claude-code".into(),
            raw: json!({"schemaVersion": 1, "event": kind, "ts": "2026-09-21T14:13:20Z"}),
        }
    }

    /// The engine's `below-threshold` sentence at the 90% threshold, with the windows or the
    /// usage the test sets.
    fn below_threshold(windows: Option<&str>, used_pct: Option<f64>) -> String {
        words::no_switch(
            NoSwitchReason::BelowThreshold,
            &NoSwitchFacts {
                detail: "",
                used_pct,
                windows,
                threshold: 90.0,
                frees_at: None,
                display_name: "",
            },
        )
    }

    fn usage() -> Event {
        Event::Usage {
            provider: "claude-code".into(),
            updated: vec![1],
            fetch_errors: BTreeMap::new(),
        }
    }

    fn mode(mode: &str) -> Event {
        Event::Mode {
            provider: "claude-code".into(),
            mode: Wire::from_wire(mode),
            waiting_for: None,
            holder_pid: None,
            backoff: None,
        }
    }

    /// Claude Code's job switching accounts.
    fn auto_on() -> Status {
        daemon_status(vec![daemon_job("claude-code", "auto", true)], vec![])
    }

    /// The reads and fetches among `cmds`; the token index's timers are left out.
    fn reads(cmds: Vec<Cmd>) -> Vec<Cmd> {
        cmds.into_iter()
            .filter(|c| {
                matches!(
                    c,
                    Cmd::LoadAccounts { .. }
                        | Cmd::LoadTimeline { .. }
                        | Cmd::LoadReport { .. }
                        | Cmd::CollectDue { .. }
                        | Cmd::FetchStatus { .. }
                )
            })
            .collect()
    }

    fn tick(state: &mut State, at_ms: i64) -> Vec<Cmd> {
        reads(update(state, Msg::Tick, at_ms))
    }

    /// `tick`, with each `status` it asks for answered as a working daemon answers it.
    fn tick_answered(state: &mut State, at_ms: i64) -> Vec<Cmd> {
        let cmds = tick(state, at_ms);
        for c in &cmds {
            if let Cmd::FetchStatus { link } = c {
                let result = Ok(auto_on());
                update(
                    state,
                    Msg::DaemonStatus {
                        link: *link,
                        result,
                    },
                    at_ms,
                );
            }
        }
        cmds
    }

    /// The reads `cmds` asks for, by name, in order.
    fn names(cmds: &[Cmd]) -> Vec<&'static str> {
        cmds.iter()
            .map(|c| match c {
                Cmd::LoadAccounts { .. } => "accounts",
                Cmd::LoadTimeline { .. } => "history",
                Cmd::LoadReport { .. } => "report",
                Cmd::CollectDue { .. } => "collect",
                Cmd::FetchStatus { .. } => "status",
                _ => "other",
            })
            .collect()
    }

    /// On `screen`, with `n` accounts read, History on all of them.
    fn showing(screen: Screen, n: u32) -> State {
        let mut state = fresh(screen);
        state.accounts.apply(snapshot(many(n)));
        state
    }

    #[test]
    fn a_link_fetches_the_status_at_once_and_reads_every_view_shown_250_ms_later() {
        // Spec §8, "Connecting": the snapshot follows the subscription, and the first frame's
        // own read is left to finish (§6.1).
        for (screen, want) in [
            (Screen::Accounts, vec!["accounts"]),
            (Screen::History, vec!["accounts", "history"]),
            (Screen::Tokens, vec!["accounts", "report"]),
        ] {
            let mut state = showing(screen, 1);
            let cmds = update(&mut state, Msg::Live(Live::Up { link: 1 }), NOW_MS);
            assert_eq!(cmds, [Cmd::FetchStatus { link: 1 }], "{screen:?}");
            assert!(!state.daemon.live(), "timer mode until the status comes");
            assert!(tick(&mut state, NOW_MS + 249).is_empty(), "{screen:?}");
            assert_eq!(names(&tick(&mut state, NOW_MS + 250)), want, "{screen:?}");
            assert!(tick(&mut state, NOW_MS + 500).is_empty(), "once");
        }
    }

    #[test]
    fn the_first_status_starts_live_mode_and_a_reply_for_another_link_is_dropped() {
        let mut state = fresh(Screen::Accounts);
        let up = |state: &mut State, link| {
            let cmds = update(state, Msg::Live(Live::Up { link }), NOW_MS);
            assert_eq!(cmds, [Cmd::FetchStatus { link }]);
            link
        };
        let reply = |link, result| Msg::DaemonStatus { link, result };
        let first = up(&mut state, 1);
        update(&mut state, Msg::Live(Live::Down), NOW_MS);
        let second = up(&mut state, 2);
        update(&mut state, reply(first, Ok(auto_on())), NOW_MS);
        assert!(!state.daemon.live(), "the reply of a link that went down");
        state.dirty = false;
        update(&mut state, reply(second, Ok(auto_on())), NOW_MS);
        assert!(state.daemon.live() && state.dirty);
        assert_eq!(
            state.daemon.job(&cc()).map(|j| j.mode.as_str()),
            Some("auto")
        );
    }

    #[test]
    fn losing_the_daemon_toasts_once_and_connecting_again_toasts_once() {
        // T2-10: the first link at start-up is no change the person noticed; a live link lost
        // is, and so is the first `status` of the link after it.
        let toast = |state: &State| state.toast.as_ref().map(|t| (t.kind, t.text.clone()));
        let lost = (
            ToastKind::Warn,
            "lost the daemon; tagteam updates on its own every 30 s".to_owned(),
        );
        let mut state = fresh(Screen::Accounts);
        let first = go_live(&mut state, auto_on());
        assert_eq!(toast(&state), None, "the first link's status says nothing");
        update(&mut state, Msg::Live(Live::Down), NOW_MS);
        assert_eq!(toast(&state), Some(lost.clone()));
        state.toast = None;
        update(&mut state, Msg::Live(Live::Down), NOW_MS);
        assert_eq!(toast(&state), None, "once: no link was left to lose");
        // A link that comes up and fails before its `status` was never live.
        update(&mut state, Msg::Live(Live::Up { link: 2 }), NOW_MS);
        update(&mut state, Msg::Live(Live::Down), NOW_MS);
        assert_eq!(toast(&state), None);
        update(&mut state, Msg::Live(Live::Up { link: 3 }), NOW_MS);
        assert_eq!(toast(&state), None, "a link up is not yet a daemon heard");
        let reply = |link, result| Msg::DaemonStatus { link, result };
        update(&mut state, reply(first, Ok(auto_on())), NOW_MS);
        assert_eq!(toast(&state), None, "a reply for a link long gone");
        update(&mut state, reply(3, Ok(auto_on())), NOW_MS);
        assert_eq!(
            toast(&state),
            Some((ToastKind::Done, "connected to the daemon".to_owned()))
        );
        state.toast = None;
        update(&mut state, reply(3, Ok(auto_on())), NOW_MS);
        assert_eq!(toast(&state), None, "once: only the link's first status");
        // The next loss and return say so again.
        update(&mut state, Msg::Live(Live::Down), NOW_MS);
        assert_eq!(toast(&state), Some(lost));
        // No toast once the shutdown has begun.
        let mut quitting = fresh(Screen::Accounts);
        go_live(&mut quitting, auto_on());
        quitting.quitting = Some(0);
        update(&mut quitting, Msg::Live(Live::Down), NOW_MS);
        assert_eq!(toast(&quitting), None);
    }

    #[test]
    fn a_link_that_goes_down_is_timer_mode_and_a_late_reply_does_not_undo_that() {
        let mut state = showing(Screen::Accounts, 1);
        let link = go_live(&mut state, auto_on());
        state.dirty = false;
        update(&mut state, Msg::Live(Live::Down), NOW_MS);
        assert!(!state.daemon.live() && state.dirty);
        assert!(state.daemon.status().is_none());
        let late = Msg::DaemonStatus {
            link,
            result: Ok(auto_on()),
        };
        update(&mut state, late, NOW_MS);
        assert!(!state.daemon.live());
        // The link's own timers stop: its re-read and its 60 s fetch.
        assert!(tick(&mut state, NOW_MS + 250).is_empty());
        let at_60 = tick(&mut state, NOW_MS + 60_000);
        assert!(!names(&at_60).contains(&"status"), "{at_60:?}");
        state.dirty = false;
        update(&mut state, Msg::Live(Live::Down), NOW_MS + 61_000);
        assert!(!state.dirty, "a second Down changes nothing");
    }

    #[test]
    fn an_event_reads_what_it_affects_250_ms_later_once_for_every_event_until_then() {
        // Spec §8: `poll`, `switch`, `usage`, `changed` and the quarantine events re-read
        // `accounts`, and `history` while it is open, debounced (§6.3); within 30 s of its last
        // read, `poll`, `usage` and `changed` leave `history` to a paced read (T4-19). Every
        // event of a provider job's run also fetches `status` (C-R5); `changed` is another
        // process's. A kind this TUI does not know reads nothing.
        let mut state = showing(Screen::History, 1);
        go_live(&mut state, auto_on());
        tick(&mut state, NOW_MS + 250);
        let unknown = Event::Unknown {
            kind: "added-later".into(),
            raw: json!({"event": "added-later"}),
        };
        let all = vec!["status", "accounts", "history"];
        let paced = vec!["status", "accounts"];
        let mut at = NOW_MS + 1_000;
        for (e, want) in [
            (auto("poll"), paced.clone()),
            (auto("switch"), all.clone()),
            (auto("account-quarantined"), all.clone()),
            (auto("account-unquarantined"), all.clone()),
            (usage(), paced.clone()),
            (Event::Changed, vec!["accounts"]),
            (auto("no-switch"), vec!["status"]),
            (auto("all-exhausted"), vec!["status"]),
            (auto("error"), vec!["status"]),
            (auto("sleep"), vec!["status"]),
            (auto("config-warning"), vec!["status"]),
            (unknown, vec![]),
        ] {
            assert!(update(&mut state, event(e.clone()), at).is_empty(), "{e:?}");
            assert!(tick(&mut state, at + 249).is_empty(), "{e:?}");
            let read = tick_answered(&mut state, at + 250);
            assert_eq!(names(&read), want, "{e:?}");
            at += 1_000;
        }
        // A burst within the 250 ms: one batch for them all.
        for (i, e) in [auto("poll"), Event::Changed, auto("no-switch")]
            .into_iter()
            .enumerate()
        {
            update(&mut state, event(e), at + i as i64 * 20);
        }
        assert_eq!(names(&tick_answered(&mut state, at + 250)), paced);
        assert!(tick(&mut state, at + 500).is_empty());
    }

    #[test]
    fn in_live_mode_usage_re_reads_the_timeline_at_most_every_30_s_and_a_switch_at_once() {
        // T4-19: `usage`, `changed`, `poll` and the 60 s live poll pace History's re-read, at
        // most every 30 s, one inside 30 s of the last running 30 s after it; a `switch` reads
        // it at once.
        let mut state = showing(Screen::History, 1);
        go_live(&mut state, auto_on());
        // The link's own re-read asks for the timeline at `t`.
        let t = NOW_MS + REREAD_MS;
        assert_eq!(
            names(&tick_answered(&mut state, t)),
            ["accounts", "history"]
        );
        update(&mut state, event(usage()), t + 10_000);
        assert_eq!(
            names(&tick_answered(&mut state, t + 10_250)),
            ["status", "accounts"]
        );
        assert!(tick(&mut state, t + 29_999).is_empty());
        assert_eq!(names(&tick(&mut state, t + 30_000)), ["history"]);
        assert!(tick(&mut state, t + 30_001).is_empty(), "once");
        update(&mut state, event(auto("switch")), t + 31_000);
        assert_eq!(
            names(&tick_answered(&mut state, t + 31_250)),
            ["status", "accounts", "history"]
        );
        // `changed` and `poll` pace as `usage` does, from the switch's read.
        update(&mut state, event(Event::Changed), t + 32_000);
        assert_eq!(names(&tick_answered(&mut state, t + 32_250)), ["accounts"]);
        update(&mut state, event(auto("poll")), t + 33_000);
        assert_eq!(
            names(&tick_answered(&mut state, t + 33_250)),
            ["status", "accounts"]
        );
        // So does the 60 s poll, due at `NOW_MS + 60_000`.
        assert_eq!(
            names(&tick_answered(&mut state, t + 61_249)),
            ["status", "accounts"]
        );
        assert_eq!(names(&tick(&mut state, t + 61_250)), ["history"]);
        // In timer mode the 30 s timer reads the timeline at once.
        let mut state = showing(Screen::History, 1);
        let read = update(&mut state, ch(']'), NOW_MS + 10_000);
        assert_eq!(names(&read), ["history"]);
        assert_eq!(
            names(&tick(&mut state, NOW_MS + 30_000)),
            ["accounts", "history", "collect"]
        );
    }

    #[test]
    fn a_poll_without_a_binding_window_leaves_the_sentence_without_its_percentage() {
        // T3-29: the no-switch sentence's usage is the binding window's, from the parser.
        let mut state = fresh(Screen::Accounts);
        state.accounts.apply(snapshot(many(3)));
        go_live(&mut state, auto_on());
        let auto_with = |kind: &str, fields: serde_json::Value| {
            let mut raw = json!({"schemaVersion": 1, "event": kind, "ts": "2026-09-21T14:13:20Z"});
            for (k, v) in fields.as_object().unwrap() {
                raw[k] = v.clone();
            }
            event(Event::Auto {
                kind: kind.into(),
                provider: "claude-code".into(),
                raw,
            })
        };
        let below = || auto_with("no-switch", json!({"reason": "below-threshold"}));
        let poll = json!({"active": {"number": 1}, "headroomPct": {"1": 23.0}});
        // The auto line, `w why` ending one column in (§5.3).
        let hinted = |left: &str| {
            format!(
                "{left}{}w why",
                " ".repeat(74 - crate::view::width_of(left))
            )
        };
        update(&mut state, auto_with("poll", poll), NOW_MS);
        update(&mut state, below(), NOW_MS);
        assert_eq!(
            draw(&state, 80, 24)[1],
            hinted(&format!("   14:13  {}", below_threshold(None, None)))
        );
        let unmatched = json!({"active": {"number": 1}, "headroomPct": {"1": 23.0},
            "windowsPct": {"1": {"5h": 40.0}}});
        let mut accounts = many(3);
        accounts[0].usage = windowed(&[("5h", "5h", WindowKind::Short, 40.0)]);
        state.accounts.apply(snapshot(accounts));
        update(&mut state, auto_with("poll", unmatched), NOW_MS);
        update(&mut state, below(), NOW_MS);
        assert_eq!(
            draw(&state, 80, 24)[1],
            hinted(&format!("   14:13  {}", below_threshold(None, None))),
            "no window near the account's usage"
        );
        // The view's account holds the poll's windows: its binding window is 7d.
        let mut accounts = many(3);
        accounts[0].usage = windowed(&[
            ("5h", "5h", WindowKind::Short, 40.0),
            ("7d", "7d", WindowKind::Long, 77.0),
        ]);
        state.accounts.apply(snapshot(accounts));
        let poll = json!({"active": {"number": 1}, "headroomPct": {"1": 23.0},
            "windowsPct": {"1": {"5h": 40.0, "7d": 77.0}}});
        update(&mut state, auto_with("poll", poll), NOW_MS);
        update(&mut state, below(), NOW_MS);
        assert_eq!(
            draw(&state, 80, 24)[1],
            hinted(&format!(
                "   14:13  {}",
                below_threshold(Some("5h 40% · 7d 77%◂"), None)
            )),
            "the binding window's usage"
        );
    }

    /// A reading of `windows` (key, label, kind, pct), decision-grade.
    fn windowed(windows: &[(&str, &str, WindowKind, f64)]) -> UsageView {
        UsageView {
            windows: Some(
                windows
                    .iter()
                    .map(|(key, label, kind, pct)| {
                        (
                            window(key, label, *kind, *pct, Some(3_600)),
                            Pace::default(),
                        )
                    })
                    .collect(),
            ),
            ..read(60, 0.0, 0.0, false)
        }
    }

    /// A state following the daemon whose view holds account 1 with `windows`.
    fn viewing(windows: &[(&str, &str, WindowKind, f64)]) -> State {
        viewing_under(None, windows)
    }

    /// `viewing` with the view's `models` set, for a test that shows it does not matter.
    fn viewing_under(models: Option<&[&str]>, windows: &[(&str, &str, WindowKind, f64)]) -> State {
        let mut accounts = many(2);
        accounts[0].usage = windowed(windows);
        let mut snap = snapshot(accounts);
        if let Some(models) = models {
            snap.providers[0].models = models.iter().map(|m| (*m).to_owned()).collect();
        }
        let mut state = fresh(Screen::Accounts);
        state.accounts.apply(snap);
        go_live(&mut state, auto_on());
        state
    }

    /// Account `active`'s poll at 47% headroom with `polled` windows, then a `below-threshold`,
    /// and the auto line they make.
    fn auto_line(state: &mut State, active: u32, polled: serde_json::Value) -> String {
        auto_line_at(state, active, 47.0, polled)
    }

    /// `auto_line` with the poll's headroom for the account in use.
    fn auto_line_at(
        state: &mut State,
        active: u32,
        headroom: f64,
        polled: serde_json::Value,
    ) -> String {
        let auto_with = |kind: &str, fields: serde_json::Value| {
            let mut raw = json!({"schemaVersion": 1, "event": kind, "ts": "2026-09-21T14:13:20Z"});
            for (k, v) in fields.as_object().unwrap() {
                raw[k] = v.clone();
            }
            event(Event::Auto {
                kind: kind.into(),
                provider: "claude-code".into(),
                raw,
            })
        };
        let n = active.to_string();
        let poll = json!({"active": {"number": active}, "headroomPct": {n.clone(): headroom},
            "windowsPct": {n: polled}});
        update(state, auto_with("poll", poll), NOW_MS);
        update(
            state,
            auto_with("no-switch", json!({"reason": "below-threshold"})),
            NOW_MS,
        );
        draw(state, 120, 24)[1].trim_end().to_owned()
    }

    const VIEW_TIE: [(&str, &str, WindowKind, f64); 4] = [
        ("5h", "5h", WindowKind::Short, 9.0),
        ("7d", "7d", WindowKind::Long, 20.0),
        ("scoped:Fable", "Fable", WindowKind::Scoped, 53.0),
        ("scoped:Opus", "Opus", WindowKind::Scoped, 53.0),
    ];

    const TIE: &str = r#"{"5h": 9.0, "7d": 20.0, "scoped:Fable": 53.0, "scoped:Opus": 53.0}"#;

    #[test]
    fn a_tie_of_scoped_windows_marks_nothing_under_any_models_setting() {
        // The TUI's `models` can lag the daemon's, so Fable and Opus tied at 53 with Fable first
        // is ambiguous: the daemon counts Opus under `["Opus"]` and Fable under `["Fable"]`.
        // Drift: the view has `["all"]` and the daemon `["Opus"]`; marking Fable would be wrong.
        for models in [&["all"][..], &["Opus"], &["Fable"]] {
            let mut state = viewing_under(Some(models), &VIEW_TIE);
            let line = auto_line(&mut state, 1, serde_json::from_str(TIE).unwrap());
            assert!(
                line.contains(&below_threshold(None, Some(53.0))) && !line.contains('◂'),
                "{models:?}: {line}"
            );
        }
    }

    #[test]
    fn a_tie_that_starts_at_a_short_or_long_window_marks_it() {
        // 5h and 7d always count and the earliest relevant window wins a tie: 5h, whatever
        // `models` says and whichever scoped window is also at the usage.
        let tied = [
            ("5h", "5h", WindowKind::Short, 53.0),
            ("7d", "7d", WindowKind::Long, 53.0),
            ("scoped:Opus", "Opus", WindowKind::Scoped, 40.0),
        ];
        let mut state = viewing(&tied);
        let polled = json!({"5h": 53.0, "7d": 53.0, "scoped:Opus": 40.0});
        let line = auto_line(&mut state, 1, polled);
        assert!(line.contains("5h 53%◂ · 7d 53% · Opus 40%,"), "{line}");
        // At zero, with the headroom at 100.
        let idle = [
            ("5h", "5h", WindowKind::Short, 0.0),
            ("7d", "7d", WindowKind::Long, 0.0),
        ];
        let mut state = viewing(&idle);
        let line = auto_line_at(&mut state, 1, 100.0, json!({"5h": 0.0, "7d": 0.0}));
        assert!(line.contains("5h 0%◂ · 7d 0%,"), "{line}");
        // A scoped window tied with 7d, which comes first.
        let long_first = [
            ("5h", "5h", WindowKind::Short, 9.0),
            ("7d", "7d", WindowKind::Long, 53.0),
            ("scoped:Opus", "Opus", WindowKind::Scoped, 53.0),
        ];
        let mut state = viewing(&long_first);
        let line = auto_line(
            &mut state,
            1,
            json!({"5h": 9.0, "7d": 53.0, "scoped:Opus": 53.0}),
        );
        assert!(line.contains("7d 53%◂ · Opus 53%,"), "{line}");
    }

    #[test]
    fn a_scoped_window_alone_at_the_usage_is_marked_whatever_the_views_models() {
        // The daemon's headroom is some counted window's, and Opus is the only window there.
        let mut state = viewing(&VIEW_TIE);
        let polled = json!({"5h": 9.0, "7d": 20.0, "scoped:Fable": 40.0, "scoped:Opus": 53.0});
        let line = auto_line(&mut state, 1, polled);
        let said = below_threshold(Some("5h 9% · 7d 20% · Fable 40% · Opus 53%◂"), None);
        assert!(line.contains(&said), "{line}");
    }

    #[test]
    fn a_view_that_is_not_the_polls_leaves_the_auto_line_without_windows() {
        let tie: serde_json::Value = serde_json::from_str(TIE).unwrap();
        let bare = &below_threshold(None, Some(53.0));
        // The view has not read the account's windows yet.
        let mut state = viewing(&VIEW_TIE);
        let mut snap = snapshot(many(2));
        snap.providers[0].accounts[0].usage = unread(UsageStatus::Unavailable, None, None);
        state.accounts.apply(snap);
        let line = auto_line(&mut state, 1, tie.clone());
        assert!(line.contains(bare) && !line.contains('◂'), "{line}");
        // The view lacks a window the poll names.
        let mut state = viewing(&VIEW_TIE[..3]);
        let line = auto_line(&mut state, 1, tie.clone());
        assert!(line.contains(bare) && !line.contains('◂'), "{line}");
        // The view holds a window the poll lacks.
        let mut state = viewing(&VIEW_TIE);
        let fewer = json!({"5h": 9.0, "7d": 20.0, "scoped:Opus": 53.0});
        let line = auto_line(&mut state, 1, fewer);
        assert!(line.contains(bare) && !line.contains('◂'), "{line}");
        // The same number of windows under other keys.
        let mut state = viewing(&VIEW_TIE);
        let renamed = json!({"5h": 9.0, "7d": 20.0, "scoped:Fable": 53.0, "scoped:Sonnet": 53.0});
        let line = auto_line(&mut state, 1, renamed);
        assert!(line.contains(bare) && !line.contains('◂'), "{line}");
        // The poll's account is not in the view.
        let mut state = viewing(&VIEW_TIE);
        let line = auto_line(&mut state, 9, tie);
        assert!(line.contains(bare) && !line.contains('◂'), "{line}");
    }

    #[test]
    fn a_view_older_than_the_poll_still_marks_the_window_with_the_polls_percentages() {
        // The view is re-read 250 ms after a `poll`, so a `no-switch` meets the view before it:
        // the same keys, at percentages that have moved.
        let mut state = viewing(&VIEW_TIE);
        let moved = json!({"5h": 9.6, "7d": 30.0, "scoped:Fable": 40.0, "scoped:Opus": 53.0});
        let line = auto_line(&mut state, 1, moved);
        let said = below_threshold(Some("5h 10% · 7d 30% · Fable 40% · Opus 53%◂"), None);
        assert!(line.contains(&said), "{line}");
        // The view's 5h was 9.4 and rounded to 9; the poll's 9.6 shows as 10.
        let mut windows = VIEW_TIE;
        windows[0].3 = 9.4;
        let mut state = viewing(&windows);
        let polled = json!({"5h": 9.6, "7d": 20.0, "scoped:Fable": 40.0, "scoped:Opus": 53.0});
        let line = auto_line(&mut state, 1, polled);
        assert!(line.contains("5h 10% · 7d 20%"), "{line}");
        assert!(line.contains("Opus 53%◂"), "{line}");
        // The window that counts is chosen from the poll's percentages: 7d overtook the scoped
        // ones in the poll.
        let mut state = viewing(&VIEW_TIE);
        let overtaken = json!({"5h": 9.0, "7d": 53.0, "scoped:Fable": 40.0, "scoped:Opus": 40.0});
        let line = auto_line(&mut state, 1, overtaken);
        assert!(line.contains("7d 53%◂ · Fable 40% · Opus 40%,"), "{line}");
    }

    #[test]
    fn a_models_setting_the_view_does_not_share_with_the_daemon_still_marks_the_window_counted() {
        // The daemon has reloaded `["Opus"]`, so auto counted Opus at 53 (headroom 47); the view
        // still has `["all"]` and would count Fable at 60. The TUI does not use `models`: Opus
        // alone is at the usage.
        let mut windows = VIEW_TIE;
        windows[2].3 = 60.0;
        let mut state = viewing(&windows);
        let polled = json!({"5h": 9.0, "7d": 20.0, "scoped:Fable": 60.0, "scoped:Opus": 53.0});
        let line = auto_line(&mut state, 1, polled);
        assert!(line.contains("Fable 60% · Opus 53%◂,"), "{line}");
    }

    #[test]
    fn a_short_window_is_not_marked_when_a_later_window_is_polled_higher() {
        // The daemon counted Opus at 53.0000000001 (headroom 100 - that), 5h is at 53.0. Both are
        // within the tolerance of the usage, but the polled readings are exact and Opus is higher,
        // so the first candidate is not the highest and the choice is ambiguous: nothing is marked.
        let windows = [
            ("5h", "5h", WindowKind::Short, 53.0),
            ("scoped:Opus", "Opus", WindowKind::Scoped, 53.000_000_000_1),
        ];
        let mut state = viewing(&windows);
        let polled = json!({"5h": 53.0, "scoped:Opus": 53.000_000_000_1});
        let line = auto_line_at(&mut state, 1, 100.0 - 53.000_000_000_1, polled);
        assert!(
            line.contains("switches at 90%") && !line.contains('◂'),
            "{line}"
        );
    }

    #[test]
    fn a_spend_window_at_the_usage_is_not_a_candidate() {
        // CC lists spend before the scoped windows; spend at 53 does not count, so Opus alone is
        // the candidate.
        let windows = [
            ("5h", "5h", WindowKind::Short, 9.0),
            ("7d", "7d", WindowKind::Long, 20.0),
            ("spend", "spend", WindowKind::Spend, 53.0),
            ("scoped:Opus", "Opus", WindowKind::Scoped, 53.0),
        ];
        let mut state = viewing(&windows);
        let polled = json!({"5h": 9.0, "7d": 20.0, "spend": 53.0, "scoped:Opus": 53.0});
        let line = auto_line(&mut state, 1, polled);
        assert!(line.contains("Opus 53%◂"), "{line}");
    }

    #[test]
    fn a_near_tie_is_decided_by_the_polls_percentages_not_the_views() {
        // The view had Fable ahead (53.2 over 52.9); the poll has Opus ahead.
        let windows = [
            ("scoped:Fable", "Fable", WindowKind::Scoped, 53.2),
            ("scoped:Opus", "Opus", WindowKind::Scoped, 52.9),
        ];
        let mut state = viewing(&windows);
        let polled = json!({"scoped:Fable": 52.9, "scoped:Opus": 53.2});
        let line = auto_line_at(&mut state, 1, 46.8, polled);
        let said = below_threshold(Some("Fable 53% · Opus 53%◂"), None);
        assert!(line.contains(&said), "{line}");
    }

    #[test]
    fn a_near_tie_is_not_a_tie_for_the_mark() {
        // Opus 52.48 is the usage (headroom 47.52); Fable at 52.52 is 0.04 off it. A tolerance
        // that wide would put both at the usage and mark nothing.
        let windows = [
            ("scoped:Fable", "Fable", WindowKind::Scoped, 52.52),
            ("scoped:Opus", "Opus", WindowKind::Scoped, 52.48),
        ];
        let mut state = viewing(&windows);
        let polled = json!({"scoped:Fable": 52.52, "scoped:Opus": 52.48});
        let line = auto_line_at(&mut state, 1, 47.52, polled);
        assert!(line.contains("Fable 53% · Opus 52%◂,"), "{line}");
    }

    #[test]
    fn a_view_with_fewer_windows_than_the_poll_marks_nothing_even_when_the_tie_agrees() {
        // The view lacks Opus; the poll has Fable and Opus tied. Without the length check Fable
        // would be counted from the view's windows and pass the usage check.
        let windows = [("scoped:Fable", "Fable", WindowKind::Scoped, 53.04)];
        let mut state = viewing(&windows);
        let polled = json!({"scoped:Fable": 53.04, "scoped:Opus": 53.04});
        let line = auto_line_at(&mut state, 1, 46.96, polled);
        assert!(
            line.contains("switches at 90%") && !line.contains('◂'),
            "{line}"
        );
    }

    #[test]
    fn a_mode_event_fetches_the_status_and_its_fields_are_not_applied() {
        // Spec §8: `status` is the authority; an event is a reason to fetch it.
        let mut state = showing(Screen::Accounts, 1);
        let link = go_live(&mut state, auto_on());
        let cmds = update(&mut state, event(mode("idle")), NOW_MS + 1_000);
        assert_eq!(cmds, [Cmd::FetchStatus { link }]);
        assert_eq!(
            state.daemon.job(&cc()).map(|j| j.mode.as_str()),
            Some("auto"),
            "until the status says otherwise"
        );
    }

    #[test]
    fn every_60_s_a_link_fetches_the_status_and_in_live_mode_reads_the_views() {
        // Spec §6.3: a missed event, or a setting changed elsewhere, costs at most a minute.
        let mut state = showing(Screen::History, 1);
        go_live(&mut state, auto_on());
        tick(&mut state, NOW_MS + 250);
        assert!(tick(&mut state, NOW_MS + 59_999).is_empty());
        assert_eq!(
            names(&tick_answered(&mut state, NOW_MS + 60_000)),
            ["status", "accounts", "history"]
        );
        assert!(tick(&mut state, NOW_MS + 119_999).is_empty());
        assert_eq!(names(&tick(&mut state, NOW_MS + 120_000))[0], "status");
        // A link whose `status` does not come is timer mode, and is dropped after 5 s (C-R19):
        // the 30 s timer reads the views and collects as it does without a daemon.
        let mut state = showing(Screen::Accounts, 1);
        update(&mut state, Msg::Live(Live::Up { link: 1 }), NOW_MS);
        tick(&mut state, NOW_MS + 250);
        let dropped = update(&mut state, Msg::Tick, NOW_MS + 5_000);
        assert_eq!(dropped, [Cmd::DropLink { link: 1 }]);
        assert_eq!(
            names(&tick(&mut state, NOW_MS + 30_000)),
            ["accounts", "collect"]
        );
        assert_eq!(
            names(&tick(&mut state, NOW_MS + 60_000)),
            ["accounts", "collect"]
        );
    }

    /// Claude Code's accounts 1 and 2, and FakeAgent's account 3.
    fn two_providers() -> crate::source::AccountsSnapshot {
        let fake = tagteam_core::ProviderId::new("fake-agent");
        let mut third = account(3, "c@x.co", read(60, 10.0, 20.0, false));
        third.row.provider = fake.clone();
        let mut snap = snapshot(many(2));
        snap.providers.push(ProviderAccounts {
            provider: fake,
            active_position: None,
            forecast: tagteam_engine::views::forecast_of(
                std::slice::from_ref(&third),
                &tagteam_engine::switch::LiveLogin::None,
                &[],
            ),
            accounts: vec![third],
            threshold: 90.0,
            strategy: tagteam_core::autoswitch::AutoStrategy::Best,
            names: tagteam_engine::views::ProviderNames {
                display_name: "FakeAgent",
                launch_command: "fakeagent",
            },
            models: vec![],
            live: tagteam_engine::switch::LiveLogin::None,
        });
        snap
    }

    #[test]
    fn the_timer_collects_only_for_the_providers_nothing_else_collects_for() {
        // Spec §6.3: `auto`, `collect`, and `waiting` for `engine-lock` collect elsewhere;
        // `idle`, `waiting` for `schema`, and a provider with no job do not.
        for (fake_job, collected) in [
            (Some(("auto", None)), false),
            (Some(("collect", None)), false),
            (Some(("waiting", Some("engine-lock"))), false),
            (Some(("waiting", Some("schema"))), true),
            (Some(("idle", None)), true),
            (None, true),
        ] {
            let mut state = fresh(Screen::Accounts);
            state.accounts.apply(two_providers());
            let mut jobs = vec![daemon_job("claude-code", "auto", true)];
            if let Some((mode, waiting_for)) = fake_job {
                let mut job = daemon_job("fake-agent", mode, false);
                job.waiting_for = waiting_for.map(Wire::from_wire);
                jobs.push(job);
            }
            go_live(&mut state, daemon_status(jobs, vec![]));
            tick(&mut state, NOW_MS + 250);
            let at_30 = tick(&mut state, NOW_MS + 30_000);
            let want: Vec<Cmd> = if collected {
                vec![Cmd::CollectDue {
                    r#gen: 1,
                    accounts: vec![id(3)],
                }]
            } else {
                vec![]
            };
            assert_eq!(at_30, want, "{fake_job:?}");
            // `r` still collects every account shown, as `list` would.
            let r = update(&mut state, ch('r'), NOW_MS + 31_000);
            let all = r.iter().find_map(|c| match c {
                Cmd::CollectDue { accounts, .. } => Some(accounts.clone()),
                _ => None,
            });
            assert_eq!(all, Some(vec![id(1), id(2), id(3)]), "{fake_job:?}");
        }
        // Without a link, the timer collects for every provider.
        let mut state = fresh(Screen::Accounts);
        state.accounts.apply(two_providers());
        let at_30 = tick(&mut state, NOW_MS + 30_000);
        assert!(
            matches!(at_30.as_slice(), [Cmd::LoadAccounts { .. }, Cmd::CollectDue { accounts, .. }] if accounts.len() == 3),
            "{at_30:?}"
        );
    }

    #[test]
    fn the_first_collection_leaves_out_what_the_daemon_collects_for() {
        // Spec §1.1 criterion 4, §6.1, §6.3.
        let mut state = fresh(Screen::Accounts);
        state.accounts.apply(two_providers());
        go_live(&mut state, auto_on());
        let first = reads(drawn(&mut state));
        assert_eq!(
            first,
            [Cmd::CollectDue {
                r#gen: 1,
                accounts: vec![id(3)]
            }]
        );
        let mut state = fresh(Screen::Accounts);
        state.accounts.apply(snapshot(many(2)));
        go_live(&mut state, auto_on());
        assert!(
            reads(drawn(&mut state)).is_empty(),
            "the daemon collects for all"
        );
        assert_eq!(state.gens.collect, 0);
        update(&mut state, Msg::Live(Live::Down), NOW_MS + 1_000);
        assert_eq!(
            reads(drawn(&mut state)),
            [Cmd::CollectDue {
                r#gen: 1,
                accounts: vec![id(1), id(2)]
            }],
            "without the daemon, the next frame collects"
        );
    }

    /// A TUI that follows a daemon, on Accounts with `accounts` read: its first collection
    /// waits until it knows who collects (C-R20).
    fn awaiting(accounts: crate::source::AccountsSnapshot) -> State {
        let mut state = fresh(Screen::Accounts);
        state.daemon.await_daemon(NOW_MS);
        state.accounts.apply(accounts);
        state
    }

    #[test]
    fn the_first_collection_waits_for_the_daemon_s_first_status() {
        // C-R20: the accounts come, and a frame is drawn, before `status` says who collects.
        let mut state = awaiting(two_providers());
        assert!(
            reads(drawn(&mut state)).is_empty(),
            "drawn, and nothing collected"
        );
        let cmds = update(&mut state, Msg::Live(Live::Up { link: 1 }), NOW_MS + 10);
        assert_eq!(cmds, [Cmd::FetchStatus { link: 1 }]);
        assert!(
            reads(drawn(&mut state)).is_empty(),
            "linked, `status` to come"
        );
        let reply = Msg::DaemonStatus {
            link: 1,
            result: Ok(auto_on()),
        };
        update(&mut state, reply, NOW_MS + 20);
        assert_eq!(
            reads(drawn(&mut state)),
            [Cmd::CollectDue {
                r#gen: 1,
                accounts: vec![id(3)]
            }],
            "only what the daemon leaves"
        );
    }

    #[test]
    fn the_first_collection_goes_ahead_when_no_daemon_answers_or_after_2_s() {
        // C-R20: `NoDaemon` or a mismatch settles it at once; a link whose `status` has not come
        // settles it 2 s after start.
        for answer in [Some(Live::Down), Some(Live::Mismatch { server: 2 }), None] {
            let mut state = awaiting(snapshot(many(2)));
            assert!(reads(drawn(&mut state)).is_empty(), "{answer:?}");
            match answer.clone() {
                Some(live) => {
                    update(&mut state, Msg::Live(live), NOW_MS + 10);
                }
                None => {
                    update(&mut state, Msg::Live(Live::Up { link: 1 }), NOW_MS + 10);
                    update(&mut state, Msg::Tick, NOW_MS + 1_999);
                    assert!(reads(drawn(&mut state)).is_empty(), "within the 2 s");
                    update(&mut state, Msg::Tick, NOW_MS + 2_000);
                }
            }
            assert_eq!(
                reads(drawn(&mut state)),
                [Cmd::CollectDue {
                    r#gen: 1,
                    accounts: vec![id(1), id(2)]
                }],
                "{answer:?}"
            );
        }
    }

    #[test]
    fn a_status_that_fails_or_never_comes_ends_the_link() {
        // C-R19: a daemon that holds the link but does not answer `status` is not followed: the
        // TUI is in timer mode, and tells the live thread to end the link, which then connects
        // again with backoff.
        let mut state = showing(Screen::Accounts, 1);
        let link = go_live(&mut state, auto_on());
        let asked = update(&mut state, event(mode("collect")), NOW_MS + 500);
        assert_eq!(asked, [Cmd::FetchStatus { link }]);
        let failed = Msg::DaemonStatus {
            link,
            result: Err(StatusError::Client(ClientError::Timeout)),
        };
        assert_eq!(
            update(&mut state, failed, NOW_MS + 1_000),
            [Cmd::DropLink { link }]
        );
        assert!(!state.daemon.live() && state.daemon.status().is_none());
        // Asked for, and no answer within 5 s: a lane stuck in `connect`, say.
        let mut state = showing(Screen::Accounts, 1);
        let link = go_live(&mut state, auto_on());
        let asked = update(&mut state, event(mode("collect")), NOW_MS + 1_000);
        assert_eq!(asked, [Cmd::FetchStatus { link }]);
        let before = update(&mut state, Msg::Tick, NOW_MS + 5_999);
        assert!(!before.contains(&Cmd::DropLink { link }), "{before:?}");
        assert_eq!(
            update(&mut state, Msg::Tick, NOW_MS + 6_000),
            [Cmd::DropLink { link }]
        );
        assert!(!state.daemon.live());
        let after = update(&mut state, Msg::Tick, NOW_MS + 7_000);
        assert!(!after.contains(&Cmd::DropLink { link }), "{after:?}");
    }

    #[test]
    fn a_failure_for_a_link_the_live_thread_has_replaced_ends_that_link_alone() {
        // C-R21, the order a suspension (§7.3) can leave the messages in: link 1's `status`
        // failed, and meanwhile the live thread lost link 1 and brought link 2 up. The failure
        // ends link 1 by its name, which the live thread no longer holds; link 2 then comes up
        // as any link does, and link 1's replies change nothing.
        let mut state = showing(Screen::Accounts, 1);
        let up = update(&mut state, Msg::Live(Live::Up { link: 1 }), NOW_MS);
        assert_eq!(up, [Cmd::FetchStatus { link: 1 }]);
        let answered = Msg::DaemonStatus {
            link: 1,
            result: Ok(auto_on()),
        };
        update(&mut state, answered, NOW_MS);
        let asked = update(&mut state, event(mode("collect")), NOW_MS + 1_000);
        assert_eq!(asked, [Cmd::FetchStatus { link: 1 }]);
        let failed = Msg::DaemonStatus {
            link: 1,
            result: Err(StatusError::Client(ClientError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the daemon closed the connection",
            )))),
        };
        let at = NOW_MS + 60_000;
        assert_eq!(update(&mut state, failed, at), [Cmd::DropLink { link: 1 }]);
        assert!(update(&mut state, Msg::Live(Live::Down), at).is_empty());
        let up = update(&mut state, Msg::Live(Live::Up { link: 2 }), at);
        assert_eq!(up, [Cmd::FetchStatus { link: 2 }]);
        let answered = Msg::DaemonStatus {
            link: 2,
            result: Ok(auto_on()),
        };
        update(&mut state, answered, at);
        assert!(state.daemon.live(), "link 2 is followed");
        for result in [Err(StatusError::NoDaemon), Ok(auto_on())] {
            let late = Msg::DaemonStatus { link: 1, result };
            assert!(update(&mut state, late, at + 1).is_empty());
            assert!(state.daemon.live());
        }
    }

    #[test]
    fn one_status_is_out_at_a_time_and_the_one_out_is_given_up_on_5_s_after_it_was_asked() {
        // C-R22: A is out when an event asks again. A cannot answer for what came after it was
        // asked, so B is asked when A is answered, with 5 s of its own: B stuck in the lane's
        // `connect` ends the link, though A was answered.
        let mut state = showing(Screen::Accounts, 1);
        let link = go_live(&mut state, auto_on());
        let a = update(&mut state, event(mode("collect")), NOW_MS + 1_000);
        assert_eq!(a, [Cmd::FetchStatus { link }]);
        let b = update(&mut state, event(mode("auto")), NOW_MS + 1_100);
        assert!(b.is_empty(), "B waits for A: {b:?}");
        let tick_b = update(&mut state, Msg::Tick, NOW_MS + 1_150);
        assert!(!tick_b.contains(&Cmd::FetchStatus { link }), "{tick_b:?}");
        let a_answered = Msg::DaemonStatus {
            link,
            result: Ok(auto_on()),
        };
        let b = update(&mut state, a_answered, NOW_MS + 1_200);
        assert_eq!(b, [Cmd::FetchStatus { link }], "B, once A is answered");
        assert!(state.daemon.live());
        let before = update(&mut state, Msg::Tick, NOW_MS + 6_199);
        assert!(!before.contains(&Cmd::DropLink { link }), "{before:?}");
        assert_eq!(
            update(&mut state, Msg::Tick, NOW_MS + 6_200),
            [Cmd::DropLink { link }]
        );
        assert!(!state.daemon.live());
    }

    #[test]
    fn stopping_ends_the_link_at_once_and_names_its_reason_until_the_next_link_or_30_s() {
        // C-R18: timer mode at once, whether or not the daemon goes on to close its socket.
        let mut state = fresh(Screen::Accounts);
        go_live(&mut state, auto_on());
        let stopping = Event::Stopping {
            reason: Wire::from_wire("upgrade"),
        };
        assert!(update(&mut state, event(stopping.clone()), NOW_MS).is_empty());
        assert!(!state.daemon.live() && state.daemon.status().is_none());
        assert_eq!(state.daemon.stopping(), Some("upgrade"));
        let after = update(&mut state, event(Event::Changed), NOW_MS);
        assert!(after.is_empty(), "the link is over");
        state.dirty = false;
        update(&mut state, Msg::Live(Live::Down), NOW_MS);
        assert!(!state.dirty, "the live thread's own Down is no news");
        update(&mut state, Msg::Tick, NOW_MS + 29_999);
        assert_eq!(state.daemon.stopping(), Some("upgrade"));
        state.dirty = false;
        update(&mut state, Msg::Tick, NOW_MS + 30_000);
        assert_eq!(state.daemon.stopping(), None);
        assert!(state.dirty);
        go_live(&mut state, auto_on());
        update(&mut state, event(stopping), NOW_MS);
        update(&mut state, Msg::Live(Live::Down), NOW_MS);
        update(&mut state, Msg::Live(Live::Up { link: 9 }), NOW_MS + 1_000);
        assert_eq!(state.daemon.stopping(), None, "the next daemon answered");
    }

    #[test]
    fn a_mismatch_is_kept_until_a_try_finds_another_daemon_or_none() {
        let mut state = fresh(Screen::Accounts);
        update(&mut state, Msg::Live(Live::Mismatch { server: 2 }), NOW_MS);
        assert_eq!(state.daemon.mismatch(), Some(2));
        assert!(!state.daemon.live());
        update(&mut state, Msg::Live(Live::Down), NOW_MS);
        assert_eq!(state.daemon.mismatch(), None, "no daemon answered");
        update(&mut state, Msg::Live(Live::Mismatch { server: 2 }), NOW_MS);
        update(&mut state, Msg::Live(Live::Up { link: 1 }), NOW_MS);
        assert_eq!(state.daemon.mismatch(), None, "a daemon of this protocol");
    }

    #[test]
    fn nothing_is_asked_of_the_daemon_once_the_shutdown_has_begun() {
        let mut state = showing(Screen::Accounts, 1);
        go_live(&mut state, auto_on());
        state.quitting = Some(0);
        let up = update(&mut state, Msg::Live(Live::Up { link: 9 }), NOW_MS);
        assert!(up.is_empty());
        assert!(update(&mut state, event(mode("collect")), NOW_MS).is_empty());
        assert!(update(&mut state, event(Event::Changed), NOW_MS).is_empty());
        assert!(tick(&mut state, NOW_MS + 60_000).is_empty());
    }

    fn lane(report: LaneReport) -> Msg {
        Msg::Lane(report)
    }

    /// The board the lane reports while it runs `jobs`.
    fn lane_status(jobs: Vec<StatusProvider>) -> LaneReport {
        LaneReport::Status(daemon_status(jobs, vec![]))
    }

    fn lane_auto_on() -> LaneReport {
        lane_status(vec![daemon_job("claude-code", "auto", true)])
    }

    #[test]
    fn a_lane_status_gives_its_jobs_until_a_live_daemon_s_status_replaces_them() {
        let mut state = fresh(Screen::Accounts);
        update(&mut state, lane(lane_auto_on()), NOW_MS);
        let mode = |job: Option<&StatusProvider>| job.map(|j| j.mode.as_str().to_owned());
        assert_eq!(mode(state.daemon.job(&cc())), Some("auto".into()));
        assert_eq!(mode(state.daemon.hosted_job(&cc())), Some("auto".into()));
        assert!(!state.daemon.live(), "the lane's board is not a link");
        // A live daemon's status, and its jobs, are the ones followed.
        let idle = daemon_status(vec![daemon_job("claude-code", "idle", false)], vec![]);
        go_live(&mut state, idle);
        assert_eq!(mode(state.daemon.job(&cc())), Some("idle".into()));
        assert_eq!(mode(state.daemon.hosted_job(&cc())), Some("auto".into()));
        // The daemon runs no job for a provider the lane still lists: the lane's is not used.
        let mut state = fresh(Screen::Accounts);
        update(&mut state, lane(lane_auto_on()), NOW_MS);
        go_live(&mut state, daemon_status(vec![], vec![]));
        assert!(state.daemon.job(&cc()).is_none());
        assert!(state.daemon.hosted_job(&cc()).is_some());
    }

    #[test]
    fn the_timer_skips_a_lane_provider_in_auto_and_collects_one_in_idle() {
        // The timer's rule for a daemon's jobs (§6.3), applied to the lane's (S§3.5).
        for (fake_job, collected) in [
            (Some(("auto", None)), false),
            (Some(("collect", None)), false),
            (Some(("waiting", Some("engine-lock"))), false),
            (Some(("waiting", Some("schema"))), true),
            (Some(("idle", None)), true),
            (None, true),
        ] {
            let mut state = fresh(Screen::Accounts);
            state.accounts.apply(two_providers());
            let mut jobs = vec![daemon_job("claude-code", "auto", true)];
            if let Some((mode, waiting_for)) = fake_job {
                let mut job = daemon_job("fake-agent", mode, false);
                job.waiting_for = waiting_for.map(Wire::from_wire);
                jobs.push(job);
            }
            update(&mut state, lane(lane_status(jobs)), NOW_MS);
            let cmds = tick(&mut state, NOW_MS + 30_000);
            let want = if collected {
                vec!["accounts", "collect"]
            } else {
                vec!["accounts"]
            };
            assert_eq!(names(&cmds), want, "{fake_job:?}");
            // The lane's `claude-code` job collects for itself, so only `fake-agent`'s account
            // is offered to the collector, and only when nothing else collects for it.
            let offered = cmds.iter().find_map(|c| match c {
                Cmd::CollectDue { accounts, .. } => Some(accounts.clone()),
                _ => None,
            });
            assert_eq!(offered, collected.then(|| vec![id(3)]), "{fake_job:?}");
            // `r` still collects every account shown.
            let r = update(&mut state, ch('r'), NOW_MS + 31_000);
            let all = r.iter().find_map(|c| match c {
                Cmd::CollectDue { accounts, .. } => Some(accounts.clone()),
                _ => None,
            });
            assert_eq!(all, Some(vec![id(1), id(2), id(3)]), "{fake_job:?}");
        }
    }

    /// A TUI whose lane has not reported, on Accounts with `accounts` read.
    fn awaiting_lane(accounts: crate::source::AccountsSnapshot) -> State {
        let mut state = fresh(Screen::Accounts);
        state.daemon.await_lane(NOW_MS);
        state.accounts.apply(accounts);
        state
    }

    #[test]
    fn the_first_collection_waits_for_the_lane_s_first_report_or_2_s() {
        // C-R20 for the lane (Ruling 9): `Off` says nobody collects, a status says who does.
        let mut state = awaiting_lane(snapshot(many(2)));
        assert!(!state.daemon.settled());
        assert!(reads(drawn(&mut state)).is_empty(), "waiting for the lane");
        update(&mut state, lane(LaneReport::Off), NOW_MS + 10);
        assert!(state.daemon.settled());
        assert_eq!(
            reads(drawn(&mut state)),
            [Cmd::CollectDue {
                r#gen: 1,
                accounts: vec![id(1), id(2)]
            }]
        );
        // Or `SETTLE_MS` on the ticks.
        let mut state = awaiting_lane(snapshot(many(2)));
        update(&mut state, Msg::Tick, NOW_MS + 1_999);
        assert!(reads(drawn(&mut state)).is_empty(), "within the 2 s");
        update(&mut state, Msg::Tick, NOW_MS + 2_000);
        assert_eq!(
            reads(drawn(&mut state)),
            [Cmd::CollectDue {
                r#gen: 1,
                accounts: vec![id(1), id(2)]
            }]
        );
        // A status leaves out what the lane collects for.
        let mut state = awaiting_lane(two_providers());
        update(&mut state, lane(lane_auto_on()), NOW_MS + 10);
        assert_eq!(
            reads(drawn(&mut state)),
            [Cmd::CollectDue {
                r#gen: 1,
                accounts: vec![id(3)]
            }]
        );
        // The daemon's wait and the lane's are two: each settles by its own answer.
        let mut state = awaiting_lane(snapshot(many(2)));
        state.daemon.await_daemon(NOW_MS);
        update(&mut state, Msg::Live(Live::Down), NOW_MS + 10);
        assert!(!state.daemon.settled(), "the lane has not reported");
        update(&mut state, lane(LaneReport::Off), NOW_MS + 20);
        assert!(state.daemon.settled());
        let mut state = awaiting_lane(snapshot(many(2)));
        state.daemon.await_daemon(NOW_MS);
        update(&mut state, lane(LaneReport::Off), NOW_MS + 10);
        assert!(!state.daemon.settled(), "the daemon has not answered");
        update(&mut state, Msg::Live(Live::Down), NOW_MS + 20);
        assert!(state.daemon.settled());
    }

    #[test]
    fn a_lane_event_reaches_the_auto_line_and_re_reads_as_a_socket_event_does() {
        // S§3.3 "Live events": with no link, `no-switch` is noted, `usage` reads the views once
        // `REREAD_MS` later, a `switch` reads History's timeline at once, and nothing fetches
        // `status`, which a lane event never asks for (Ruling 8's board arrives by itself).
        let mut state = showing(Screen::History, 1);
        update(&mut state, lane(lane_auto_on()), NOW_MS);
        tick(&mut state, NOW_MS + 250);
        let on =
            |state: &mut State, e: Event, at: i64| update(state, lane(LaneReport::Event(e)), at);
        let below = Event::Auto {
            kind: "no-switch".into(),
            provider: "claude-code".into(),
            raw: json!({"schemaVersion": 1, "event": "no-switch", "ts": "2026-09-21T14:13:20Z",
                "reason": "below-threshold"}),
        };
        assert!(on(&mut state, below, NOW_MS + 1_000).is_empty());
        assert!(
            matches!(
                state.daemon.noted("claude-code").map(|n| &n.what),
                Some(NotedWhat::NoSwitch {
                    reason: NoSwitchReason::BelowThreshold,
                    ..
                })
            ),
            "the auto line has the decision"
        );
        assert!(
            tick(&mut state, NOW_MS + 1_250).is_empty(),
            "nothing to read"
        );
        let mut at = NOW_MS + 2_000;
        for (e, want) in [
            (usage(), vec!["accounts"]),
            (auto("switch"), vec!["accounts", "history"]),
            (auto("account-quarantined"), vec!["accounts", "history"]),
            (Event::Changed, vec!["accounts"]),
            (auto("poll"), vec!["accounts"]),
        ] {
            assert!(on(&mut state, e.clone(), at).is_empty(), "{e:?}");
            assert!(tick(&mut state, at + 249).is_empty(), "{e:?}");
            let read = tick(&mut state, at + 250);
            assert_eq!(names(&read), want, "{e:?}");
            assert!(tick(&mut state, at + 500).is_empty(), "once: {e:?}");
            at += 1_000;
        }
        // A burst within the 250 ms is one read.
        for (i, e) in [usage(), Event::Changed].into_iter().enumerate() {
            on(&mut state, e, at + i as i64 * 20);
        }
        assert_eq!(names(&tick(&mut state, at + 250)), ["accounts"]);
        // What a socket event does about the link, a lane event does not.
        let down = on(&mut state, mode("idle"), at + 1_000);
        assert!(down.is_empty());
        let stopping = Event::Stopping {
            reason: Wire::from_wire("upgrade"),
        };
        on(&mut state, stopping, at + 1_000);
        assert_eq!(state.daemon.stopping(), None);
        assert!(tick(&mut state, at + 1_250).is_empty());
        // Nothing once the shutdown has begun.
        state.quitting = Some(0);
        on(&mut state, usage(), at + 2_000);
        assert!(tick(&mut state, at + 2_250).is_empty());
    }

    #[test]
    fn a_lane_event_never_fetches_the_status_even_with_a_link_up() {
        // S§3.3: a lane event is auto's or `usage`'s kind and reads the views only. `status`
        // belongs to the link, so a lane's `mode` does nothing, and nor does its token index.
        // Every fetch is answered, so a lane event that asked for one would show.
        let mut state = showing(Screen::Accounts, 1);
        let link = go_live(&mut state, auto_on());
        tick_answered(&mut state, NOW_MS + REREAD_MS);
        // The socket's own `mode` does fetch, which is the contrast.
        let asked = update(&mut state, event(mode("collect")), NOW_MS + 500);
        assert_eq!(asked, [Cmd::FetchStatus { link }]);
        let answered = Msg::DaemonStatus {
            link,
            result: Ok(auto_on()),
        };
        update(&mut state, answered, NOW_MS + 600);
        let mut at = NOW_MS + 2_000;
        for (e, want) in [
            (usage(), vec!["accounts"]),
            (auto("switch"), vec!["accounts"]),
            (auto("poll"), vec!["accounts"]),
            (mode("collect"), vec![]),
        ] {
            let cmds = update(&mut state, lane(LaneReport::Event(e.clone())), at);
            assert!(cmds.is_empty(), "{e:?}: {cmds:?}");
            let read = names(&tick_answered(&mut state, at + REREAD_MS));
            assert_eq!(read, want, "{e:?}");
            at += 1_000;
        }
        // The token index on Tokens: the socket's event reads the report, the lane's does not.
        let index = Event::TokenIndex {
            provider: "claude-code".into(),
            raw: json!({"changedAt": "2026-09-21T14:13:20Z"}),
        };
        let mut socket = showing(Screen::Tokens, 1);
        go_live(&mut socket, auto_on());
        let cmds = update(&mut socket, event(index.clone()), NOW_MS + 10);
        assert_eq!(names(&cmds), ["report"], "the socket's");
        let mut hosted = showing(Screen::Tokens, 1);
        go_live(&mut hosted, auto_on());
        let cmds = update(&mut hosted, lane(LaneReport::Event(index)), NOW_MS + 10);
        assert!(cmds.is_empty(), "the lane's: {cmds:?}");
    }

    #[test]
    fn the_views_are_read_again_when_the_lane_s_jobs_start_or_stop() {
        // Ruling 8: the header's daemon pid and holders follow within one read.
        let mut state = fresh(Screen::Accounts);
        let none = || lane_status(vec![]);
        let cmds = update(&mut state, lane(none()), NOW_MS);
        assert!(names(&cmds).is_empty(), "no jobs before and after");
        let cmds = update(&mut state, lane(lane_auto_on()), NOW_MS + 1_000);
        assert_eq!(names(&cmds), ["accounts"], "jobs start");
        let changed = lane_status(vec![daemon_job("claude-code", "collect", true)]);
        let cmds = update(&mut state, lane(changed), NOW_MS + 2_000);
        assert!(cmds.is_empty(), "a line that only changes: {cmds:?}");
        let more = lane_status(vec![
            daemon_job("claude-code", "collect", true),
            daemon_job("fake-agent", "idle", false),
        ]);
        let cmds = update(&mut state, lane(more), NOW_MS + 3_000);
        assert!(cmds.is_empty(), "a line that comes: {cmds:?}");
        let cmds = update(&mut state, lane(none()), NOW_MS + 4_000);
        assert_eq!(names(&cmds), ["accounts"], "jobs stop");
        let cmds = update(&mut state, lane(none()), NOW_MS + 5_000);
        assert!(cmds.is_empty(), "still none");
        assert!(state.daemon.hosted_job(&cc()).is_none());
    }

    #[test]
    fn off_and_upgraded_end_the_lane_s_jobs_and_settle() {
        for (report, upgraded) in [(LaneReport::Off, false), (LaneReport::Upgraded, true)] {
            let mut state = fresh(Screen::Accounts);
            state.daemon.await_lane(NOW_MS);
            update(&mut state, lane(lane_auto_on()), NOW_MS);
            assert!(state.daemon.hosted_job(&cc()).is_some());
            assert!(!state.daemon.upgraded());
            state.dirty = false;
            let cmds = update(&mut state, lane(report), NOW_MS + 1_000);
            assert_eq!(names(&cmds), ["accounts"], "its jobs stopped");
            assert!(state.dirty);
            assert!(state.daemon.hosted_job(&cc()).is_none());
            assert!(state.daemon.job(&cc()).is_none());
            assert!(state.daemon.settled());
            assert_eq!(state.daemon.upgraded(), upgraded);
        }
        // Without jobs before, nothing is read.
        let mut state = fresh(Screen::Accounts);
        assert!(update(&mut state, lane(LaneReport::Off), NOW_MS).is_empty());
    }
}
