use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use tagteam_core::AccountId;
use tagteam_provider::doctor::quoted;
use tagteam_provider::{LockError, Provider, ProviderError, ReadError};

use crate::session::{Damaged, DamagedKind, SessionState};
use crate::settings::SettingsError;
use crate::store::StoreError;
use crate::transfer::TransferError;
use crate::vault::VaultError;

/// " (from <source>)" when `claude auth status` named where the overriding key came from.
fn from_source(source: &Option<String>) -> String {
    source
        .as_deref()
        .map_or_else(String::new, |s| format!(" (from {s})"))
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("{0}")]
    Unreadable(ReadError),
    /// A vault that could not be read where the switch needed it: a direct target, or an
    /// account a rotation met before its pick, which could have been the pick (§9.3). It is
    /// named, never skipped and never taken for a missing credential.
    #[error("the stored credential for {label} (position {position}) is unreadable: {source}")]
    UnreadableAccount {
        position: u32,
        label: String,
        source: ReadError,
    },
    #[error("unknown provider {0:?}")]
    UnknownProvider(String),
    #[error("this command cannot run inside a `tagteam run` session")]
    InsideRunShell,
    /// §12.8: a marker is present but is not a valid marker, so the outer home is unknown.
    /// Every command but `statusline` refuses, naming it.
    #[error("the run-shell marker {} cannot be read ({detail})", marker.display())]
    RunShellUnreadable { marker: PathBuf, detail: String },
    #[error("there is no live login to add; log in with `{launch}` first")]
    NoLiveLogin { launch: &'static str },
    #[error("the live login is a managed API key; add it with `tagteam add-token`")]
    LiveApiKey,
    #[error(
        "the Keychain could not be read, so the live credential may be out of date; unlock the Keychain and retry"
    )]
    DegradedRead,
    /// Spec §3.4: `keychain.file_fallback` is off and the vault's Keychain item refused a write,
    /// so nothing was saved and no token was spent.
    #[error(
        "the Keychain refused a write and `keychain.file_fallback` is off, so the credential was not stored; run tagteam from the desktop login session, or allow the fallback with `tagteam config set keychain.file_fallback true`"
    )]
    KeychainFallbackRefused,
    /// Spec §3.5: as `KeychainFallbackRefused`, but `keychain.file_fallback` cannot be read from
    /// `path`, which counts as off.
    #[error(
        "the Keychain refused a write and `keychain.file_fallback` cannot be read from {}, so the credential was not stored; repair that file, or run tagteam from the desktop login session",
        path.display()
    )]
    KeychainFallbackUnreadable { path: PathBuf },
    #[error("the live credential belongs to {found}, not {expected}; refusing to add it")]
    OwnerMismatch { expected: String, found: String },
    #[error("the live login changed while it was being checked; run the command again")]
    LiveMoved,
    #[error("position {position} holds {occupant}; confirm to replace it, or pass --yes")]
    NeedsConfirmation {
        position: u32,
        occupant: String,
        id: AccountId,
    },
    #[error(
        "the live login for {label} belongs to a different account than the stored {label} \
         (for example a reused email); remove the stored account before adding this login"
    )]
    IdentityConflict { label: String },
    /// A target whose stored refresh token can no longer be used: rejected (§7.4, it is
    /// quarantined), or spent by a refresh whose successor could be stored nowhere (§7.3
    /// step 6, `Unpersisted`). Only a new login brings it back.
    #[error(
        "{label} (position {position}) needs a new login: its stored refresh token can no longer be used; {remedy}"
    )]
    NeedsRelogin {
        position: u32,
        label: String,
        remedy: String,
    },
    #[error("{0}")]
    InvalidInput(String),
    /// Review refactor §8.5; §12.2: a profile directory without its marker, so its recorded
    /// spelling and outer home are unknown.
    #[error("{} has no profile marker", path.display())]
    ProfileMarkerMissing { path: PathBuf },
    /// Review refactor §8.5: `sync_profile_links` found no marker to take the outer home from.
    #[error("{} is missing, so the profile's outer home is unknown", marker.display())]
    OuterHomeUnknown { marker: PathBuf },
    /// Review refactor §8.5: an account with nothing in the vault to activate or start a session
    /// from. Only a new login brings it back, as for `NeedsRelogin`. The text names the account
    /// and, where the site says so, what to run; the text differs by site.
    #[error("{0}")]
    NoStoredCredential(String),
    /// Review refactor §8.5; §7.5 step 2: the live login matches no stored account, so tagteam
    /// does not refresh it.
    #[error("the live login is not managed by tagteam; only {app} refreshes it")]
    UnmanagedLiveLogin { app: &'static str },
    #[error("no account matches {0:?}")]
    NoSuchAccount(String),
    /// §6.3: an ID `displaced --purge` was given that names no entry, or that is not a
    /// displaced ID at all (Decision 12).
    #[error("no displaced credential matches {0:?}; `tagteam displaced` lists them")]
    NoSuchDisplaced(String),
    #[error("{input:?} matches several accounts: {}", candidates.join(", "))]
    Ambiguous {
        input: String,
        candidates: Vec<String>,
    },
    #[error(
        "an interrupted switch for {0} could not be resolved; run `tagteam switch <account> --force` to settle it"
    )]
    InterruptedSwitch(String),
    /// An interrupted switch whose recovery could not take the provider's live locks: not an
    /// undecidable row, so a retry recovers it and `--force` is not the way out.
    #[error(
        "an interrupted switch for {provider} could not be recovered yet: timed out waiting for the lock {}; retry once {app} is idle",
        lock.display()
    )]
    RecoveryBlocked {
        provider: String,
        app: &'static str,
        lock: PathBuf,
    },
    /// An interrupted switch whose recovery found its agent writing the credential entry it was
    /// clearing (§9.1's `EntryMoved`): nothing was cleared and the row stays, so a plain retry
    /// settles it. Not an undecidable row, so `--force` is not the way out either.
    #[error(
        "an interrupted switch for {provider} could not be recovered yet: {app} changed its credential while it was being recovered; retry to settle it"
    )]
    RecoveryMoved { provider: String, app: &'static str },
    /// §6.2: a refreshed successor sits in `rescue/` and could not be adopted, or a rescue file
    /// for the account cannot be read. Activating or refreshing the vault's generation would
    /// use a token the server has already consumed.
    #[error(
        "{label} (position {position}) has a refreshed token that is not in the vault yet: {detail}; retry once the vault can be written"
    )]
    RescuePending {
        position: u32,
        label: String,
        detail: String,
    },
    #[error("the switch failed and was rolled back: {0}")]
    RolledBack(String),
    #[error("the switch failed ({cause}) and rolling back also failed: {failed}")]
    RollbackFailed { cause: String, failed: String },
    /// §7.5: the oracle attributed the live credential to another identity, so tagteam neither
    /// adopts nor refreshes it. `usageStatus` calls this `foreign_credential` (§13.2).
    #[error(
        "the live credential does not belong to the account at position {position}; tagteam will not refresh it"
    )]
    ForeignLiveCredential { position: u32 },
    /// §9.2, §10.3: the account is session-owned (§12.5). Activating it would give the default
    /// home and the session two copies of one single-use refresh token; destroying it would
    /// pull the login from under a running session. `unreadable` is set when a reservation or a
    /// session record could not be read (§12.6), which counts as owned: it names the file and
    /// why, since nothing may be running at all and the user has a file to repair.
    /// `owner` says what owns it, and the message names each (§12.6).
    #[error("{}", session_owned_message(*.position, .label, .owner))]
    SessionOwned {
        position: u32,
        label: String,
        owner: Box<SessionOwner>,
    },
    /// §9.2, §12.5: the account's quiescent session profile and the vault both moved since they
    /// last agreed, so the vault's generation may be consumed. An explicit replacement resolves
    /// it.
    #[error(
        "position {position} ({label})'s session profile and the vault both moved since they last agreed; {remedy}"
    )]
    ProfileConflict {
        position: u32,
        label: String,
        remedy: String,
    },
    /// §12.2: the profile holds a must-share entry as a real copy, or as a link that resolves
    /// elsewhere, where tagteam's link to the shared one belongs. Splitting memory or history
    /// silently is never an option, so the launch refuses until the user merges the two, or,
    /// when tagteam's own link went stale under a running session, until that session ends.
    #[error("{}", split_message(.profile, .shared, *.cause))]
    ProfileSplit {
        profile: PathBuf,
        shared: PathBuf,
        cause: SplitCause,
    },
    /// §12.1: the provider's launch command is not on `PATH`; `run` changed nothing.
    #[error("`{command}` is not on PATH; install it, or add its directory to PATH")]
    LaunchCommandMissing { command: String },
    /// §12.1: an API-key account has no login a session could run in a profile of its own.
    #[error(
        "position {position} is an API-key account, which `tagteam run` cannot start a session for; `tagteam switch {position}` makes it the live login"
    )]
    ApiKeyAccount { position: u32 },
    /// §12.1 `--require-session`: `run` would have run plain `claude` instead of a session.
    #[error("--require-session: {why}, so no session would start")]
    RequiresSession { why: String },
    /// §12.3: the session would log in by another method than the account's own login.
    #[error(
        "position {position}'s session would log in by {method}{} rather than with its account's login; remove what sets it (an `apiKeyHelper` or `env` entry in the shared settings, the project's own settings, or a workload-identity profile), then run again",
        from_source(key_source)
    )]
    LoginOverridden {
        position: u32,
        method: String,
        key_source: Option<String>,
    },
    /// §12.3: logged out, or logged in as another account.
    #[error(
        "position {position}'s session would not be logged in as its account ({detail}); the next `tagteam run` sets its profile up afresh"
    )]
    LoginInvalid { position: u32, detail: String },
    /// §12.3: Claude Code resolves another config dir than the profile's recorded spelling.
    #[error(
        "position {position}'s session would use {reported} as its config dir, not its profile, so it was not started"
    )]
    LoginDrifted { position: u32, reported: String },
    /// §12.3: the check timed out, or its output did not parse.
    #[error("position {position}'s login could not be confirmed ({detail}), so it was not started")]
    LoginUnknown { position: u32, detail: String },
    /// §12.3: the launch command could not be spawned.
    #[error("the launch command could not be started: {detail}")]
    LaunchUnreachable { detail: String },
    /// §12.5 launch step 4: a live `<pid>.lock` holds this launch's reservation, left by an
    /// orphaned session of an earlier process with this pid. `detail` names the file.
    /// Its kind is `launch-unreachable`, as the launch command's own failure: nothing started.
    #[error(
        "the profile could not be reserved for this launch: {detail}, whose session may still be running; run it again, as a new process with a pid of its own"
    )]
    ReservationHeld { detail: String },
    /// §12.5 launch step 1, B.47: under the launch's locks the target is no longer one a session
    /// may start for. It was removed (Decision 7), or it became the live default login. The
    /// CLI prints `why` and plans again, which runs plain `claude` or refuses under
    /// `--require-session`.
    #[error("{why}")]
    TargetChanged { why: String },
    /// A `config` command's refusal, or its failure to write (§6.4).
    #[error(transparent)]
    Settings(#[from] SettingsError),
    /// §12.5: a replacement landed (the vault holds `replacing_fp`), but what it recorded about
    /// the new login cannot be read, so it can be neither installed nor undone. Every holder of
    /// the account's lock refuses, except `remove` and `purge`, which delete it either way.
    #[error(
        "position {position} ({label}) has a new login whose recorded details cannot be read, so it cannot be finished; run `tagteam remove {position}`, then add the login again"
    )]
    ReplacementUnreadable { position: u32, label: String },
    /// §6.3: the `rescue` path is not a directory or cannot be listed, so every account's
    /// rescues are unknown. `remove` and a `--provider` purge refuse rather than guess which
    /// entries were the account's; only a full purge deletes the path (§10.5).
    #[error(
        "{} cannot be listed ({detail}), so it may hold any account's refreshed tokens; fix or move it, or run a full `tagteam purge`, which deletes it",
        path.display()
    )]
    RescueUnlistable { path: PathBuf, detail: String },
    /// §10.5 step 3: a provider's auto-switch engine holds its engine lock; `pid` is the one
    /// its lock record names, when it can be read (§11.1).
    #[error(
        "an auto-switch engine for {provider} is running{}; stop it, then run `tagteam purge` again",
        pid.map_or_else(String::new, |pid| format!(" (pid {pid})"))
    )]
    EngineRunning { provider: String, pid: Option<u32> },
    /// §10.5 step 6: a session profile that no store account owns is in use: a live launch
    /// reservation, or a session record that is live or cannot be read (§12.5, §12.6).
    /// `owner` says what is using it (§12.6).
    #[error("{}", orphan_message(profile, .owner))]
    OrphanSessionRunning {
        profile: PathBuf,
        owner: Box<SessionOwner>,
    },
    /// §10.5 step 6: the accounts a purge would delete are not the ones that were confirmed.
    #[error(
        "the accounts changed since the purge was confirmed (another command added or removed one); run `tagteam purge` again"
    )]
    PurgeChanged,
    /// §13.3: an account an explicit `--account` named whose exportable generation cannot be
    /// determined, or is known to be dead. Nothing is written.
    #[error("position {position} cannot be exported: {reason}")]
    AccountBroken { position: u32, reason: String },
    /// §13.3: an export or import file, its encryption, or a key for it.
    #[error(transparent)]
    Transfer(#[from] TransferError),
    #[error(transparent)]
    Io(#[from] io::Error),
    /// §10.5: a deletion refused to protect the live login or a stored account's Keychain item;
    /// nothing was deleted. `why` says which, and is the whole message.
    #[error("{why}")]
    DeletionRefused { why: DeletionRefusal },
    /// `source`, named by the path it concerns ("<path>: <source>"). It reads as `source` does:
    /// its `kind()` and its `signal()` (review refactor D-3).
    #[error("{}: {source}", path.display())]
    AtPath {
        path: PathBuf,
        source: Box<EngineError>,
    },
    /// §14.1: a cancellation point outside a lock wait found the cancel token set. A lock wait
    /// reports its own `LockError::Interrupted`; `signal()` reads either.
    #[error("interrupted")]
    Interrupted(i32),
    /// Login spec §3.7: the cleanup of a login's directory stopped. `said` is how the login
    /// ended, `left` what remains of the directory and its Keychain items.
    #[error("{said}, but {} could not be cleaned up ({detail}); {left}", dir.display())]
    LoginCleanupFailed {
        dir: PathBuf,
        said: String,
        detail: String,
        left: String,
    },
    /// Login spec §3.7: a full purge found a `tagteam login` running in `dir`, whose `lock` is
    /// held, and deleted nothing.
    #[error(
        "a `tagteam login` is running in {}; let it finish, then run `tagteam purge` again",
        dir.display()
    )]
    LoginRunning { dir: PathBuf },
    /// Login spec §3.1: the provider has no login tagteam can run. `flag` is the provider's
    /// ` --provider <id>`, empty for the default.
    #[error("{app} has no login tagteam can run; log in with it, then run `tagteam add{flag}`")]
    LoginUnsupported { app: &'static str, flag: String },
    /// Login spec §3.3 step 1: the vault's Keychain refused a write of the account's own item,
    /// so a new login could not be stored.
    #[error(
        "the vault cannot be written in this session (the Keychain refused a write of {label}'s item, position {position}), so a new login could not be stored; run tagteam from the desktop login session, then retry"
    )]
    VaultUnwritable { position: u32, label: String },
    /// Login spec §3.1: an API-key account holds a key, not a login.
    #[error(
        "position {position} is an API-key account: it holds a key, not a login, so there is no login to renew (`tagteam add-token` stores keys)"
    )]
    ApiKeyLogin { position: u32 },
    /// Login spec §3.3 step 4, §3.4: the child failed, or what it left cannot be stored.
    #[error("{}; nothing was stored", self.refusal_reason())]
    LoginFailed { why: String },
    /// Login spec §3.5: the browser logged in as another account; `browser` is the dotted key
    /// of the browser command that applied.
    #[error("{}; nothing was stored", self.refusal_reason())]
    LoginMismatch {
        got: String,
        expected: String,
        browser: Option<String>,
    },
    /// Login spec §3.4 "Ownership": the oracle attributed the new login's credential to another
    /// identity.
    #[error("{}; nothing was stored", self.refusal_reason())]
    LoginOwnerMismatch { expected: String, found: String },
    /// Login spec §3.4 "Ownership": the oracle gave no answer.
    #[error("{}, so nothing was stored; try again", self.refusal_reason())]
    LoginUnverified { label: String },
    /// Login spec §3.7: `source`, from a login's store step that failed once `commit_login` had
    /// recorded that the login was, or may have been, stored; `said` says which. It reads as
    /// `source` does: its `kind()` and its `signal()`.
    #[error("{source}; {said}")]
    LoginCommitFailed {
        said: String,
        source: Box<EngineError>,
    },
}

