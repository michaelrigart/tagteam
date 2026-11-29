use std::fs;
use std::io;
use std::path::Path;

use serde_json::{Value, json};
use tagteam_core::validate::{is_valid_email, normalize_alias};
use tagteam_core::{AccountId, IdentityKey, ProviderId};
use tagteam_provider::profile::{ProfileMarker, canonical_profile_path, profile_path};
use tagteam_provider::{Credential, Identity, Provenance, Provider, Read};

use crate::account_lock::AccountLock;
use crate::engine::{Engine, GuardRequest, Reconcile};
use crate::error::{DeletionRefusal, EngineError, GuardScope};
use crate::event::EventKind;
use crate::fsutil::{FileId, absent};
use crate::live_guard::{LiveGuardError, live_files, refuse_inside};
use crate::rescue::RescueUnlisted;
use crate::store::{AccountRow, EventRow, LoginMeta, NewAccount, Store, StoreError};

pub struct AddOptions {
    pub provider: ProviderId,
    pub position: Option<u32>,
    pub alias: Option<String>,
    pub yes: bool,
}

pub struct AddTokenOptions {
    pub provider: ProviderId,
    pub token: String,
    pub position: Option<u32>,
    pub email: Option<String>,
    pub alias: Option<String>,
    pub yes: bool,
}

#[derive(Debug)]
pub struct AddOutcome {
    pub account: AccountRow,
    pub created: bool,
    pub notices: Vec<String>,
}

pub(crate) fn alias_arg(alias: Option<&str>) -> Result<Option<String>, EngineError> {
    alias
        .map(normalize_alias)
        .transpose()
        .map_err(|e| EngineError::InvalidInput(e.to_string()))
}

/// A move or add target must be within 1..=max(99, max(position)) (§6.1 Positions).
pub(crate) fn check_position(position: u32, max_existing: u32) -> Result<(), EngineError> {
    let limit = max_existing.max(99);
    if position == 0 || position > limit {
        return Err(EngineError::InvalidInput(format!(
            "positions run from 1 to {limit}"
        )));
    }
    Ok(())
}

/// Uuid first, org corroborating (§10.1 guard 2). Only meaningful once the caller has
/// already established that `a` (typically an oracle's answer) is itself resolved: §7.6
/// makes an identity with no non-empty `account_uuid` carry no attribution signal at all,
/// so that gate is applied by the caller before this is ever invoked (never inside it,
/// since `identity_key` lookups elsewhere pass a self-reported identity here as `b`, whose
/// own uuid may legitimately be unbackfilled yet).
pub(crate) fn same_owner(a: &Identity, b: &Identity) -> bool {
    match (&a.account_uuid, &b.account_uuid) {
        (Some(x), Some(y)) => x == y && a.org_uuid == b.org_uuid,
        _ => a.email == b.email && a.org_uuid == b.org_uuid,
    }
}

/// §7.6: an oracle answer counts as resolved only when its own `account_uuid` is a
/// non-empty string; without one it carries no attribution signal and is treated exactly
/// like no answer at all (the "could not verify" notice path), never compared by email.
pub(crate) fn oracle_resolved(owner: Option<Identity>) -> Option<Identity> {
    owner.filter(|o| o.account_uuid.as_deref().is_some_and(|u| !u.is_empty()))
}

/// The managed-key guard (§10.1 guard 1), with all three read states.
fn no_live_api_key(r: &Read<Vec<u8>>) -> Result<(), EngineError> {
    match r {
        Read::Present(_) => Err(EngineError::LiveApiKey),
        Read::Absent => Ok(()),
        Read::Unreadable(e) => Err(EngineError::Unreadable(e.clone())),
    }
}

fn live_fresh(p: &dyn Provider, r: Read<Credential>) -> Result<Credential, EngineError> {
    match r {
        Read::Present(c) if c.provenance() == Provenance::Degraded => {
            Err(EngineError::DegradedRead)
        }
        Read::Present(c) if c.is_empty() => Err(EngineError::NoLiveLogin {
            launch: p.launch_command(),
        }),
        Read::Present(c) => Ok(c),
        Read::Absent => Err(EngineError::NoLiveLogin {
            launch: p.launch_command(),
        }),
        Read::Unreadable(e) => Err(EngineError::Unreadable(e)),
    }
}

fn alias_taken(e: StoreError) -> EngineError {
    match e {
        StoreError::AliasTaken(a) => {
            EngineError::InvalidInput(format!("the alias {a:?} is already taken"))
        }
        other => other.into(),
    }
}

/// §10.2: a token kind whose provider names no default email must be given `--email`.
fn no_default_email(kind: &str) -> EngineError {
    EngineError::InvalidInput(format!(
        "a {kind} token has no default email address; pass --email"
    ))
}

/// `update_login`/`finish_replacement` COALESCE a new account_uuid over a known one, so a
/// stored uuid that a different incoming uuid would overwrite is refused instead. Called
/// both by `prepare`'s pre-lock fast path and again, post-lock, by `add_live`/`add_token`:
/// reconciling a pending replacement under the account lock can install a uuid the pre-lock
/// read never saw, so the pre-lock check alone is not enough.
pub(crate) fn check_identity_conflict(
    row: Option<&AccountRow>,
    claimed_uuid: Option<&str>,
    label: &str,
) -> Result<(), EngineError> {
    let Some(row) = row else {
        return Ok(());
    };
    if let (Some(old), Some(new)) = (row.account_uuid.as_deref(), claimed_uuid)
        && old != new
    {
        return Err(EngineError::IdentityConflict {
            label: label.to_owned(),
        });
    }
    Ok(())
}

/// The domain of the email `add-token` makes up for an account added without one (§10.2): no
/// login page can be filled in with it.
pub(crate) const PLACEHOLDER_DOMAIN: &str = "@token.local";

