//! One `cargo xtask compat` run: setup, the checks phase by phase, teardown, `--bless`, and the
//! report. Teardown runs once setup has made the scratch directory and every child of the
//! harness has ended: it takes the test account's newest generation back into the vault before
//! it deletes anything. Whatever ends the checks, every daemon a check started is stopped and
//! verified first (`Ctx::stop_daemons`). SIGINT, SIGTERM and SIGHUP stop a run at its next wait
//! instead of where they land: every child and daemon ends, nothing is torn down, the vault is
//! locked again, the run lock is let go of last, and the run exits 128 + the signal's number.
//!
//! A run of only the checks that need no account (`store_less`) opens neither the compat store's
//! database nor its vault (it still takes the run lock in the store's directory): its setup
//! stops before the account is looked up, and its teardown (`teardown_store_less`) only removes
//! the scratch directory.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tagteam_cc::ItemKind;
use tagteam_provider::Cancel;
use tagteam_provider::atomic::ensure_private_dir;

use super::CompatArgs;
use super::checks::{CHECKS, metas};
use super::ctx::{
    ALIAS_API_KEY, ALIAS_OAUTH, ALIAS_SETUP_TOKEN, Account, Ctx, ItemLookup, account, now_ms,
    real_items,
};
use super::gate;
use super::guard::Roots;
use super::keychain::{Unlocked, VAULT_KEYCHAIN, VaultKeychain};
use super::layout::{self, Layout, RunLock, make_scratch};
use super::registry::{Flags, Phase, select};
use super::report::{
    CheckResult, EXIT_HARNESS, Evidence, Outcome, Report, TEARDOWN_LAST, TEARDOWN_NO_STORE,
    teardown_finished,
};
use super::store;
use super::sys::{
    CAUGHT, HarnessError, Ran, cancel, catch_signals, drain, harness, interrupted, quiesce,
    spawn_interactive, tail, wait_interactive, which_in,
};
use super::version::{CcVersion, blessed};

/// Claude Code's managed settings, which apply to every home and so to every check.
const MANAGED_SETTINGS: [&str; 2] = [
    "/Library/Application Support/ClaudeCode/managed-settings.json",
    "/etc/claude-code/managed-settings.json",
];

pub fn workspace_root() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::canonicalize(&here).unwrap_or(here)
}

pub fn tested_version_file(workspace: &Path) -> PathBuf {
    workspace.join("crates/tagteam-cc/compat/tested-cc-version")
}

fn note(label: &str, value: Value) -> Evidence {
    Evidence {
        label: label.to_owned(),
        value,
        ok: None,
    }
}

/// `cargo build -p tagteam --features test-support`, and the binary it made. The path is
/// cargo's own report (`executable` of the `tagteam` bin's `compiler-artifact` record), so it
/// follows `CARGO_TARGET_DIR`, `[build] target-dir` and `[build] target`: a guessed path could
/// name a stale build without `test-support`, which ignores `TAGTEAM_TEST_VAULT_KEYCHAIN`.
pub fn build_tagteam(workspace: &Path) -> Result<PathBuf, HarnessError> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    // Unbounded in time, so a cancellation point (`wait_interactive`): cargo shares the
    // harness's group and terminal, and a signal ends it before the run starts anything.
    let mut build = Command::new(cargo);
    build
        .args([
            "build",
            "--quiet",
            "--message-format=json-render-diagnostics",
            "--package",
            "tagteam",
            "--features",
            "test-support",
        ])
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .stdout(Stdio::piped());
    let mut child =
        spawn_interactive(&mut build).map_err(|e| harness(format!("could not run cargo: {e}")))?;
    let stdout = drain(child.stdout.take());
    let status = wait_interactive(&mut child, cancel())?;
    let stdout = stdout
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap_or_default();
    if !status.success() {
        return Err(harness(
            "cargo build -p tagteam --features test-support failed",
        ));
    }
    tagteam_executable(&String::from_utf8_lossy(&stdout)).ok_or_else(|| {
        harness("cargo build reported no executable for the tagteam binary; refusing to guess one")
    })
}

/// The `executable` of the last `compiler-artifact` record for the `tagteam` bin target in
/// cargo's `--message-format=json` output (one JSON object per line; other lines are ignored).
pub fn tagteam_executable(cargo_json: &str) -> Option<PathBuf> {
    cargo_json
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| {
            m["reason"] == "compiler-artifact"
                && m["target"]["name"] == "tagteam"
                && m["target"]["kind"]
                    .as_array()
                    .is_some_and(|k| k.iter().any(|k| k == "bin"))
        })
        .filter_map(|m| m["executable"].as_str().map(PathBuf::from))
        .next_back()
}

/// The user's own Claude Code homes: `~/.claude`, and `CLAUDE_CONFIG_DIR` and
/// `CLAUDE_SECURESTORAGE_CONFIG_DIR` as this process has them, when set and not empty.
pub fn user_homes(home: &Path) -> Vec<PathBuf> {
    let mut out = vec![home.join(".claude")];
    for var in ["CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR"] {
        if let Some(v) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            out.push(PathBuf::from(v));
        }
    }
    out.into_iter()
        .map(|p| fs::canonicalize(&p).unwrap_or(p))
        .collect()
}

/// Every child's environment but `CLAUDE_CONFIG_DIR`, built from nothing. `HOME` stays the
/// real one: `/usr/bin/security` finds the login keychain from it, for CC and tagteam alike.
pub fn base_env(
    layout: &Layout,
    home: &Path,
    path: &OsStr,
    vault: Option<&Path>,
) -> Vec<(OsString, OsString)> {
    let mut v: Vec<(OsString, OsString)> = vec![
        ("HOME".into(), home.into()),
        ("PATH".into(), path.into()),
        ("TERM".into(), "xterm-256color".into()),
        (
            "LANG".into(),
            std::env::var_os("LANG").unwrap_or_else(|| "en_US.UTF-8".into()),
        ),
        // A run never updates the claude it checks.
        ("DISABLE_AUTOUPDATER".into(), "1".into()),
    ];
    for name in ["USER", "LOGNAME", "TMPDIR"] {
        if let Some(value) = std::env::var_os(name) {
            v.push((name.into(), value));
        }
    }
    for (name, dir) in layout.xdg() {
        v.push((name.into(), dir.into()));
    }
    if let Some(vault) = vault {
        v.push((VAULT_KEYCHAIN.into(), vault.into()));
    }
    v
}