/// Which guard refused, which decides its wording (review refactor §8.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardScope {
    /// `refuse_live_files_at`: one entry it is given (a profile, an orphan, or one of purge's
    /// targets).
    ProfileEntry,
    /// `refuse_live_in_envelope`: everything a purge deletes.
    Purge,
}

/// Why a deletion was refused (§10.5); every form leaves what it names where it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletionRefusal {
    /// The Keychain item a profile names is the live login's. `position` is the account whose
    /// profile names the item; `None` for an orphan entry.
    LiveLoginKeychain {
        var: &'static str,
        position: Option<u32>,
    },
    /// A path the live login lives at could not be resolved.
    LiveLoginUnresolved(GuardScope),
    /// The live login's files are inside what would be deleted.
    LiveLoginInside(GuardScope),
    /// `login`'s own check, before its browser opens: a path the live login lives at could not
    /// be resolved, so its cleanup could not be told apart from breaking it.
    LiveLoginUnresolvedForLogin,
    /// The Keychain item an orphan names belongs to a stored account.
    StoredAccountKeychain,
    /// A stored account's profile could not be resolved, so an orphan cannot be told apart.
    StoredAccountUnresolved,
}

impl fmt::Display for DeletionRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const LIVE: &str = "(tagteam never deletes the live login)";
        match self {
            Self::LiveLoginKeychain {
                var,
                position: Some(position),
            } => write!(
                f,
                "the Keychain item account {position}'s profile names is the live login's, since the environment ({var}, or the provider's override of it) names the same directory; nothing was deleted {LIVE}"
            ),
            Self::LiveLoginKeychain {
                var,
                position: None,
            } => write!(
                f,
                "the Keychain item it names is the live login's, since the environment ({var}, or the provider's override of it) names the same directory; it was left as it is, and so was the profile (a purge never deletes the live login)"
            ),
            Self::LiveLoginUnresolved(GuardScope::ProfileEntry) => write!(
                f,
                "a path the live login lives at could not be resolved, so it cannot be told whether deleting this profile entry would break it; nothing was deleted {LIVE}"
            ),
            Self::LiveLoginUnresolved(GuardScope::Purge) => write!(
                f,
                "a path the live login lives at could not be resolved, so it cannot be told whether this purge would delete it; nothing was deleted {LIVE}"
            ),
            Self::LiveLoginInside(GuardScope::ProfileEntry) => write!(
                f,
                "the live login's files are inside what this would delete, since the environment names it; nothing was deleted {LIVE}"
            ),
            Self::LiveLoginInside(GuardScope::Purge) => write!(
                f,
                "the live login's files are inside what this would delete, since the environment names them; nothing was deleted {LIVE}"
            ),
            Self::LiveLoginUnresolvedForLogin => write!(
                f,
                "a path the live login lives at could not be resolved, so `tagteam login` could not tell whether cleaning up after itself would break it; nothing was started {LIVE}"
            ),
            Self::StoredAccountKeychain => f.write_str(
                "the Keychain item it names belongs to a stored account, since this entry leads to that account's profile; it was left as it is, and so was the entry",
            ),
            Self::StoredAccountUnresolved => f.write_str(
                "a stored account's profile could not be resolved, so this entry cannot be told apart from it; it was left as it is",
            ),
        }
    }
}

