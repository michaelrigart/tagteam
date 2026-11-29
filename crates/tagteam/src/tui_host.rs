//! TUI spec §4.5: the TUI's `Host`, over the CLI's own command path. An action runs as
//! `tagteam <args>` runs: parsed by the CLI's `clap` definition and run by `app::run`. Inside
//! the TUI (`act`) its output is captured and its prompts go to the TUI's dialogs. Once the TUI
//! has handed the terminal back (`act_foreground`), it runs on the terminal itself, and `Run`
//! and `Login` are each a `tagteam` process of their own (§7.3): a login run in-process would
//! take the signals meant for the TUI out of the signal token.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::Parser;
use tagteam_provider::Cancel;
use tagteam_provider::process::{SpawnSpec, exit_code, spawn_session};
use tagteam_tui::host::{Action, ActionOutcome, Ask, Host};

use crate::app::{self, Context, Io};
use crate::cli::Cli;
use crate::prompt::{self, Prompter, TtyPrompter};
use crate::run;

/// R5, TUI spec §7.3 step 4: what the terminal shows once a foreground action is done.
pub const RETURN_PROMPT: &str = "Press Enter to return to tagteam";

/// The TUI's `Host` (TUI spec §4.5).
pub struct CliHost {
    /// The in-TUI actions' context. `env.cancel` is the shutdown token, so a `q` reaches them
    /// and a Ctrl-C meant for a foreground action does not (§2).
    inside: Context,
    /// The foreground actions' context. `env.cancel` is the signal token.
    foreground: Context,
    /// The binary `Run` and `Login` spawn (§7.3 step 3).
    exe: PathBuf,
}

impl CliHost {
    /// `ctx` is the process's context, whose token is the signal token. `exe` is the binary
    /// that `Run` and `Login` spawn as `<exe> --provider P --expect-account ID run N` and
    /// `… login N`: `std::env::current_exe()` in production. `shown` are the settings warnings
    /// the TUI printed at start-up: each in-TUI action reads the settings afresh and leaves
    /// these out (redesign §13), so only a warning that is new or changed since then opens the
    /// result panel. A foreground action's terminal shows its warnings as the CLI does.
    pub fn new(ctx: &Context, shutdown: Cancel, exe: PathBuf, shown: Vec<String>) -> CliHost {
        let mut inside = ctx.clone();
        inside.env.cancel = shutdown;
        // Captured, so never a terminal; `--no-color` keeps it plain either way.
        inside.stdout_terminal = false;
        inside.shown_warnings = shown.into();
        CliHost {
            inside,
            foreground: ctx.clone(),
            exe,
        }
    }

    /// The signal token (§2).
    fn signal(&self) -> &Cancel {
        &self.foreground.env.cancel
    }

    /// §7.3 step 3 for `Run` and `Login`: `tagteam run` or `tagteam login` as a child of the
    /// TUI, in its process group, which is the terminal's foreground group, so Ctrl-C and Ctrl-\
    /// reach the session from the terminal itself (core §14.1). `Login` is a child too because
    /// the login command's own wait takes signals out of the signal token: run in-process, a
    /// SIGTERM meant for the TUI would end the login and then be forgotten. It is waited for as
    /// `run` waits for `claude` (core §12.5): SIGTERM and SIGHUP are forwarded as they arrive,
    /// and a SIGINT is the child's, except one recorded before the child existed, which only the
    /// TUI got and the first look hands on. A forwarded SIGTERM or SIGHUP is recorded again once
    /// the child is reaped, so the TUI shuts down after it (§7.3, §10.2).
    fn run_child(&self, action: &Action) -> ActionOutcome {
        let spec = SpawnSpec {
            program: self.exe.clone(),
            args: action.args().into_iter().map(OsString::from).collect(),
            ..SpawnSpec::default()
        };
        run::pause_point("host-before-spawn");
        let mut child = match spawn_session(&spec, None) {
            Ok(child) => child,
            Err(e) => {
                let err = format!("tagteam: could not start {}: {e}\n", self.exe.display());
                let _ = io::stderr().write_all(err.as_bytes());
                return ActionOutcome::Done {
                    exit: app::EXIT_ERROR,
                    out: String::new(),
                    err,
                };
            }
        };
        let first = run::first_look(child.id(), self.signal());
        let (status, last) = run::wait(&mut child, self.signal());
        if let Some(signal) = shutdown_forwarded(first, last) {
            self.signal().request(signal);
        }
        let exit = match status {
            Ok(status) => exit_code(status),
            Err(e) => {
                let what = match action {
                    Action::Login(_) => "the login's",
                    _ => "the session's",
                };
                let _ = writeln!(
                    io::stderr(),
                    "tagteam: lost track of {what} exit status: {e}"
                );
                app::EXIT_ERROR
            }
        };
        ActionOutcome::Done {
            exit,
            out: String::new(),
            err: String::new(),
        }
    }

