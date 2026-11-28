//! `tagteam login` (login spec): the browser command a login runs, and the directory it runs in.

use std::os::fd::RawFd;

use tagteam_core::validate::is_valid_email;
use tagteam_core::{AccountId, ProviderId};
use tagteam_provider::{Provider, SpawnSpec};

use crate::daemon::find_on_path;
use crate::engine::{Engine, GuardRequest};
use crate::error::EngineError;
use crate::lifecycle::alias_arg;
use crate::store::AccountRow;

use self::browser::BrowserTarget;
use self::dir::{HeldDir, SetUp};

pub mod browser;
pub mod dir;

/// The domain of the email `add-token` makes up for an account added without one (§10.2): no
/// login page can be filled in with it.
const PLACEHOLDER_DOMAIN: &str = "@token.local";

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

/// A login set up and not yet finished: its directory and the child to run.
pub struct LoginStarted {
    dir: HeldDir,
    spec: SpawnSpec,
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

    /// Login spec §3.3 steps 1 and 2: every refusal before anything exists, then the login
    /// directory under one short hold of the mutation guard. Every warning it meets is pushed
    /// onto `warnings`, whatever it returns.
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
        alias_arg(req.alias.as_deref())?;
        if req.email.as_deref().is_some_and(|e| !is_valid_email(e)) {
            return Err(EngineError::InvalidInput(
                "--email is not an email address".to_owned(),
            ));
        }
        self.next_position_precheck(&req.provider, req.position)?;
        if let (Some(position), Some(store)) = (req.position, self.existing_store()?)
            && let Some(occupant) = store
                .find_by_position(&req.provider, position)?
                .filter(|o| req.account.as_ref() != Some(&o.id))
            && match &req.replace {
                Replace::Ask => true,
                Replace::Any => false,
                Replace::Account(id) => id != &occupant.id,
            }
        {
            return Err(EngineError::NeedsConfirmation {
                position,
                occupant: occupant.label,
                id: occupant.id,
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

        let email = match &req.account {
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
                row.email.filter(|e| !e.ends_with(PLACEHOLDER_DOMAIN))
            }
            None => req.email.clone(),
        };
        let args = p
            .login_args(email.as_deref())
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
        Ok(LoginStarted { dir, spec })
    }
}
