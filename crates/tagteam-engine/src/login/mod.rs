//! `tagteam login` (login spec): the browser command a login runs, and the directory it runs in.

use std::os::fd::RawFd;

use tagteam_core::validate::is_valid_email;
use tagteam_core::{AccountId, ProviderId};
use tagteam_provider::{Identity, Provenance, Provider, Read, SpawnSpec};

use crate::daemon::find_on_path;
use crate::engine::{Engine, GuardRequest};
use crate::error::{DeletionRefusal, EngineError, SessionOwner};
use crate::event::EventKind;
use crate::import::session_keeps_login;
use crate::lifecycle::{
    AddRequest, LoginSource, LoginWrite, PLACEHOLDER_DOMAIN, Prepared, alias_arg,
    check_identity_conflict, oracle_resolved, same_owner,
};
use crate::store::{AccountRow, Store};

use self::browser::BrowserTarget;
use self::dir::{HeldDir, LoginEnd, SetUp};

pub mod browser;
pub mod dir;

/// What `tagteam login` was asked for (login spec §3.1).
pub struct LoginRequest {
    pub provider: ProviderId,
    /// `login ACCOUNT` (login spec §3.1): the account the login must be.
    pub account: Option<AccountId>,
    pub email: Option<String>,
    pub position: Option<u32>,
    pub alias: Option<String>,
    /// Whether an account at `position` may be replaced.
    pub replace: Replace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replace {
    /// No: an occupied position is `NeedsConfirmation`, naming the occupant's id.
    Ask,
    /// `--yes`: the account at `position` now.
    Any,
    /// The answer to a confirmation: this account, and no other.
    Account(AccountId),
}

/// What the user chose or confirmed before the browser opened, by account id: `finish_login`
/// re-establishes exactly this under the store's locks (Rulings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Expected {
    /// `login ACCOUNT`'s account (step 4's id).
    pub(crate) account: Option<AccountId>,
    /// The occupant that may be removed: the one `replace` allowed at step 3.
    pub(crate) occupant: Option<AccountId>,
}

/// A login set up and not yet finished: its directory, the child to run, and what its store
/// step checks the child's login against.
pub struct LoginStarted {
    dir: HeldDir,
    spec: SpawnSpec,
    provider: ProviderId,
    expected: Expected,
    /// `login ACCOUNT`'s row, as read under its lock before the browser opened.
    account: Option<AccountRow>,
    /// The email the login must be, without ACCOUNT (`--email`).
    email: Option<String>,
    position: Option<u32>,
    alias: Option<String>,
    /// The dotted key of the browser command that applied.
    browser: Option<String>,
    launch: &'static str,
}

/// How the child ended (login spec §3.3 step 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildEnd {
    Exited(i32),
    Signalled(i32),
}

/// A login stored (login spec §3.8).
#[derive(Debug)]
pub struct LoginOutcome {
    pub account: AccountRow,
    pub created: bool,
    /// Login spec §3.6's warnings and notes, for stderr.
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

impl LoginStarted {
    pub fn spec(&self) -> &SpawnSpec {
        &self.spec
    }

    pub fn lock_fd(&self) -> RawFd {
        self.dir.lock_fd()
    }

    pub fn dir(&self) -> &HeldDir {
        &self.dir
    }
}

impl Engine {
    /// The refusals `login` makes from the provider and the row alone (login spec §3.1): a
    /// provider with no login, and a row that holds an API key.
    pub(crate) fn login_refusal(
        &self,
        p: &dyn Provider,
        row: Option<&AccountRow>,
    ) -> Option<EngineError> {
        if p.login_args(None).is_none() {
            return Some(EngineError::LoginUnsupported {
                app: p.display_name(),
                flag: self.provider_flag(&p.id()),
            });
        }
        row.filter(|r| p.kind_traits(&r.kind).managed_key_axis)
            .map(|r| EngineError::ApiKeyLogin {
                position: r.position,
            })
    }