/// Why a profile's must-share entry is split from the shared one (§12.2), which decides what
/// the user does about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitCause {
    /// A real file or directory in the profile.
    RealCopy,
    /// A link tagteam did not make, which resolves somewhere other than the shared entry.
    LinkElsewhere,
    /// tagteam's own link, which no longer resolves where the shared entry does while a session
    /// still runs in the profile: a join never changes the links a running session uses.
    StaleWhileRunning,
}

/// `ProfileSplit`'s message, by cause.
fn split_message(profile: &Path, shared: &Path, cause: SplitCause) -> String {
    let (profile, shared) = (profile.display(), shared.display());
    match cause {
        SplitCause::RealCopy => format!(
            "{profile} is a real copy where {shared} should be linked; merge the two by hand, then remove the copy"
        ),
        SplitCause::LinkElsewhere => format!(
            "{profile} links somewhere other than {shared}, where it should link; merge the two by hand, then remove the link"
        ),
        SplitCause::StaleWhileRunning => format!(
            "{profile} still links where {shared} used to be, and a session in the profile uses that link; end that session, then launch again"
        ),
    }
}

/// How to end `p`'s background supervisor that owns `profile` (§12.6, Appendix A.7), by the
/// profile path where tagteam found its supervisor lock. If the pid in the lock was reused by
/// an unrelated process, the supervisor is not running and only the lock is left, which the
/// agent's own advice has the user delete.
pub(crate) fn daemon_advice(p: &dyn Provider, profile: &Path) -> String {
    let mut out = "stop it".to_owned();
    if let Some(stop) = p.words().supervisor_stop {
        out.push_str(&format!(" with `{stop}`"));
        if let Some(var) = p.session_dir_var() {
            out.push_str(&format!(" run with {var} set to {}", quoted(profile)));
        }
    }
    if let Some(lock) = p.supervisor_lock(profile) {
        out.push_str(&format!(
            "; if nothing is running at that pid, delete {}",
            quoted(&lock)
        ));
    }
    out
}

/// `p`'s background supervisor as a sentence names it, article included.
pub(crate) fn supervisor_name(p: &dyn Provider) -> &'static str {
    p.words().supervisor.unwrap_or("a background supervisor")
}

/// What owns a profile that is session-owned (§12.5, §12.6): every live owner and every
/// unreadable input found, not the first. The one source of every user-facing text about
/// ownership (refusals, the auto-switch reason, warnings, doctor's `sessions.*` lines).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionOwner {
    /// A `tagteam run` session, or any live owner that is not a background daemon.
    pub session: bool,
    /// A background supervisor owns it, in this profile.
    pub daemon: Option<PathBuf>,
    /// Every input that could not be read.
    pub damaged: Vec<Damaged>,
    /// The agent's `display_name()`, for the supervisor lock's repair.
    pub app: &'static str,
    /// `supervisor_name(p)`.
    pub supervisor: &'static str,
    /// `daemon_advice(p, profile)` when `daemon` is set.
    pub stop: Option<String>,
}

