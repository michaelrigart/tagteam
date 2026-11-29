//! A login directory (login spec §3.3, §3.7): `<data_dir>/login/<name>/`, held by its `lock`,
//! checked without following anything under `login/`, and the one cleanup that deletes what a
//! login left.

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read as _};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use tagteam_core::ProviderId;
use tagteam_provider::atomic::write_atomic_private;
use tagteam_provider::profile::{ProfileMarker, canonical_profile_path};
use tagteam_provider::{
    Env, FlockGuard, ItemName, LockProbe, MutationGuard, Provider, Read, ReadError, probe_lock,
};

use crate::engine::Engine;
use crate::error::EngineError;
use crate::fsutil::{FileId, absent};
use crate::hooks;
use crate::login::browser::BrowserCommand;

const LOCK: &str = "lock";
const RECORD: &str = "record";
const HOME: &str = "home";
const OPEN_URL: &str = "open-url";
const NAME_TRIES: usize = 16;
const RECORD_FORMAT: &str = "tagteam-login";
const RECORD_VERSION: i64 = 1;

/// Why a cleanup stops when `verify` fails.
const MOVED: &str = "it was moved or replaced";

/// `<data_dir>/login` (login spec §3.3), whether or not it exists.
pub fn login_root(env: &Env) -> PathBuf {
    env.data_dir().join("login")
}

/// What `login/` is, read without following it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LoginRoot {
    Absent,
    Real(PathBuf),
    /// A link or anything else that is no directory: what it is, as a sentence.
    NotADirectory(String),
}

/// `login/` checked without following it: an `Err` only when it could not be looked at, so what
/// it is is not known; a link or a file is `NotADirectory`, and nothing in it is read.
pub(crate) fn login_root_state(env: &Env) -> Result<LoginRoot, EngineError> {
    let root = login_root(env);
    classify_root(root.clone(), fs::symlink_metadata(&root)).map_err(|e| at(&root, e).into())
}

fn classify_root(root: PathBuf, lstat: io::Result<fs::Metadata>) -> io::Result<LoginRoot> {
    match lstat {
        Ok(meta) if meta.is_dir() => Ok(LoginRoot::Real(root)),
        Ok(meta) => Ok(LoginRoot::NotADirectory(format!(
            "{} is {}, not a directory",
            root.display(),
            what(&meta)
        ))),
        Err(e) if absent(&e) => Ok(LoginRoot::Absent),
        Err(e) => Err(e),
    }
}

/// `login/` checked without following it: `None` when absent, the path when it is a real
/// directory; a link or anything else, or one that could not be looked at, is
/// `EngineError::Io` naming it, and nothing in it is read.
pub(crate) fn real_login_root(env: &Env) -> Result<Option<PathBuf>, EngineError> {
    match login_root_state(env)? {
        LoginRoot::Absent => Ok(None),
        LoginRoot::Real(root) => Ok(Some(root)),
        LoginRoot::NotADirectory(why) => Err(io::Error::other(why).into()),
    }
}

/// What `meta`, read without following, says the entry is.
fn what(meta: &fs::Metadata) -> &'static str {
    let t = meta.file_type();
    if t.is_symlink() {
        "a link"
    } else if t.is_dir() {
        "a directory"
    } else if t.is_file() {
        "a regular file"
    } else {
        "a special file"
    }
}

/// `e`, naming `path`.
fn at(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// A login directory's `record` (login spec §3.3). Never a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRecord {
    pub provider: ProviderId,
    pub spelling: String,
    pub items: Vec<ItemName>,
}