    /// Login spec §3.3 steps 1 and 2: every refusal before anything exists, the live login's
    /// paths first among those that read the disk (before the store is opened, an account is
    /// locked or a file made), then the login directory under one short hold of the mutation
    /// guard. Every warning it meets is pushed onto `warnings`, whatever it returns.
    pub fn start_login(
        &self,
        req: &LoginRequest,
        warnings: &mut Vec<String>,
    ) -> Result<LoginStarted, EngineError> {
        self.refuse_inside_run_shell()?;
        let p = self.provider(&req.provider)?;
        if let Some(refusal) = self.login_refusal(&*p, None) {
            return Err(refusal);
        }
        for live in self.registry.all() {
            self.walk_live_files(live.as_ref(), |_| false)
                .map_err(|_| EngineError::DeletionRefused {
                    why: DeletionRefusal::LiveLoginUnresolvedForLogin,
                })?;
        }
        let alias = alias_arg(req.alias.as_deref())?;
        if req.email.as_deref().is_some_and(|e| !is_valid_email(e)) {
            return Err(EngineError::InvalidInput(
                "--email is not an email address".to_owned(),
            ));
        }
        self.next_position_precheck(&req.provider, req.position)?;
        let occupant = match (req.position, self.existing_store()?) {
            (Some(position), Some(store)) => store
                .find_by_position(&req.provider, position)?
                .filter(|o| req.account.as_ref() != Some(&o.id)),
            _ => None,
        };
        if let Some(o) = &occupant
            && match &req.replace {
                Replace::Ask => true,
                Replace::Any => false,
                Replace::Account(id) => id != &o.id,
            }
        {
            return Err(EngineError::NeedsConfirmation {
                position: o.position,
                occupant: o.label.clone(),
                id: o.id.clone(),
            });
        }
        if let Some(id) = &req.account {
            self.managed_row(id)?;
        }
        self.settle_or_refuse(&GuardRequest::refusing_one(&req.provider))?;

        let target = match (&req.account, &req.email) {
            (Some(id), _) => BrowserTarget::Account(id.clone()),
            (None, Some(email)) => BrowserTarget::Email(email.clone()),
            (None, None) => BrowserTarget::Anyone,
        };
        let browser = self.login_browser(&req.provider, &target)?;
        warnings.extend(browser.warnings);

        let command = p.launch_command();
        let program = find_on_path(command, self.env.var("PATH")).ok_or_else(|| {
            EngineError::LaunchCommandMissing {
                command: command.to_owned(),
            }
        })?;

        let account = match &req.account {
            Some(id) => {
                let lock = self.lock_account(id)?;
                let row = self.managed_row(id)?;
                if let Some(refusal) = self.login_refusal(&*p, Some(&row)) {
                    return Err(refusal);
                }
                if let Ok(false) = self.vault.probe_write(&lock) {
                    return Err(EngineError::VaultUnwritable {
                        position: row.position,
                        label: row.label,
                    });
                }
                Some(row)
            }
            None => None,
        };
        let email = match &account {
            Some(row) => row
                .email
                .as_deref()
                .filter(|e| !e.ends_with(PLACEHOLDER_DOMAIN)),
            None => req.email.as_deref(),
        };
        let args = p
            .login_args(email)
            .expect("a provider whose login_args(None) is Some takes an email too");

        let SetUp { dir, launcher } =
            self.set_up_login_dir(&*p, browser.command.as_ref(), warnings)?;
        let spelling = &dir
            .record()
            .expect("set-up writes the record before it returns")
            .spelling;
        let session = p.session_env(spelling);
        let mut set = session.set;
        set.extend(launcher.map(|path| ("BROWSER".into(), path.into_os_string())));
        let spec = SpawnSpec {
            program,
            args,
            set,
            remove: session.remove,
            cwd: None,
        };
        Ok(LoginStarted {
            dir,
            spec,
            provider: req.provider.clone(),
            expected: Expected {
                account: req.account.clone(),
                occupant: occupant.map(|o| o.id),
            },
            account,
            email: req.email.clone(),
            position: req.position,
            alias,
            browser: browser.command.map(|c| c.dotted),
            launch: command,
        })
    }

    /// Login spec §3.4–§3.7. `ran` is how the child ended, or why it never ran. Cleanup runs
    /// whatever happened; its failure is the error. The caller has reaped the child, or it
    /// never ran: the cleanup deletes the recorded items and `home`, and cannot tell whether a
    /// child that shares the lock still lives.
    pub fn finish_login(
        &self,
        started: LoginStarted,
        ran: Result<ChildEnd, EngineError>,
    ) -> Result<LoginOutcome, EngineError> {
        let mut end = None;
        let stored = self.store_login(&started, ran, &mut end);
        if let Err(e) = &stored {
            tracing::warn!(kind = e.kind(), "a login did not finish");
        }
        let end = end.unwrap_or_else(|| match &stored {
            Ok(_) => LoginEnd::Stored,
            Err(e) => LoginEnd::NotStored(e.refusal_reason()),
        });
        self.clean_up_login_dir(started.dir, end)?;
        stored
    }