impl SessionOwner {
    /// The owners and unreadable inputs `state` found, worded for `p`.
    pub fn of(state: &SessionState, p: &dyn Provider) -> Self {
        let named = Self {
            app: p.display_name(),
            supervisor: supervisor_name(p),
            ..Self::default()
        };
        match state {
            SessionState::Owned {
                profile,
                session,
                daemon,
                damaged,
            } => Self {
                session: *session,
                daemon: daemon.then(|| profile.clone()),
                damaged: damaged.clone(),
                stop: daemon.then(|| daemon_advice(p, profile)),
                ..named
            },
            SessionState::Unreadable { damaged, .. } => Self {
                damaged: damaged.clone(),
                ..named
            },
            _ => named,
        }
    }

    /// Whether anything live owns it, as opposed to nothing readable.
    fn live(&self) -> bool {
        self.session || self.daemon.is_some()
    }

    /// The unreadable inputs, each named by its quoted file and why: "'f' cannot be read (why)".
    pub fn damaged_list(&self) -> String {
        self.damaged
            .iter()
            .map(|d| format!("{} cannot be read ({})", quoted(&d.file), d.detail))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Who owns it, as a predicate: "is in use by a `tagteam run` session and by" the agent's
    /// supervisor, and "also" the unreadable inputs, or, with nothing live, that it "counts as
    /// in use because" of them.
    pub fn who(&self) -> String {
        let live = match (self.session, self.daemon.is_some()) {
            (true, true) => format!(
                "is in use by a `tagteam run` session and by {}",
                self.supervisor
            ),
            (true, false) => "is in use by a `tagteam run` session".to_owned(),
            (false, true) => format!("is in use by {}", self.supervisor),
            (false, false) => String::new(),
        };
        match (self.live(), self.damaged.is_empty()) {
            (true, true) => live,
            (true, false) => format!("{live}, and also {}", self.damaged_list()),
            (false, false) => format!("counts as in use because {}", self.damaged_list()),
            (false, true) => "is in use by a `tagteam run` session".to_owned(),
        }
    }

    /// What repairs each unreadable input, once each.
    pub fn repairs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for d in &self.damaged {
            let r = match d.kind {
                DamagedKind::SupervisorLock => format!(
                    "if nothing runs as {} for that profile, delete the lock",
                    self.app
                ),
                DamagedKind::Record => "repair or remove that record".to_owned(),
                DamagedKind::Profile | DamagedKind::Reservations | DamagedKind::RecordsDir => {
                    "make it readable again".to_owned()
                }
            };
            if !out.contains(&r) {
                out.push(r);
            }
        }
        out
    }

    /// What ends each owner, then what repairs each unreadable input.
    pub fn remedies(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.session || (!self.live() && self.damaged.is_empty()) {
            out.push("exit that session".to_owned());
        }
        if let Some(stop) = &self.stop {
            out.push(stop.clone());
        }
        out.extend(self.repairs());
        out
    }

    /// The whole sentence about `subject`: who owns it and what to do, then retry.
    pub fn reason(&self, subject: &str) -> String {
        format!(
            "{subject} {}; {}, then retry",
            self.who(),
            self.remedies().join("; ")
        )
    }
}

/// `OrphanSessionRunning`'s message.
fn orphan_message(profile: &Path, owner: &SessionOwner) -> String {
    owner.reason(&format!(
        "{} belongs to no stored account, but it",
        profile.display()
    ))
}

/// `SessionOwned`'s message: a running session, a daemon, or state that cannot be read.
fn session_owned_message(position: u32, label: &str, owner: &SessionOwner) -> String {
    owner.reason(&format!("position {position} ({label})"))
}

impl EngineError {
    /// Whether this is a refusal under `keychain.file_fallback = false`: the probe's, the
    /// write's, or a refused write whose restore failed too.
    pub fn is_fallback_refusal(&self) -> bool {
        match self {
            EngineError::KeychainFallbackRefused
            | EngineError::KeychainFallbackUnreadable { .. } => true,
            EngineError::Provider(ProviderError::FallbackRefused { .. }) => true,
            EngineError::Provider(ProviderError::RestoreFailed { cause, .. }) => {
                matches!(**cause, ProviderError::FallbackRefused { .. })
            }
            _ => false,
        }
    }