impl LoginRecord {
    /// `Absent` when there is none; `Unreadable` for anything but a regular file holding the format.
    pub fn read(dir: &Path) -> Read<LoginRecord> {
        let path = dir.join(RECORD);
        let unreadable =
            |detail: String| Read::Unreadable(ReadError::new(path.display().to_string(), detail));
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() => {
                return unreadable(format!("it is {}, not a regular file", what(&meta)));
            }
            Ok(_) => {}
            Err(e) if absent(&e) => return Read::Absent,
            Err(e) => return unreadable(e.to_string()),
        }
        let bytes = match read_regular(&path) {
            Ok(bytes) => bytes,
            Err(e) => return unreadable(e.to_string()),
        };
        let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
            return unreadable("it is not JSON".into());
        };
        match Self::parse(&v) {
            Ok(record) => Read::Present(record),
            Err(detail) => unreadable(detail.into()),
        }
    }

    /// Writes `record` in `dir`, 0600.
    pub(crate) fn write(&self, dir: &Path) -> io::Result<()> {
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|i| json!({"service": i.service, "account": i.account}))
            .collect();
        let bytes = serde_json::to_vec(&json!({
            "format": RECORD_FORMAT,
            "version": RECORD_VERSION,
            "provider": self.provider.as_str(),
            "spelling": self.spelling,
            "items": items,
        }))?;
        write_atomic_private(&dir.join(RECORD), &bytes, 0o600)
    }

    fn parse(v: &Value) -> Result<LoginRecord, &'static str> {
        if v["format"].as_str() != Some(RECORD_FORMAT)
            || v["version"].as_i64() != Some(RECORD_VERSION)
        {
            return Err("it is not a version 1 tagteam login record");
        }
        let provider = v["provider"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("it names no provider")?;
        let spelling = v["spelling"]
            .as_str()
            .filter(|s| s.starts_with('/') && !s.contains('\0'))
            .ok_or("its spelling is not an absolute path")?;
        let items = v["items"]
            .as_array()
            .ok_or("it lists no items")?
            .iter()
            .map(
                |item| match (item["service"].as_str(), item["account"].as_str()) {
                    (Some(service), Some(account)) if !service.is_empty() => Ok(ItemName {
                        service: service.to_owned(),
                        account: account.to_owned(),
                    }),
                    _ => Err("an item it lists has no service or account"),
                },
            )
            .collect::<Result<_, _>>()?;
        Ok(LoginRecord {
            provider: ProviderId::new(provider),
            spelling: spelling.to_owned(),
            items,
        })
    }
}