pub fn run(args: &CompatArgs) -> u8 {
    let flags = Flags {
        ssh: args.ssh.is_some(),
        locked_keychain: args.locked_keychain,
    };
    let selected = match select(&metas(), &args.only, flags) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cargo xtask compat: {e}");
            return EXIT_HARNESS;
        }
    };
    if args.bless && !args.only.is_empty() {
        eprintln!("cargo xtask compat: --bless needs a full run, without --only");
        return EXIT_HARNESS;
    }
    if let Err(e) = catch_signals(cancel(), &CAUGHT) {
        eprintln!("cargo xtask compat: could not catch signals: {e}");
        return EXIT_HARNESS;
    }
    let store_less = store_less(&selected);
    // Taken first and let go last: once every child has ended, the vault, if the run opened it,
    // is locked again (the `Ctx` goes) and the report is written, whatever ended the run.
    let lock = match store_less
        .then(ensure_state_dir)
        .transpose()
        .and_then(|_| take_run_lock())
    {
        Ok(lock) => lock,
        Err(e) => {
            eprintln!("cargo xtask compat: {e}");
            return EXIT_HARNESS;
        }
    };
    let workspace = workspace_root();
    let reports = layout::reports_dir(&workspace, std::env::var_os("CARGO_TARGET_DIR").as_deref());
    let mut report = Report {
        started_at: now_ms() / 1000,
        platform: if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        },
        ..Report::default()
    };
    let mut scratch = None;
    match setup(args, &workspace, &reports, &mut report, store_less) {
        Err(e) => report.fail(e.0),
        Ok(mut ctx) => {
            scratch = Some(ctx.layout.scratch.clone());
            let quiet = run_checks(&mut ctx, &selected, &mut report);
            // Whatever ended the checks, every daemon one started is stopped and verified.
            let stopped = ctx.stop_daemons();
            let torn = match teardown_refusal(quiet, stopped, &ctx.layout.scratch) {
                Some(refused) => Err(refused),
                // A signal: every child and daemon has ended, and nothing is torn down.
                None if cancel().requested().is_some() => Ok(()),
                None if store_less => teardown_store_less(&mut ctx, args.keep, &mut report),
                None => teardown(&mut ctx, args.keep, &mut report),
            };
            if let Err(e) = torn {
                report.fail(e.0);
            }
            if scratch.as_deref().is_some_and(Path::exists) {
                let captured = store_less
                    || report
                        .teardown
                        .as_deref()
                        .is_some_and(|steps| steps.contains(&TAKEN_INTO_VAULT));
                report.setup.push(kept_note(
                    &ctx.layout.scratch,
                    captured,
                    &scratch_items(&ctx),
                ));
            }
            if args.bless && cancel().requested().is_none() {
                bless(&workspace, &mut report);
            }
        }
    }
    conclude(&mut report, cancel(), scratch.as_deref(), store_less);
    if let Err(e) = report.write(&reports) {
        eprintln!("cargo xtask compat: could not write the report: {e}");
        return EXIT_HARNESS;
    }
    eprintln!(
        "cargo xtask compat: exit {}; the report is {}",
        report.exit_code(),
        reports.join("report.md").display()
    );
    let code = report.exit_code();
    drop(lock);
    code
}

/// Whether every selected check needs no account: such a run opens neither the store's database
/// nor its vault.
fn store_less(selected: &[usize]) -> bool {
    selected
        .iter()
        .all(|&i| CHECKS[i].meta.phase == Phase::Standalone)
}

/// Why teardown must not start, when it must not: a process group quiescence found still
/// holding a process, or a daemon that could not be stopped and verified. Either could still
/// write a credential while teardown captures and deletes, so teardown then touches none.
fn teardown_refusal(
    quiet: Result<(), HarnessError>,
    stopped: Result<(), HarnessError>,
    scratch: &Path,
) -> Option<HarnessError> {
    let why = match (quiet, stopped) {
        (Ok(()), Ok(())) => return None,
        (Err(e), Ok(())) | (Ok(()), Err(e)) => e.0,
        (Err(a), Err(b)) => format!("{a}; {b}"),
    };
    Some(harness(format!(
        "teardown refused, since {why}: no credential was touched, and {} is kept",
        scratch.display()
    )))
}

/// The credential files under `root`, by their path relative to it, links not followed: a CC
/// home's `.credentials.json`. Names only, never contents.
fn credential_files(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                walk(root, &path, out);
            } else if kind.is_file() && path.file_name().is_some_and(|n| n == ".credentials.json") {
                out.push(
                    path.strip_prefix(root)
                        .unwrap_or(&path)
                        .display()
                        .to_string(),
                );
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

/// The teardown step after which the vault holds the default home's generation, the newest the
/// test account has: only from here on is a scratch directory safe to delete.
const TAKEN_INTO_VAULT: &str = "default home's generation taken into the vault";

/// The Keychain items the scratch homes would have (macOS), which `credential_files` cannot
/// see: the default home's and each home under `homes/`, by service name. They are computed
/// names, not a listing, so an item may not exist. They carry the scratch suffix; the user's
/// own items never appear here.
fn scratch_items(ctx: &Ctx) -> Vec<String> {
    if !ctx.macos {
        return Vec::new();
    }
    let mut homes = vec![ctx.live()];
    if let Ok(listing) = fs::read_dir(ctx.layout.homes()) {
        homes.extend(
            listing
                .flatten()
                .map(|e| e.path().to_string_lossy().into_owned()),
        );
    }
    homes.sort();
    let mut out = Vec::new();
    for home in homes {
        for kind in [ItemKind::OAuth, ItemKind::ManagedKey] {
            if let Ok(item) = ctx.item(&home, kind) {
                out.push(item.service);
            }
        }
    }
    out
}

/// What the report says about a scratch directory that is kept: whether it holds credential
/// files (by name), the Keychain items named from its homes (`items`, macOS), and what to do
/// with it. Only when `captured` (teardown took the default home's generation into the vault,
/// or nothing had been activated) is it safe to delete; otherwise it may hold the newest
/// generation of the test account, which must be captured first.
fn kept_note(scratch: &Path, captured: bool, items: &[String]) -> Evidence {
    let files = credential_files(scratch);
    let holds = if files.is_empty() {
        "it holds no credential files".to_owned()
    } else {
        format!(
            "it holds credential files ({}): keep them private",
            files.join(", ")
        )
    };
    let items = if items.is_empty() {
        String::new()
    } else {
        format!(
            " Keychain items named from its homes may be left behind too (these are the names its homes would have, whether or not the items exist; deleting the directory does not remove them): {}.",
            items.join(", ")
        )
    };
    let todo = if captured {
        "Delete it when you no longer need it."
    } else {
        "Teardown did not take the default home's generation into the vault, so the test account's newest generation may be only in the session profile or in this directory's live/ home. Do not delete it yet: a rerun's settle gate captures the profile's; for the live/ home, run `tagteam add` in it with the compat store's environment."
    };
    note(
        "a kept scratch directory",
        json!(format!(
            "{} is kept; {holds}.{items} {todo}",
            scratch.display()
        )),
    )
}

/// A run a signal ended, once its `Ctx` has gone: the vault, if the run opened a store, is
/// locked again. The report names
/// the signal and how far teardown got (not begun, interrupted after which steps, or already
/// finished), keeps what else went wrong (a group quiescence found still holding a process,
/// say), and the run exits 128 + the signal's number.
fn conclude(report: &mut Report, token: &Cancel, scratch: Option<&Path>, store_less: bool) {
    let Some(n) = token.requested() else {
        return;
    };
    report.interrupted = Some(n);
    let signal = interrupted(n).0;
    let kept = scratch
        .filter(|s| s.exists())
        .map_or_else(String::new, |s| format!("; {} is kept", s.display()));
    // What else went wrong, without the signal's own message, which may be one of several
    // errors joined (`Report::fail`) and is said once, first.
    let also = report
        .harness_error
        .take()
        .map(|e| {
            e.split("; ")
                .filter(|part| *part != signal)
                .collect::<Vec<_>>()
                .join("; ")
        })
        .filter(|e| !e.is_empty())
        .map_or_else(String::new, |e| format!(" ({e})"));
    let torn = match report.teardown.as_deref() {
        None => "nothing was torn down".to_owned(),
        Some([]) => "teardown was interrupted before any step finished; nothing was deleted".into(),
        Some(done) if teardown_finished(done) => {
            format!("teardown had finished ({})", done.join(", "))
        }
        Some(done) => format!(
            "teardown was interrupted after: {}; the next step may be partly done and the rest were not done",
            done.join(", ")
        ),
    };
    let locked = if store_less {
        ""
    } else {
        ", and the vault is locked again"
    };
    report.harness_error = Some(format!("{signal}: {torn}{locked}{kept}{also}"));
}

/// `claude --version`'s version, parsed from the raw view: an identity value learned for
/// redaction (an organization named `Claude Code`, say) must not break it. The error shows
/// only the redacted view.
fn claude_version(ran: &Ran) -> Result<CcVersion, HarnessError> {
    ran.parse(|out| CcVersion::from_claude_output(out).ok())
        .ok_or_else(|| {
            harness(format!(
                "`claude --version` printed {:?}, which holds no version",
                tail(&ran.stdout_text(), 200)
            ))
        })
}

/// The compat store this process's `HOME` and `XDG_STATE_HOME` name.
fn compat_store() -> Result<PathBuf, HarnessError> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| harness("HOME is not set"))?);
    Ok(layout::state_dir(
        &home,
        std::env::var_os("XDG_STATE_HOME").as_deref(),
    ))
}