    /// Stable `error.type` for `--json` output (§14).
    pub fn kind(&self) -> &'static str {
        if let Some(e) = self.lock_error() {
            return lock_kind(e);
        }
        match self {
            EngineError::Store(_) => "store",
            EngineError::Provider(ProviderError::ConfigUnsplicable { .. }) => "config-unsplicable",
            EngineError::Provider(ProviderError::RestoreFailed { .. }) => "rollback-failed",
            EngineError::Provider(ProviderError::FallbackRefused { .. }) => {
                "keychain-fallback-refused"
            }
            EngineError::Provider(_) => "provider",
            // unreachable: `lock_error()` above reads every lock carrier
            EngineError::Lock(_) | EngineError::Settings(SettingsError::Lock(_)) => "lock",
            EngineError::Vault(_) => "vault",
            EngineError::Unreadable(_) => "unreadable",
            EngineError::UnreadableAccount { .. } => "unreadable",
            EngineError::UnknownProvider(_) => "unknown-provider",
            EngineError::InsideRunShell => "inside-run-shell",
            EngineError::RunShellUnreadable { .. } => "run-shell-unreadable",
            EngineError::NoLiveLogin { .. } => "no-live-login",
            EngineError::LiveApiKey => "live-api-key",
            EngineError::DegradedRead => "degraded-read",
            EngineError::KeychainFallbackRefused
            | EngineError::KeychainFallbackUnreadable { .. } => "keychain-fallback-refused",
            EngineError::OwnerMismatch { .. } => "owner-mismatch",
            EngineError::LiveMoved => "live-moved",
            EngineError::NeedsConfirmation { .. } => "needs-confirmation",
            EngineError::IdentityConflict { .. } => "identity-conflict",
            EngineError::NeedsRelogin { .. } => "relogin-required",
            EngineError::InvalidInput(_) => "invalid-input",
            EngineError::ProfileMarkerMissing { .. } | EngineError::OuterHomeUnknown { .. } => {
                "profile-marker-missing"
            }
            EngineError::NoStoredCredential(_) => "relogin-required",
            EngineError::UnmanagedLiveLogin { .. } => "unmanaged-account",
            EngineError::NoSuchAccount(_) => "no-such-account",
            EngineError::NoSuchDisplaced(_) => "no-such-displaced",
            EngineError::Ambiguous { .. } => "ambiguous-account",
            EngineError::InterruptedSwitch(_) => "interrupted-switch",
            EngineError::RecoveryBlocked { .. } | EngineError::RecoveryMoved { .. } => {
                "interrupted-switch"
            }
            EngineError::RescuePending { .. } => "rescue-pending",
            EngineError::RolledBack(_) => "rolled-back",
            EngineError::RollbackFailed { .. } => "rollback-failed",
            EngineError::ForeignLiveCredential { .. } => "foreign-credential",
            EngineError::SessionOwned { .. } => "session-owned",
            EngineError::ProfileConflict { .. } => "profile-conflict",
            EngineError::ProfileSplit { .. } => "profile-split",
            EngineError::LaunchCommandMissing { .. } => "launch-command-missing",
            EngineError::ApiKeyAccount { .. } => "api-key-account",
            EngineError::RequiresSession { .. } => "requires-session",
            EngineError::LoginOverridden { .. } => "login-overridden",
            EngineError::LoginInvalid { .. } => "login-invalid",
            EngineError::LoginDrifted { .. } => "login-drifted",
            EngineError::LoginUnknown { .. } => "login-unknown",
            EngineError::LaunchUnreachable { .. } | EngineError::ReservationHeld { .. } => {
                "launch-unreachable"
            }
            EngineError::TargetChanged { .. } => "target-changed",
            EngineError::Settings(
                SettingsError::UnknownKey(_)
                | SettingsError::NotPerProvider(_)
                | SettingsError::ProviderMismatch { .. }
                | SettingsError::Invalid { .. }
                | SettingsError::UnknownProvider { .. },
            ) => "invalid-input",
            EngineError::Settings(SettingsError::Corrupt { .. }) => "settings-unreadable",
            EngineError::Settings(SettingsError::Io(_)) => "io",
            EngineError::ReplacementUnreadable { .. } => "replacement-unreadable",
            EngineError::RescueUnlistable { .. } => "rescue-unreadable",
            EngineError::EngineRunning { .. } => "engine-running",
            EngineError::OrphanSessionRunning { .. } => "session-owned",
            EngineError::PurgeChanged => "purge-changed",
            EngineError::AccountBroken { .. } => "account-broken",
            EngineError::Transfer(e) => e.kind(),
            EngineError::Io(_) => "io",
            EngineError::DeletionRefused { .. } => "deletion-refused",
            EngineError::AtPath { source, .. } | EngineError::LoginCommitFailed { source, .. } => {
                source.kind()
            }
            EngineError::Interrupted(_) => "interrupted",
            EngineError::LoginCleanupFailed { .. } => "login-cleanup-failed",
            EngineError::LoginRunning { .. } => "login-running",
            EngineError::LoginUnsupported { .. } => "login-unsupported",
            EngineError::VaultUnwritable { .. } => "vault-unwritable",
            EngineError::ApiKeyLogin { .. } => "api-key-account",
            EngineError::LoginFailed { .. } => "login-failed",
            EngineError::LoginMismatch { .. } => "login-mismatch",
            EngineError::LoginOwnerMismatch { .. } => "owner-mismatch",
            EngineError::LoginUnverified { .. } => "login-unverified",
        }
    }

    /// The signal behind an interruption, whichever carrier holds it: `Interrupted`, or a lock
    /// failure's `LockError::Interrupted` (§14.1). `None` for every other error.
    pub fn signal(&self) -> Option<i32> {
        match self {
            EngineError::Interrupted(signal) => Some(*signal),
            EngineError::AtPath { source, .. } | EngineError::LoginCommitFailed { source, .. } => {
                source.signal()
            }
            _ => self.lock_error().and_then(LockError::signal),
        }
    }

    /// The lock failure behind this error, whichever carrier holds it: `Lock`,
    /// `Provider(ProviderError::Lock)` or `Settings(SettingsError::Lock)` (review refactor
    /// §8.5). `kind()` and `signal()` both read it, so a carrier cannot be read one way by one
    /// and another by the other.
    fn lock_error(&self) -> Option<&LockError> {
        match self {
            EngineError::Lock(e)
            | EngineError::Provider(ProviderError::Lock(e))
            | EngineError::Settings(SettingsError::Lock(e)) => Some(e),
            _ => None,
        }
    }

    /// Why a login stored nothing, without the "nothing was stored" a login refusal's own text
    /// adds, so a failed cleanup's text says it once (login spec §3.7); any other error's text.
    pub(crate) fn refusal_reason(&self) -> String {
        match self {
            EngineError::LoginFailed { why } => format!("the login did not complete: {why}"),
            EngineError::LoginMismatch {
                got,
                expected,
                browser,
            } => format!(
                "the browser logged in as {got}, not {expected}{}",
                browser
                    .as_deref()
                    .map_or_else(String::new, |b| format!(", with the browser command `{b}`"))
            ),
            EngineError::LoginOwnerMismatch { expected, found } => {
                format!("the new login's credential belongs to {found}, not {expected}")
            }
            EngineError::LoginUnverified { label } => {
                format!("could not verify that the new login belongs to {label}")
            }
            other => other.to_string(),
        }
    }

    /// `self` behind the path it concerns: the text gains "<path>: ", the kind and signal stay.
    pub(crate) fn at_path(self, path: &Path) -> EngineError {
        EngineError::AtPath {
            path: path.to_path_buf(),
            source: Box::new(self),
        }
    }
}

