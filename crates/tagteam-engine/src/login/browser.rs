//! Which browser command a login runs (login spec §3.2).

use std::path::PathBuf;

use tagteam_core::{AccountId, ProviderId};

use crate::daemon::find_on_path;
use crate::engine::Engine;
use crate::error::EngineError;
use crate::mappings::resolve_value;
use crate::settings::{BrowserEntry, Settings, config_path};

/// The command a login runs (login spec §3.2): its entry; the program, as `find_on_path`
/// found it, by its OS bytes (a `PATH` directory need not be UTF-8); and the words after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserCommand {
    pub dotted: String,
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Whom a login is for: an account that exists, an email a new account may turn out to hold,
/// or no one yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserTarget {
    Account(AccountId),
    Email(String),
    Anyone,
}

/// The command that applies, if any, and the warnings of the read that chose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserChoice {
    pub command: Option<BrowserCommand>,
    pub warnings: Vec<String>,
}

impl Engine {
    /// Login spec §3.2: which command applies to `target`, from `config.toml` as it stands.
    pub fn login_browser(
        &self,
        provider: &ProviderId,
        target: &BrowserTarget,
    ) -> Result<BrowserChoice, EngineError> {
        let p = self.provider(provider)?;
        let (settings, warnings) = Settings::load(&self.env, provider);
        let login = settings.login;
        let path = config_path(&self.env).display().to_string();
        let refuse = |entry: &str, why: String| {
            EngineError::InvalidInput(format!(
                "{path}: `{entry}` {why}, so this login was not started"
            ))
        };

        let mut applying: Vec<&BrowserEntry> = Vec::new();
        match target {
            BrowserTarget::Account(id) => {
                let store = self.existing_store()?;
                for entry in &login.browsers {
                    let key = entry.key.as_deref().unwrap_or_default();
                    let named = resolve_value(store.as_deref(), &*p, key)?;
                    if named.account().is_some_and(|row| &row.id == id) {
                        applying.push(entry);
                    }
                }
            }
            BrowserTarget::Email(email) => applying.extend(login.browsers.iter().filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.eq_ignore_ascii_case(email))
            })),
            BrowserTarget::Anyone => {}
        }
        if applying.is_empty() {
            applying.extend(&login.browser);
        }

        let mut chosen: Option<(&BrowserEntry, &Vec<String>)> = None;
        for entry in applying {
            let words = entry
                .command
                .as_ref()
                .map_err(|why| refuse(&entry.dotted, why.clone()))?;
            match chosen {
                Some((first, first_words)) if first_words != words => {
                    return Err(refuse(
                        &first.dotted,
                        format!("and `{}` apply and differ", entry.dotted),
                    ));
                }
                Some(_) => {}
                None => chosen = Some((entry, words)),
            }
        }
        let Some((entry, words)) = chosen else {
            return Ok(BrowserChoice {
                command: None,
                warnings,
            });
        };

        let word = &words[0];
        let found = find_on_path(word, self.env.var("PATH")).ok_or_else(|| {
            let what = if word.contains('/') {
                "an executable file"
            } else {
                "on PATH"
            };
            refuse(&entry.dotted, format!("runs `{word}`, which is not {what}"))
        })?;
        let program = if found.is_relative() {
            std::env::current_dir()
                .map_err(|_| {
                    refuse(
                        &entry.dotted,
                        format!("runs `{word}`, which cannot be made absolute"),
                    )
                })?
                .join(found)
        } else {
            found
        };
        Ok(BrowserChoice {
            command: Some(BrowserCommand {
                dotted: entry.dotted.clone(),
                program,
                args: words[1..].to_vec(),
            }),
            warnings,
        })
    }
}