/// The compat store's directory, made 0700 if it is missing.
pub fn ensure_state_dir() -> Result<PathBuf, HarnessError> {
    let state = compat_store()?;
    if let Some(parent) = state.parent() {
        fs::create_dir_all(parent)?;
    }
    ensure_private_dir(&state)?;
    Ok(state)
}

/// `RunLock` in the compat store this process's `HOME` and `XDG_STATE_HOME` name.
pub fn take_run_lock() -> Result<RunLock, HarnessError> {
    RunLock::take(&compat_store()?)
}

fn setup(
    args: &CompatArgs,
    workspace: &Path,
    reports: &Path,
    report: &mut Report,
    store_less: bool,
) -> Result<Ctx, HarnessError> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| harness("HOME is not set"))?);
    let state = layout::state_dir(&home, std::env::var_os("XDG_STATE_HOME").as_deref());
    if !store_less {
        let db = state.join("xdg/data/tagteam/tagteam.db");
        if !db.is_file() {
            return Err(harness(format!(
                "no compat store in {}: run `cargo xtask compat login` first",
                state.display()
            )));
        }
        // Before any child runs, so nothing it prints reaches the report unredacted.
        report.redact = store::redactor(&db)?;
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let claude = which_in("claude", &path).ok_or_else(|| harness("claude is not on PATH"))?;
    let tagteam = build_tagteam(workspace)?;
    let layout = Layout {
        workspace: workspace.to_path_buf(),
        reports: reports.to_path_buf(),
        state: fs::canonicalize(&state)?,
        scratch: make_scratch()?,
    };
    let scratch = layout.scratch.clone();
    let tools = Tools {
        claude,
        tagteam,
        items: real_items(cfg!(target_os = "macos")),
        vault: real_vault(cfg!(target_os = "macos")),
    };
    let made = prepare(args, layout, home, &path, tools, report, store_less);
    if made.is_err() {
        if args.keep {
            // Nothing was activated, so there is no generation to lose.
            report.setup.push(kept_note(&scratch, true, &[]));
        } else {
            let _ = fs::remove_dir_all(&scratch);
        }
    }
    made
}

/// What `prepare` runs and asks: the two binaries, how it asks whether a Keychain item exists,
/// and how it opens the compat vault.
struct Tools {
    claude: PathBuf,
    tagteam: PathBuf,
    items: ItemLookup,
    vault: VaultOpener,
}

/// Opens the compat vault for a run with an account; `None` where there is no Keychain.
type VaultOpener = Box<dyn Fn(&Layout) -> Result<Option<Unlocked<VaultKeychain>>, HarnessError>>;

/// The real opener on macOS; elsewhere there is no vault.
fn real_vault(macos: bool) -> VaultOpener {
    Box::new(move |layout| {
        if !macos {
            return Ok(None);
        }
        let vault = VaultKeychain::open(&layout.vault_keychain(), &layout.vault_password())?;
        Ok(Some(vault.unlock()?))
    })
}

/// Setup once the scratch directory exists: the guard over every home a run will use, `claude`'s
/// version, `tagteam`'s own network, the vault unlocked, the scratch default home seeded, and the
/// account found. A `store_less` run opens no vault, asks nothing of the network and looks
/// for no account.
fn prepare(
    args: &CompatArgs,
    layout: Layout,
    home: PathBuf,
    path: &OsStr,
    tools: Tools,
    report: &mut Report,
    store_less: bool,
) -> Result<Ctx, HarnessError> {
    let macos = cfg!(target_os = "macos");
    let roots = Roots {
        scratch: layout.scratch.clone(),
        state: layout.state.clone(),
        users: user_homes(&home),
        home: home.clone(),
        user: std::env::var("USER").ok(),
    };
    let live = layout.live().to_string_lossy().into_owned();
    let items = roots.services(&live)?;
    report.setup.push(note(
        "the scratch default home",
        json!({"home": live, "items": items}),
    ));
    let vault = (macos && !store_less).then(|| layout.vault_keychain());
    let base = base_env(&layout, &home, path, vault.as_deref());
    let mut ctx = Ctx {
        layout,
        roots,
        tagteam: tools.tagteam,
        claude: tools.claude,
        macos,
        oauth: Account::default(),
        setup_token: None,
        vault: None,
        base,
        activation_config: None,
        live_active: false,
        ssh: args.ssh.clone(),
        redact: report.redact.clone(),
        cancel: cancel().clone(),
        daemons: Vec::new(),
        items: tools.items,
        claimed: RefCell::new(Vec::new()),
    };
    ctx.claim(&live)?;

    let ran = ctx
        .claude(&live, &["--version"])
        .timeout(Duration::from_secs(30))
        .run(&ctx.roots)?;
    let version = claude_version(&ran)?;
    let tested_text = fs::read_to_string(tested_version_file(&ctx.layout.workspace))?;
    let tested = CcVersion::from_tested_file(&tested_text).map_err(harness)?;
    report.claude = Some(version.to_string());
    report.tested = Some(tested.to_string());
    report.setup.push(note(
        "claude",
        json!({"path": ctx.claude, "newerThanTested": version > tested}),
    ));
    let managed: Vec<&str> = MANAGED_SETTINGS
        .into_iter()
        .filter(|p| Path::new(p).exists())
        .collect();
    report.setup.push(note(
        "managed settings, which apply to every check",
        json!(managed),
    ));

    // Before the default home is seeded: `doctor` starts `claude auth status` in a home that
    // holds a global config, and CC's first start there would come before the checks.
    if !store_less {
        report
            .setup
            .push(note("tagteam's own network", gate::online(&ctx)?));
        ctx.vault = (tools.vault)(&ctx.layout)?;
    }

    // The default home's own copies of the files a profile links to (§12.2).
    let dir = ctx.layout.live();
    fs::write(dir.join("settings.json"), "{}\n")?;
    fs::write(
        dir.join("history.jsonl"),
        format!(
            "{}\n",
            json!({"display": "tagteam compat", "pastedContents": {}, "timestamp": now_ms(),
                   "project": ctx.layout.work()})
        ),
    )?;
    fs::write(dir.join("CLAUDE.md"), "# tagteam compat\n")?;
    fs::write(dir.join("keybindings.json"), "{\"bindings\": []}\n")?;
    ctx.seed_trust(&live)?;

    if store_less {
        report.setup.push(note(
            "the account",
            json!("none: only checks that need no account were selected"),
        ));
        return Ok(ctx);
    }
    let list = ctx.list()?;
    ctx.oauth = account(&list, ALIAS_OAUTH).ok_or_else(|| {
        harness("the compat store has no compat-oauth account: run `cargo xtask compat login`")
    })?;
    ctx.setup_token = account(&list, ALIAS_SETUP_TOKEN);
    for a in std::iter::once(&ctx.oauth).chain(ctx.setup_token.as_ref()) {
        ctx.roots
            .services(&ctx.layout.profile(&a.id).to_string_lossy())?;
    }
    let row = list["accounts"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["alias"] == ALIAS_OAUTH))
        .cloned()
        .unwrap_or(Value::Null);
    report.setup.push(note(
        "the account",
        json!({"position": ctx.oauth.position, "usageStatus": row["usageStatus"],
               "setupToken": ctx.setup_token.is_some()}),
    ));
    report
        .setup
        .push(note("the lineage at the start", ctx.lineage()?));
    // Before any check: no daemon left, the profile captured, relinked and trusting this run's
    // work directory, the lineage in step (`gate::settle`).
    report
        .setup
        .push(note("the settle gate", gate::settle(&ctx)?));
    Ok(ctx)
}