/// A lock failure's kind, whichever lock it was: the settings lock's (`SettingsError::Lock`)
/// reads exactly as an engine lock's (Decision 4).
fn lock_kind(e: &LockError) -> &'static str {
    match e {
        LockError::Timeout(_) => "lock-timeout",
        LockError::Interrupted { .. } => "interrupted",
        LockError::Compromised(_) | LockError::Io(_) => "lock",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fallback_refusal_is_the_probe_the_write_or_a_write_whose_restore_failed() {
        let refused = || ProviderError::FallbackRefused { item: "x".into() };
        assert!(EngineError::KeychainFallbackRefused.is_fallback_refusal());
        assert!(EngineError::KeychainFallbackUnreadable { path: "c".into() }.is_fallback_refusal());
        assert!(EngineError::Provider(refused()).is_fallback_refusal());
        assert!(
            EngineError::Provider(ProviderError::RestoreFailed {
                cause: Box::new(refused()),
                restore: Box::new(ProviderError::Invalid("b".into())),
            })
            .is_fallback_refusal()
        );
        assert!(
            !EngineError::Provider(ProviderError::RestoreFailed {
                cause: Box::new(ProviderError::Invalid("a".into())),
                restore: Box::new(refused()),
            })
            .is_fallback_refusal()
        );
        assert!(!EngineError::Provider(ProviderError::Invalid("a".into())).is_fallback_refusal());
    }

    /// Pins every variant's `kind()` string: it's part of `--json`'s stable contract (§14), so
    /// a change here is a breaking change, not a refactor.
    #[test]
    fn kind_is_pinned_for_every_variant() {
        let cases: Vec<(EngineError, &str)> = vec![
            (EngineError::Store(StoreError::NoSuchAccount), "store"),
            (
                EngineError::Provider(ProviderError::ConfigUnsplicable {
                    path: PathBuf::from("x"),
                    remedy: "r",
                }),
                "config-unsplicable",
            ),
            (
                EngineError::Provider(ProviderError::Lock(LockError::Timeout(
                    PathBuf::from("x").into(),
                ))),
                "lock-timeout",
            ),
            (
                EngineError::Provider(ProviderError::RestoreFailed {
                    cause: Box::new(ProviderError::Invalid("a".into())),
                    restore: Box::new(ProviderError::Invalid("b".into())),
                }),
                "rollback-failed",
            ),
            (
                EngineError::Provider(ProviderError::FallbackRefused { item: "x".into() }),
                "keychain-fallback-refused",
            ),
            (
                EngineError::Provider(ProviderError::Invalid("x".into())),
                "provider",
            ),
            (
                EngineError::Lock(LockError::Timeout(PathBuf::from("x").into())),
                "lock-timeout",
            ),
            (
                EngineError::Lock(LockError::Compromised(PathBuf::from("x"))),
                "lock",
            ),
            (
                EngineError::Provider(ProviderError::Lock(LockError::Compromised(PathBuf::from(
                    "x",
                )))),
                "lock",
            ),
            (
                EngineError::Provider(ProviderError::Lock(LockError::Io(io::Error::other("x")))),
                "lock",
            ),
            (EngineError::Vault(VaultError::Verify), "vault"),
            (
                EngineError::Unreadable(ReadError::new("k", "d")),
                "unreadable",
            ),
            (
                EngineError::UnreadableAccount {
                    position: 1,
                    label: "a".into(),
                    source: ReadError::new("k", "d"),
                },
                "unreadable",
            ),
            (EngineError::UnknownProvider("p".into()), "unknown-provider"),
            (EngineError::InsideRunShell, "inside-run-shell"),
            (
                EngineError::RunShellUnreadable {
                    marker: PathBuf::from("x"),
                    detail: "d".into(),
                },
                "run-shell-unreadable",
            ),
            (
                EngineError::NoLiveLogin { launch: "claude" },
                "no-live-login",
            ),
            (EngineError::LiveApiKey, "live-api-key"),
            (EngineError::DegradedRead, "degraded-read"),
            (
                EngineError::KeychainFallbackRefused,
                "keychain-fallback-refused",
            ),
            (
                EngineError::KeychainFallbackUnreadable { path: "c".into() },
                "keychain-fallback-refused",
            ),
            (
                EngineError::OwnerMismatch {
                    expected: "a".into(),
                    found: "b".into(),
                },
                "owner-mismatch",
            ),
            (EngineError::LiveMoved, "live-moved"),
            (
                EngineError::NeedsConfirmation {
                    position: 1,
                    occupant: "a".into(),
                    id: AccountId::from_string("a"),
                },
                "needs-confirmation",
            ),
            (
                EngineError::IdentityConflict { label: "a".into() },
                "identity-conflict",
            ),
            (
                EngineError::NeedsRelogin {
                    position: 1,
                    label: "a@b.co".into(),
                    remedy: "run `tagteam login 1`".into(),
                },
                "relogin-required",
            ),
            (EngineError::InvalidInput("x".into()), "invalid-input"),
            (
                EngineError::ProfileMarkerMissing {
                    path: PathBuf::from("x"),
                },
                "profile-marker-missing",
            ),
            (
                EngineError::OuterHomeUnknown {
                    marker: PathBuf::from("x"),
                },
                "profile-marker-missing",
            ),
            (
                EngineError::NoStoredCredential("x".into()),
                "relogin-required",
            ),
            (
                EngineError::UnmanagedLiveLogin { app: "Claude Code" },
                "unmanaged-account",
            ),
            (EngineError::NoSuchAccount("x".into()), "no-such-account"),
            (
                EngineError::NoSuchDisplaced("x".into()),
                "no-such-displaced",
            ),
            (
                EngineError::Ambiguous {
                    input: "x".into(),
                    candidates: vec!["a".into()],
                },
                "ambiguous-account",
            ),
            (
                EngineError::InterruptedSwitch("p".into()),
                "interrupted-switch",
            ),
            (
                EngineError::RecoveryBlocked {
                    provider: "p".into(),
                    app: "a",
                    lock: PathBuf::from("x"),
                },
                "interrupted-switch",
            ),
            (
                EngineError::RecoveryMoved {
                    provider: "p".into(),
                    app: "a",
                },
                "interrupted-switch",
            ),
            (
                EngineError::RescuePending {
                    position: 1,
                    label: "a".into(),
                    detail: "d".into(),
                },
                "rescue-pending",
            ),
            (EngineError::RolledBack("x".into()), "rolled-back"),
            (
                EngineError::RollbackFailed {
                    cause: "a".into(),
                    failed: "b".into(),
                },
                "rollback-failed",
            ),
            (
                EngineError::ForeignLiveCredential { position: 1 },
                "foreign-credential",
            ),
            (
                EngineError::SessionOwned {
                    position: 1,
                    label: "a".into(),
                    owner: Box::default(),
                },
                "session-owned",
            ),
            (
                EngineError::SessionOwned {
                    position: 1,
                    label: "a".into(),
                    owner: Box::new(SessionOwner {
                        damaged: vec![Damaged {
                            kind: DamagedKind::Record,
                            file: PathBuf::from("/p/sessions/7.json"),
                            detail: "not JSON".into(),
                        }],
                        ..SessionOwner::default()
                    }),
                },
                "session-owned",
            ),
            (
                EngineError::ProfileConflict {
                    position: 1,
                    label: "a".into(),
                    remedy: "run `tagteam login 1` to resolve it".into(),
                },
                "profile-conflict",
            ),
            (
                EngineError::ProfileSplit {
                    profile: PathBuf::from("p"),
                    shared: PathBuf::from("s"),
                    cause: SplitCause::RealCopy,
                },
                "profile-split",
            ),
            (
                EngineError::ProfileSplit {
                    profile: PathBuf::from("p"),
                    shared: PathBuf::from("s"),
                    cause: SplitCause::LinkElsewhere,
                },
                "profile-split",
            ),
            (
                EngineError::ProfileSplit {
                    profile: PathBuf::from("p"),
                    shared: PathBuf::from("s"),
                    cause: SplitCause::StaleWhileRunning,
                },
                "profile-split",
            ),
            (
                EngineError::LaunchCommandMissing {
                    command: "claude".into(),
                },
                "launch-command-missing",
            ),
            (
                EngineError::ApiKeyAccount { position: 1 },
                "api-key-account",
            ),
            (
                EngineError::RequiresSession { why: "w".into() },
                "requires-session",
            ),
            (
                EngineError::LoginOverridden {
                    position: 1,
                    method: "api_key_helper".into(),
                    key_source: Some("apiKeyHelper".into()),
                },
                "login-overridden",
            ),
            (
                EngineError::LoginInvalid {
                    position: 1,
                    detail: "d".into(),
                },
                "login-invalid",
            ),
            (
                EngineError::LoginDrifted {
                    position: 1,
                    reported: "/x".into(),
                },
                "login-drifted",
            ),
            (
                EngineError::LoginUnknown {
                    position: 1,
                    detail: "d".into(),
                },
                "login-unknown",
            ),
            (
                EngineError::LaunchUnreachable { detail: "d".into() },
                "launch-unreachable",
            ),
            (
                EngineError::ReservationHeld { detail: "d".into() },
                "launch-unreachable",
            ),
            (
                EngineError::TargetChanged { why: "w".into() },
                "target-changed",
            ),
            (
                EngineError::Settings(SettingsError::UnknownKey("x".into())),
                "invalid-input",
            ),
            (
                EngineError::Settings(SettingsError::NotPerProvider("ui.color".into())),
                "invalid-input",
            ),
            (
                EngineError::Settings(SettingsError::ProviderMismatch {
                    prefix: "a".into(),
                    flag: "b".into(),
                }),
                "invalid-input",
            ),
            (
                EngineError::Settings(SettingsError::Invalid {
                    key: "k".into(),
                    reason: "must be x".into(),
                }),
                "invalid-input",
            ),
            (
                EngineError::Settings(SettingsError::UnknownProvider {
                    id: "p".into(),
                    known: vec!["claude-code".into()],
                }),
                "invalid-input",
            ),
            (
                EngineError::Settings(SettingsError::Corrupt {
                    path: PathBuf::from("x"),
                    detail: "d".into(),
                }),
                "settings-unreadable",
            ),
            (
                EngineError::Settings(SettingsError::Lock(LockError::Timeout(
                    PathBuf::from("x").into(),
                ))),
                "lock-timeout",
            ),
            (
                EngineError::Settings(SettingsError::Lock(LockError::Compromised(PathBuf::from(
                    "x",
                )))),
                "lock",
            ),
            (
                EngineError::Settings(SettingsError::Io(io::Error::other("x"))),
                "io",
            ),
            (
                EngineError::ReplacementUnreadable {
                    position: 1,
                    label: "a".into(),
                },
                "replacement-unreadable",
            ),
            (
                EngineError::RescueUnlistable {
                    path: PathBuf::from("r"),
                    detail: "d".into(),
                },
                "rescue-unreadable",
            ),
            (
                EngineError::EngineRunning {
                    provider: "p".into(),
                    pid: Some(7),
                },
                "engine-running",
            ),
            (
                EngineError::OrphanSessionRunning {
                    profile: PathBuf::from("s"),
                    owner: Box::default(),
                },
                "session-owned",
            ),
            (EngineError::PurgeChanged, "purge-changed"),
            (
                EngineError::AccountBroken {
                    position: 1,
                    reason: "r".into(),
                },
                "account-broken",
            ),
            (
                EngineError::Transfer(TransferError::NeedsPassphrase),
                "needs-passphrase",
            ),
            (EngineError::Io(io::Error::other("x")), "io"),
            (
                EngineError::Provider(ProviderError::Lock(LockError::Interrupted {
                    path: PathBuf::from("x"),
                    signal: 2,
                })),
                "interrupted",
            ),
            (
                EngineError::Lock(LockError::Interrupted {
                    path: PathBuf::from("x"),
                    signal: 15,
                }),
                "interrupted",
            ),
            (EngineError::Interrupted(1), "interrupted"),
            (
                EngineError::LoginCleanupFailed {
                    dir: PathBuf::from("x"),
                    said: "nothing was stored".into(),
                    detail: "d".into(),
                    left: "l".into(),
                },
                "login-cleanup-failed",
            ),
            (
                EngineError::LoginRunning {
                    dir: PathBuf::from("x"),
                },
                "login-running",
            ),
            (
                EngineError::LoginUnsupported {
                    app: "App",
                    flag: String::new(),
                },
                "login-unsupported",
            ),
            (
                EngineError::VaultUnwritable {
                    position: 1,
                    label: "a".into(),
                },
                "vault-unwritable",
            ),
            (EngineError::ApiKeyLogin { position: 1 }, "api-key-account"),
            (EngineError::LoginFailed { why: "w".into() }, "login-failed"),
            (
                EngineError::LoginMismatch {
                    got: "c@x.co".into(),
                    expected: "a@x.co".into(),
                    browser: None,
                },
                "login-mismatch",
            ),
            (
                EngineError::LoginOwnerMismatch {
                    expected: "a".into(),
                    found: "b".into(),
                },
                "owner-mismatch",
            ),
            (
                EngineError::LoginUnverified { label: "a".into() },
                "login-unverified",
            ),
            (
                EngineError::LoginCommitFailed {
                    said: "the login was stored".into(),
                    source: Box::new(EngineError::Vault(VaultError::Verify)),
                },
                "vault",
            ),
        ];
        let refusals = [
            DeletionRefusal::LiveLoginKeychain {
                var: "CLAUDE_CONFIG_DIR",
                position: Some(2),
            },
            DeletionRefusal::LiveLoginKeychain {
                var: "CLAUDE_CONFIG_DIR",
                position: None,
            },
            DeletionRefusal::LiveLoginUnresolved(GuardScope::ProfileEntry),
            DeletionRefusal::LiveLoginUnresolved(GuardScope::Purge),
            DeletionRefusal::LiveLoginInside(GuardScope::ProfileEntry),
            DeletionRefusal::LiveLoginInside(GuardScope::Purge),
            DeletionRefusal::LiveLoginUnresolvedForLogin,
            DeletionRefusal::StoredAccountKeychain,
            DeletionRefusal::StoredAccountUnresolved,
        ];
        let mut cases = cases;
        for why in refusals {
            cases.push((EngineError::DeletionRefused { why }, "deletion-refused"));
        }
        // A path in front changes nothing about what went wrong (review refactor D-3).
        let at = |source: EngineError| EngineError::AtPath {
            path: PathBuf::from("/data/displaced"),
            source: Box::new(source),
        };
        cases.push((
            at(EngineError::DeletionRefused {
                why: DeletionRefusal::StoredAccountKeychain,
            }),
            "deletion-refused",
        ));
        cases.push((at(EngineError::Io(io::Error::other("x"))), "io"));
        cases.push((at(EngineError::Store(StoreError::NoSuchAccount)), "store"));
        for (err, want) in cases {
            assert_eq!(err.kind(), want, "{err:?}");
        }
    }

    #[test]
    fn an_interrupted_settings_lock_wait_is_an_interruption() {
        // §14.1: the settings lock's wait is a cancellation point like any other, so its
        // interruption carries the signal the CLI exits with.
        let e = EngineError::Settings(SettingsError::Lock(LockError::Interrupted {
            path: PathBuf::from("locks/config.lock"),
            signal: 2,
        }));
        assert_eq!(e.signal(), Some(2));
        assert_eq!(e.kind(), "interrupted");
    }

    /// Review refactor §8.5 and Decision 4: a lock failure reads the same whichever error carries
    /// it (the settings lock's too), kind and signal alike.
    #[test]
    fn a_lock_failure_reads_alike_whichever_carrier_holds_it() {
        let failures = || {
            vec![
                LockError::Timeout(PathBuf::from("x").into()),
                LockError::Compromised(PathBuf::from("x")),
                LockError::Io(io::Error::other("x")),
                LockError::Interrupted {
                    path: PathBuf::from("x"),
                    signal: 2,
                },
            ]
        };
        for ((a, b), c) in failures().into_iter().zip(failures()).zip(failures()) {
            let engine = EngineError::Lock(a);
            let provider = EngineError::Provider(ProviderError::Lock(b));
            let settings = EngineError::Settings(SettingsError::Lock(c));
            assert_eq!(engine.kind(), provider.kind());
            assert_eq!(engine.kind(), settings.kind());
            assert_eq!(engine.signal(), provider.signal());
            assert_eq!(engine.signal(), settings.signal());
        }
    }

    #[test]
    fn signal_reads_every_carrier_of_an_interruption() {
        let lock = |signal| LockError::Interrupted {
            path: PathBuf::from("x"),
            signal,
        };
        assert_eq!(EngineError::Interrupted(2).signal(), Some(2));
        assert_eq!(EngineError::Lock(lock(15)).signal(), Some(15));
        assert_eq!(
            EngineError::Provider(ProviderError::Lock(lock(1))).signal(),
            Some(1)
        );
        assert_eq!(
            EngineError::Lock(LockError::Timeout(PathBuf::from("x").into())).signal(),
            None
        );
        assert_eq!(
            EngineError::Provider(ProviderError::Lock(LockError::Compromised(PathBuf::from(
                "x"
            ))))
            .signal(),
            None
        );
        assert_eq!(EngineError::LiveMoved.signal(), None);
        assert_eq!(
            EngineError::AtPath {
                path: PathBuf::from("x"),
                source: Box::new(EngineError::Interrupted(2)),
            }
            .signal(),
            Some(2)
        );
        assert_eq!(
            EngineError::LoginCommitFailed {
                said: "the login may have been stored".into(),
                source: Box::new(EngineError::Interrupted(2)),
            }
            .signal(),
            Some(2)
        );
    }

    /// Each refusal reads exactly as the `Io` text it replaced did, at every site (review
    /// refactor D-3).
    #[test]
    fn every_deletion_refusal_keeps_its_text() {
        let live = |position| DeletionRefusal::LiveLoginKeychain {
            var: "CLAUDE_CONFIG_DIR",
            position,
        };
        let cases = [
            (
                live(Some(2)),
                "the Keychain item account 2's profile names is the live login's, since the environment (CLAUDE_CONFIG_DIR, or the provider's override of it) names the same directory; nothing was deleted (tagteam never deletes the live login)",
            ),
            (
                live(None),
                "the Keychain item it names is the live login's, since the environment (CLAUDE_CONFIG_DIR, or the provider's override of it) names the same directory; it was left as it is, and so was the profile (a purge never deletes the live login)",
            ),
            (
                DeletionRefusal::LiveLoginUnresolved(GuardScope::ProfileEntry),
                "a path the live login lives at could not be resolved, so it cannot be told whether deleting this profile entry would break it; nothing was deleted (tagteam never deletes the live login)",
            ),
            (
                DeletionRefusal::LiveLoginUnresolved(GuardScope::Purge),
                "a path the live login lives at could not be resolved, so it cannot be told whether this purge would delete it; nothing was deleted (tagteam never deletes the live login)",
            ),
            (
                DeletionRefusal::LiveLoginInside(GuardScope::ProfileEntry),
                "the live login's files are inside what this would delete, since the environment names it; nothing was deleted (tagteam never deletes the live login)",
            ),
            (
                DeletionRefusal::LiveLoginInside(GuardScope::Purge),
                "the live login's files are inside what this would delete, since the environment names them; nothing was deleted (tagteam never deletes the live login)",
            ),
            (
                DeletionRefusal::LiveLoginUnresolvedForLogin,
                "a path the live login lives at could not be resolved, so `tagteam login` could not tell whether cleaning up after itself would break it; nothing was started (tagteam never deletes the live login)",
            ),
            (
                DeletionRefusal::StoredAccountKeychain,
                "the Keychain item it names belongs to a stored account, since this entry leads to that account's profile; it was left as it is, and so was the entry",
            ),
            (
                DeletionRefusal::StoredAccountUnresolved,
                "a stored account's profile could not be resolved, so this entry cannot be told apart from it; it was left as it is",
            ),
        ];
        for (why, text) in cases {
            assert_eq!(why.to_string(), text);
            assert_eq!(EngineError::DeletionRefused { why }.to_string(), text);
        }
        let at = EngineError::DeletionRefused {
            why: DeletionRefusal::StoredAccountUnresolved,
        }
        .at_path(Path::new("/data/sessions/x"));
        assert_eq!(
            at.to_string(),
            "/data/sessions/x: a stored account's profile could not be resolved, so this entry cannot be told apart from it; it was left as it is"
        );
        assert_eq!(
            EngineError::ProfileMarkerMissing {
                path: PathBuf::from("/data/sessions/x")
            }
            .to_string(),
            "/data/sessions/x has no profile marker"
        );
        assert_eq!(
            EngineError::OuterHomeUnknown {
                marker: PathBuf::from("/data/sessions/x/.marker")
            }
            .to_string(),
            "/data/sessions/x/.marker is missing, so the profile's outer home is unknown"
        );
        assert_eq!(
            EngineError::UnmanagedLiveLogin { app: "Claude Code" }.to_string(),
            "the live login is not managed by tagteam; only Claude Code refreshes it"
        );
    }

    #[test]
    fn the_account_and_vault_refusals_read_as_their_sentences() {
        assert_eq!(
            EngineError::NeedsRelogin {
                position: 2,
                label: "a@x.co".into(),
                remedy: "run `tagteam login`".into(),
            }
            .to_string(),
            "a@x.co (position 2) needs a new login: its stored refresh token can no longer be used; run `tagteam login`"
        );
        assert_eq!(
            EngineError::RescuePending {
                position: 3,
                label: "b@x.co".into(),
                detail: "the vault is read-only".into(),
            }
            .to_string(),
            "b@x.co (position 3) has a refreshed token that is not in the vault yet: the vault is read-only; retry once the vault can be written"
        );
        assert_eq!(
            EngineError::NoSuchDisplaced("d-1".into()).to_string(),
            "no displaced credential matches \"d-1\"; `tagteam displaced` lists them"
        );
        assert_eq!(
            EngineError::NoSuchAccount("ghost".into()).to_string(),
            "no account matches \"ghost\""
        );
        assert_eq!(
            EngineError::AccountBroken {
                position: 4,
                reason: "its credential is dead".into(),
            }
            .to_string(),
            "position 4 cannot be exported: its credential is dead"
        );
        assert_eq!(
            EngineError::RecoveryBlocked {
                provider: "claude-code".into(),
                app: "Claude Code",
                lock: PathBuf::from("/p/refresh.lock"),
            }
            .to_string(),
            "an interrupted switch for claude-code could not be recovered yet: timed out waiting for the lock /p/refresh.lock; retry once Claude Code is idle"
        );
        assert_eq!(
            EngineError::RecoveryMoved {
                provider: "claude-code".into(),
                app: "Claude Code",
            }
            .to_string(),
            "an interrupted switch for claude-code could not be recovered yet: Claude Code changed its credential while it was being recovered; retry to settle it"
        );
        assert_eq!(
            EngineError::AtPath {
                path: PathBuf::from("/data/displaced"),
                source: Box::new(EngineError::DeletionRefused {
                    why: DeletionRefusal::LiveLoginInside(GuardScope::ProfileEntry),
                }),
            }
            .to_string(),
            "/data/displaced: the live login's files are inside what this would delete, since the environment names it; nothing was deleted (tagteam never deletes the live login)"
        );
    }

    #[test]
    fn the_daemon_advice_runs_the_stop_command_with_the_profile_only_when_there_is_one() {
        let cc = tagteam_cc::ClaudeCode::new(
            std::sync::Arc::new(tagteam_provider::FakeKeychain::new()),
            tagteam_provider::Platform::MacOs,
        );
        assert_eq!(
            daemon_advice(&cc, Path::new("/p")),
            "stop it with `claude daemon stop --any` run with CLAUDE_CONFIG_DIR set to '/p'; if nothing is running at that pid, delete '/p/daemon.lock'"
        );
        let fake = tagteam_fake::FakeAgent::new();
        let advice = daemon_advice(&fake, Path::new("/p"));
        assert!(advice.starts_with("stop it; if nothing is running at that pid, delete '"));
        assert!(!advice.contains("run with"), "{advice}");
    }

    #[test]
    fn the_ownership_texts_name_the_provider_s_supervisor_and_launch_command() {
        let cc = tagteam_cc::ClaudeCode::new(
            std::sync::Arc::new(tagteam_provider::FakeKeychain::new()),
            tagteam_provider::Platform::MacOs,
        );
        let state = SessionState::Owned {
            profile: PathBuf::from("/p"),
            session: true,
            daemon: true,
            damaged: vec![Damaged {
                kind: DamagedKind::SupervisorLock,
                file: PathBuf::from("/p/daemon.lock"),
                detail: "torn".into(),
            }],
        };
        let (supervisor, stop) = (
            cc.words().supervisor.unwrap(),
            cc.words().supervisor_stop.unwrap(),
        );
        assert_eq!(
            SessionOwner::of(&state, &cc).reason("position 1 (a@x.co)"),
            format!(
                "position 1 (a@x.co) is in use by a `tagteam run` session and by {supervisor}, and also '/p/daemon.lock' cannot be read (torn); exit that session; stop it with `{stop}` run with CLAUDE_CONFIG_DIR set to '/p'; if nothing is running at that pid, delete '/p/daemon.lock'; if nothing runs as Claude Code for that profile, delete the lock, then retry"
            )
        );
        let daemon_only = SessionState::Owned {
            profile: PathBuf::from("/p"),
            session: false,
            daemon: true,
            damaged: vec![],
        };
        assert_eq!(
            SessionOwner::of(&daemon_only, &cc).who(),
            format!("is in use by {supervisor}")
        );
        assert_eq!(
            EngineError::NoLiveLogin { launch: "claude" }.to_string(),
            "there is no live login to add; log in with `claude` first"
        );
    }
}