/// `path`'s bytes, opened without following a link or waiting for a FIFO's writer, and read
/// only when what was opened is a regular file.
fn read_regular(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("it is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// An entry of `login/`, by `symlink_metadata` before anything opens: never followed, and
/// nothing but a regular file is ever opened, so a FIFO never blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryState {
    NotADirectory,
    BadLock,
    Held,
    Free,
}

pub(crate) fn inspect_entry(entry: &Path) -> io::Result<EntryState> {
    if !fs::symlink_metadata(entry)?.is_dir() {
        return Ok(EntryState::NotADirectory);
    }
    let lock = entry.join(LOCK);
    match fs::symlink_metadata(&lock) {
        Ok(meta) if !meta.is_file() => return Ok(EntryState::BadLock),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(EntryState::Free),
        Err(e) => return Err(e),
    }
    Ok(match probe_lock(&lock)? {
        LockProbe::Held => EntryState::Held,
        LockProbe::Free | LockProbe::Missing => EntryState::Free,
    })
}

/// Every entry of `root`, which `real_login_root` found to be a real directory, sorted: only
/// the listing, nothing in an entry is opened.
pub(crate) fn login_entries(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut entries = fs::read_dir(root)?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    entries.sort();
    Ok(entries)
}

/// A login directory whose `lock` this process holds, fixed when it was taken.
#[derive(Debug)]
pub struct HeldDir {
    path: PathBuf,
    dir: FileId,
    home: Option<FileId>,
    lock: FlockGuard,
    record: Option<LoginRecord>,
    owned: bool,
}

impl HeldDir {
    /// `path` held by `lock`, fixed as it is now: a real directory, and its `home`, when there
    /// is one, a real directory too. Otherwise why it is not.
    fn fix(path: &Path, lock: FlockGuard, owned: bool) -> Result<HeldDir, String> {
        let meta =
            fs::symlink_metadata(path).map_err(|e| format!("it cannot be looked at: {e}"))?;
        if !meta.is_dir() {
            return Err(format!("it is {}, not a directory", what(&meta)));
        }
        let home = match fs::symlink_metadata(path.join(HOME)) {
            Ok(home) if home.is_dir() => Some(FileId::of(&home)),
            Ok(home) => return Err(format!("its `home` is {}, not a directory", what(&home))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("its `home` cannot be looked at: {e}")),
        };
        Ok(HeldDir {
            path: path.to_path_buf(),
            dir: FileId::of(&meta),
            home,
            lock,
            record: None,
            owned,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn home(&self) -> PathBuf {
        self.path.join(HOME)
    }

    pub fn record(&self) -> Option<&LoginRecord> {
        self.record.as_ref()
    }

    pub fn lock_fd(&self) -> RawFd {
        self.lock.fd()
    }

    /// `real_login_root(env)` is still `Some(this directory's parent)`, so `login/` itself is
    /// a real directory and no link (checked first, before anything under it is resolved);
    /// then the directory and its `lock` file (against the held file) are still the ones fixed
    /// when it was taken, by `FileId`, neither a link; so is `home` while one is recorded
    /// (cleanup's removal of `home` clears it).
    pub(crate) fn verify(&self, env: &Env) -> bool {
        match real_login_root(env) {
            Ok(Some(root)) if self.path.parent() == Some(root.as_path()) => {}
            _ => return false,
        }
        let Ok(held) = self.lock.file().metadata() else {
            return false;
        };
        let dir_is = |path: &Path, id: FileId| {
            fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && FileId::of(&m) == id)
        };
        dir_is(&self.path, self.dir)
            && fs::symlink_metadata(self.path.join(LOCK))
                .is_ok_and(|m| m.is_file() && FileId::of(&m) == FileId::of(&held))
            && self.home.is_none_or(|id| dir_is(&self.home(), id))
    }
}

/// A cleanup that stopped, as the cleanup recorded it at the step that stopped it: the path,
/// why (a fixed phrase and that step's error), whether the directory at `dir` was still this
/// login's (`verify` passed), whether its `home` is still there (until step 5 removes it),
/// and each recorded item's state. Every message about it is built from these fields alone
/// (`Unclean::left`), never from what is found afterwards.
#[derive(Debug)]
pub(crate) struct Unclean {
    pub(crate) dir: PathBuf,
    pub(crate) detail: String,
    pub(crate) dir_ours: bool,
    pub(crate) home_left: bool,
    pub(crate) items: Vec<(ItemName, ItemState)>,
}

/// What the cleanup did to one recorded item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemState {
    /// Its delete was verified: the existence probe found it absent.
    Deleted,
    /// No delete was tried (the cleanup stopped before step 5, or at an earlier item).
    NotDeleted,
    /// A delete was tried and the probe did not find it absent (still there, or unreadable).
    Unconfirmed,
}

impl Unclean {
    /// What remains, in words, each phrase from one field (`{…}` lists the items in that
    /// state; a phrase whose list is empty is left out):
    /// - `dir_ours`: "it is kept"; `home_left`: ", with its `home`, which may hold the login's
    ///   credential file", else ", its `home` removed"; `NotDeleted`: ", with the Keychain
    ///   items it names, not deleted ({…})"; `Unconfirmed`: ", and Keychain items whose
    ///   deletion could not be confirmed ({…})"; `Deleted`: ", its Keychain items ({…})
    ///   deleted"; then ", and the next `tagteam login` or `tagteam purge` tries again, saying
    ///   what stops it" (a directory still under `login/` is what the sweep reaches);
    /// - not `dir_ours`: "it is no longer this login's directory, so no cleanup reaches its
    ///   `home`, which may hold the login's credential file where the directory went";
    ///   `Deleted`: "; its Keychain items ({…}) were deleted"; `NotDeleted`: "; its Keychain
    ///   items ({…}) were not deleted"; `Unconfirmed`: "; the deletion of ({…}) could not be
    ///   confirmed".
    pub(crate) fn left(&self) -> String {
        let listed = |state: ItemState| {
            let names: Vec<String> = self
                .items
                .iter()
                .filter(|(_, s)| *s == state)
                .map(|(item, _)| format!("{} for {}", item.service, item.account))
                .collect();
            (!names.is_empty()).then(|| names.join(", "))
        };
        let mut out = String::new();
        if self.dir_ours {
            out.push_str("it is kept");
            out.push_str(if self.home_left {
                ", with its `home`, which may hold the login's credential file"
            } else {
                ", its `home` removed"
            });
            if let Some(l) = listed(ItemState::NotDeleted) {
                out.push_str(&format!(
                    ", with the Keychain items it names, not deleted ({l})"
                ));
            }
            if let Some(l) = listed(ItemState::Unconfirmed) {
                out.push_str(&format!(
                    ", and Keychain items whose deletion could not be confirmed ({l})"
                ));
            }
            if let Some(l) = listed(ItemState::Deleted) {
                out.push_str(&format!(", its Keychain items ({l}) deleted"));
            }
            out.push_str(
                ", and the next `tagteam login` or `tagteam purge` tries again, saying what stops it",
            );
        } else {
            out.push_str(
                "it is no longer this login's directory, so no cleanup reaches its `home`, which may hold the login's credential file where the directory went",
            );
            if let Some(l) = listed(ItemState::Deleted) {
                out.push_str(&format!("; its Keychain items ({l}) were deleted"));
            }
            if let Some(l) = listed(ItemState::NotDeleted) {
                out.push_str(&format!("; its Keychain items ({l}) were not deleted"));
            }
            if let Some(l) = listed(ItemState::Unconfirmed) {
                out.push_str(&format!("; the deletion of ({l}) could not be confirmed"));
            }
        }
        out
    }

    /// `LoginCleanupFailed` for this stopped cleanup of a login that ended as `end`: the one
    /// place a failed cleanup's error says whether the login was stored (login spec §3.7).
    pub(crate) fn failed(self, end: LoginEnd) -> EngineError {
        EngineError::LoginCleanupFailed {
            said: match end {
                LoginEnd::Stored => "the login was stored".to_owned(),
                LoginEnd::NotStored(why) => format!("nothing was stored ({why})"),
                LoginEnd::MaybeStored(why) => format!("the login may have been stored ({why})"),
            },
            left: self.left(),
            detail: self.detail,
            dir: self.dir,
        }
    }
}

/// What `take_leftover` found: a leftover now held, a login still running, or an entry left as
/// it is, and why.
pub(crate) enum Taken {
    Ours(HeldDir),
    Running,
    Left(String),
}

/// What became of one entry of `login/` (`Engine::clean_leftover`): its login still running,
/// cleaned up, or left as it is, naming `dir` and saying why in `said`.
pub(crate) enum Leftover {
    Running,
    Cleaned,
    Stopped { dir: PathBuf, said: String },
}

/// What a cleanup has done so far, for the `Unclean` that stops it.
struct Done {
    dir: PathBuf,
    home_left: bool,
    items: Vec<(ItemName, ItemState)>,
}

impl Done {
    /// A cleanup of `dir` that has done nothing yet.
    fn of(dir: &HeldDir) -> Done {
        Done {
            dir: dir.path.clone(),
            home_left: dir.home.is_some(),
            items: dir
                .record
                .iter()
                .flat_map(|r| &r.items)
                .map(|item| (item.clone(), ItemState::NotDeleted))
                .collect(),
        }
    }

    fn stop(self, detail: impl Into<String>, dir_ours: bool) -> Unclean {
        Unclean {
            dir: self.dir,
            detail: detail.into(),
            dir_ours,
            home_left: self.home_left,
            items: self.items,
        }
    }

    /// Step 5's deletes: each item in turn, `Deleted` when its delete is verified; the first
    /// that is not is `Unconfirmed`, and the cleanup stops there.
    fn delete_recorded(&mut self, p: &dyn Provider) -> Result<(), String> {
        for (item, state) in &mut self.items {
            if let Err(e) = p.delete_items(std::slice::from_ref(item)) {
                *state = ItemState::Unconfirmed;
                return Err(format!(
                    "a Keychain item it names could not be deleted: {e}"
                ));
            }
            *state = ItemState::Deleted;
        }
        Ok(())
    }
}

/// Whether `item` is one of `guarded`'s, by its service whatever its account: a service is a
/// hash of the spelling, and the account the `USER` it was named under, which may have changed
/// since a profile was made.
fn is_guarded(guarded: &BTreeSet<ItemName>, item: &ItemName) -> bool {
    guarded.iter().any(|g| g.service == item.service)
}

/// Removes `path` as what it is, never through a link; one that is not there is done.
fn remove_entry(path: &Path) -> io::Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Unlinks `path`; one that is not there is done.
fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

impl Engine {
    /// An entry of `login/` as a leftover, under the mutation guard: `inspect_entry`, its lock
    /// by `try_lock` (which makes the file an interrupted set-up never made), then its
    /// `record`. `Held` is `Running`.
    pub(crate) fn take_leftover(&self, entry: &Path, _guard: &MutationGuard) -> Taken {
        match inspect_entry(entry) {
            Ok(EntryState::Free) => {}
            Ok(EntryState::Held) => return Taken::Running,
            Ok(EntryState::NotADirectory) => {
                return Taken::Left("it is not a directory, and no link is followed".into());
            }
            Ok(EntryState::BadLock) => {
                return Taken::Left("its `lock` is not a regular file".into());
            }
            Err(e) => return Taken::Left(format!("it cannot be looked at: {e}")),
        }
        let lock = match FlockGuard::try_lock(&entry.join(LOCK)) {
            Ok(Some(lock)) => lock,
            Ok(None) => return Taken::Running,
            Err(e) => return Taken::Left(format!("its `lock` cannot be taken: {e}")),
        };
        let mut dir = match HeldDir::fix(entry, lock, false) {
            Ok(dir) => dir,
            Err(why) => return Taken::Left(why),
        };
        if !dir.verify(&self.env) {
            return Taken::Left("it changed while it was taken".into());
        }
        match LoginRecord::read(entry) {
            Read::Present(record) => dir.record = Some(record),
            Read::Absent => {}
            Read::Unreadable(e) => {
                return Taken::Left(format!("its `record` cannot be read: {}", e.detail));
            }
        }
        Taken::Ours(dir)
    }

    /// Login spec §3.7, the one cleanup, every step under `_guard`: in order, and a check that
    /// does not pass deletes nothing.
    /// 1. `verify`. A leftover that fails it is left. A directory this process set up that
    ///    fails it is never read: when the record it holds in memory passes checks 2 and 3,
    ///    its items are deleted, and nothing else is. With `login/` itself no real directory,
    ///    check 3 cannot list the other logins' claims, so nothing is deleted; with `login/`
    ///    gone entirely, no other login can claim anything, so the items are deleted.
    /// 2. The record names only what its provider would for its spelling and its one account.
    /// 3. No recorded item is guarded (by service, whatever the account), or claimed by another
    ///    login whose lock is held.
    /// 4. `refuse_live_files_at` for every registered provider.
    /// 5. Each recorded item; then `home`, then every other child but `record` and `lock`.
    /// 6. `record`, `lock` and the directory.
    pub(crate) fn clean_login_dir(
        &self,
        mut dir: HeldDir,
        _guard: &MutationGuard,
    ) -> Result<(), Unclean> {
        let mut done = Done::of(&dir);
        if !dir.verify(&self.env) {
            let (true, Some(record)) = (dir.owned, &dir.record) else {
                return Err(done.stop(MOVED, false));
            };
            let deleted = self
                .may_delete(record, &dir.path)
                .and_then(|p| done.delete_recorded(p.as_ref()));
            return Err(match deleted {
                Ok(()) => done.stop(MOVED, false),
                Err(why) => done.stop(format!("{MOVED}; {why}"), false),
            });
        }
        let p = match &dir.record {
            None => None,
            Some(record) => match self.may_delete(record, &dir.path) {
                Ok(p) => Some(p),
                Err(why) => return Err(done.stop(why, true)),
            },
        };
        for live in self.registry.all() {
            if let Err(e) = self.refuse_live_files_at(live.as_ref(), &dir.path) {
                return Err(done.stop(e.to_string(), true));
            }
        }
        if let Some(p) = p
            && let Err(why) = done.delete_recorded(p.as_ref())
        {
            return Err(done.stop(why, true));
        }
        if !dir.verify(&self.env) {
            return Err(done.stop(MOVED, false));
        }
        if dir.home.is_some() {
            if let Err(e) = remove_entry(&dir.home()) {
                return Err(done.stop(format!("its `home` could not be removed: {e}"), true));
            }
            dir.home = None;
            done.home_left = false;
        }
        if !dir.verify(&self.env) {
            return Err(done.stop(MOVED, false));
        }
        let children =
            match fs::read_dir(&dir.path).and_then(Iterator::collect::<io::Result<Vec<_>>>) {
                Ok(children) => children,
                Err(e) => return Err(done.stop(format!("it could not be listed: {e}"), true)),
            };
        for child in children {
            let name = child.file_name();
            if name == RECORD || name == LOCK {
                continue;
            }
            if let Err(e) = remove_entry(&child.path()) {
                let name = name.to_string_lossy();
                return Err(done.stop(format!("`{name}` in it could not be removed: {e}"), true));
            }
        }
        if let Err(e) = hooks::point(self, "login-credential-gone") {
            return Err(done.stop(e.to_string(), true));
        }
        if !dir.verify(&self.env) {
            return Err(done.stop(MOVED, false));
        }
        for name in [RECORD, LOCK] {
            if let Err(e) = remove_file(&dir.path.join(name)) {
                return Err(done.stop(format!("its `{name}` could not be removed: {e}"), true));
            }
        }
        if let Err(e) = fs::remove_dir(&dir.path) {
            return Err(done.stop(format!("it could not be removed: {e}"), true));
        }
        Ok(())
    }

    /// Checks 2 and 3 of `clean_login_dir`: the provider whose items `record` names, when they
    /// may be deleted, else why not.
    fn may_delete(&self, record: &LoginRecord, dir: &Path) -> Result<Arc<dyn Provider>, String> {
        let p = self
            .provider(&record.provider)
            .map_err(|_| "its `record` names a provider this build does not register".to_owned())?;
        let named = match record.items.first() {
            None => p.home_items(&self.env, &record.spelling),
            Some(first) if record.items.iter().all(|i| i.account == first.account) => {
                let mut env = self.env.clone();
                env.user = Some(first.account.clone());
                p.home_items(&env, &record.spelling)
            }
            Some(_) => Vec::new(),
        };
        if record.items != named {
            return Err(
                "its `record` names Keychain items its provider does not name for its spelling"
                    .into(),
            );
        }
        if record.items.is_empty() {
            return Ok(p);
        }
        let guarded = self.guarded_items().map_err(|e| {
            format!("the Keychain items no login may delete could not be listed: {e}")
        })?;
        if record.items.iter().any(|item| is_guarded(&guarded, item)) {
            return Err(
                "its `record` names a Keychain item of a live login or a session profile".into(),
            );
        }
        let claims = self.login_claims(dir).map_err(|e| {
            format!("the Keychain items other logins name could not be listed: {e}")
        })?;
        if claims
            .iter()
            .any(|(item, held)| *held && record.items.contains(item))
        {
            return Err("a login that is running names the same Keychain items".into());
        }
        Ok(p)
    }

    /// Login spec §3.7: every entry of `login/` taken and cleaned up, under the guard this
    /// takes. One warning per entry left; a `login/` that is not a real directory is one.
    pub fn sweep_login_dirs(&self) -> Result<Vec<String>, EngineError> {
        let guard = self.acquire_guard(MutationGuard::TIMEOUT)?;
        Ok(self.sweep_login_dirs_under(&guard))
    }

    /// `sweep_login_dirs` under a guard the caller holds.
    pub(crate) fn sweep_login_dirs_under(&self, guard: &MutationGuard) -> Vec<String> {
        let root = match real_login_root(&self.env) {
            Ok(Some(root)) => root,
            Ok(None) => return Vec::new(),
            Err(e) => {
                tracing::warn!(
                    "tagteam's login directories are not in a real directory; none was cleaned up"
                );
                return vec![format!(
                    "{e}, so no directory `tagteam login` left was cleaned up"
                )];
            }
        };
        let entries = match login_entries(&root) {
            Ok(entries) => entries,
            Err(e) => {
                tracing::warn!("tagteam's login directories could not be listed");
                return vec![format!(
                    "{}: tagteam's login directories could not be listed ({e}), so none was cleaned up",
                    root.display()
                )];
            }
        };
        let mut warnings = Vec::new();
        for entry in entries {
            match self.clean_leftover(&entry, guard) {
                Leftover::Running | Leftover::Cleaned => {}
                Leftover::Stopped { dir, said } => {
                    warnings.push(format!("{}: {said}", dir.display()));
                }
            }
        }
        warnings
    }

    /// One entry of `login/` taken and cleaned up, under `guard`: the step the sweep and a full
    /// purge share.
    pub(crate) fn clean_leftover(&self, entry: &Path, guard: &MutationGuard) -> Leftover {
        let stopped = |dir: PathBuf, said: String| {
            tracing::warn!("a directory a login left could not be cleaned up");
            Leftover::Stopped { dir, said }
        };
        match self.take_leftover(entry, guard) {
            Taken::Running => Leftover::Running,
            Taken::Left(why) => stopped(
                entry.to_path_buf(),
                format!(
                    "a directory `tagteam login` left could not be cleaned up ({why}); it is left as it is"
                ),
            ),
            Taken::Ours(dir) => match self.clean_login_dir(dir, guard) {
                Ok(()) => {
                    tracing::info!("removed a directory a login left");
                    Leftover::Cleaned
                }
                Err(unclean) => {
                    let said = format!(
                        "a directory `tagteam login` left could not be cleaned up ({}); {}",
                        unclean.detail,
                        unclean.left()
                    );
                    stopped(unclean.dir, said)
                }
            },
        }
    }

    /// The items no login may take or delete: each registered provider's live store
    /// (`identity_surface(env)`'s `credential_items` and `owned_items`), and every entry of
    /// `sessions/`, stored or orphaned, by its marker's `config_dir` when it reads and by its
    /// canonical path, through each provider with sessions' `home_items`. A `sessions/` entry
    /// whose path cannot be resolved, for any cause but a missing target, fails closed
    /// (`EngineError::Io` naming it).
    pub(crate) fn guarded_items(&self) -> Result<BTreeSet<ItemName>, EngineError> {
        let mut items = BTreeSet::new();
        for p in self.registry.all() {
            let surface = p.identity_surface(&self.env);
            for (service, account) in surface
                .credential_items
                .into_iter()
                .chain(surface.owned_items)
            {
                items.insert(ItemName { service, account });
            }
        }
        let with_sessions: Vec<&Arc<dyn Provider>> = self
            .registry
            .all()
            .iter()
            .filter(|p| p.capabilities().sessions)
            .collect();
        let sessions = self.env.data_dir().join("sessions");
        let listing = match fs::read_dir(&sessions) {
            Ok(listing) => listing,
            Err(e) if absent(&e) => return Ok(items),
            Err(e) => return Err(at(&sessions, e).into()),
        };
        for entry in listing {
            let profile = entry.map_err(|e| at(&sessions, e))?.path();
            if let Read::Present(marker) = ProfileMarker::read(&profile) {
                for p in &with_sessions {
                    items.extend(p.home_items(&self.env, &marker.config_dir));
                }
            }
            match canonical_profile_path(&profile) {
                Ok(canonical) => {
                    for p in &with_sessions {
                        items.extend(p.home_items(&self.env, &p.profile_spelling(&canonical)));
                    }
                }
                Err(e) if absent(&e) => {}
                Err(e) => return Err(at(&profile, e).into()),
            }
        }
        Ok(items)
    }

    /// Every other entry of `login/`'s recorded items, each with whether its lock is held,
    /// listed through `real_login_root` and `inspect_entry` (a root that is no real directory
    /// is `EngineError::Io`; an entry that is no real directory, or no longer there, claims
    /// nothing). A held entry whose `record` cannot be read fails closed.
    pub(crate) fn login_claims(&self, except: &Path) -> Result<Vec<(ItemName, bool)>, EngineError> {
        let Some(root) = real_login_root(&self.env)? else {
            return Ok(Vec::new());
        };
        let mut claims = Vec::new();
        for entry in fs::read_dir(&root).map_err(|e| at(&root, e))? {
            let entry = entry.map_err(|e| at(&root, e))?.path();
            if entry == except {
                continue;
            }
            let held = match inspect_entry(&entry) {
                Ok(EntryState::NotADirectory) => continue,
                Ok(EntryState::Held) => true,
                Ok(EntryState::BadLock | EntryState::Free) => false,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(at(&entry, e).into()),
            };
            match LoginRecord::read(&entry) {
                Read::Present(record) => claims.extend(record.items.into_iter().map(|i| (i, held))),
                Read::Unreadable(e) if held => {
                    return Err(io::Error::other(format!(
                        "{}: the `record` of a login that is running cannot be read: {}",
                        entry.display(),
                        e.detail
                    ))
                    .into());
                }
                Read::Absent | Read::Unreadable(_) => {}
            }
        }
        Ok(claims)
    }
}

/// How the login a cleanup follows ended, for its error: what `finish_login` read, or a set-up
/// that never started one, never assumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginEnd {
    Stored,
    NotStored(String),
    MaybeStored(String),
}

/// A login directory set up and held, and the launcher in it when a browser command applies.
#[derive(Debug)]
pub struct SetUp {
    pub dir: HeldDir,
    pub launcher: Option<PathBuf>,
}

/// What a candidate directory turned out to be.
enum Filled {
    /// Another login's or a profile's Keychain items are under its name.
    Taken,
    Ready(Option<PathBuf>),
}

/// `open-url` (login spec §3.3): `exec`s `command`'s words single-quoted, `"$1"` last. The words
/// are bytes: the program's path need not be UTF-8.
fn launcher_script(command: &BrowserCommand) -> Vec<u8> {
    let words = std::iter::once(command.program.as_os_str().as_bytes())
        .chain(command.args.iter().map(|a| a.as_bytes()));
    let mut script = b"#!/bin/sh\nexec".to_vec();
    for word in words {
        script.extend_from_slice(b" '");
        for &byte in word {
            if byte == b'\'' {
                script.extend_from_slice(b"'\\''");
            } else {
                script.push(byte);
            }
        }
        script.push(b'\'');
    }
    script.extend_from_slice(b" \"$1\"\n");
    script
}

impl Engine {
    /// Login spec §3.3 step 2, under one short hold of the mutation guard. The sweep's
    /// warnings are pushed onto `warnings` as it makes them, so they survive an error after it.
    /// Until it returns `SetUp` it owns its candidate: an error before the candidate's lock is
    /// held removes the empty directory, and from the lock on every error is returned only
    /// after the candidate's cleanup; a cleanup that stops is `LoginCleanupFailed`, saying why
    /// the candidate was cleaned up.
    pub fn set_up_login_dir(
        &self,
        p: &dyn Provider,
        browser: Option<&BrowserCommand>,
        warnings: &mut Vec<String>,
    ) -> Result<SetUp, EngineError> {
        let guard = self.acquire_guard(MutationGuard::TIMEOUT)?;
        let root = match real_login_root(&self.env)? {
            Some(root) => root,
            None => {
                let root = login_root(&self.env);
                DirBuilder::new()
                    .mode(0o700)
                    .create(&root)
                    .map_err(|e| at(&root, e))?;
                root
            }
        };
        warnings.extend(self.sweep_login_dirs_under(&guard));
        for _ in 0..NAME_TRIES {
            let path = root.join(self.login_name());
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(at(&path, e).into()),
            }
            let mut dir = self.hold_candidate(&path).inspect_err(|_| {
                let _ = fs::remove_dir(&path);
            })?;
            match self.fill_candidate(p, browser, &mut dir) {
                Ok(Filled::Ready(launcher)) => return Ok(SetUp { dir, launcher }),
                Ok(Filled::Taken) => self.clean_login_dir(dir, &guard).map_err(|u| {
                    u.failed(LoginEnd::NotStored(
                        "its name's Keychain items were taken".into(),
                    ))
                })?,
                Err(e) => {
                    return Err(match self.clean_login_dir(dir, &guard) {
                        Ok(()) => e,
                        Err(u) => u.failed(LoginEnd::NotStored(e.refusal_reason())),
                    });
                }
            }
        }
        Err(io::Error::other(format!(
            "no login directory name with new Keychain items in {NAME_TRIES} tries"
        ))
        .into())
    }

    /// The next name to try: a queued one under test-hooks, else 16 random lowercase hex digits.
    fn login_name(&self) -> String {
        #[cfg(feature = "test-hooks")]
        if let Some(name) = self.login_names.lock().unwrap().pop_front() {
            return name;
        }
        format!("{:016x}", fastrand::u64(..))
    }

    /// The directory just made at `path`, its `lock` taken.
    fn hold_candidate(&self, path: &Path) -> Result<HeldDir, EngineError> {
        hooks::point(self, "login-dir-made")?;
        let lock = FlockGuard::try_lock(&path.join(LOCK))
            .map_err(|e| at(path, e))?
            .ok_or_else(|| io::Error::other(format!("{}: its `lock` is held", path.display())))?;
        Ok(HeldDir::fix(path, lock, true)
            .map_err(|why| io::Error::other(format!("{}: {why}", path.display())))?)
    }

    /// Makes `dir`'s `home`, checks the name's Keychain items are new, and writes `record` and
    /// the launcher.
    fn fill_candidate(
        &self,
        p: &dyn Provider,
        browser: Option<&BrowserCommand>,
        dir: &mut HeldDir,
    ) -> Result<Filled, EngineError> {
        let home = dir.home();
        DirBuilder::new()
            .mode(0o700)
            .create(&home)
            .map_err(|e| at(&home, e))?;
        let home_meta = fs::symlink_metadata(&home).map_err(|e| at(&home, e))?;
        dir.home = Some(FileId::of(&home_meta));
        let spelling = p.profile_spelling(&fs::canonicalize(&home).map_err(|e| at(&home, e))?);
        if !fs::symlink_metadata(&spelling).is_ok_and(|m| FileId::of(&m) == FileId::of(&home_meta))
        {
            return Err(EngineError::InvalidInput(format!(
                "{} cannot be exported as itself, so it cannot be a login's config directory",
                home.display()
            )));
        }
        let items = p.home_items(&self.env, &spelling);
        if !items.is_empty() {
            let guarded = self.guarded_items()?;
            let claims = self.login_claims(&dir.path)?;
            if items.iter().any(|item| {
                is_guarded(&guarded, item) || claims.iter().any(|(c, _)| c.service == item.service)
            }) {
                return Ok(Filled::Taken);
            }
            match p.items_exist(&items) {
                Read::Present(true) => return Ok(Filled::Taken),
                Read::Present(false) | Read::Absent => {}
                Read::Unreadable(e) => return Err(EngineError::Unreadable(e)),
            }
        }
        let record = LoginRecord {
            provider: p.id(),
            spelling,
            items,
        };
        record
            .write(&dir.path)
            .map_err(|e| at(&dir.path.join(RECORD), e))?;
        dir.record = Some(record);
        hooks::point(self, "login-recorded")?;
        let launcher = browser
            .map(|command| {
                let path = dir.path.join(OPEN_URL);
                write_atomic_private(&path, &launcher_script(command), 0o700)
                    .map(|()| path.clone())
                    .map_err(|e| at(&path, e))
            })
            .transpose()?;
        Ok(Filled::Ready(launcher))
    }

    /// Login spec §3.7 for a directory this process set up: `clean_login_dir` under a guard it
    /// takes, an `Unclean` becoming `LoginCleanupFailed`. A guard that cannot be taken (a
    /// timeout, or a signal that arrives while it waits) deletes nothing, and the next sweep
    /// cleans the directory up. A signal already pending is taken before the wait, so only a
    /// new one ends it, and requested again after the cleanup unless a new one arrived.
    pub fn clean_up_login_dir(&self, dir: HeldDir, end: LoginEnd) -> Result<(), EngineError> {
        let pending = self.env.cancel.take();
        let cleaned = match self.acquire_guard(MutationGuard::TIMEOUT) {
            Ok(guard) => self.clean_login_dir(dir, &guard),
            Err(e) => Err(Done::of(&dir).stop(e.to_string(), true)),
        };
        if let Some(signal) = pending {
            self.env.cancel.restore(signal);
        }
        cleaned.map_err(|unclean| unclean.failed(end))
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn login_root_is_told_apart_from_what_could_not_be_looked_at() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("dir");
        let file = tmp.path().join("file");
        let link = tmp.path().join("link");
        fs::create_dir(&dir).unwrap();
        fs::write(&file, b"").unwrap();
        symlink(&dir, &link).unwrap();
        let state = |path: &Path| classify_root(path.to_path_buf(), fs::symlink_metadata(path));

        assert_eq!(state(&dir).unwrap(), LoginRoot::Real(dir.clone()));
        assert_eq!(state(&tmp.path().join("none")).unwrap(), LoginRoot::Absent);
        for path in [&file, &link] {
            assert!(matches!(
                state(path).unwrap(),
                LoginRoot::NotADirectory(why) if why.contains("not a directory")
            ));
        }
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::TimedOut] {
            let err = classify_root(dir.clone(), Err(io::Error::from(kind))).unwrap_err();
            assert_eq!(err.kind(), kind);
        }
    }
}