    /// §4.5: any other action on the terminal, as the CLI runs it: its own prompter, and the
    /// real stdout and stderr.
    fn run_here(&self, action: &Action) -> ActionOutcome {
        let cli = match parse(action) {
            Ok(cli) => cli,
            Err(err) => {
                let _ = io::stderr().write_all(err.as_bytes());
                return ActionOutcome::Done {
                    exit: app::EXIT_USAGE,
                    out: String::new(),
                    err,
                };
            }
        };
        let mut prompter = TtyPrompter::new(self.signal().clone());
        let (mut out, mut err) = (io::stdout(), io::stderr());
        let exit = app::run(
            cli,
            self.foreground.clone(),
            &mut Io {
                out: &mut out,
                err: &mut err,
                prompter: &mut prompter,
            },
        );
        ActionOutcome::Done {
            exit,
            out: String::new(),
            err: String::new(),
        }
    }
}

impl Host for CliHost {
    fn act(&self, action: &Action, ask: &mut dyn Ask) -> ActionOutcome {
        // In-process, `run` would exec the agent in the TUI's place, and a login would need the
        // terminal: both always run suspended.
        if action.needs_terminal() {
            return ActionOutcome::NeedsTerminal;
        }
        let cli = match parse(action) {
            Ok(cli) => cli,
            Err(err) => {
                return ActionOutcome::Done {
                    exit: app::EXIT_USAGE,
                    out: String::new(),
                    err,
                };
            }
        };
        let mut prompter = Bridge {
            ask,
            needs_terminal: false,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let exit = app::run(
            cli,
            self.inside.clone(),
            &mut Io {
                out: &mut out,
                err: &mut err,
                prompter: &mut prompter,
            },
        );
        // Once the shutdown has begun nothing is handed the terminal: the captured outcome
        // (the CLI's interrupted one) stands.
        if prompter.needs_terminal && self.inside.env.cancel.requested().is_none() {
            return ActionOutcome::NeedsTerminal;
        }
        ActionOutcome::Done {
            exit,
            out: String::from_utf8_lossy(&out).into_owned(),
            err: String::from_utf8_lossy(&err).into_owned(),
        }
    }

    fn act_foreground(&self, action: &Action) -> ActionOutcome {
        // A signal that arrived before the terminal was handed over is the TUI's: nothing
        // runs, and the TUI shuts down or carries on as its loop decides (§10.2).
        if let Some(signal) = self.signal().requested() {
            return ActionOutcome::Done {
                exit: 128 + signal,
                out: String::new(),
                err: "tagteam: interrupted\n".to_owned(),
            };
        }
        let outcome = match action {
            Action::Run(_) | Action::Login(_) => self.run_child(action),
            _ => self.run_here(action),
        };
        wait_for_enter(self.signal());
        outcome
    }
}

/// The forwarded signal to record again once the child is reaped: the last SIGTERM or SIGHUP,
/// from the first look or the wait. A SIGINT the first look handed on is spent with the child,
/// so it is never recorded over a shutdown signal that arrived after the wait's last look.
fn shutdown_forwarded(first: Option<i32>, last: Option<i32>) -> Option<i32> {
    last.or(first).filter(|&signal| signal != libc::SIGINT)
}

/// `action`'s arguments, parsed by the CLI's own definition (§4.5). They are the TUI's own, so
/// a failure is a bug. It is reported as the usage error it is, without the arguments' values
/// (`lib::without_argument_values`'s rule).
fn parse(action: &Action) -> Result<Cli, String> {
    let args = std::iter::once("tagteam".to_owned()).chain(action.args());
    Cli::try_parse_from(args).map_err(|e| format!("tagteam: {}\n", e.kind()))
}

/// R5, §7.3 step 4. A SIGINT recorded by now was the action's, typed at its prompt or in its
/// session: it is spent, so it does not end the wait at once. Only a SIGINT is spent, in one
/// step (`take_if`), so a SIGTERM or SIGHUP that replaced it stays recorded. A SIGTERM or
/// SIGHUP ends the TUI (§10.2), so nothing is waited for. Enter, the end of input, or a signal
/// ends the wait.
fn wait_for_enter(signal: &Cancel) {
    signal.take_if(libc::SIGINT);
    if signal.requested().is_some() {
        return;
    }
    let mut err = io::stderr();
    let _ = write!(err, "{RETURN_PROMPT}");
    let _ = err.flush();
    let _ = prompt::read_terminal_line(signal);
}

/// §4.5: the CLI's prompts, sent to the TUI's dialogs. A person answers there, so the command
/// prompts as it would on a terminal. The keychain unlock is the exception (Appendix A.3): macOS
/// asks for the password on the terminal itself, so `confirm_unlock` declines unasked and
/// notes it, the command fails before touching anything, and `act` hands the action to the
/// terminal. No action asks for a secret; one that did is declined.
struct Bridge<'a> {
    ask: &'a mut dyn Ask,
    needs_terminal: bool,
}