/// The checks phase by phase, then quiescence (`quiesce`): teardown starts only once every
/// child they started has ended, so none can write a credential while it captures and deletes.
/// A signal stops it before the next check, and quiescence still runs.
fn run_checks(ctx: &mut Ctx, selected: &[usize], report: &mut Report) -> Result<(), HarnessError> {
    'phases: for phase in [Phase::Standalone, Phase::Profile, Phase::Live] {
        let here: Vec<usize> = selected
            .iter()
            .copied()
            .filter(|&i| CHECKS[i].meta.phase == phase)
            .collect();
        if here.is_empty() {
            continue;
        }
        if phase == Phase::Live
            && let Err(e) = enter_live(ctx, report)
        {
            report.fail(e.0);
            break;
        }
        for i in here {
            if cancel().requested().is_some() {
                break 'phases;
            }
            let check = &CHECKS[i];
            let started = Instant::now();
            let outcome = if check.meta.macos_only && !ctx.macos {
                Outcome::skip("needs the macOS Keychain")
            } else {
                eprintln!("cargo xtask compat: {}", check.meta.id);
                match catch_unwind(AssertUnwindSafe(|| (check.run)(ctx))) {
                    Ok(Ok(outcome)) => outcome,
                    Ok(Err(e)) => Outcome::error(e.0, Vec::new()),
                    Err(_) => Outcome::error("the check panicked", Vec::new()),
                }
            };
            report.checks.push(CheckResult {
                id: check.meta.id,
                title: check.meta.title,
                // Redacted as it is stored, not only when the files are written.
                outcome: ctx.redact.outcome(&outcome),
                seconds: started.elapsed().as_secs_f64(),
            });
        }
    }
    quiesce()
}

/// The live phase: no daemon left in a profile, then the account activated into the scratch
/// default home as on a fresh machine (no global config at all, §9.5). The switch takes a
/// rotation a quiescent profile holds into the vault first (§9.2), so the default home gets the
/// newest generation; if it did not, the phase is not entered, since the default home would
/// hold a consumed one.
fn enter_live(ctx: &mut Ctx, report: &mut Report) -> Result<(), HarnessError> {
    if ctx.live_active {
        return Ok(());
    }
    for a in std::iter::once(ctx.oauth.clone()).chain(ctx.setup_token.clone()) {
        if let Some((_, spelling)) = ctx.profile_of(&a.id)? {
            ctx.stop_daemon(&spelling)?;
        }
    }
    let ahead = match ctx.profile()? {
        Some((dir, spelling)) => ctx.uncaptured(&dir, &spelling)?,
        None => None,
    };
    let live = ctx.live();
    let config = ctx.paths(&live).global_config;
    if config.exists() {
        fs::remove_file(&config)?;
    }
    report
        .setup
        .push(note("the activation", ctx.switch(ALIAS_OAUTH)?));
    ctx.activation_config = Some(fs::read(&config)?);
    let lineage = ctx.lineage()?;
    report
        .setup
        .push(note("the lineage once live", lineage.clone()));
    if let Some(rotated) = ahead
        && lineage["live"] != json!(rotated)
    {
        return Err(harness(
            "the activation did not take the profile's rotation into the vault; the live phase is not entered",
        ));
    }
    ctx.live_active = true;
    Ok(())
}

/// The directory `claude`'s daemon keeps its sockets in for the home `spelling` (Appendix A.7).
fn daemon_sockets(uid: u32, spelling: &str) -> PathBuf {
    let hash = hex::encode(Sha256::digest(spelling.as_bytes()));
    PathBuf::from(format!("/tmp/cc-daemon-{uid}/{}", &hash[..8]))
}

/// Puts everything back. The account's newest generation goes into the vault first: the
/// account is made the default home's live login again (which captures a rotated profile),
/// and `tagteam add` takes the default home's login (§10.1). Nothing is deleted unless the
/// vault then holds the default home's generation. Then, unless `--keep`, once teardown's own
/// children have ended: every profile is dropped, every scratch home's credential deleted
/// (`Ctx::forget`), the daemons' socket directories and the scratch directory removed. The
/// vault is locked last.
fn teardown(ctx: &mut Ctx, keep: bool, report: &mut Report) -> Result<(), HarnessError> {
    let mut spellings = vec![ctx.live()];
    for a in std::iter::once(ctx.oauth.clone()).chain(ctx.setup_token.clone()) {
        if let Some((_, spelling)) = ctx.profile_of(&a.id)? {
            spellings.push(spelling);
        }
    }
    let step = |report: &mut Report, name: &'static str| {
        report.teardown.get_or_insert_with(Vec::new).push(name);
    };
    report.teardown.get_or_insert_with(Vec::new);
    for spelling in &spellings {
        ctx.stop_daemon(spelling)?;
    }
    step(report, "daemons stopped");
    enter_live(ctx, report)?;
    ctx.switch(ALIAS_OAUTH)?;
    step(report, "account activated into the default home");
    let _ = ctx.tagteam(&["remove", ALIAS_API_KEY]).run(&ctx.roots);
    let added = ctx.tagteam(&["add", "--json"]).run(&ctx.roots)?;
    let lineage = ctx.lineage()?;
    report
        .setup
        .push(note("the lineage at the end", lineage.clone()));
    if !added.success() || lineage["live"].is_null() || lineage["live"] != lineage["vault"] {
        return Err(harness(format!(
            "the vault does not hold the default home's generation ({}); nothing was deleted, and {} is kept",
            added.summary(),
            ctx.layout.scratch.display()
        )));
    }
    step(report, TAKEN_INTO_VAULT);
    if keep {
        eprintln!(
            "cargo xtask compat: kept {} and the profiles; never run claude in them, since the vault holds their generation",
            ctx.layout.scratch.display()
        );
    } else {
        // Teardown's own children too.
        quiesce()?;
        for a in std::iter::once(ctx.oauth.clone()).chain(ctx.setup_token.clone()) {
            if let Some((dir, spelling)) = ctx.profile_of(&a.id)? {
                ctx.drop_profile(&dir, &spelling)?;
            }
        }
        step(report, "profiles dropped");
        let mut homes = vec![ctx.live()];
        for e in fs::read_dir(ctx.layout.homes())?.flatten() {
            homes.push(e.path().to_string_lossy().into_owned());
        }
        for spelling in &homes {
            ctx.forget(spelling)?;
        }
        step(report, "credentials deleted");
        let uid = fs::metadata(&ctx.layout.scratch)?.uid();
        for spelling in spellings.iter().chain(&homes) {
            let sockets = daemon_sockets(uid, spelling);
            if sockets.is_dir() {
                fs::remove_dir_all(sockets)?;
            }
        }
        step(report, "daemon sockets removed");
        fs::remove_dir_all(&ctx.layout.scratch)?;
        step(report, "scratch directory deleted");
    }
    if let Some(v) = &ctx.vault {
        v.lock()?;
    }
    step(report, TEARDOWN_LAST);
    Ok(())
}

