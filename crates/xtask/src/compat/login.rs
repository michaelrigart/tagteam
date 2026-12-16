//! `cargo xtask compat login` (§15.4): the dedicated test account, logged in once by you through
//! `tagteam login`, and kept in the compat store with a setup token for the same account. Never
//! an account in daily use: compat refreshes its login, which would consume your own copy.

use std::cell::RefCell;
use std::fs;
use std::io::{IsTerminal as _, Write};
use std::path::PathBuf;

use tagteam_provider::Cancel;

use super::ctx::{ALIAS_OAUTH, ALIAS_SETUP_TOKEN, Account, Ctx, account, real_items};
use super::guard::Roots;
use super::keychain::VaultKeychain;
use super::layout::{self, Layout, make_scratch};
use super::report::{EXIT_HARNESS, EXIT_PASS, Redactor};
use super::run::{
    base_env, build_tagteam, ensure_state_dir, take_run_lock, user_homes, workspace_root,
};
use super::sys::{CAUGHT, HarnessError, cancel, catch_signals, harness, interrupted, which_in};

/// Said before `claude setup-token`, which prints the token it makes on the terminal.
const SETUP_TOKEN_WARNING: &str = "\nNow a setup token for the same account: `claude setup-token` opens the browser and then SHOWS THE TOKEN ON THIS SCREEN.\n\
     Paste it only at tagteam's prompt, which follows, and nowhere else. If it leaks (a log, a screenshot, a shared terminal), revoke it.\n\
     Once tagteam has stored it, this screen and its scrollback are cleared.\n";

/// Home, erase the screen, erase the scrollback.
const CLEAR_SCREEN: &str = "\x1b[H\x1b[2J\x1b[3J";

/// Clears the screen and the terminal's scrollback on `out`, and says so, but only when `out` is
/// a terminal: into a pipe or a file the escape sequence would be noise, and nothing there
/// shows the token. Best effort; a failed write is no failure of the login.
fn clear_screen(out: &mut impl Write, is_terminal: bool) -> bool {
    if !is_terminal {
        return false;
    }
    let _ = write!(out, "{CLEAR_SCREEN}");
    let _ = writeln!(
        out,
        "cargo xtask compat login: cleared the screen and its scrollback, which showed the setup token."
    );
    let _ = out.flush();
    true
}

pub fn login() -> u8 {
    if let Err(e) = catch_signals(cancel(), &CAUGHT) {
        eprintln!("cargo xtask compat login: could not catch signals: {e}");
        return EXIT_HARNESS;
    }
    // By the time it returns the vault is locked again and the run lock let go of.
    finish(run_login(), cancel())
}

/// What `compat login` prints and exits with: 0 once the store holds both accounts, 128 + n
/// after signal n, 2 after any other failure.
fn finish(done: Result<(), HarnessError>, token: &Cancel) -> u8 {
    match (done, token.requested()) {
        (Ok(()), None) => {
            eprintln!(
                "cargo xtask compat login: the test account and its setup token are in the compat store"
            );
            EXIT_PASS
        }
        (Ok(()), Some(n)) => {
            eprintln!("cargo xtask compat login: {}", interrupted(n));
            128 + n as u8
        }
        (Err(e), signal) => {
            eprintln!("cargo xtask compat login: {e}");
            signal.map_or(EXIT_HARNESS, |n| 128 + n as u8)
        }
    }
}

fn run_login() -> Result<(), HarnessError> {
    let macos = cfg!(target_os = "macos");
    let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| harness("HOME is not set"))?);
    let state = ensure_state_dir()?;
    let _lock = take_run_lock()?;
    let workspace = workspace_root();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let claude = which_in("claude", &path).ok_or_else(|| harness("claude is not on PATH"))?;
    let tagteam = build_tagteam(&workspace)?;
    let layout = Layout {
        reports: layout::reports_dir(&workspace, std::env::var_os("CARGO_TARGET_DIR").as_deref()),
        workspace,
        state: fs::canonicalize(&state)?,
        scratch: make_scratch()?,
    };
    login_in(layout, home, &path, claude, tagteam, macos, cancel())
}