    /// Login spec §3.4–§3.6: what the child left, checked, then stored under the store's locks.
    /// `end` is set once `commit_login` has run, to what it recorded; every lock is released on
    /// return.
    fn store_login(
        &self,
        started: &LoginStarted,
        ran: Result<ChildEnd, EngineError>,
        end: &mut Option<LoginEnd>,
    ) -> Result<LoginOutcome, EngineError> {
        match ran? {
            ChildEnd::Exited(0) => {}
            ChildEnd::Exited(code) => {
                return Err(failed(format!("`{}` exited with {code}", started.launch)));
            }
            ChildEnd::Signalled(signal) => return Err(EngineError::Interrupted(signal)),
        }
        let verified = || match started.dir.verify(&self.env) {
            true => Ok(()),
            false => Err(failed(format!(
                "its login directory {} was moved or replaced",
                started.dir.path().display()
            ))),
        };
        let p = self.provider(&started.provider)?;
        let p = p.as_ref();

        verified()?;
        let home = started.dir.home();
        let spelling = &started
            .dir
            .record()
            .expect("set-up writes the record before it returns")
            .spelling;
        let identity = p.profile_identity(&self.env, &home);
        let cred = p.read_profile_credential(&self.env, &home, spelling);
        self.check_cancel()?;
        let identity = match identity {
            Read::Present(identity) => identity,
            Read::Absent => return Err(failed("it wrote no identity")),
            Read::Unreadable(_) => return Err(failed("its identity cannot be read")),
        };
        let cred = match cred {
            Read::Present(c) if c.provenance() == Provenance::Degraded => {
                return Err(EngineError::DegradedRead);
            }
            Read::Present(c) => c,
            Read::Absent => return Err(failed("it wrote no credential")),
            Read::Unreadable(_) => return Err(failed("its credential cannot be read")),
        };
        if p.fingerprint(cred.bytes()).is_none() {
            return Err(failed("its credential holds no token"));
        }

        let mismatch = |expected: String| EngineError::LoginMismatch {
            got: identity.display_email().to_owned(),
            expected,
            browser: started.browser.clone(),
        };
        match (&started.account, &started.email) {
            (Some(row), _) => {
                if p.identity_key(&identity).as_str() != row.identity_key {
                    return Err(mismatch(format!(
                        "position {} ({})",
                        row.position, row.label
                    )));
                }
                check_identity_conflict(
                    Some(row),
                    identity.account_uuid.as_deref(),
                    &identity.label,
                )?;
            }
            (None, Some(email))
                if !identity
                    .email
                    .as_deref()
                    .is_some_and(|e| e.eq_ignore_ascii_case(email)) =>
            {
                return Err(mismatch(email.clone()));
            }
            _ => {}
        }

        let answer = self.oracle.resolve(p, &cred);
        self.check_cancel()?;
        let Some(owner) = oracle_resolved(answer) else {
            return Err(EngineError::LoginUnverified {
                label: identity.label.clone(),
            });
        };
        if !same_owner(&owner, &identity) {
            return Err(EngineError::LoginOwnerMismatch {
                expected: identity.label.clone(),
                found: owner.label,
            });
        }
        let identity = Identity {
            account_uuid: owner.account_uuid,
            ..identity
        };
        let claimed_uuid = identity.account_uuid.as_deref();

        let _guard = self.guard_or_refuse(&started.provider)?;
        verified()?;
        let store = self.store()?;
        let prep = self.prepare(
            &store,
            p,
            &started.provider,
            &AddRequest {
                identity: &identity,
                claimed_uuid,
                position: started.position,
                alias: started.alias.as_deref(),
                yes: true,
            },
        )?;
        let locks = self.lock_prepared(&prep)?;
        self.recheck(p, &store, started, &prep, &identity, claimed_uuid)?;
        let live_names_account = self.live_names(p, &p.identity_key(&identity))?;

        let kind = p.classify(cred.bytes());
        let before = store.account(&prep.id)?;
        let committed = self.commit_login(
            &store,
            p,
            &started.provider,
            &prep,
            &locks,
            &LoginWrite {
                identity: &identity,
                kind: &kind,
                secret: cred.bytes(),
                position: started.position,
                alias: started.alias.as_deref(),
                source: LoginSource {
                    from_live: false,
                    live_names_account,
                    event: EventKind::Login,
                    added_at: None,
                    supersede_new: true,
                },
            },
        );
        let (account, created) = match committed {
            Ok(done) => {
                *end = Some(LoginEnd::Stored);
                done
            }
            Err(e) => {
                let read =
                    self.what_was_stored(&store, p, &prep, before.as_ref(), cred.bytes(), &e);
                let said = match &read {
                    LoginEnd::Stored => Some(STORED),
                    LoginEnd::MaybeStored(_) => Some("the login may have been stored"),
                    LoginEnd::NotStored(_) => None,
                };
                *end = Some(read);
                return Err(match said {
                    Some(said) => after_commit(said, e),
                    None => e,
                });
            }
        };

        let mut warnings = Vec::new();
        let mut notes = Vec::new();
        if live_names_account {
            warnings.push(self.live_keeps_old_login(p, &account));
        } else {
            notes.push(format!(
                "`tagteam switch {}{}` starts using it",
                account.position,
                self.provider_flag(&account.provider)
            ));
        }
        let state = self
            .session_state(p, &account)
            .map_err(|e| after_commit(STORED, e))?;
        if state.owned() {
            warnings.push(session_keeps_login(
                account.position,
                &SessionOwner::of(&state, p),
                "the new one",
            ));
        }
        tracing::info!(
            account = %account.id,
            position = account.position,
            created,
            "logged in an account"
        );
        Ok(LoginOutcome {
            account,
            created,
            warnings,
            notes,
        })
    }

