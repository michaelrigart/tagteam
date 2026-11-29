use std::io;
use std::os::fd::AsFd;
use std::os::unix::process::ExitStatusExt;
use std::process::{ExitStatus, Stdio};

use tagteam_engine::EngineError;
use tagteam_engine::login::{ChildEnd, LoginRequest, LoginStarted, Replace};
use tagteam_provider::Cancel;
use tagteam_provider::process::spawn_session_with;

use crate::app::App;
use crate::app::failure::Failure;
use crate::{render, run, signals};

impl App<'_, '_> {
    /// Login spec §3.1, §3.3 and §3.8: `login`. The agent's own login runs in the foreground in
    /// a throwaway home, and `finish_login` stores what it left. From the engine's `Ok` to
    /// `finish_login` nothing returns early, so every path is cleaned up.
    pub(in crate::app) fn login(
        &mut self,
        account: Option<String>,
        email: Option<String>,
        alias: Option<String>,
        position: Option<u32>,
        yes: bool,
    ) -> Result<(), Failure> {
        let row = match &account {
            Some(input) => Some(self.resolve(input)?),
            None => None,
        };
        let provider = row
            .as_ref()
            .map_or_else(|| self.provider(), |r| r.provider.clone());
        let stdout = if self.json {
            Stdio::from(
                io::stderr()
                    .as_fd()
                    .try_clone_to_owned()
                    .map_err(EngineError::Io)?,
            )
        } else {
            Stdio::inherit()
        };
        if let Err(e) = signals::survive_quit() {
            self.io.warn(&format!(
                "Ctrl-\\ may stop tagteam before the login ends: {e}"
            ));
        }

        let mut request = LoginRequest {
            provider,
            account: row.map(|r| r.id),
            email,
            position,
            alias,
            replace: if yes { Replace::Any } else { Replace::Ask },
        };
        let started = match self.start_login(&request) {
            Err(EngineError::NeedsConfirmation {
                position,
                occupant,
                id,
            }) if self.can_prompt() => {
                self.confirm_replacing(position, &occupant)?;
                request.replace = Replace::Account(id);
                self.start_login(&request)?
            }
            other => other?,
        };

        let ran = run_child(&started, self.engine.cancel(), stdout);
        let done = self.engine.finish_login(started, ran)?;

        let verb = if done.created { "Added" } else { "Logged in" };
        let human = format!(
            "{verb} {} at position {}.\n",
            render::name(&done.account),
            done.account.position
        );
        self.print_account(&human, done.account, Some(done.created));
        let _ = self.io.out.flush();
        for w in &done.warnings {
            self.io.warn(w);
        }
        for n in &done.notes {
            self.io.note(n);
        }
        Ok(())
    }

    /// `start_login`, with the warnings it met printed whatever it returned, less those the
    /// command's own settings load already printed.
    fn start_login(&mut self, request: &LoginRequest) -> Result<LoginStarted, EngineError> {
        let mut warnings = Vec::new();
        let started = self.engine.start_login(request, &mut warnings);
        self.read_warnings(&warnings);
        started
    }
}

/// Login spec §3.3 steps 3 and 4: the child, spawned with the login directory's lock and run to
/// its end. A failed spawn or wait is `finish_login`'s `ran`, and a failed wait is handed over
/// only once the child has been stopped and reaped, as `finish_login` requires.
fn run_child(
    started: &LoginStarted,
    cancel: &Cancel,
    stdout: Stdio,
) -> Result<ChildEnd, EngineError> {
    if let Some(signal) = cancel.take() {
        return Err(EngineError::Interrupted(signal));
    }
    let spec = started.spec();
    let mut child = spawn_session_with(spec, Some(started.lock_fd()), stdout)
        .map_err(|e| run::exec_failed(spec, e))?;
    let first = run::first_look(child.id(), cancel);
    let (status, last) = run::wait(&mut child, cancel);
    match status {
        Ok(status) => Ok(ended(status, last.or(first))),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(EngineError::Io(e))
        }
    }
}

/// Login spec §3.3 step 4: a signal forwarded to the child, a death by signal, or an exit of
/// 128 + SIGHUP, SIGINT or SIGTERM is `Signalled`; any other exit is `Exited`.
fn ended(status: ExitStatus, forwarded: Option<i32>) -> ChildEnd {
    if let Some(signal) = forwarded.or(status.signal()) {
        return ChildEnd::Signalled(signal);
    }
    let code = status.code().unwrap_or(-1);
    match code - 128 {
        signal @ (libc::SIGHUP | libc::SIGINT | libc::SIGTERM) => ChildEnd::Signalled(signal),
        _ => ChildEnd::Exited(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_ends_as_signalled_when_it_died_by_signal_or_was_sent_one() {
        let exited = |code: i32| ExitStatus::from_raw(code << 8);
        let killed = |signal: i32| ExitStatus::from_raw(signal);
        assert_eq!(ended(killed(libc::SIGKILL), None), ChildEnd::Signalled(9));
        assert_eq!(ended(exited(130), None), ChildEnd::Signalled(2));
        assert_eq!(ended(exited(0), Some(15)), ChildEnd::Signalled(15));
        assert_eq!(ended(exited(1), None), ChildEnd::Exited(1));
        assert_eq!(ended(exited(0), None), ChildEnd::Exited(0));
    }
}
