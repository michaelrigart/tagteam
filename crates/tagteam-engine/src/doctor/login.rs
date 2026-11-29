use std::io;
use std::path::Path;

use tagteam_provider::{Check, Env, Provider};

use crate::daemon::find_on_path;
use crate::login::dir::{EntryState, inspect_entry, login_entries, login_root, real_login_root};
use crate::settings::{Settings, config_path};

use super::{Id, Run};

/// What doctor says of a directory `tagteam login` left (login spec §3.7).
const LEFTOVER_FIX: &str =
    "`tagteam login` and `tagteam purge` each try to clean it up, and say what stops them";

/// Login spec §3.7: each entry of `login/` whose `lock` is free, a directory a killed `tagteam
/// login` left, and each that is not one tagteam made. An entry whose `lock` is held is a
/// running login's. `login/` is read through `real_login_root` and `inspect_entry` alone, so
/// nothing is followed, nothing but a regular file is opened, and nothing is swept.
fn leftovers(env: &Env) -> Vec<Check> {
    let root = login_root(env);
    let foreign = |path: &Path, fix: String| {
        Check::warn(
            Id::LOGIN_LEFTOVER,
            format!(
                "{} under tagteam's login directories is not one tagteam made",
                path.display()
            ),
        )
        .fix(fix)
    };
    let unreadable = |path: &Path, e: &io::Error, fix: String| {
        Check::warn(
            Id::LOGIN_LEFTOVER,
            format!(
                "{} cannot be looked at ({e}), so what `tagteam login` left there is not checked",
                path.display()
            ),
        )
        .fix(fix)
    };
    let real = match real_login_root(env) {
        Ok(Some(real)) => real,
        Ok(None) => return Vec::new(),
        Err(_) => {
            let fix = format!("move it out of {}", env.data_dir().display());
            return vec![foreign(&root, fix)];
        }
    };
    let entries = match login_entries(&real) {
        Ok(entries) => entries,
        Err(e) => {
            let fix = format!("make {} readable by this user", real.display());
            return vec![unreadable(&real, &e, fix)];
        }
    };
    let move_out = format!("move it out of {}", root.display());
    let mut found = Vec::new();
    for entry in entries {
        match inspect_entry(&entry) {
            Ok(EntryState::Free) => found.push(
                Check::warn(
                    Id::LOGIN_LEFTOVER,
                    format!(
                        "{} is a directory `tagteam login` left; it may hold a login outside the vault",
                        entry.display()
                    ),
                )
                .fix(LEFTOVER_FIX),
            ),
            Ok(EntryState::Held) => {}
            Ok(EntryState::NotADirectory | EntryState::BadLock) => {
                found.push(foreign(&entry, move_out.clone()));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => found.push(unreadable(&entry, &e, move_out.clone())),
        }
    }
    found
}

impl Run<'_> {
    /// Login spec §3.7, for tagteam as a whole: what `leftovers` finds.
    pub(super) fn login_leftovers(&mut self) {
        for check in leftovers(&self.engine.env) {
            self.push(None, check);
        }
    }

    /// Login spec §3.2, for `p`: each browser entry of `config.toml` that is no command, or whose
    /// program `find_on_path` does not find.
    pub(super) fn login(&mut self, p: &dyn Provider) {
        let id = p.id();
        let file = config_path(&self.engine.env);
        let login = Settings::load(&self.engine.env, &id).0.login;
        let path = self.engine.env.var("PATH");
        for entry in login.browser.iter().chain(&login.browsers) {
            let dotted = &entry.dotted;
            let check = match &entry.command {
                Err(why) => Check::warn(
                    Id::LOGIN_BROWSER,
                    format!("{}: `{dotted}` {why}", file.display()),
                )
                .fix(format!("edit `{dotted}` in {}", file.display())),
                Ok(words) if find_on_path(&words[0], path).is_none() => {
                    let word = &words[0];
                    let what = if word.contains('/') {
                        "an executable file"
                    } else {
                        "on PATH"
                    };
                    Check::warn(
                        Id::LOGIN_BROWSER,
                        format!(
                            "{}: `{dotted}` runs `{word}`, which is not {what}",
                            file.display()
                        ),
                    )
                    .fix(format!(
                        "install `{word}`, or edit `{dotted}` in {}",
                        file.display()
                    ))
                }
                Ok(_) => continue,
            };
            self.push(Some(&id), check);
        }
    }
}