impl Prompter for Bridge<'_> {
    fn interactive(&self) -> bool {
        true
    }

    fn reaches_terminal(&self) -> bool {
        false
    }

    fn confirm(&mut self, question: &str, default_yes: bool) -> bool {
        self.ask.confirm(question, default_yes)
    }

    fn confirm_unlock(&mut self) -> bool {
        self.needs_terminal = true;
        false
    }

    fn choose(&mut self, question: &str, options: &[String]) -> Option<usize> {
        self.ask.choose(question, options)
    }

    fn secret(&mut self, _question: &str) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The TUI's dialogs, recording each confirm's question and default and answering yes.
    #[derive(Default)]
    struct Recording {
        asked: Vec<(String, bool)>,
    }

    impl Ask for Recording {
        fn confirm(&mut self, question: &str, default_yes: bool) -> bool {
            self.asked.push((question.to_owned(), default_yes));
            true
        }
        fn choose(&mut self, question: &str, _options: &[String]) -> Option<usize> {
            panic!("unexpected choice: {question}")
        }
    }

    #[test]
    fn only_a_forwarded_shutdown_signal_is_recorded_again() {
        let (int, term, hup) = (libc::SIGINT, libc::SIGTERM, libc::SIGHUP);
        assert_eq!(shutdown_forwarded(None, None), None);
        assert_eq!(shutdown_forwarded(Some(int), None), None);
        assert_eq!(shutdown_forwarded(Some(term), None), Some(term));
        assert_eq!(shutdown_forwarded(Some(int), Some(hup)), Some(hup));
        assert_eq!(shutdown_forwarded(Some(term), Some(hup)), Some(hup));
    }

    #[test]
    fn the_bridge_hands_the_unlock_over_and_forwards_every_confirm() {
        let mut ask = Recording::default();
        let mut bridge = Bridge {
            ask: &mut ask,
            needs_terminal: false,
        };
        assert!(!bridge.confirm_unlock());
        assert!(bridge.needs_terminal);
        assert!(ask.asked.is_empty(), "{:?}", ask.asked);

        let mut bridge = Bridge {
            ask: &mut ask,
            needs_terminal: false,
        };
        assert!(bridge.confirm(app::UNLOCK_QUESTION, true));
        assert!(!bridge.needs_terminal);
        assert_eq!(ask.asked, [(app::UNLOCK_QUESTION.to_owned(), true)]);
    }
}