/// §10.2's default email, `<prefix>-<N>@token.local`, with N the position the token goes to,
/// or the next N no account holds when that identity is taken. A defaulted identity never
/// names an existing account, so a plain `add-token` never replaces one: only an explicit
/// `--email` does.
fn unused_token_identity(
    store: &Store,
    p: &dyn Provider,
    provider: &ProviderId,
    prefix: &str,
    position: u32,
) -> Result<Identity, EngineError> {
    let mut n = position;
    loop {
        let identity = p.token_identity(&format!("{prefix}-{n}{PLACEHOLDER_DOMAIN}"));
        let key = p.identity_key(&identity);
        if store
            .find_by_identity_key(provider, key.as_str())?
            .is_none()
        {
            return Ok(identity);
        }
        n += 1;
    }
}

/// What a login write will replace, decided before anything is mutated.
pub(crate) struct Prepared {
    pub(crate) existing: Option<AccountRow>,
    pub(crate) occupant: Option<AccountRow>,
    pub(crate) id: AccountId,
}

/// Where a login comes from: the evidence an explicit replacement records (§12.5), the event
/// the write records, and when a new account was first added.
#[derive(Clone, Copy)]
pub(crate) struct LoginSource {
    /// Taken from the live store (`add`): finishing the replacement records its new epoch as
    /// the activation epoch (§10.1).
    pub(crate) from_live: bool,
    /// The live identity names the account (§12.5 "A replacement records its own evidence").
    pub(crate) live_names_account: bool,
    /// The `events` row's kind: `add`, `import` (§13.3) or `login`.
    pub(crate) event: EventKind,
    /// A new account's `added_at`, epoch ms: an import keeps the file's (§13.3); `None` is now.
    pub(crate) added_at: Option<i64>,
    /// A new account the live identity names is recorded as superseding the live login, as a
    /// replacement records it (login spec §3.4); only `login` sets it.
    pub(crate) supersede_new: bool,
}

/// What `prepare` validates: the identity being added and where it should land.
pub(crate) struct AddRequest<'a> {
    pub(crate) identity: &'a Identity,
    pub(crate) claimed_uuid: Option<&'a str>,
    pub(crate) position: Option<u32>,
    pub(crate) alias: Option<&'a str>,
    pub(crate) yes: bool,
}

/// What `commit_login` writes: the login and where it should land.
pub(crate) struct LoginWrite<'a> {
    pub(crate) identity: &'a Identity,
    pub(crate) kind: &'a str,
    pub(crate) secret: &'a [u8],
    pub(crate) position: Option<u32>,
    pub(crate) alias: Option<&'a str>,
    pub(crate) source: LoginSource,
}

/// The Keychain item `remove_profile` names for a profile directory (see `Engine::profile_item`).
enum ProfileItem {
    /// The spelling its trusted marker records.
    Marker(String),
    /// No trusted marker (`why`): the spelling of the canonical path.
    Derived { spelling: String, why: &'static str },
    /// No trusted marker (`why`) and the path does not resolve: no item to name.
    Unresolved { why: &'static str, error: String },
}

impl ProfileItem {
    fn spelling(&self) -> Option<&str> {
        match self {
            Self::Marker(s) | Self::Derived { spelling: s, .. } => Some(s),
            Self::Unresolved { .. } => None,
        }
    }
}

/// What `remove_locked` does with a `rescue` path it cannot list (§6.3, §10.5 step 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnlistedRescues {
    /// `remove`, an `add` over an occupant, and a `--provider` purge: refuse, naming the path,
    /// rather than guess which entries were the account's.
    Refuse,
    /// A full purge: skip the account's rescue step. The purge deletes the whole path once
    /// every vault entry is gone.
    Skip,
}

/// Whether deleting a profile records the launches it holds in pending files (token report
/// spec §6.1, §13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingLaunches {
    /// Every deleter of a profile but a purge: the launches go to the store first, and a store
    /// that refuses them, or a pending directory that cannot be listed, stops the delete with
    /// the profile as it was.
    Record,
    /// A purge, which empties the token tables anyway: it forgets them, and a store that
    /// cannot take them never leaves an account unpurged.
    Forget,
}

impl Engine {
    pub(crate) fn event(
        &self,
        provider: &ProviderId,
        kind: EventKind,
        from: Option<&AccountId>,
        to: Option<&AccountId>,
        detail: Option<Value>,
    ) -> Result<(), EngineError> {
        self.store()?.insert_event(
            &self.event_row(provider, kind, from, to, detail),
            self.registered_id(provider).is_some(),
        )?;
        Ok(())
    }

    fn event_row(
        &self,
        provider: &ProviderId,
        kind: EventKind,
        from: Option<&AccountId>,
        to: Option<&AccountId>,
        detail: Option<Value>,
    ) -> EventRow {
        EventRow {
            at: self.now_ms(),
            provider: provider.clone(),
            kind,
            from_id: from.cloned(),
            to_id: to.cloned(),
            trigger: None,
            source: self.source(),
            detail,
        }
    }

    /// The last step of `remove_locked` and of purge's `remove_unregistered`: the row goes with
    /// its `remove` event, `{"label"}` its email, else its label (C-12), in one transaction, so
    /// no account is deleted without the name the timeline keeps for it (T4-27).
    pub(crate) fn delete_logged(&self, row: &AccountRow) -> Result<(), EngineError> {
        let label = row.display_email();
        self.store()?.delete_account_logged(
            &row.id,
            &self.event_row(
                &row.provider,
                EventKind::Remove,
                Some(&row.id),
                None,
                Some(json!({ "label": label })),
            ),
            self.registered_id(&row.provider).is_some(),
        )?;
        Ok(())
    }