/// Teardown of a run that opened no store: nothing was activated, no profile exists and no vault
/// is open, so only the scratch directory goes (unless `--keep`).
fn teardown_store_less(ctx: &mut Ctx, keep: bool, report: &mut Report) -> Result<(), HarnessError> {
    let steps = report.teardown.get_or_insert_with(Vec::new);
    if keep {
        eprintln!("cargo xtask compat: kept {}", ctx.layout.scratch.display());
    } else {
        quiesce()?;
        fs::remove_dir_all(&ctx.layout.scratch)?;
        steps.push("scratch directory deleted");
    }
    steps.push(TEARDOWN_NO_STORE);
    Ok(())
}

/// `--bless`: after a full pass, the version of `claude` that passed into
/// `compat/tested-cc-version` (§15.4), the only way the tested version advances.
fn bless(workspace: &Path, report: &mut Report) {
    let required: Vec<&str> = CHECKS
        .iter()
        .filter(|c| c.meta.opt_in.is_none())
        .map(|c| c.meta.id)
        .collect();
    if !report.passed_all(&required) {
        eprintln!("cargo xtask compat: not blessed: every check must run and pass");
        return;
    }
    let Some(version) = report.claude.as_deref().and_then(CcVersion::parse) else {
        return;
    };
    let path = tested_version_file(workspace);
    let written = fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|text| blessed(&text, version))
        .and_then(|text| fs::write(&path, text).map_err(|e| e.to_string()));
    match written {
        Ok(()) => report.blessed = Some(version.to_string()),
        Err(e) => report.fail(format!("--bless could not write {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(only: &[&str], bless: bool) -> CompatArgs {
        CompatArgs {
            command: None,
            keep: false,
            ssh: None,
            locked_keychain: false,
            only: only.iter().map(|s| (*s).to_owned()).collect(),
            bless,
        }
    }

    #[test]
    fn a_selection_error_stops_the_run_before_anything_is_made() {
        assert_eq!(run(&args(&["no-such-check"], false)), EXIT_HARNESS);
        assert_eq!(run(&args(&["ssh-keychain-read"], false)), EXIT_HARNESS);
        assert_eq!(
            run(&args(&["auth-status"], true)),
            EXIT_HARNESS,
            "--bless with --only"
        );
    }

    #[test]
    fn teardown_keeps_everything_unless_the_vault_holds_the_live_generation() {
        let _serial = crate::compat::sys::serial();
        use crate::compat::keychain::random_hex;
        use crate::compat::report::Redactor;
        use std::os::unix::fs::PermissionsExt as _;

        const ID: &str = "01a";
        let credential = |refresh: &str| {
            json!({"claudeAiOauth": {"accessToken": "at", "refreshToken": refresh, "expiresAt": 1}})
                .to_string()
        };
        // A scratch directory with its default home holding `live`'s generation, and a compat
        // store whose vault holds `vault`'s, in the live phase, with a `tagteam` that switches
        // and adds without a word of complaint.
        let fixture = |live: &str, vault: &str| {
            let scratch = make_scratch().unwrap();
            let state =
                std::env::temp_dir().join(format!("xtask-teardown-{}", random_hex().unwrap()));
            fs::create_dir_all(&state).unwrap();
            let state = fs::canonicalize(state).unwrap();
            let fake = scratch.join("tagteam");
            fs::write(
                &fake,
                "#!/bin/sh\n[ \"$1\" = switch ] && echo '{\"switched\":true}'\nexit 0\n",
            )
            .unwrap();
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
            let mut ctx = Ctx::offline(&scratch, &state, fake, Redactor::default());
            ctx.oauth = Account {
                id: ID.into(),
                position: 1,
                email: "t@x.co".into(),
            };
            ctx.live_active = true;
            fs::write(ctx.paths(&ctx.live()).credentials_file, credential(live)).unwrap();
            let dir = ctx.layout.data_dir().join("vault");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{ID}.json")), credential(vault)).unwrap();
            ctx
        };

        let mut ctx = fixture("rt-live", "rt-vault");
        let credentials = ctx.paths(&ctx.live()).credentials_file;
        let held = fs::read(&credentials).unwrap();
        // Without its homes directory a teardown that got past the guard stops at once, before
        // it deletes anything.
        fs::remove_dir(ctx.layout.homes()).unwrap();
        let mut report = Report::default();
        let refused = teardown(&mut ctx, false, &mut report).unwrap_err().0;
        assert!(
            refused.contains("the vault does not hold the default home's generation"),
            "{refused}"
        );
        assert!(ctx.layout.scratch.is_dir());
        assert_eq!(fs::read(&credentials).unwrap(), held);
        assert_eq!(
            report.teardown,
            Some(vec![
                "daemons stopped",
                "account activated into the default home"
            ]),
            "it stops before {TAKEN_INTO_VAULT:?}"
        );
        fs::remove_dir_all(&ctx.layout.scratch).unwrap();
        fs::remove_dir_all(&ctx.layout.state).unwrap();

        let mut ctx = fixture("rt-same", "rt-same");
        let mut report = Report::default();
        teardown(&mut ctx, true, &mut report).unwrap();
        let steps = report.teardown.unwrap();
        assert!(steps.contains(&TAKEN_INTO_VAULT), "{steps:?}");
        assert_eq!(steps.last(), Some(&TEARDOWN_LAST));
        fs::remove_dir_all(&ctx.layout.scratch).unwrap();
        fs::remove_dir_all(&ctx.layout.state).unwrap();

        // Both wiped: no generation is known on either side, and `null == null` is no proof.
        let mut ctx = fixture("rt-live", "rt-vault");
        let wiped = json!({"claudeAiOauth": {"expiresAt": 1}}).to_string();
        let credentials = ctx.paths(&ctx.live()).credentials_file;
        let vault_entry = ctx
            .layout
            .data_dir()
            .join("vault")
            .join(format!("{ID}.json"));
        fs::write(&credentials, &wiped).unwrap();
        fs::write(&vault_entry, &wiped).unwrap();
        let mut report = Report::default();
        let refused = teardown(&mut ctx, true, &mut report).unwrap_err().0;
        assert!(
            refused.contains("the vault does not hold the default home's generation"),
            "{refused}"
        );
        assert!(ctx.layout.scratch.is_dir());
        assert_eq!(fs::read_to_string(&credentials).unwrap(), wiped);
        assert_eq!(fs::read_to_string(&vault_entry).unwrap(), wiped);
        assert!(
            !report.teardown.unwrap().contains(&TAKEN_INTO_VAULT),
            "it stops before {TAKEN_INTO_VAULT:?}"
        );
        fs::remove_dir_all(&ctx.layout.scratch).unwrap();
        fs::remove_dir_all(&ctx.layout.state).unwrap();
    }

    #[test]
    fn a_cancelled_child_a_dropped_vault_and_a_released_run_lock_each_do_their_part() {
        // The order below is this test's own scopes, not `run()`'s: `run()` is not exercised. Each
        // part is pinned on its own: the child's group ends, the vault locks when it drops, the
        // run lock excludes until it is released, and the exit is 143.
        let _serial = crate::compat::sys::serial();
        use crate::compat::keychain::{Relock, Unlocked};
        use crate::compat::sys::{Cmd, signal, wait_until};
        use std::cell::Cell;
        use std::rc::Rc;

        struct Vault(Rc<Cell<u32>>);
        impl Relock for Vault {
            fn relock(&self) -> Result<(), HarnessError> {
                self.0.set(self.0.get() + 1);
                Ok(())
            }
        }
        let state = std::env::temp_dir().join(format!("xtask-signal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&state);
        let roots = Roots {
            scratch: PathBuf::from("/tmp/tagteam-compat.test"),
            state: PathBuf::from("/nonexistent/state"),
            users: vec![],
            home: std::env::temp_dir(),
            user: None,
        };
        // The run's own token stands in for the process's, which a real SIGTERM sets
        // (`a_signal_sets_the_cancel_token` pins that wiring).
        let token = Cancel::new();
        let locks = Rc::new(Cell::new(0));
        let mut report = Report::default();
        let lock = RunLock::take(&state).unwrap();
        let group = {
            let _vault = Unlocked::new(Vault(locks.clone()));
            let child = Cmd::new(
                Path::new("/bin/sh"),
                vec![(
                    "CLAUDE_CONFIG_DIR".into(),
                    "/tmp/tagteam-compat.test/live".into(),
                )],
                Path::new("/"),
            )
            .args(["-c", "sleep 30 & wait"])
            .cancel(&token)
            .spawn(&roots)
            .unwrap();
            let group = child.pid();
            let signaller = token.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                signaller.request(15);
            });
            let stopped = child.wait().unwrap_err();
            assert_eq!(stopped.0, "interrupted by SIGTERM");
            assert!(
                !signal(group, "0", true),
                "the child's group ended and was reaped"
            );
            assert_eq!(
                locks.get(),
                0,
                "the vault is still unlocked while the run unwinds"
            );
            group
        };
        assert_eq!(locks.get(), 1, "then the vault is locked again");
        assert!(RunLock::take(&state).is_err(), "the run lock is still held");
        conclude(&mut report, &token, None, false);
        drop(lock);
        assert!(
            wait_until(Duration::from_secs(1), || RunLock::take(&state).is_ok()),
            "and let go of last"
        );
        assert_eq!(report.exit_code(), 143);
        assert!(
            report
                .harness_error
                .as_deref()
                .is_some_and(|e| e.starts_with("interrupted by SIGTERM")),
            "{report:?}"
        );
        assert!(!signal(group, "0", true));
        fs::remove_dir_all(&state).unwrap();
    }

    #[test]
    fn the_version_is_read_from_the_raw_view_and_shown_redacted() {
        let _serial = crate::compat::sys::serial();
        use crate::compat::report::Redactor;
        use crate::compat::sys::Cmd;
        let roots = Roots {
            scratch: PathBuf::from("/tmp/tagteam-compat.test"),
            state: PathBuf::from("/nonexistent/state"),
            users: vec![],
            home: std::env::temp_dir(),
            user: None,
        };
        let mut redact = Redactor::default();
        redact.learn("Claude Code", "<account 1 org>".into());
        redact.learn("t@x.co", "<account 1>".into());
        let ran = |script: &str| {
            Cmd::new(
                Path::new("/bin/sh"),
                vec![(
                    "CLAUDE_CONFIG_DIR".into(),
                    "/tmp/tagteam-compat.test/live".into(),
                )],
                Path::new("/"),
            )
            .args(["-c", script])
            .redact(&redact)
            .run(&roots)
            .unwrap()
        };
        let good = ran("echo '2.1.286 (Claude Code)'");
        assert_eq!(claude_version(&good).unwrap().to_string(), "2.1.286");
        assert_eq!(good.stdout_text(), "2.1.286 (<account 1 org>)\n");
        let bad = ran("echo 'Claude Code: log in as t@x.co'");
        let refused = claude_version(&bad).unwrap_err();
        let report = Report {
            claude: Some(claude_version(&good).unwrap().to_string()),
            harness_error: Some(refused.0),
            setup: vec![note("claude --version", good.summary())],
            redact,
            ..Report::default()
        };
        let dir = std::env::temp_dir().join(format!("xtask-version-{}", std::process::id()));
        report.write(&dir).unwrap();
        for name in ["report.json", "report.md"] {
            let written = fs::read_to_string(dir.join(name)).unwrap();
            assert!(!written.contains("Claude Code"), "{name}: {written}");
            assert!(!written.contains("t@x.co"), "{name}: {written}");
            assert!(written.contains("2.1.286"), "{name}: {written}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_kept_scratch_directory_is_reported_with_its_credential_files_by_name() {
        let dir = std::env::temp_dir().join(format!("xtask-kept-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("homes/other-identity")).unwrap();
        fs::create_dir_all(dir.join("live")).unwrap();
        fs::write(dir.join("live/.claude.json"), "{}").unwrap();
        let none = kept_note(&dir, true, &[])
            .value
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            none.contains("holds no credential files") && none.contains("Delete it"),
            "{none}"
        );
        fs::write(
            dir.join("homes/other-identity/.credentials.json"),
            "sk-ant-secret-body",
        )
        .unwrap();
        let held = kept_note(&dir, true, &[])
            .value
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            held.contains("holds credential files (homes/other-identity/.credentials.json)")
                && held.contains("Delete it")
                && !held.contains("sk-ant"),
            "{held}"
        );
        // Teardown did not reach the vault: no advice to delete, the way to capture is named,
        // and the Keychain items are listed.
        let items = ["Claude Code-credentials-1b2f156f".to_owned()];
        let unsafe_to_delete = kept_note(&dir, false, &items)
            .value
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            !unsafe_to_delete.contains("Delete it when")
                && unsafe_to_delete.contains("Do not delete it yet")
                && unsafe_to_delete.contains("tagteam add")
                && unsafe_to_delete.contains("settle gate")
                && unsafe_to_delete.contains("Claude Code-credentials-1b2f156f"),
            "{unsafe_to_delete}"
        );
        assert!(
            unsafe_to_delete.contains("may be left behind"),
            "{unsafe_to_delete}"
        );
        let safe = kept_note(&dir, true, &items)
            .value
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            safe.contains("Delete it when") && safe.contains("Claude Code-credentials-1b2f156f"),
            "{safe}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_daemon_s_sockets_are_named_by_its_home_s_hash() {
        assert_eq!(
            daemon_sockets(501, "/tmp/tagteam-r1-spike"),
            PathBuf::from("/tmp/cc-daemon-501/ba6c431d")
        );
    }

    #[test]
    fn every_child_gets_the_real_home_the_compat_xdg_and_no_cc_variable() {
        let layout = Layout {
            workspace: PathBuf::from("/w"),
            reports: PathBuf::from("/w/target/compat"),
            state: PathBuf::from("/s"),
            scratch: PathBuf::from("/t"),
        };
        let env = base_env(&layout, Path::new("/home/t"), OsStr::new("/bin"), None);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("HOME"), Some("/home/t".into()));
        assert_eq!(get("XDG_DATA_HOME"), Some("/s/xdg/data".into()));
        assert_eq!(get("DISABLE_AUTOUPDATER"), Some("1".into()));
        assert!(
            env.iter().all(|(n, _)| {
                let n = n.to_string_lossy();
                !n.starts_with("CLAUDE") && !n.starts_with("ANTHROPIC")
            }),
            "{env:?}"
        );
    }

    #[test]
    fn the_binary_is_the_one_cargo_reports_for_the_tagteam_bin() {
        let out = [
            r#"{"reason":"compiler-artifact","target":{"name":"tagteam_cc","kind":["lib"]},"executable":null}"#,
            r#"{"reason":"compiler-artifact","target":{"name":"tagteam","kind":["lib"]},"executable":null}"#,
            r#"{"reason":"compiler-artifact","target":{"name":"xtask","kind":["bin"]},"executable":"/t/debug/xtask"}"#,
            "not json at all",
            r#"{"reason":"compiler-artifact","target":{"name":"tagteam","kind":["bin"]},"executable":"/elsewhere/aarch64-apple-darwin/debug/tagteam"}"#,
            r#"{"reason":"build-finished","success":true}"#,
        ]
        .join("\n");
        assert_eq!(
            tagteam_executable(&out),
            Some(PathBuf::from(
                "/elsewhere/aarch64-apple-darwin/debug/tagteam"
            ))
        );
        // No record for the bin, or one without an executable: no path is guessed.
        assert_eq!(tagteam_executable(""), None);
        assert_eq!(
            tagteam_executable(
                r#"{"reason":"compiler-artifact","target":{"name":"tagteam","kind":["bin"]},"executable":null}"#
            ),
            None
        );
    }

    #[test]
    fn a_signal_mid_teardown_says_how_far_teardown_got() {
        let token = Cancel::new();
        token.request(2);
        let concluded = |teardown: Option<Vec<&'static str>>| {
            let mut report = Report {
                teardown,
                ..Report::default()
            };
            conclude(&mut report, &token, None, false);
            assert_eq!(report.exit_code(), 130);
            report.harness_error.unwrap()
        };
        assert_eq!(
            concluded(None),
            "interrupted by SIGINT: nothing was torn down, and the vault is locked again"
        );
        assert_eq!(
            concluded(Some(vec![])),
            "interrupted by SIGINT: teardown was interrupted before any step finished; nothing was deleted, and the vault is locked again"
        );
        let mid = concluded(Some(vec![
            "daemons stopped",
            "default home's generation taken into the vault",
        ]));
        assert!(
            mid.contains(
                "teardown was interrupted after: daemons stopped, default home's generation taken into the vault; the next step may be partly done and the rest were not done"
            ) && !mid.contains("nothing was torn down"),
            "{mid}"
        );
        let done = concluded(Some(vec!["daemons stopped", TEARDOWN_LAST]));
        assert!(done.contains("teardown had finished"), "{done}");

        // The signal's own message, joined with other errors, is said once.
        let mut report = Report::default();
        report.fail("interrupted by SIGINT");
        report.fail("teardown refused, since a daemon runs");
        conclude(&mut report, &token, None, false);
        let said = report.harness_error.unwrap();
        assert_eq!(said.matches("interrupted by SIGINT").count(), 1, "{said}");
        assert!(
            said.contains("(teardown refused, since a daemon runs)"),
            "{said}"
        );
    }

    #[test]
    fn teardown_refuses_while_a_process_or_a_daemon_remains() {
        let scratch = Path::new("/tmp/tagteam-compat.test");
        assert!(teardown_refusal(Ok(()), Ok(()), scratch).is_none());
        for (quiet, stopped, named) in [
            (
                Err(harness("sleep 30 (process group 7) still holds a process")),
                Ok(()),
                "process group 7",
            ),
            (
                Ok(()),
                Err(harness("a daemon in /h still runs (pid 9)")),
                "pid 9",
            ),
        ] {
            let refused = teardown_refusal(quiet, stopped, scratch).unwrap().0;
            assert!(
                refused.starts_with("teardown refused, since ")
                    && refused.contains(named)
                    && refused.contains("no credential was touched")
                    && refused.contains("/tmp/tagteam-compat.test is kept"),
                "{refused}"
            );
        }
        let both = teardown_refusal(Err(harness("a")), Err(harness("b")), scratch).unwrap();
        assert!(both.0.contains("a; b"), "{both}");
    }

    fn check_index(id: &str) -> usize {
        CHECKS.iter().position(|c| c.meta.id == id).unwrap()
    }

    #[test]
    fn only_the_checks_that_need_no_account_run_without_the_store() {
        let probe = check_index("locked-file-probe");
        let login = check_index("auth-login-env");
        let status = check_index("auth-status");
        assert!(store_less(&[probe]));
        assert!(store_less(&[login]));
        assert!(store_less(&[probe, login]));
        assert!(!store_less(&[login, status]));
        let every: Vec<usize> = (0..CHECKS.len()).collect();
        assert!(!store_less(&every));
    }

    fn temp(what: &str) -> PathBuf {
        let hex = crate::compat::keychain::random_hex().unwrap();
        let dir = std::env::temp_dir().join(format!("xtask-{what}-{hex}"));
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    /// A `/bin/sh` stand-in for a binary: logs its arguments to `log`, then runs `body`.
    fn stand_in(path: &Path, log: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        let log = crate::compat::sys::shell_quote(&log.to_string_lossy());
        fs::write(path, format!("#!/bin/sh\necho \"$@\" >> {log}\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    const CLAUDE: &str = "[ \"$1\" = --version ] && echo '2.1.332 (Claude Code)'\nexit 0";

    /// What `prepare` made of a fresh state directory and scratch.
    struct Prepared {
        made: Result<Ctx, HarnessError>,
        report: Report,
        /// The state directory is still empty.
        untouched: bool,
        /// The scratch default home.
        live: String,
    }

    fn prepared(tools: Tools, store_less: bool) -> Prepared {
        let state = temp("state");
        let scratch = make_scratch().unwrap();
        let layout = Layout {
            workspace: workspace_root(),
            reports: state.join("reports"),
            state: state.clone(),
            scratch: scratch.clone(),
        };
        let mut report = Report::default();
        let made = prepare(
            &args(&[], false),
            layout,
            std::env::temp_dir(),
            OsStr::new("/usr/bin:/bin"),
            tools,
            &mut report,
            store_less,
        );
        let untouched = fs::read_dir(&state).unwrap().next().is_none();
        let _ = fs::remove_dir_all(&state);
        let live = scratch.join("live").to_string_lossy().into_owned();
        let _ = fs::remove_dir_all(&scratch);
        Prepared {
            made,
            report,
            untouched,
            live,
        }
    }

    #[test]
    fn a_store_less_setup_opens_no_vault_and_starts_no_tagteam() {
        use std::cell::Cell;
        use std::rc::Rc;

        let _serial = crate::compat::sys::serial();
        let bin = temp("bin");
        let log = bin.join("calls");
        let claude = bin.join("claude");
        stand_in(&claude, &log, CLAUDE);
        let vault_opened = Rc::new(Cell::new(0));
        let asked = Rc::new(Cell::new(0));
        let tools = |managed_key_taken: bool| {
            let (counted, opened) = (asked.clone(), vault_opened.clone());
            Tools {
                claude: claude.clone(),
                tagteam: PathBuf::from("/nonexistent/tagteam"),
                items: Box::new(move |_, _, kind| {
                    counted.set(counted.get() + 1);
                    Ok(managed_key_taken && kind == ItemKind::ManagedKey)
                }),
                vault: Box::new(move |_| {
                    opened.set(opened.get() + 1);
                    Ok(None)
                }),
            }
        };

        let Prepared {
            made,
            report,
            untouched,
            live,
        } = prepared(tools(false), true);
        let Ok(ctx) = made else {
            panic!("a store-less setup is Ok");
        };
        assert!(ctx.vault.is_none());
        assert_eq!(ctx.oauth, Account::default());
        assert_eq!(report.claude.as_deref(), Some("2.1.332"));
        assert!(untouched, "the state directory is still empty");
        assert_eq!(ctx.claimed.borrow().as_slice(), [live]);
        assert_eq!(asked.get(), 2);
        assert_eq!(vault_opened.get(), 0, "no vault is opened");
        let labels: Vec<&str> = report.setup.iter().map(|e| e.label.as_str()).collect();
        assert!(!labels.contains(&"the settle gate"), "{labels:?}");
        let account = report
            .setup
            .iter()
            .find(|e| e.label == "the account")
            .expect("the account is noted");
        assert!(
            account
                .value
                .as_str()
                .is_some_and(|v| v.starts_with("none")),
            "{account:?}"
        );
        drop(ctx);

        let calls = fs::read_to_string(&log).unwrap();
        assert_eq!(calls.trim(), "--version");
        fs::remove_file(&log).unwrap();
        let refused = prepared(tools(true), true)
            .made
            .err()
            .expect("a taken name refuses the setup")
            .0;
        assert!(refused.contains("already exists"), "{refused}");
        assert!(!log.exists(), "claude was never started");
        fs::remove_dir_all(&bin).unwrap();
    }

    /// The `doctor --online --json` a stand-in `tagteam` prints for these `online.reach` checks.
    fn doctor_json(reach: &[(&str, &str)]) -> String {
        let checks: Vec<Value> = reach
            .iter()
            .map(|(host, status)| {
                json!({"id": "online.reach", "provider": "claude-code", "status": status,
                       "message": format!("https://{host}/ answers (HTTP 200)"), "fix": null})
            })
            .collect();
        json!({"schemaVersion": 1, "ok": true, "checks": checks}).to_string()
    }

    const BOTH: [&str; 2] = ["platform.claude.com", "api.anthropic.com"];

    /// `prepare` with an account, a vault opener that opens none, and a stand-in `tagteam` that
    /// prints `doctor` for `doctor` (exit `exit`) and an empty list for `list`. Returns what it
    /// made, the stand-in's path, and in order the stand-in's calls, the vault's opening, and
    /// whether `doctor` found a global config, or a directory or vault not of the scratch directory.
    fn prepared_with_doctor(doctor: &str, exit: i32) -> (Prepared, Vec<String>, PathBuf) {
        let bin = temp("bin");
        let (claude, tagteam) = (bin.join("claude"), bin.join("tagteam"));
        let log = bin.join("calls");
        stand_in(&claude, &bin.join("claude-calls"), CLAUDE);
        let body = format!(
            r#"log={log}
case "$1" in
doctor)
  [ -e "$CLAUDE_CONFIG_DIR/.claude.json" ] && echo 'in a seeded home' >> "$log"
  for path in "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$TAGTEAM_TEST_VAULT_KEYCHAIN"; do
    case "$path" in
    "${{CLAUDE_CONFIG_DIR%/live}}"/*) ;;
    *) echo "with a path of the account's: $path" >> "$log" ;;
    esac
  done
  printf '%s\n' '{doctor}'
  exit {exit} ;;
list) echo '{{"accounts":[]}}' ;;
esac"#,
            log = crate::compat::sys::shell_quote(&log.to_string_lossy())
        );
        stand_in(&tagteam, &log, &body);
        let opened = log.clone();
        let tools = Tools {
            claude,
            tagteam: tagteam.clone(),
            items: Box::new(|_, _, _| Ok(false)),
            vault: Box::new(move |_| {
                use std::io::Write as _;
                let mut log = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&opened)?;
                writeln!(log, "the vault is opened")?;
                Ok(None)
            }),
        };
        let prepared = prepared(tools, false);
        let calls = fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        let _ = fs::remove_dir_all(&bin);
        (prepared, calls, tagteam)
    }

    #[test]
    fn a_host_tagteam_does_not_reach_refuses_setup_before_the_account_is_looked_at() {
        let _serial = crate::compat::sys::serial();
        let ok = |h: &'static str| (h, "ok");
        let cases = [
            (
                "fail",
                doctor_json(&[ok(BOTH[0]), (BOTH[1], "fail")]),
                1,
                BOTH[1],
            ),
            (
                "warn",
                doctor_json(&[(BOTH[0], "warn"), ok(BOTH[1])]),
                0,
                BOTH[0],
            ),
            ("missing", doctor_json(&[ok(BOTH[0])]), 0, BOTH[1]),
            ("no JSON", "not json".to_owned(), 0, BOTH[0]),
        ];
        for (what, doctor, exit, host) in cases {
            let (Prepared { made, report, .. }, calls, tagteam) =
                prepared_with_doctor(&doctor, exit);
            let refused = made.err().unwrap_or_else(|| panic!("{what}: refused")).0;
            assert!(refused.contains(host), "{what}: {refused}");
            assert!(
                refused.contains(&tagteam.to_string_lossy().into_owned()),
                "{refused}"
            );
            assert!(refused.contains("firewall"), "{refused}");
            assert_eq!(calls, ["doctor --online --json"], "{what}");
            assert!(
                !report.setup.iter().any(|e| e.label == "the account"),
                "{what}"
            );
        }
    }

    #[test]
    fn both_hosts_reached_lets_setup_go_on_to_the_account_whatever_doctor_exits() {
        let _serial = crate::compat::sys::serial();
        let doctor = doctor_json(&[(BOTH[0], "ok"), (BOTH[1], "ok")]);
        for exit in [0, 1] {
            let (Prepared { made, report, .. }, calls, _) = prepared_with_doctor(&doctor, exit);
            let refused = made.err().expect("an empty list has no account").0;
            assert!(refused.contains("no compat-oauth account"), "{refused}");
            assert_eq!(
                calls,
                [
                    "doctor --online --json",
                    "the vault is opened",
                    "list --json"
                ]
            );
            assert!(
                report
                    .setup
                    .iter()
                    .any(|e| e.label == "tagteam's own network")
            );
        }
    }

    #[test]
    fn a_store_less_teardown_deletes_only_the_scratch_directory() {
        use crate::compat::report::Redactor;

        let _serial = crate::compat::sys::serial();
        let state = PathBuf::from("/nonexistent/state");
        let tagteam = PathBuf::from("/nonexistent/tagteam");

        let scratch = make_scratch().unwrap();
        let mut ctx = Ctx::offline(&scratch, &state, tagteam.clone(), Redactor::default());
        let mut report = Report::default();
        teardown_store_less(&mut ctx, false, &mut report).unwrap();
        assert!(!scratch.exists());
        assert_eq!(
            report.teardown,
            Some(vec!["scratch directory deleted", TEARDOWN_NO_STORE])
        );

        let scratch = make_scratch().unwrap();
        let mut ctx = Ctx::offline(&scratch, &state, tagteam, Redactor::default());
        let mut report = Report::default();
        teardown_store_less(&mut ctx, true, &mut report).unwrap();
        assert!(scratch.is_dir());
        assert_eq!(report.teardown, Some(vec![TEARDOWN_NO_STORE]));
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_store_less_run_a_signal_ended_never_mentions_the_vault() {
        let token = Cancel::new();
        token.request(2);
        let concluded = |teardown: Option<Vec<&'static str>>, store_less: bool| {
            let mut report = Report {
                teardown,
                ..Report::default()
            };
            conclude(&mut report, &token, None, store_less);
            report.harness_error.unwrap()
        };
        let done = concluded(
            Some(vec!["scratch directory deleted", TEARDOWN_NO_STORE]),
            true,
        );
        assert!(done.contains("teardown had finished"), "{done}");
        assert!(!done.contains("vault"), "{done}");
        let early = concluded(None, true);
        assert!(early.contains("nothing was torn down"), "{early}");
        assert!(!early.contains("vault"), "{early}");
        let finished = concluded(Some(vec!["daemons stopped", TEARDOWN_LAST]), false);
        assert!(finished.contains("the vault is locked again"), "{finished}");
        let full = concluded(None, false);
        assert!(full.contains("the vault is locked again"), "{full}");
    }
}