    /// Rulings, "Rechecked under the store's locks": the one place where what was chosen
    /// before the browser opened is re-established, on the rows as they are once
    /// `lock_prepared`'s reconciliation has run. It writes nothing.
    fn recheck(
        &self,
        p: &dyn Provider,
        store: &Store,
        started: &LoginStarted,
        prep: &Prepared,
        identity: &Identity,
        claimed_uuid: Option<&str>,
    ) -> Result<(), EngineError> {
        let row = store.account(&prep.id)?;
        if let Some(id) = &started.expected.account
            && (&prep.id != id || row.is_none())
        {
            let named = started
                .account
                .as_ref()
                .map_or_else(|| id.to_string(), |r| r.position.to_string());
            return Err(EngineError::NoSuchAccount(named));
        }
        if let Some(row) = &row {
            if let Some(refusal) = self.login_refusal(p, Some(row)) {
                return Err(refusal);
            }
            self.refuse_live_vault_files(row)?;
        }
        check_identity_conflict(row.as_ref(), claimed_uuid, &identity.label)?;
        if let Some(o) = &prep.occupant {
            if started.expected.occupant.as_ref() != Some(&o.id) {
                return Err(EngineError::NeedsConfirmation {
                    position: o.position,
                    occupant: o.label.clone(),
                    id: o.id.clone(),
                });
            }
            self.refuse_destroying(p, o)?;
        }
        Ok(())
    }

    /// Rulings, "Whether the login was stored": what a `commit_login` that failed with `e`
    /// recorded, read under the locks it ran under against `before`, the row as it was just
    /// before it. An existing row's replacement landed when its `login_epoch` moved by one and
    /// nothing is pending; a new row's login landed when the row holds the vault entry of the
    /// login's fingerprint, and nothing did when there is no entry.
    fn what_was_stored(
        &self,
        store: &Store,
        p: &dyn Provider,
        prep: &Prepared,
        before: Option<&AccountRow>,
        secret: &[u8],
        e: &EngineError,
    ) -> LoginEnd {
        let why = e.to_string();
        match before {
            Some(was) => match store.account(&prep.id) {
                Ok(Some(now)) if now.replacing_fp.is_none() => match now.login_epoch {
                    n if n == was.login_epoch + 1 => LoginEnd::Stored,
                    n if n == was.login_epoch => LoginEnd::NotStored(why),
                    _ => LoginEnd::MaybeStored(why),
                },
                _ => LoginEnd::MaybeStored(why),
            },
            None => match (store.account(&prep.id), self.vault.read(&prep.id)) {
                (_, Read::Absent) => LoginEnd::NotStored(why),
                (Ok(Some(_)), Read::Present(entry))
                    if p.fingerprint(&entry) == p.fingerprint(secret) =>
                {
                    LoginEnd::Stored
                }
                _ => LoginEnd::MaybeStored(why),
            },
        }
    }
}

/// `login-failed`, for `why`.
fn failed(why: impl Into<String>) -> EngineError {
    EngineError::LoginFailed { why: why.into() }
}

/// What a store step that failed once `commit_login` stored the login says of it.
const STORED: &str = "the login was stored";

/// `source`, from a store step that failed once `commit_login` had recorded `said`.
fn after_commit(said: &str, source: EngineError) -> EngineError {
    EngineError::LoginCommitFailed {
        said: said.to_owned(),
        source: Box::new(source),
    }
}