    /// §10.3's order: the vault entries (strict), then the account's rescue files (§6.3: each
    /// holds a live refresh token, readable or not, and none is left behind), then the session
    /// profile (`remove_profile`), and last the row (which cascades). Before the vault goes, the
    /// pending launches of the session profile are recorded in the store (token report spec
    /// §13), except in a purge. The vault goes first, so
    /// no generation older than a rescue or a rotated profile can outlive it: an account
    /// without a vault credential is never switched to, refreshed or launched. Anything that
    /// fails stops before the row goes, so the account stays listed and the remove can be run
    /// again; every delete treats an absent item as done. The caller holds the mutation lock and
    /// this account's lock, and has run `refuse_destroying` on it. The live login is never
    /// touched. A pending replacement is reconciled first (§6.2), but one that cannot be
    /// installed does not stop it: the account goes either way (§12.5).
    ///
    /// The rescue files are listed before anything is deleted, so a `rescue` path that cannot be
    /// listed refuses with nothing deleted, unless `unlisted` skips it (a full purge). Returns
    /// how many rescue files it deleted.
    pub(crate) fn remove_locked(
        &self,
        row: &AccountRow,
        lock: &AccountLock,
        unlisted: UnlistedRescues,
        pending: PendingLaunches,
    ) -> Result<usize, EngineError> {
        self.reconcile_replacement_as(lock, Reconcile::Removing)?;
        let p = self.provider(&row.provider)?;
        let rescues = match self.rescue_paths_for(&row.id) {
            Ok(paths) => paths,
            Err(_) if unlisted == UnlistedRescues::Skip => Vec::new(),
            Err(RescueUnlisted { path, detail }) => {
                return Err(EngineError::RescueUnlistable { path, detail });
            }
        };
        // Asked again at the deletion, where the vault's file goes first (a second line).
        self.refuse_live_vault_files(row)?;
        // Token report spec §13: before anything is deleted, so a store that refuses the
        // launches, or a pending directory that cannot be listed, fails the remove with the
        // account as it was. `remove_profile` looks again.
        if pending == PendingLaunches::Record {
            self.record_pending_launches_of(p.as_ref(), &row.id)?;
        }
        self.vault.delete(lock)?;
        for path in &rescues {
            self.delete_rescue(path)?;
        }
        self.remove_profile(p.as_ref(), row, pending)?;
        self.delete_logged(row)?;
        Ok(rescues.len())
    }

    /// §10.3 Guard, before `remove_locked` deletes anything of `row`: it is not session-owned
    /// (§12.5), and its profile holds no history that deleting it would delete or leave split
    /// (§12.2, `refuse_profile_split`). Either refusal leaves everything as it was.
    pub(crate) fn refuse_destroying(
        &self,
        p: &dyn Provider,
        row: &AccountRow,
    ) -> Result<(), EngineError> {
        self.refuse_session_owned(p, row)?;
        self.refuse_profile_split(p, row)?;
        self.refuse_live_profile_item(p, row)?;
        self.refuse_live_vault_files(row)
    }

    /// §10.3, §10.5: the Linux file backend's `vault/<id>.json` and `<id>.prev.json` are files
    /// `remove` deletes, so a live login that resolves to one is never to be broken: refuses
    /// when any registered provider's live files touch them (the identity guard). A Keychain
    /// backend's entries are items, not files: nothing to guard.
    pub(crate) fn refuse_live_vault_files(&self, row: &AccountRow) -> Result<(), EngineError> {
        let Some(dir) = self.vault.dir() else {
            return Ok(());
        };
        for name in [format!("{}.json", row.id), format!("{}.prev.json", row.id)] {
            for p in self.registry.all() {
                self.refuse_live_files_at(p.as_ref(), &dir.join(&name))?;
            }
        }
        Ok(())
    }