/// The login in its scratch directory, which goes on every path. `tagteam login` keeps the
/// login in its own throwaway home under the compat store and cleans that up itself, so the
/// directory holds only the home `claude setup-token` runs in and the children's work
/// directory. A directory that cannot be removed is an error naming it: this is the user's
/// terminal, not the log, so the path is printed.
fn login_in(
    layout: Layout,
    home: PathBuf,
    path: &std::ffi::OsStr,
    claude: PathBuf,
    tagteam: PathBuf,
    macos: bool,
    token: &Cancel,
) -> Result<(), HarnessError> {
    let scratch = layout.scratch.clone();
    let done = log_in(layout, home, path, claude, tagteam, macos, token);
    let removed = fs::remove_dir_all(&scratch).map_err(|e| {
        harness(format!(
            "could not remove the scratch directory {}: {e}",
            scratch.display()
        ))
    });
    stored_then(done, removed)
}

/// `done`, with what `cleanup` failed with after it: `done`'s error comes first. When `done`
/// passed, the store holds both accounts, and a failed `cleanup` says so before its own error:
/// the user must not take the exit code for a login to redo.
fn stored_then(
    done: Result<(), HarnessError>,
    cleanup: Result<(), HarnessError>,
) -> Result<(), HarnessError> {
    match (done, cleanup) {
        (Err(e), Err(c)) => Err(harness(format!("{e}\n{c}"))),
        (Err(e), Ok(())) => Err(e),
        (Ok(()), Err(c)) => Err(harness(format!(
            "the test account and its setup token are in the compat store, but {c}"
        ))),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn log_in(
    layout: Layout,
    home: PathBuf,
    path: &std::ffi::OsStr,
    claude: PathBuf,
    tagteam: PathBuf,
    macos: bool,
    token: &Cancel,
) -> Result<(), HarnessError> {
    let vault = if macos {
        let file = layout.vault_keychain();
        Some(if file.exists() {
            VaultKeychain::open(&file, &layout.vault_password())?.unlock()?
        } else {
            VaultKeychain::create(&file, &layout.vault_password())?
        })
    } else {
        None
    };
    let roots = Roots {
        scratch: layout.scratch.clone(),
        state: layout.state.clone(),
        users: user_homes(&home),
        home: home.clone(),
        user: std::env::var("USER").ok(),
    };
    let base = base_env(
        &layout,
        &home,
        path,
        vault.as_ref().map(|v| v.path.as_path()),
    );
    let ctx = Ctx {
        layout,
        roots,
        tagteam,
        claude,
        macos,
        oauth: Account::default(),
        setup_token: None,
        vault,
        base,
        activation_config: None,
        live_active: false,
        ssh: None,
        // Nothing login captures is written anywhere: token-shaped runs only.
        redact: Redactor::default(),
        cancel: token.clone(),
        daemons: Vec::new(),
        items: real_items(macos),
        claimed: RefCell::new(Vec::new()),
    };
    let live = ctx.live();
    let done = match ctx.claim(&live) {
        Ok(()) => stored_then(log_in_steps(&ctx, &live), ctx.forget_claimed(&live)),
        Err(e) => Err(e),
    };
    let locked = ctx.vault.as_ref().map_or(Ok(()), |v| v.lock());
    stored_then(done, locked)
}

/// What runs in the claimed `live` home: `tagteam login`, the setup token, and the check that
/// compat's vault holds both.
fn log_in_steps(ctx: &Ctx, live: &str) -> Result<(), HarnessError> {
    ctx.roots.services(live)?;
    ctx.seed_trust(live)?;

    let renewal = ctx.layout.data_dir().join("tagteam.db").is_file()
        && account(&ctx.list()?, ALIAS_OAUTH).is_some();
    eprintln!(
        "\nLog in with the dedicated test account in the browser that opens, or paste the code where claude asks for it.\n\
         Never use an account you work with: compat refreshes its login.\n"
    );
    let args: &[&str] = if renewal {
        &["login", ALIAS_OAUTH]
    } else {
        &["login", "--alias", ALIAS_OAUTH]
    };
    if ctx.tagteam(args).attached(&ctx.roots)? != Some(0) {
        return Err(harness(
            "tagteam login failed; its own message, above, says why and whether anything was stored. The compat store keeps one test account: to use another, delete the store and run this again.",
        ));
    }

    eprintln!("{SETUP_TOKEN_WARNING}");
    if ctx.claude(live, &["setup-token"]).attached(&ctx.roots)? != Some(0) {
        return Err(harness(
            "claude setup-token failed; the stored setup token was not touched",
        ));
    }
    let _ = ctx.tagteam(&["remove", ALIAS_SETUP_TOKEN]).run(&ctx.roots);
    eprintln!("\nPaste the token at tagteam's prompt; it is not echoed.\n");
    if ctx
        .tagteam(&["add-token", "--alias", ALIAS_SETUP_TOKEN])
        .attached(&ctx.roots)?
        != Some(0)
    {
        return Err(harness("tagteam add-token failed"));
    }
    clear_screen(&mut std::io::stderr(), std::io::stderr().is_terminal());

    let list = ctx.list()?;
    let (Some(oauth), Some(setup)) = (
        account(&list, ALIAS_OAUTH),
        account(&list, ALIAS_SETUP_TOKEN),
    ) else {
        return Err(harness(
            "the compat store lacks compat-oauth or compat-setup-token",
        ));
    };
    // The login is trusted only once compat's own vault is seen to hold it. A `tagteam` that
    // ignored the vault hook (a build without `test-support`) would have stored it in the
    // default keychain instead.
    for (alias, id) in [(ALIAS_OAUTH, &oauth.id), (ALIAS_SETUP_TOKEN, &setup.id)] {
        if let Err(e) = ctx.vault_credential(id) {
            return Err(harness(format!(
                "compat's vault does not hold {alias} ({e}); the stored login may be in the default keychain (is `tagteam` built with test-support?)"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::time::Duration;

    use super::*;
    use crate::compat::keychain::random_hex;
    use crate::compat::sys::{shell_quote, wait_until};

    /// A new directory under the temporary directory, by its canonical path.
    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "xtask-login-{tag}-{}",
            &random_hex().unwrap()[..12]
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// A fake `claude` and `tagteam` in `bin`, which both append their arguments to `bin/calls`.
    /// `tagteam login` waits for `bin/go` (5 s at most) when `bin/wait` exists, says so in
    /// `bin/ready`, and exits `login_exit`; on 0 it makes the store's database and the account's
    /// row (`bin/row-oauth`), and its vault file when `vault`. `add-token` and `remove` make and
    /// delete the setup token's row (`bin/row-setup`), `add-token` also makes its vault file when
    /// `vault` unless `bin/no-setup-vault` exists, and `list --json` names the rows that
    /// exist. A row and a vault file are separate files (the Linux file vault: these tests run
    /// with `macos` false). `claude setup-token` leaves a directory it cannot delete when
    /// `bin/stuck` exists, swaps its home for a link when `bin/swap` exists, and exits 1 when
    /// `bin/no-token` exists.
    fn fakes(bin: &Path, login_exit: i32, vault: bool) -> (PathBuf, PathBuf) {
        let store = |id: &str| {
            if vault {
                format!(
                    r#"mkdir -p "$XDG_DATA_HOME/tagteam/vault" && printf '%s' '{{}}' > "$XDG_DATA_HOME/tagteam/vault/{id}.json""#
                )
            } else {
                ":".into()
            }
        };
        let at = |name: &str| shell_quote(&bin.join(name).to_string_lossy());
        let claude = script(
            bin,
            "claude",
            &r#"printf '%s\n' "claude $*" >> @calls@
if [ "$1" = setup-token ] && [ -e @stuck@ ]; then
    mkdir -p "$CLAUDE_CONFIG_DIR/kept" && : > "$CLAUDE_CONFIG_DIR/kept/file" && chmod 0500 "$CLAUDE_CONFIG_DIR/kept"
fi
if [ "$1" = setup-token ] && [ -e @swap@ ]; then
    rm -rf "$CLAUDE_CONFIG_DIR" && mkdir "$CLAUDE_CONFIG_DIR.real" && ln -s "$CLAUDE_CONFIG_DIR.real" "$CLAUDE_CONFIG_DIR"
fi
if [ "$1" = setup-token ] && [ -e @no_token@ ]; then
    exit 1
fi
exit 0
"#
            .replace("@calls@", &at("calls"))
            .replace("@stuck@", &at("stuck"))
            .replace("@swap@", &at("swap"))
            .replace("@no_token@", &at("no-token")),
        );
        let tagteam = script(
            bin,
            "tagteam",
            &r#"printf '%s\n' "$*" >> @calls@
case "$1" in
login)
    if [ -e @wait@ ]; then
        : > @ready@
        i=0; while [ ! -e @go@ ] && [ $i -lt 50 ]; do sleep 0.1; i=$((i+1)); done
    fi
    if [ @login_exit@ -eq 0 ]; then
        mkdir -p "$XDG_DATA_HOME/tagteam" && : > "$XDG_DATA_HOME/tagteam/tagteam.db" && : > @row_oauth@ && @store1@
    fi
    exit @login_exit@ ;;
add-token)
    : > @row_setup@
    if [ ! -e @no_setup_vault@ ]; then @store2@; fi
    exit 0 ;;
remove) rm -f @row_setup@; exit 0 ;;
list)
    rows=''
    [ -e @row_oauth@ ] && rows='{"alias":"compat-oauth","id":"1","position":1}'
    if [ -e @row_setup@ ]; then
        [ -n "$rows" ] && rows="$rows,"
        rows="$rows"'{"alias":"compat-setup-token","id":"2","position":2}'
    fi
    printf '%s' "{\"accounts\":[$rows]}" ;;
esac
exit 0
"#
            .replace("@calls@", &at("calls"))
            .replace("@wait@", &at("wait"))
            .replace("@ready@", &at("ready"))
            .replace("@go@", &at("go"))
            .replace("@login_exit@", &login_exit.to_string())
            .replace("@row_oauth@", &at("row-oauth"))
            .replace("@row_setup@", &at("row-setup"))
            .replace("@no_setup_vault@", &at("no-setup-vault"))
            .replace("@store1@", &store("1"))
            .replace("@store2@", &store("2")),
        );
        (claude, tagteam)
    }

    /// `login_in` with the fakes in `bin`, in a new scratch directory and the compat store
    /// `bin/state`, which a second call on the same `bin` finds as the first left it: its
    /// result, and the directory.
    fn login_with(
        bin: &Path,
        login_exit: i32,
        vault: bool,
        token: &Cancel,
    ) -> (Result<(), HarnessError>, PathBuf) {
        let (claude, tagteam) = fakes(bin, login_exit, vault);
        let state = bin.join("state");
        fs::create_dir_all(&state).unwrap();
        let home = temp("home");
        let layout = Layout {
            workspace: PathBuf::from("/w"),
            reports: PathBuf::from("/w/target/compat"),
            state,
            scratch: make_scratch().unwrap(),
        };
        let scratch = layout.scratch.clone();
        let path = std::ffi::OsStr::new("/bin:/usr/bin");
        let done = login_in(layout, home.clone(), path, claude, tagteam, false, token);
        fs::remove_dir_all(home).unwrap();
        (done, scratch)
    }

    fn calls(bin: &Path) -> Vec<String> {
        fs::read_to_string(bin.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn the_screen_and_scrollback_are_cleared_only_on_a_terminal() {
        let mut piped = Vec::new();
        assert!(!clear_screen(&mut piped, false));
        assert!(piped.is_empty(), "nothing is written to a pipe or a file");

        let mut terminal = Vec::new();
        assert!(clear_screen(&mut terminal, true));
        let shown = String::from_utf8(terminal).unwrap();
        assert!(shown.starts_with("\x1b[H\x1b[2J\x1b[3J"), "{shown:?}");
        assert!(shown.contains("scrollback"), "{shown:?}");
    }

    #[test]
    fn the_warning_before_setup_token_says_where_to_paste_and_to_revoke_a_leak() {
        for needle in [
            "SHOWS THE TOKEN ON THIS SCREEN",
            "only at tagteam's prompt",
            "nowhere else",
            "revoke",
        ] {
            assert!(SETUP_TOKEN_WARNING.contains(needle), "{needle}");
        }
    }

    #[test]
    fn a_first_login_names_the_alias_and_a_renewal_names_the_account() {
        let _serial = crate::compat::sys::serial();
        let bin = temp("bin");
        let token = Cancel::new();
        let (done, scratch) = login_with(&bin, 0, true, &token);
        assert_eq!(done, Ok(()));
        assert!(!scratch.exists(), "the scratch directory goes");
        let first = calls(&bin);
        assert_eq!(
            first[..4],
            [
                "login --alias compat-oauth",
                "claude setup-token",
                "remove compat-setup-token",
                "add-token --alias compat-setup-token",
            ],
            "{first:?}"
        );
        assert!(!first.iter().any(|l| l == "add --alias compat-oauth"));
        assert!(
            first
                .iter()
                .all(|l| !l.starts_with("claude") || l == "claude setup-token"),
            "no bare claude: {first:?}"
        );
        assert_eq!(finish(done, &token), EXIT_PASS);

        let token = Cancel::new();
        let (done, scratch) = login_with(&bin, 0, true, &token);
        assert_eq!(done, Ok(()));
        assert!(!scratch.exists());
        let second = calls(&bin)[first.len()..].to_vec();
        let login = second.iter().position(|l| l.starts_with("login"));
        assert_eq!(
            login.map(|i| second[i].as_str()),
            Some("login compat-oauth"),
            "{second:?}"
        );
        assert!(
            second[..login.unwrap()].iter().any(|l| l == "list --json"),
            "the store is asked before the login: {second:?}"
        );
        assert_eq!(finish(done, &token), EXIT_PASS);
        fs::remove_dir_all(bin).unwrap();
    }

    #[test]
    fn a_failed_or_interrupted_tagteam_login_stops_there_and_leaves_no_scratch_directory() {
        let _serial = crate::compat::sys::serial();
        let bin = temp("bin");
        let token = Cancel::new();
        let (done, scratch) = login_with(&bin, 1, true, &token);
        let message = done.clone().unwrap_err().0;
        assert!(message.starts_with("tagteam login failed"), "{message}");
        for fact in ["whether anything was stored", "delete the store"] {
            assert!(message.contains(fact), "{fact}: {message}");
        }
        let seen = calls(&bin);
        assert!(
            !seen
                .iter()
                .any(|l| l.contains("setup-token") || l.contains("add-token")),
            "{seen:?}"
        );
        assert!(!scratch.exists());
        assert_eq!(finish(done, &token), EXIT_HARNESS);

        let waiting = temp("bin");
        fs::write(waiting.join("wait"), "").unwrap();
        let token = Cancel::new();
        let (signaller, watched) = (token.clone(), waiting.clone());
        let interrupt = std::thread::spawn(move || {
            let ready = wait_until(Duration::from_secs(10), || watched.join("ready").exists());
            signaller.request(2);
            fs::write(watched.join("go"), "").unwrap();
            ready
        });
        let (done, scratch) = login_with(&waiting, 0, true, &token);
        assert!(interrupt.join().unwrap(), "tagteam login was started");
        let message = done.clone().unwrap_err().0;
        assert!(message.starts_with("interrupted by SIGINT"), "{message}");
        assert!(!scratch.exists());
        assert_eq!(finish(done, &token), 130);
        for dir in [bin, waiting] {
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_failed_setup_token_keeps_the_stored_one() {
        let _serial = crate::compat::sys::serial();
        let bin = temp("bin");
        let token = Cancel::new();
        let (done, _) = login_with(&bin, 0, true, &token);
        assert_eq!(done, Ok(()));
        let first = calls(&bin).len();
        assert!(bin.join("row-setup").exists());

        fs::write(bin.join("no-token"), "").unwrap();
        let (done, scratch) = login_with(&bin, 0, true, &token);
        let message = done.clone().unwrap_err().0;
        assert!(message.contains("claude setup-token failed"), "{message}");
        let second = calls(&bin)[first..].to_vec();
        assert!(
            second.iter().any(|l| l == "claude setup-token"),
            "{second:?}"
        );
        assert!(
            !second
                .iter()
                .any(|l| l.contains("remove") || l.contains("add-token")),
            "{second:?}"
        );
        assert!(bin.join("row-setup").exists(), "the stored token is kept");
        assert!(!scratch.exists());
        assert_eq!(finish(done, &token), EXIT_HARNESS);
        fs::remove_dir_all(&bin).unwrap();
    }

    #[test]
    fn a_login_the_vault_does_not_hold_fails_though_the_store_lists_it() {
        let _serial = crate::compat::sys::serial();
        // A `tagteam` that ignored the vault hook added both accounts somewhere else (the
        // default keychain): the store lists them, compat's vault holds nothing.
        let bin = temp("bin");
        let token = Cancel::new();
        let (done, scratch) = login_with(&bin, 0, false, &token);
        let message = done.clone().unwrap_err().0;
        assert!(
            message.contains("compat's vault does not hold compat-oauth")
                && !message.contains("compat-setup-token")
                && message.contains("default keychain"),
            "{message}"
        );
        assert!(!scratch.exists());
        assert_eq!(finish(done, &token), EXIT_HARNESS);
        fs::remove_dir_all(&bin).unwrap();
    }

    #[test]
    fn a_setup_token_the_vault_does_not_hold_fails_though_the_login_is_kept() {
        let _serial = crate::compat::sys::serial();
        let bin = temp("bin");
        fs::write(bin.join("no-setup-vault"), "").unwrap();
        let token = Cancel::new();
        let (done, scratch) = login_with(&bin, 0, true, &token);
        assert!(bin.join("row-oauth").exists() && bin.join("row-setup").exists());
        let message = done.clone().unwrap_err().0;
        assert!(
            message.contains("compat's vault does not hold compat-setup-token")
                && !message.contains("compat-oauth"),
            "{message}"
        );
        assert!(!scratch.exists());
        assert_eq!(finish(done, &token), EXIT_HARNESS);
        fs::remove_dir_all(&bin).unwrap();
    }

    #[test]
    fn a_scratch_directory_that_cannot_be_removed_is_an_error() {
        let _serial = crate::compat::sys::serial();
        let bin = temp("bin");
        fs::write(bin.join("stuck"), "").unwrap();
        let token = Cancel::new();
        let (done, scratch) = login_with(&bin, 0, true, &token);
        let kept = scratch.join("live/kept");
        fs::set_permissions(&kept, fs::Permissions::from_mode(0o700)).unwrap();
        let existed = scratch.exists();
        fs::remove_dir_all(&scratch).unwrap();
        assert!(existed, "the directory could not be removed");
        let message = done.clone().unwrap_err().0;
        assert!(
            message.starts_with(&format!(
                "the test account and its setup token are in the compat store, but could not remove the scratch directory {}",
                scratch.display()
            )),
            "{message}"
        );
        assert_eq!(finish(done, &token), EXIT_HARNESS);
        fs::remove_dir_all(&bin).unwrap();
    }

    #[test]
    fn the_claimed_home_is_forgotten_whether_or_not_the_setup_token_came() {
        let _serial = crate::compat::sys::serial();
        // What forgetting does to a home that became a link is its refusal, which only a call
        // can report: the scratch directory goes either way.
        let refusal = "is no longer the directory this run made";
        let bin = temp("bin");
        fs::write(bin.join("swap"), "").unwrap();
        let token = Cancel::new();
        let (done, scratch) = login_with(&bin, 0, true, &token);
        let message = done.clone().unwrap_err().0;
        assert!(
            message.starts_with("the test account and its setup token are in the compat store")
                && message.contains(refusal),
            "{message}"
        );
        assert!(!scratch.exists());
        assert_eq!(finish(done, &token), EXIT_HARNESS);

        fs::write(bin.join("no-token"), "").unwrap();
        let (done, scratch) = login_with(&bin, 0, true, &token);
        let message = done.clone().unwrap_err().0;
        assert!(
            message.starts_with("claude setup-token failed") && message.contains(refusal),
            "{message}"
        );
        assert!(!scratch.exists());
        assert_eq!(finish(done, &token), EXIT_HARNESS);
        fs::remove_dir_all(&bin).unwrap();
    }
}