    /// Which Keychain item `remove_profile` deletes for the profile directory at `profile`: the
    /// spelling its marker records when the marker names this account and its provider, else
    /// the one derived from the canonical path (Decision 12), else none. The one place that
    /// choice is made, so `remove_profile` and `refuse_live_profile_item` cannot drift.
    fn profile_item(&self, p: &dyn Provider, row: &AccountRow, profile: &Path) -> ProfileItem {
        let derived = |why: &'static str| match canonical_profile_path(profile) {
            Ok(canonical) => ProfileItem::Derived {
                spelling: p.profile_spelling(&canonical),
                why,
            },
            Err(e) => ProfileItem::Unresolved {
                why,
                error: e.to_string(),
            },
        };
        match ProfileMarker::read(profile) {
            Read::Present(marker)
                if marker.account_id == row.id && marker.provider == row.provider =>
            {
                ProfileItem::Marker(marker.config_dir)
            }
            Read::Present(_) => derived("it names another account"),
            Read::Absent => derived("it has none"),
            Read::Unreadable(_) => derived("it cannot be read"),
        }
    }

    /// §10.5 "never deletes or replaces a provider's live login": refuses when the Keychain item
    /// `spelling` names is the live login's, since the environment names the same directory.
    fn refuse_live_item(
        &self,
        p: &dyn Provider,
        row: &AccountRow,
        spelling: &str,
    ) -> Result<(), EngineError> {
        if p.live_item_spelling(&self.env).as_deref() != Some(spelling) {
            return Ok(());
        }
        let var = p.session_dir_var().unwrap_or("the home variable");
        tracing::warn!(
            position = row.position,
            account = %row.id,
            "the Keychain item the session profile names is the live login's; nothing was deleted"
        );
        Err(EngineError::DeletionRefused {
            why: DeletionRefusal::LiveLoginKeychain {
                var,
                position: Some(row.position),
            },
        })
    }

    /// §10.5 "never deletes or replaces a provider's live login", by path and apart from any
    /// Keychain spelling: refuses when a file `p` keeps its live login in (its identity
    /// surface's credential files and JSON files) would be broken by deleting `entry`, a profile
    /// or orphan entry of `sessions/`. The environment can name a profile's directory in a
    /// spelling that differs from the marker's (a trailing `/.`), so the spellings compare
    /// unequal while the login sits in the profile. Each file's path is walked as the kernel
    /// resolves it (`trace_path`), and refuses if anything it touches is, or lies under, the entry
    /// by filesystem identity (device and inode, never spelling: a case-insensitive filesystem
    /// or a `/.` spells one place many ways). The entry is its own location (its parent
    /// resolved, the entry itself not followed: a link is deleted exactly there), and for a
    /// directory also what it is. That is a link entry the
    /// path passes through, a directory inside the profile, or the final target. A missing
    /// entry or parent holds nothing; any other failure to resolve refuses, as the
    /// stored-profile guard does. The refusal names no path.
    pub(crate) fn refuse_live_files_at(
        &self,
        p: &dyn Provider,
        entry: &Path,
    ) -> Result<(), EngineError> {
        let unresolved = || EngineError::from(LiveGuardError::Unresolved(GuardScope::ProfileEntry));
        let (Some(parent), Some(name)) = (entry.parent(), entry.file_name()) else {
            return Err(unresolved());
        };
        let location = match fs::canonicalize(parent) {
            Ok(parent) => parent.join(name),
            Err(e) if absent(&e) => return Ok(()),
            Err(_) => return Err(unresolved()),
        };
        // What is deleted is identified by (device, inode), not by its spelling: a case-insensitive
        // filesystem, a trailing `/.` or a link can spell one place many ways.
        let mut doomed = Vec::new();
        match fs::symlink_metadata(&location) {
            Ok(meta) => {
                doomed.push(FileId::of(&meta));
                if !meta.file_type().is_symlink() {
                    match fs::metadata(&location) {
                        Ok(followed) => doomed.push(FileId::of(&followed)),
                        Err(e) if absent(&e) => return Ok(()),
                        Err(_) => return Err(unresolved()),
                    }
                }
            }
            Err(e) if absent(&e) => return Ok(()),
            Err(_) => return Err(unresolved()),
        }
        // The path itself and each ancestor: one of them being the deleted entry puts the path
        // at it or under it. A missing ancestor ends that walk.
        self.walk_live_files(p, |chain| chain.iter().any(|id| doomed.contains(id)))
            .map_err(Into::into)
    }

    /// The walk `refuse_live_files_at` makes of `p`'s live files, `inside` judging each path's
    /// chain. `login` runs it with `|_| false` before its browser opens: what it refuses to
    /// resolve is what the login's cleanup would refuse.
    pub(crate) fn walk_live_files(
        &self,
        p: &dyn Provider,
        inside: impl Fn(&[FileId]) -> bool,
    ) -> Result<(), LiveGuardError> {
        refuse_inside(&live_files(p, &self.env), GuardScope::ProfileEntry, inside).inspect_err(
            |e| {
                if matches!(e, LiveGuardError::Inside(_)) {
                    tracing::warn!(
                        "the live login's files are inside a profile directory; nothing was deleted"
                    );
                }
            },
        )
    }

    /// Before anything of `row` is deleted: refuses when deleting its session profile would
    /// delete the live login's Keychain items. A profile that is a link names no item
    /// (`remove_profile` removes it as a link), so it passes.
    pub(crate) fn refuse_live_profile_item(
        &self,
        p: &dyn Provider,
        row: &AccountRow,
    ) -> Result<(), EngineError> {
        let profile = profile_path(&self.env, &row.id);
        let meta = match fs::symlink_metadata(&profile) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        // A link is deleted at its own location, and the live login may go through it.
        self.refuse_live_files_at(p, &profile)?;
        if meta.file_type().is_symlink() {
            return Ok(());
        }
        match self.profile_item(p, row, &profile).spelling() {
            Some(spelling) => self.refuse_live_item(p, row, spelling),
            None => Ok(()),
        }
    }

    /// §10.3: deletes `row`'s session profile, if it has one. The agent's credential items for
    /// the spelling the marker records go first (§12.2: never a spelling derived again), then
    /// the directory, whose links are removed as links: nothing they point to is touched. A
    /// marker is trusted only when it names this account and its provider: a marker copied from
    /// another account's profile names that account's spelling, whose Keychain item must never
    /// be deleted here. With no trusted marker, the items for the profile's current canonical
    /// spelling are deleted instead, and a warning says an item under an older spelling may
    /// remain (Decision 12). If that spelling cannot be derived because the path does not
    /// resolve (a dangling link), there is no item to name: the delete is skipped with the same
    /// warning, and the path itself is removed as a link, so a stray path never leaves `remove`
    /// unable to finish once the vault is gone. Any other failure stops before the directory
    /// goes. The items are found by the recorded spelling, the files by the profile's actual
    /// directory (Decision 19). A profile that is itself a link names no item at all (§10.5
    /// step 6): only the link goes. An item that is the live login's is never deleted (§10.5):
    /// it refuses, before anything is deleted, with the profile as it was.
    pub(crate) fn remove_profile(
        &self,
        p: &dyn Provider,
        row: &AccountRow,
        pending: PendingLaunches,
    ) -> Result<(), EngineError> {
        let profile = profile_path(&self.env, &row.id);
        let meta = match fs::symlink_metadata(&profile) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        // Token report spec §13: a launch the profile holds only in a pending file is recorded
        // before the profile goes, whoever deletes it; a record that fails deletes nothing.
        if pending == PendingLaunches::Record {
            self.record_pending_launches_of(p, &row.id)?;
        }
        // §10.5 step 6: a session profile is a directory under `sessions/`. A link there is not
        // one, so no Keychain item is named through it, by its marker or by the path it leads
        // to: the link goes, and what it led to stays as it is.
        // Before any deletion, the link's included: the live login may go through it.
        self.refuse_live_files_at(p, &profile)?;
        if meta.file_type().is_symlink() {
            tracing::warn!(
                position = row.position,
                account = %row.id,
                "the session profile is a link, not a directory; the link was removed and no Keychain item was deleted through it"
            );
            fs::remove_file(&profile)?;
            return Ok(());
        }
        let item = self.profile_item(p, row, &profile);
        // `why` is a fixed phrase (§14.2): a marker's read error names its path, under a data
        // directory the user may have named, and may quote the file.
        match &item {
            ProfileItem::Marker(_) => {}
            ProfileItem::Derived { why, .. } => tracing::warn!(
                position = row.position,
                account = %row.id,
                "the session profile's marker could not be read ({why}); deleting its Keychain item under its current spelling, so an item under an older spelling may remain"
            ),
            ProfileItem::Unresolved { why, error } => tracing::warn!(
                position = row.position,
                account = %row.id,
                "the session profile's marker could not be read ({why}) and its path does not resolve ({error}); skipping its Keychain item, so an item under an older spelling may remain"
            ),
        }
        if let Some(spelling) = item.spelling() {
            self.refuse_live_item(p, row, spelling)?;
            p.delete_profile_credential(&self.env, &profile, spelling)?;
        }
        // `remove_dir_all` removes a symlink inside the profile as a link, never following it.
        if meta.is_dir() {
            fs::remove_dir_all(&profile)?;
        } else {
            fs::remove_file(&profile)?;
        }
        Ok(())
    }

    /// The provider's next position (1 with no store yet), and — when a target position was
    /// given — validates that it falls within the allowed bound (§5: never creates anything
    /// when there is no store). `add_live` and `add_token` call this before the mutation
    /// lock is taken, and each re-checks the authoritative value under the lock via
    /// `prepare`. `move_to` calls this after the lock is already held, where this call's own
    /// check is the authoritative one.
    pub(crate) fn next_position_precheck(
        &self,
        provider: &ProviderId,
        position: Option<u32>,
    ) -> Result<u32, EngineError> {
        let next = match self.existing_store()? {
            Some(s) => s.next_position(provider)?,
            None => 1,
        };
        if let Some(pos) = position {
            check_position(pos, next.saturating_sub(1))?;
        }
        Ok(next)
    }

    /// Pure validation, no mutation: which account is written, which occupant it would
    /// replace, and whether that is allowed.
    pub(crate) fn prepare(
        &self,
        store: &Store,
        p: &dyn Provider,
        provider: &ProviderId,
        req: &AddRequest<'_>,
    ) -> Result<Prepared, EngineError> {
        let AddRequest {
            identity,
            claimed_uuid,
            position,
            alias,
            yes,
        } = *req;
        let existing = store.find_by_identity_key(provider, p.identity_key(identity).as_str())?;
        check_identity_conflict(existing.as_ref(), claimed_uuid, &identity.label)?;
        let mut occupant = None;
        if let Some(pos) = position {
            check_position(pos, store.next_position(provider)?.saturating_sub(1))?;
            occupant = store
                .find_by_position(provider, pos)?
                .filter(|o| existing.as_ref().map(|e| &e.id) != Some(&o.id));
            if let (Some(o), false) = (&occupant, yes) {
                return Err(EngineError::NeedsConfirmation {
                    position: pos,
                    occupant: o.label.clone(),
                    id: o.id.clone(),
                });
            }
        }
        if let Some(a) = alias
            && let Some(owner) = store.find_by_alias(a)?
        {
            let freed = [existing.as_ref(), occupant.as_ref()]
                .into_iter()
                .flatten()
                .any(|r| r.id == owner.id);
            if !freed {
                return Err(alias_taken(StoreError::AliasTaken(a.to_owned())));
            }
        }
        let id = match &existing {
            Some(e) => e.id.clone(),
            None => AccountId::from_string(uuid::Uuid::now_v7().to_string()),
        };
        Ok(Prepared {
            existing,
            occupant,
            id,
        })
    }

    pub(crate) fn lock_prepared(&self, prep: &Prepared) -> Result<Vec<AccountLock>, EngineError> {
        let mut ids = vec![&prep.id];
        if let Some(o) = &prep.occupant {
            ids.push(&o.id);
        }
        self.lock_accounts(&ids)
    }

    /// Writes the login under the locks `prep` names. The replacement is persisted before the
    /// occupant it displaces is removed, so a failure never loses the occupant. `source` is the
    /// evidence a replacement records for the default home (§12.5).
    pub(crate) fn commit_login(
        &self,
        store: &Store,
        p: &dyn Provider,
        provider: &ProviderId,
        prep: &Prepared,
        locks: &[AccountLock],
        w: &LoginWrite<'_>,
    ) -> Result<(AccountRow, bool), EngineError> {
        let LoginWrite {
            identity,
            kind,
            secret,
            position,
            alias,
            source,
        } = *w;
        let lock_for = |id: &AccountId| {
            locks
                .iter()
                .find(|l| l.id() == id)
                .expect("every written account is locked")
        };
        let key = p.identity_key(identity);
        match &prep.existing {
            Some(row) => {
                // The metadata travels with the marker: if this process dies after the vault
                // write, the next lock holder installs it (§12.5). A secret with no
                // fingerprint is refused outright rather than recorded as an empty one:
                // every caller already guarantees a fingerprint
                // exists by this point, so this is defensive, not a path any test reaches.
                let new_fp = p
                    .fingerprint(secret)
                    .ok_or_else(|| {
                        EngineError::InvalidInput(
                            "the credential has no fingerprint to record".into(),
                        )
                    })?
                    .as_str()
                    .to_owned();
                let meta = LoginMeta {
                    identity_key: key.as_str(),
                    identity,
                    kind,
                    login_expires_at: p.login_expires_at(secret),
                    from_live: source.from_live,
                };
                crate::hooks::point(self, "commit-before-write")?;
                // §12.5 step 1, with the default home's evidence in the same transaction.
                store.begin_replacement(
                    lock_for(&row.id),
                    &new_fp,
                    &meta,
                    source.live_names_account,
                )?;
                if let Err(e) = self.vault.store(lock_for(&row.id), secret, p) {
                    // The write never landed: reconcile in process rather than leaving the
                    // marker dangling for the next lock holder to find.
                    // `reconcile_replacement` reads the vault fresh, sees it still
                    // holds the old generation, and rolls the marker back. A failure here is
                    // logged, by its kind (§14.2), and not returned: the write's error is the
                    // one to report, and the next lock acquisition retries the reconciliation.
                    if let Err(r) = self.reconcile_replacement(lock_for(&row.id)) {
                        tracing::warn!(
                            account = %row.id,
                            position = row.position,
                            kind = r.kind(),
                            "could not roll back a replacement whose vault write failed; the next command that locks the account retries"
                        );
                    }
                    return Err(e.into());
                }
                store.finish_replacement(lock_for(&row.id), self.source(), self.now_ms())?;
                crate::hooks::point(self, "commit-after-vault")?;
            }
            None => {
                crate::hooks::point(self, "commit-before-write")?;
                // At a free position first; it moves once any occupant is gone.
                let new = NewAccount {
                    id: &prep.id,
                    provider,
                    position: store.next_position(provider)?,
                    identity_key: key.as_str(),
                    identity,
                    kind,
                    alias: None,
                    login_expires_at: p.login_expires_at(secret),
                    added_at: source.added_at.unwrap_or_else(|| self.now_ms()),
                };
                // Login spec §3.4: the activation it replaced, when it supersedes the live login.
                let superseded = if source.supersede_new && source.live_names_account {
                    Some(store.insert_account_superseding(&new)?)
                } else {
                    store.insert_account(&new)?;
                    None
                };
                if let Err(e) = self.vault.store(lock_for(&prep.id), secret, p) {
                    // The write may have landed and failed only its read-back. A new account
                    // has no earlier generation to keep, so whatever it left goes with the row:
                    // no secret outlives its account (§13.6). A failure is logged by a fixed
                    // phrase (§14.2): a vault error carries the Keychain's message or a path.
                    if self.vault.delete(lock_for(&prep.id)).is_err() {
                        tracing::error!(
                            account = %prep.id,
                            "could not remove the vault entry of an account that was never added"
                        );
                    }
                    match &superseded {
                        Some(prev) => {
                            store.delete_account_restoring(&prep.id, provider, prev.as_ref())?
                        }
                        None => store.delete_account(&prep.id)?,
                    }
                    return Err(e.into());
                }
                crate::hooks::point(self, "commit-after-vault")?;
            }
        }
        if let Some(occupant) = &prep.occupant {
            self.remove_locked(
                occupant,
                lock_for(&occupant.id),
                UnlistedRescues::Refuse,
                PendingLaunches::Record,
            )?;
        }
        let current = store.account(&prep.id)?.ok_or(StoreError::NoSuchAccount)?;
        if let Some(pos) = position.filter(|pos| *pos != current.position) {
            store.move_to(&prep.id, pos)?;
        }
        if alias.is_some() {
            store.set_alias(&prep.id, alias).map_err(alias_taken)?;
        }
        self.event(provider, source.event, None, Some(&prep.id), None)?;
        Ok((
            store.account(&prep.id)?.ok_or(StoreError::NoSuchAccount)?,
            prep.existing.is_none(),
        ))
    }

    /// §10.1: captures the live login.
    pub fn add_live(&self, opts: AddOptions) -> Result<AddOutcome, EngineError> {
        self.refuse_inside_run_shell()?;
        self.settle_or_refuse(&GuardRequest::refusing_one(&opts.provider))?;
        let p = self.provider(&opts.provider)?;
        let alias = alias_arg(opts.alias.as_deref())?;
        // Validated before anything exists (§5); `prepare` re-checks under the lock.
        self.next_position_precheck(&opts.provider, opts.position)?;
        // 1. The live identity, read once.
        let identity = match p.live_identity(&self.env) {
            Read::Present(i) => i,
            Read::Absent => {
                return Err(EngineError::NoLiveLogin {
                    launch: p.launch_command(),
                });
            }
            Read::Unreadable(e) => return Err(EngineError::Unreadable(e)),
        };
        // 2. The live credential, from the store CC would use; a degraded read is refused.
        let auth = p.read_live_auth(&self.env);
        no_live_api_key(&auth.managed_key)?;
        let cred = live_fresh(p.as_ref(), auth.credential)?;
        // `classify` falls through to `setup_token` for any bytes it does
        // not recognise, a wiped credential included, so it has no "unrecognised" answer of
        // its own. Bytes with no fingerprint (which a wiped credential always is: neither
        // token is present) are refused here, before classification ever sees them.
        if p.fingerprint(cred.bytes()).is_none() {
            return Err(EngineError::NoLiveLogin {
                launch: p.launch_command(),
            });
        }
        // 3.2 Ownership, advisory and before any lock: never refreshes, never blocks on failure.
        // §7.6: an oracle answer with no non-empty uuid of its own is treated as unresolved,
        // exactly like no answer at all — never compared by email.
        let mut notices = Vec::new();
        let resolved = oracle_resolved(self.oracle.resolve(p.as_ref(), &cred));
        match &resolved {
            Some(owner) if !same_owner(owner, &identity) => {
                return Err(EngineError::OwnerMismatch {
                    expected: identity.label,
                    found: owner.label.clone(),
                });
            }
            Some(_) => {}
            None => notices.push(format!(
                "could not verify that the live credential belongs to {}",
                identity.label
            )),
        }
        // The most authoritative uuid known for this login: the oracle's, when it resolved
        // one, else the self-reported one — so a self-reported identity with no uuid of its
        // own still benefits from an oracle-confirmed one when checking for a conflict with
        // a stored account.
        let claimed_uuid = resolved
            .as_ref()
            .and_then(|o| o.account_uuid.as_deref())
            .or(identity.account_uuid.as_deref());
        let kind = p.classify(cred.bytes());
        crate::hooks::point(self, "add-verified")?;
        // 4. Write, under the mutation lock, the account locks and then CC's live locks.
        let guard = self.guard_or_refuse(&opts.provider)?;
        let store = self.store()?;
        let prep = self.prepare(
            &store,
            p.as_ref(),
            &opts.provider,
            &AddRequest {
                identity: &identity,
                claimed_uuid,
                position: opts.position,
                alias: alias.as_deref(),
                yes: opts.yes,
            },
        )?;
        let accounts = self.lock_prepared(&prep)?;
        // Reconciling a pending replacement under the account lock just taken (§12.5) may
        // have installed a uuid the pre-lock check in `prepare` never saw: re-run it now
        // that the row is authoritative.
        check_identity_conflict(
            store.account(&prep.id)?.as_ref(),
            claimed_uuid,
            &identity.label,
        )?;
        // §10.3 Guard: replacing an occupant removes it, profile and all. Its lock is held now,
        // so no session can start on it before the remove.
        if let Some(occupant) = &prep.occupant {
            self.refuse_destroying(p.as_ref(), occupant)?;
        }
        let live_locks = p.lock_live(&self.env, &guard)?;
        // 3.3 The capture must be the login verified above, on both auth axes: a switch or a
        // recovery may have moved it while this command waited for the locks.
        // The complete identity is compared, not just its key: an `accountUuid` or any other
        // `oauthAccount` field that changed means this is not the login that was verified. An
        // identity that becomes unreadable is reported as such, not collapsed into `LiveMoved`:
        // only its absence — the login disappearing outright — reads as "moved".
        let now_identity = match p.live_identity(&self.env) {
            Read::Present(i) => Some(i),
            Read::Absent => None,
            Read::Unreadable(e) => return Err(EngineError::Unreadable(e)),
        };
        let now_auth = p.read_live_auth(&self.env);
        no_live_api_key(&now_auth.managed_key)?;
        let now = live_fresh(p.as_ref(), now_auth.credential)?;
        if now_identity.as_ref().map(|i| &i.raw) != Some(&identity.raw)
            || p.fingerprint(now.bytes()) != p.fingerprint(cred.bytes())
        {
            return Err(EngineError::LiveMoved);
        }
        let (account, created) = self.commit_login(
            &store,
            p.as_ref(),
            &opts.provider,
            &prep,
            &accounts,
            &LoginWrite {
                identity: &identity,
                kind: &kind,
                secret: now.bytes(),
                position: opts.position,
                alias: alias.as_deref(),
                // `add`'s login is the live one, verified just above under the live locks.
                source: LoginSource {
                    from_live: true,
                    live_names_account: true,
                    event: EventKind::Add,
                    added_at: None,
                    supersede_new: false,
                },
            },
        )?;
        drop(live_locks);
        // §10.1: a new account's activation, in a write of its own (no replacement can
        // stale-mark an account that did not exist). A replacement's last transaction has
        // already recorded this same epoch.
        store.set_active(&opts.provider, Some(&account.id), Some(account.login_epoch))?;
        Ok(AddOutcome {
            account,
            created,
            notices,
        })
    }

    /// §10.2: stores a token without touching the live login. No network calls. Everything
    /// that can be checked without the lock is checked before anything is created (§5).
    pub fn add_token(&self, opts: AddTokenOptions) -> Result<AddOutcome, EngineError> {
        self.refuse_inside_run_shell()?;
        self.settle_or_refuse(&GuardRequest::refusing_one(&opts.provider))?;
        let p = self.provider(&opts.provider)?;
        let alias = alias_arg(opts.alias.as_deref())?;
        if opts.token.trim().is_empty() {
            return Err(EngineError::InvalidInput("the token is empty".into()));
        }
        let (kind, secret) = p.token_secret(&opts.token);
        let prefix = p.kind_traits(&kind).default_email_prefix;
        // Refused before anything exists (§5): the lock-held branch below cannot need it.
        if opts.email.is_none() && prefix.is_none() {
            return Err(no_default_email(&kind));
        }
        self.next_position_precheck(&opts.provider, opts.position)?;
        if let Some(email) = opts.email.as_deref().filter(|e| !is_valid_email(e)) {
            return Err(EngineError::InvalidInput(format!(
                "{email:?} is not a valid email address"
            )));
        }
        let _guard = self.guard_or_refuse(&opts.provider)?;
        let store = self.store()?;
        let identity = match (&opts.email, prefix) {
            (Some(email), _) => p.token_identity(email),
            // Under the lock the position is authoritative, so a default email follows it.
            (None, Some(prefix)) => {
                let position = match opts.position {
                    Some(pos) => pos,
                    None => store.next_position(&opts.provider)?,
                };
                unused_token_identity(&store, p.as_ref(), &opts.provider, prefix, position)?
            }
            (None, None) => return Err(no_default_email(&kind)),
        };
        let claimed_uuid = identity.account_uuid.as_deref();
        let prep = self.prepare(
            &store,
            p.as_ref(),
            &opts.provider,
            &AddRequest {
                identity: &identity,
                claimed_uuid,
                position: opts.position,
                alias: alias.as_deref(),
                yes: opts.yes,
            },
        )?;
        let accounts = self.lock_prepared(&prep)?;
        // The different-kind collision (§10.2) is decided only now: taking the account lock
        // may have finished a pending replacement and changed the account's kind. The uuid
        // conflict check is re-run here too, for the same reason —
        // a no-op today since a token identity never claims a uuid, but it keeps the two
        // rechecks in one place rather than only one of them surviving the next change.
        let current = store.account(&prep.id)?;
        check_identity_conflict(current.as_ref(), claimed_uuid, &identity.label)?;
        // §10.3 Guard, as in `add_live`.
        if let Some(occupant) = &prep.occupant {
            self.refuse_destroying(p.as_ref(), occupant)?;
        }
        if let Some(existing) = &current
            && existing.kind != kind
        {
            return Err(EngineError::InvalidInput(format!(
                "{} is already stored as a {} account",
                identity.label, existing.kind
            )));
        }
        let live_names_account = self.live_names(p.as_ref(), &p.identity_key(&identity))?;
        let (account, created) = self.commit_login(
            &store,
            p.as_ref(),
            &opts.provider,
            &prep,
            &accounts,
            &LoginWrite {
                identity: &identity,
                kind: &kind,
                secret: &secret,
                position: opts.position,
                alias: alias.as_deref(),
                source: LoginSource {
                    from_live: false,
                    live_names_account,
                    event: EventKind::Add,
                    added_at: None,
                    supersede_new: false,
                },
            },
        )?;
        Ok(AddOutcome {
            account,
            created,
            notices: vec![],
        })
    }

    /// §12.5: whether the live identity names the login whose identity key is `key`, read under
    /// that account's lock: a file read, with no Keychain. One that cannot be read leaves the
    /// evidence undecidable, and either guess can cost a replacement its protection, so nothing
    /// is written (B.1).
    pub(crate) fn live_names(
        &self,
        p: &dyn Provider,
        key: &IdentityKey,
    ) -> Result<bool, EngineError> {
        match p.live_identity(&self.env) {
            Read::Present(live) => Ok(p.identity_key(&live) == *key),
            Read::Absent => Ok(false),
            Read::Unreadable(e) => Err(EngineError::Unreadable(e)),
        }
    }

    /// Never creates the store (§5): a missing store means a missing account, not an empty
    /// one to open.
    pub(crate) fn managed_row(&self, id: &AccountId) -> Result<AccountRow, EngineError> {
        let row = match self.existing_store()? {
            Some(s) => s.account(id)?,
            None => None,
        };
        row.ok_or_else(|| EngineError::NoSuchAccount(id.to_string()))
    }

    /// §10.3. The live login is never touched.
    pub fn remove(&self, id: &AccountId) -> Result<AccountRow, EngineError> {
        self.refuse_inside_run_shell()?;
        let provider = self.managed_row(id)?.provider;
        self.settle_or_refuse(&GuardRequest::refusing_one(&provider))?;
        let _guard = self.guard_or_refuse(&provider)?;
        let row = self.managed_row(id)?;
        // Not `lock_account`: its strict reconciliation refuses a replacement that cannot be
        // installed, which `remove_locked` deletes instead (§12.5).
        let lock = AccountLock::acquire(&self.env, id, AccountLock::WAIT)?;
        // §10.3 Guard: under the mutation lock and the account lock, no session can start
        // before the remove is done (§12.5).
        let p = self.provider(&row.provider)?;
        self.refuse_destroying(p.as_ref(), &row)?;
        self.remove_locked(
            &row,
            &lock,
            UnlistedRescues::Refuse,
            PendingLaunches::Record,
        )?;
        Ok(row)
    }

    /// Changes only store metadata (§9.6, amended): proceeds even while a switch for this
    /// account's provider is undecidable, unlike `remove`. The existence check runs before
    /// the mutation lock is taken (§5: a missing account must not create `.mutation.lock`
    /// or the store), then is re-read under the lock, as `remove` already does. It never asks
    /// the oracle (§7.6).
    pub fn set_alias(
        &self,
        id: &AccountId,
        alias: Option<&str>,
    ) -> Result<AccountRow, EngineError> {
        self.refuse_inside_run_shell()?;
        let alias = alias_arg(alias)?;
        self.managed_row(id)?;
        let _guard = self.metadata_guard()?;
        self.managed_row(id)?;
        self.store()?
            .set_alias(id, alias.as_deref())
            .map_err(alias_taken)?;
        self.managed_row(id)
    }

    /// Changes only store metadata (§9.6, amended): proceeds even while a switch for this
    /// account's provider is undecidable, unlike `remove`. The existence check runs before
    /// the mutation lock is taken (§5: a missing account must not create `.mutation.lock`
    /// or the store), then is re-read under the lock, as `remove` already does. It never asks
    /// the oracle (§7.6).
    pub fn set_disabled(&self, id: &AccountId, disabled: bool) -> Result<AccountRow, EngineError> {
        self.refuse_inside_run_shell()?;
        self.managed_row(id)?;
        let _guard = self.metadata_guard()?;
        self.managed_row(id)?;
        self.store()?.set_disabled(id, disabled)?;
        self.managed_row(id)
    }

    /// Reorders only; if the position is taken, the two accounts swap. Changes only store
    /// metadata (§9.6, amended): proceeds even while a switch for this account's provider is
    /// undecidable, unlike `remove`. The existence check runs before the mutation lock is
    /// taken (§5: a missing account must not create `.mutation.lock` or the store), then is
    /// re-read under the lock, as `remove` already does. It never asks the oracle (§7.6).
    pub fn move_to(&self, id: &AccountId, position: u32) -> Result<AccountRow, EngineError> {
        self.refuse_inside_run_shell()?;
        self.managed_row(id)?;
        let _guard = self.metadata_guard()?;
        let row = self.managed_row(id)?;
        // Reuses the same check `add_live`/`add_token` share, instead of repeating
        // `check_position(position, store.next_position(&row.provider)?.saturating_sub(1))`
        // a third time.
        self.next_position_precheck(&row.provider, Some(position))?;
        self.store()?.move_to(id, position)?;
        self.managed_row(id)
    }
}
