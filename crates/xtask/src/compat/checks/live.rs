//! The live phase: tagteam has made the test account the scratch default home's live login, so
//! the default home is where its lineage advances, and plain `claude` runs there. The checks
//! that must see which credential CC sends point it at the local stand-in (`capture`) and
//! spend nothing; a dummy API key and the setup token are the other credentials they switch to.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tagteam_cc::ItemKind;
use tagteam_cc::config::WRITTEN_KEYS;
use tagteam_cc::locks::{CONFIG_ACQUIRE_TIMEOUT, acquire_config};
use tagteam_provider::atomic::write_atomic_private;
use tagteam_provider::splice::{get_top_level, remove_top_level, replace_top_level};
use tagteam_provider::{Cancel, Read};

use super::profile::read_name;
use super::{keys, new_record, records};
use crate::compat::capture::{Capture, Sent};
use crate::compat::ctx::{
    ALIAS_API_KEY, ALIAS_OAUTH, ALIAS_SETUP_TOKEN, Ctx, MODEL, PROMPT, Prior, Restore, dummy_key,
    generation, life_to_spare, now_ms,
};
use crate::compat::report::{Outcome, Probe, fingerprint};
use crate::compat::store;
use crate::compat::sys::{HarnessError, Ran, harness, interrupted, pause, wait_until};

const STATUS: [&str; 3] = ["auth", "status", "--json"];
const REQUEST: [&str; 6] = ["-p", PROMPT, "--model", MODEL, "--max-turns", "1"];
const HOLD: Duration = Duration::from_secs(3);
const MCP_SERVER: &str = "tagteam-compat-probe";

fn sent_json(s: Option<Sent>) -> Value {
    s.map_or(Value::Null, |s| s.to_json())
}

/// The access token `credential` carries, fingerprinted as the stand-in records it.
fn bearer(credential: &[u8]) -> Option<Sent> {
    let v: Value = serde_json::from_slice(credential).ok()?;
    v["claudeAiOauth"]["accessToken"]
        .as_str()
        .map(|t| Sent::Bearer(fingerprint(t)))
}

/// The keys among `keys` whose value in `doc` (parsed from `bytes`) tagteam's splice would not
/// leave byte for byte as it is.
fn unrendered(bytes: &[u8], doc: &Value, keys: &[String]) -> Result<Vec<String>, HarnessError> {
    let mut differ = Vec::new();
    for key in keys {
        let spliced = replace_top_level(bytes, key, &doc[key])
            .map_err(|e| harness(format!("splicing {key}: {e}")))?;
        if spliced != bytes {
            differ.push(key.clone());
        }
    }
    Ok(differ)
}

/// §9.5: CC accepts the global config tagteam created on a fresh machine (the activation that
/// opened this phase made it), and CC's next write of it re-renders, byte for byte, as tagteam's
/// splice renders each top-level value of the keys tagteam writes (`WRITTEN_KEYS`): that pins
/// §9.5's rendering against `JSON.stringify`. Other keys CC writes, some with escapes tagteam
/// never writes, are only noted.
pub fn fresh_global_config(ctx: &mut Ctx) -> Result<Outcome, HarnessError> {
    Ok(Probe::run(|p| {
        let live = ctx.live();
        let path = ctx.paths(&live).global_config;
        let created = ctx
            .activation_config
            .clone()
            .ok_or_else(|| harness("the activation's global config was not recorded"))?;
        let made: Value = serde_json::from_slice(&created)
            .map_err(|_| harness("tagteam's global config is not JSON"))?;
        p.expect_eq(
            "tagteam created it holding only oauthAccount (§9.5)",
            json!(["oauthAccount"]),
            json!(keys(&made)),
        );
        let ran = ctx.claude(&live, &REQUEST).run(&ctx.roots)?;
        p.expect("CC ran on it", ran.success(), ran.summary());
        let after = fs::read(&path)?;
        p.expect(
            "CC has written it since",
            after != created,
            json!({"bytesBefore": created.len(), "bytesAfter": after.len()}),
        );
        let doc: Value = serde_json::from_slice(&after)
            .map_err(|_| harness("CC left the global config unparseable"))?;
        p.expect(
            "the login is still the account's",
            doc["oauthAccount"]["emailAddress"] == made["oauthAccount"]["emailAddress"],
            json!(null),
        );
        let (compared, other): (Vec<String>, Vec<String>) = keys(&doc)
            .into_iter()
            .partition(|k| WRITTEN_KEYS.contains(&k.as_str()));
        p.expect(
            "CC's write holds at least one of the keys tagteam writes",
            !compared.is_empty(),
            json!(compared),
        );
        let differ = unrendered(&after, &doc, &compared)?;
        p.expect(
            "every top-level value CC wrote of the keys tagteam writes renders as tagteam renders it",
            differ.is_empty(),
            json!(differ),
        );
        let differ = unrendered(&after, &doc, &other)?;
        if !differ.is_empty() {
            p.note(
                "other top-level values CC wrote that tagteam would render differently (not compared)",
                json!(differ),
            );
        }
        if doc["oauthAccount"] == made["oauthAccount"] {
            let same = replace_top_level(&after, "oauthAccount", &made["oauthAccount"])
                .map_err(|e| harness(format!("splicing oauthAccount: {e}")))?
                == after;
            p.expect(
                "the span tagteam spliced is byte-identical",
                same,
                json!(null),
            );
        } else {
            p.note(
                "CC changed oauthAccount itself; its fields",
                json!(keys(&doc["oauthAccount"])),
            );
        }
        let mut corrupt = Vec::new();
        for dir in [ctx.layout.live(), ctx.layout.live().join("backups")] {
            for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.contains("corrupt") {
                    corrupt.push(name);
                }
            }
        }
        p.expect(
            "CC set no copy aside as corrupt",
            corrupt.is_empty(),
            json!(corrupt),
        );
        Ok("CC took tagteam's file, and its write renders tagteam's keys as tagteam does")
    }))
}

/// How long tagteam holds the config lock while `claude mcp add` is watched: past the 1.5 s
/// after which CC's start-up saved without the lock before 2.1.318, and past the end of its full
/// backoff (200 to 4000 ms per wait, each stretched by a random factor of 1 to 2, so 10.2 to
/// 20.4 s), so a save that skips the lock lands inside the window, and an `mcp add` that did not
/// honour `CLAUDE_CODE_CONFIG_LOCK_WAIT_MS` would always give up before the release.
const LOCK_HELD_WINDOW: Duration = Duration::from_secs(25);

/// Whether `config` (the global config's bytes) holds the probe server in `mcpServers`.
fn has_probe_server(config: &[u8]) -> bool {
    serde_json::from_slice::<Value>(config)
        .ok()
        .is_some_and(|v| v["mcpServers"].get(MCP_SERVER).is_some())
}

/// §9.1 and Appendix A.7 (*2.1.318*): `claude mcp add --scope user` never saves the global config
/// without `<global config>.lock`; it waits for the lock. So while tagteam holds the lock, the
/// server must not appear in `mcpServers`, and once tagteam releases it, `mcp add` saves the
/// server and exits 0. `CLAUDE_CODE_CONFIG_LOCK_WAIT_MS` makes it keep retrying for that long,
/// so it is still waiting at the end of the window and not racing its own backoff (which ends
/// in exit 1 after 10.2 to 20.4 s). The server entry is what is watched, not the file's bytes:
/// CC's own start-up writes (migrations) may still land under the held lock after 1.5 s (A.7),
/// and they do not add the server. Those writes are not tested.
pub fn config_lock(ctx: &mut Ctx) -> Result<Outcome, HarnessError> {
    config_lock_within(ctx, LOCK_HELD_WINDOW)
}

fn config_lock_within(ctx: &mut Ctx, window: Duration) -> Result<Outcome, HarnessError> {
    Ok(Probe::run(|p| {
        let live = ctx.live();
        let paths = ctx.paths(&live);
        let lock = acquire_config(&paths, CONFIG_ACQUIRE_TIMEOUT, &Cancel::new())
            .map_err(|e| harness(format!("CC's config lock: {e}")))?;
        let started = Instant::now();
        let mut running = ctx
            .claude(
                &live,
                &[
                    "mcp",
                    "add",
                    "--scope",
                    "user",
                    MCP_SERVER,
                    "--",
                    "/usr/bin/true",
                ],
            )
            .var("CLAUDE_CODE_CONFIG_LOCK_WAIT_MS", "60000")
            .spawn(&ctx.roots)?;
        let saved_under_lock = wait_until(window, || {
            fs::read(&paths.global_config).is_ok_and(|now| has_probe_server(&now))
        });
        let seconds = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        let finished_early = running.finished();
        drop(lock);
        let ran = running.wait()?;
        let added = has_probe_server(&fs::read(&paths.global_config)?);
        p.expect(
            "claude mcp add did not save while tagteam held .claude.json.lock (2.1.318, A.7)",
            !saved_under_lock,
            json!(if saved_under_lock {
                "saved under the held lock"
            } else {
                "not saved while the lock was held"
            }),
        );
        p.expect(
            "it waited for the lock and saved once it was released (2.1.318, CLAUDE_CODE_CONFIG_LOCK_WAIT_MS)",
            added && ran.success(),
            ran.summary(),
        );
        p.note(
            "when the server first appeared while the lock was held (seconds after the spawn)",
            json!(saved_under_lock.then_some(seconds)),
        );
        p.note(
            "claude mcp add had exited while the lock was held",
            json!(finished_early),
        );
        p.note(
            "CC's own start-up writes",
            json!(
                "not tested: they may still land under the held lock after 1.5 s (A.7), and they do not add the server"
            ),
        );
        if added {
            let removed = ctx
                .claude(&live, &["mcp", "remove", "--scope", "user", MCP_SERVER])
                .run(&ctx.roots)?;
            p.note("claude mcp remove", removed.summary());
        }
        Ok(
            "claude mcp add waited for tagteam's held lock and saved after its release, as 2.1.318's Appendix A.7 records",
        )
    }))
}

/// §7.5 and §9.1: when CC and tagteam both find the live access token expired, CC's credential
/// locks serialize them, whichever starts first, and no generation is refreshed twice.
/// - CC first: CC refreshes holding the refresh lock. `tagteam list` then takes one of two
///   paths, both correct, and which one is a race real `claude` cannot be held to: it reads the
///   token still expired, waits on CC's credential locks (§9.1) and adopts CC's rotation into
///   the vault without a request (§7.5 steps 3 and 4), or it reads CC's fresh token and leaves
///   the active token to CC (§7.5). So only what holds on both is expected: both succeed, the
///   live store holds CC's new generation, tagteam sent no refresh of its own (resending the
///   generation CC consumed would fail, R9, and show as a refresh failure), and the vault holds
///   CC's generation or the one it held before. Which path ran is recorded.
/// - tagteam first: tagteam stops at its `active-before-request` point with the locks held
///   (`TAGTEAM_TEST_PAUSE_AT`); CC waits, then sends with the generation tagteam wrote, so both
///   end on one generation, and it must be tagteam that renewed the login.
///
/// `tagteam list` runs the active refresh only inside a collection, and §8.3's floor and the
/// plan the last collection or switch recorded would hold it back, so each order first makes
/// the account due (`store::make_due`).
pub fn refresh_lock_interop(ctx: &mut Ctx) -> Result<Outcome, HarnessError> {
    Ok(Probe::run(|p| {
        let ctx: &Ctx = ctx;
        let token = LiveToken::new(ctx);
        let done = interop(ctx, p, &token);
        // However it ended, the live token is left fresh for the checks after it: an error
        // between `expire` and CC's refresh would leave it expired, and CC would refresh it
        // under whatever runs next (hot reload judged the wrong token because of that). A
        // panic in `interop` is covered by `LiveToken`'s drop.
        settle_token(p, done, token.restore())
    }))
}

/// How the interop check ends, given its own result and the restore of the live token.
fn settle_token(
    p: &mut Probe,
    done: Result<&'static str, HarnessError>,
    restored: Result<Option<Restore>, HarnessError>,
) -> Result<&'static str, HarnessError> {
    let note = |p: &mut Probe, restored: &Option<Restore>| {
        match restored {
        None => p.note(
            "the live token: nothing to restore, since the check expired nothing",
            json!(null),
        ),
        Some(Restore::Restored) => p.note(
            "the live token was still expired; its expiry before the check is put back",
            json!(null),
        ),
        Some(Restore::RestoredShort) => p.note(
            "the live token was still expired; its expiry before the check had little life left, and is put back: the checks after may need a refresh",
            json!(null),
        ),
        Some(Restore::Fresh) => {}
        Some(Restore::Changed) => p.note(
            "the live token is another generation than the one the check expired; left as it is",
            json!(null),
        ),
    }
    };
    match (done, restored) {
        (Ok(summary), Ok(restored)) => {
            note(p, &restored);
            Ok(summary)
        }
        // Leaving the token fresh failed after a check that otherwise ran: the next checks
        // cannot be trusted, so this is the harness failing, not a finding about CC.
        (Ok(_), Err(e)) => Err(e),
        (Err(e), Ok(restored)) => {
            note(p, &restored);
            Err(e)
        }
        (Err(e), Err(not_fresh)) => {
            p.note("the live token could not be left fresh", json!(not_fresh.0));
            Err(e)
        }
    }
}

/// The live home's token as the interop check expires it, and the guard that leaves it fresh:
/// `restore` puts back the expiry `expire` replaced, and dropping the guard does the same on
/// an unwind, ignoring the outcome.
struct LiveToken<'a> {
    ctx: &'a Ctx,
    live: String,
    prior: RefCell<Option<Prior>>,
}

impl<'a> LiveToken<'a> {
    fn new(ctx: &'a Ctx) -> Self {
        Self {
            ctx,
            live: ctx.live(),
            prior: RefCell::new(None),
        }
    }

    /// `Ctx::expire` of the live home, remembering the generation it expired and that token's
    /// original expiry. A call replaces an earlier record whenever the generation differs: the
    /// earlier one is no longer live and cannot be restored, however much life either had. The
    /// same generation again is the artificial expiry the earlier call wrote, so the earlier
    /// record, which holds the original, stays.
    fn expire(&self) -> Result<Value, HarnessError> {
        let (note, prior) = self.ctx.expire_noting(&self.live)?;
        if let Some(prior) = prior {
            let mut kept = self.prior.borrow_mut();
            if kept
                .as_ref()
                .is_none_or(|k| k.generation != prior.generation)
            {
                *kept = Some(prior);
            }
        }
        Ok(note)
    }

    /// `None` when nothing is remembered to restore.
    fn restore(&self) -> Result<Option<Restore>, HarnessError> {
        let prior = self.prior.borrow_mut().take();
        prior
            .map(|prior| self.ctx.unexpire(&self.live, &prior))
            .transpose()
    }
}

impl Drop for LiveToken<'_> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

fn interop(ctx: &Ctx, p: &mut Probe, token: &LiveToken) -> Result<&'static str, HarnessError> {
    let live = ctx.live();
    let paths = ctx.paths(&live);
    let db = ctx.layout.data_dir().join("tagteam.db");
    let vault_generation = |ctx: &Ctx| -> Result<Option<String>, HarnessError> {
        Ok(generation(&ctx.vault_credential(&ctx.oauth.id)?))
    };
    let live_generation = |ctx: &Ctx| -> Result<Option<String>, HarnessError> {
        Ok(ctx
            .read_credential(&ctx.live())?
            .and_then(|(b, _)| generation(&b)))
    };

    // CC first.
    store::make_due(&db, &ctx.oauth.id, now_ms() / 1000)?;
    let expired = token.expire()?;
    let consumed = expired["generation"].clone();
    p.note("expired", expired);
    let vault_before = vault_generation(ctx)?;
    let cc = ctx.claude(&live, &REQUEST).spawn(&ctx.roots)?;
    let locked = wait_until(Duration::from_secs(60), || paths.refresh_lock.is_dir());
    let still_held = paths.refresh_lock.is_dir();
    let live_at_start = live_generation(ctx);
    let tt = ctx.tagteam(&["list", "--json"]).run(&ctx.roots);
    // CC may be in the middle of its refresh: it ends before anything fails here.
    let cc = cc.wait()?;
    let (live_at_start, tt) = (live_at_start?, tt?);
    p.expect("CC first: CC took the refresh lock", locked, json!(null));
    p.expect("CC first: claude -p succeeded", cc.success(), cc.summary());
    p.expect(
        "CC first: tagteam list succeeded",
        tt.success(),
        tt.summary(),
    );
    let live_after = live_generation(ctx)?;
    let vault_after = vault_generation(ctx)?;
    p.expect(
        "CC first: the live store holds CC's new generation, not the one its refresh consumed (§7.5)",
        live_after.is_some() && json!(live_after) != consumed,
        json!({"consumed": consumed, "live": live_after}),
    );
    let row = account_row(&tt);
    let refresh_failed = refresh_failed(&row);
    p.expect(
        "CC first: tagteam sent no refresh of its own: its row shows no refresh failure, which resending the consumed generation would be (R9, §7.5 step 4)",
        !refresh_failed,
        ctx.redact
            .value(&json!({"usageStatus": row["usageStatus"], "usageError": row["usageError"]})),
    );
    p.expect(
        "CC first: the vault holds CC's generation or the one it held before, never an older one over a newer (§7.5 step 3)",
        vault_after.is_some() && (vault_after == live_after || vault_after == vault_before),
        json!({"before": vault_before, "after": vault_after, "live": live_after}),
    );
    let path = if vault_after == live_after && vault_before != live_after {
        "tagteam waited for CC's locks and adopted CC's generation into the vault, sending nothing (§7.5 steps 3 and 4)"
    } else if vault_after == vault_before {
        "tagteam found CC's fresh token and left it to CC: no active refresh ran (§7.5)"
    } else {
        "neither"
    };
    p.note(
        "CC first: the path tagteam took",
        json!({"path": path, "lockHeldAtStart": still_held, "liveAtStart": live_at_start}),
    );

    // tagteam first.
    let expired = token.expire()?;
    let consumed = expired["generation"].clone();
    p.note("expired again", expired);
    let pause_dir = ctx.layout.scratch.join("pause");
    let _ = fs::remove_dir_all(&pause_dir);
    fs::create_dir(&pause_dir)?;
    store::make_due(&db, &ctx.oauth.id, now_ms() / 1000)?;
    let mut tt = ctx
        .tagteam(&["list", "--json"])
        .var("TAGTEAM_TEST_PAUSE_AT", "active-before-request")
        .var("TAGTEAM_TEST_PAUSE_DIR", &pause_dir)
        .timeout(Duration::from_secs(120))
        .spawn(&ctx.roots)?;
    wait_until(Duration::from_secs(60), || {
        pause_dir.join("paused").exists() || tt.finished()
    });
    let paused = pause_dir.join("paused").exists();
    if !paused {
        let why = if tt.finished() {
            tt.wait()?.summary()
        } else {
            json!("it was still running after 60 s")
        };
        return Err(harness(format!(
            "tagteam first: tagteam list never reached active-before-request, so this order proves nothing: {why}"
        )));
    }
    let locked = paths.refresh_lock.is_dir();
    let mut cc = ctx.claude(&live, &REQUEST).spawn(&ctx.roots)?;
    pause(HOLD);
    // tagteam is still parked, so ending it here sends nothing.
    if let Some(n) = ctx.cancel.requested() {
        return Err(interrupted(n));
    }
    let cc_early = cc.finished();
    fs::write(pause_dir.join("resume"), b"")?;
    let tt = tt.wait()?;
    let renewed = vault_generation(ctx);
    // CC may be in the middle of a refresh of its own: it ends before anything fails here.
    let cc = cc.wait()?;
    let renewed = renewed?;
    let (vault, held) = (vault_generation(ctx)?, live_generation(ctx)?);
    judge_tagteam_first(
        p,
        &TagteamFirst {
            paused,
            locked,
            cc_early,
            tt,
            cc,
            consumed,
            renewed,
            vault,
            held,
        },
    );
    Ok("CC's credential locks kept one refresh at a time, both ways")
}

/// The account's row of `tagteam list --json`, `Null` when there is none.
fn account_row(list: &Ran) -> Value {
    list.json()
        .and_then(|v| {
            v["accounts"]
                .as_array()?
                .iter()
                .find(|r| r["alias"] == ALIAS_OAUTH)
                .cloned()
        })
        .unwrap_or(Value::Null)
}

/// Whether a row of `tagteam list --json` shows that the account's refresh failed.
fn refresh_failed(row: &Value) -> bool {
    row["usageError"] == "refresh-failed" || row["usageStatus"] == "relogin_required"
}

/// What `interop`'s tagteam-first half observed.
struct TagteamFirst {
    paused: bool,
    locked: bool,
    cc_early: bool,
    tt: Ran,
    cc: Ran,
    /// The generation the live token had when it was expired.
    consumed: Value,
    /// The vault's generation once `tagteam list` had ended, before CC was waited for.
    renewed: Option<String>,
    /// The vault's and the live store's generations at the end.
    vault: Option<String>,
    held: Option<String>,
}

/// The expectations of `interop`'s tagteam-first half.
fn judge_tagteam_first(p: &mut Probe, seen: &TagteamFirst) {
    p.expect(
        "tagteam first: tagteam stopped holding CC's refresh lock",
        seen.paused && seen.locked,
        json!({"paused": seen.paused, "locked": seen.locked}),
    );
    p.expect(
        "tagteam first: CC waited for it",
        !seen.cc_early,
        json!(null),
    );
    p.expect(
        "tagteam first: tagteam list succeeded",
        seen.tt.success(),
        seen.tt.summary(),
    );
    p.expect(
        "tagteam first: claude -p succeeded",
        seen.cc.success(),
        seen.cc.summary(),
    );
    p.expect(
        "tagteam first: the live store and the vault hold one generation",
        seen.vault.is_some() && seen.vault == seen.held,
        json!({"vault": seen.vault, "live": seen.held}),
    );
    let row = account_row(&seen.tt);
    let stderr = seen.tt.stderr_text();
    p.expect(
        "tagteam first: tagteam renewed the login itself",
        seen.renewed.is_some()
            && json!(seen.renewed) != seen.consumed
            && !refresh_failed(&row)
            && !stderr.contains("could not refresh"),
        json!({"expired": seen.consumed, "vaultAfterList": seen.renewed,
               "usageStatus": row["usageStatus"], "usageError": row["usageError"],
               "couldNotRefresh": stderr.contains("could not refresh")}),
    );
}

/// An interactive `claude` in the default home that talks to `capture`, started and ready.
fn session_on(
    ctx: &Ctx,
    capture: &Capture,
) -> Result<Option<crate::compat::sys::Pty>, HarnessError> {
    let live = ctx.live();
    let sessions = Path::new(&live).join("sessions");
    let before = records(&sessions);
    let pty = ctx
        .claude(&live, &["--model", MODEL])
        .var("ANTHROPIC_BASE_URL", capture.base_url())
        .pty(&ctx.roots)?;
    if new_record(&sessions, &before, Duration::from_secs(60)).is_none() {
        pty.finish(Duration::from_secs(5))?;
        return Ok(None);
    }
    pause(Duration::from_secs(2));
    Ok(Some(pty))
}

/// One prompt in `pty`; the credential its request carried.
fn prompt(
    pty: &mut crate::compat::sys::Pty,
    capture: &Capture,
) -> Result<Option<Sent>, HarnessError> {
    let n = capture.messages();
    pty.line(PROMPT)?;
    Ok(capture.next_message(n, Duration::from_secs(60)))
}

/// Appendix A.3 and §9.4's hint: a running `claude` takes up a switch at once when the
/// credential file's mtime moves, and from the Keychain within 30 s. The switch goes from the
/// account to its setup token and back, so the lineage never leaves the default home.
pub fn hot_reload(ctx: &mut Ctx) -> Result<Outcome, HarnessError> {
    Ok(Probe::run(|p| {
        let Some(st) = ctx.setup_token.clone() else {
            p.expect(
                "a setup-token account to switch to",
                false,
                json!("run `cargo xtask compat login` again to add it"),
            );
            return Ok("");
        };
        let live = ctx.live();
        ctx.seed_trust(&live)?;
        let setup = bearer(&ctx.vault_credential(&st.id)?)
            .ok_or_else(|| harness("the setup token's vault entry has no access token"))?;
        let capture = Capture::start()?;
        let file = ctx.paths(&live).credentials_file;
        let modes: &[(&str, bool)] = if ctx.macos {
            &[("from the Keychain", false), ("by the file's mtime", true)]
        } else {
            &[("by the file's mtime", true)]
        };
        for &(label, with_file) in modes {
            ctx.switch(ALIAS_OAUTH)?;
            let (bytes, _) = ctx
                .read_credential(&live)?
                .ok_or_else(|| harness("the default home holds no credential"))?;
            // CC refreshes an expired token before its first message, which moves the lineage
            // this check judges: a precondition of the harness, not a finding.
            p.note(
                &format!("{label}: the live token's life left, in seconds"),
                json!(life_to_spare(&bytes, now_ms())? / 1000),
            );
            if ctx.macos {
                // tagteam rewrites the file after a Keychain write only if it exists (A.3).
                if with_file {
                    write_atomic_private(&file, &bytes, 0o600)?;
                } else if file.exists() {
                    fs::remove_file(&file)?;
                }
            }
            let Some(mut pty) = session_on(ctx, &capture)? else {
                p.expect(&format!("{label}: the session started"), false, json!(null));
                continue;
            };
            let first = prompt(&mut pty, &capture)?;
            // The account's token is whatever its refresh-token lineage holds in the live store
            // once the message is out, so a refresh CC makes anyway does not mislead the check.
            let (after, _) = ctx
                .read_credential(&live)?
                .ok_or_else(|| harness("the default home holds no credential"))?;
            if generation(&after) != generation(&bytes) {
                p.note(
                    &format!("{label}: CC refreshed before its first message"),
                    json!({"before": generation(&bytes), "after": generation(&after)}),
                );
            }
            p.expect_eq(
                &format!("{label}: before the switch, the account's token"),
                sent_json(bearer(&after)),
                sent_json(first),
            );
            p.note(&format!("{label}: switch"), ctx.switch(ALIAS_SETUP_TOKEN)?);
            let switched = Instant::now();
            if with_file {
                let next = prompt(&mut pty, &capture)?;
                p.expect_eq(
                    &format!("{label}: the next message carries the setup token"),
                    setup.to_json(),
                    sent_json(next),
                );
            } else {
                pause(Duration::from_secs(2));
                let early = prompt(&mut pty, &capture)?;
                p.note(&format!("{label}: 2 s after the switch"), sent_json(early));
                pause(Duration::from_secs(31).saturating_sub(switched.elapsed()));
                let late = prompt(&mut pty, &capture)?;
                p.expect_eq(
                    &format!("{label}: 31 s after the switch, the setup token"),
                    setup.to_json(),
                    sent_json(late),
                );
            }
            let _ = pty.line("/exit");
            pty.finish(Duration::from_secs(30))?;
            ctx.switch(ALIAS_OAUTH)?;
        }
        if ctx.macos && file.exists() {
            fs::remove_file(&file)?;
        }
        Ok("a running claude took up each switch as tagteam's hint says")
    }))
}

/// `primaryApiKey` in the home's global config, set or removed, with a set key's last 20
/// characters approved as tagteam approves its own (§9.4 step 7). Under CC's config lock.
fn set_primary_api_key(ctx: &Ctx, key: Option<&str>) -> Result<(), HarnessError> {
    let paths = ctx.paths(&ctx.live());
    let _lock = acquire_config(&paths, CONFIG_ACQUIRE_TIMEOUT, &Cancel::new())
        .map_err(|e| harness(format!("CC's config lock: {e}")))?;
    let doc = fs::read(&paths.global_config)?;
    let err = |e| harness(format!("splicing the global config: {e}"));
    let doc = match key {
        None => remove_top_level(&doc, "primaryApiKey").map_err(err)?,
        Some(k) => {
            let mut responses = get_top_level(&doc, "customApiKeyResponses")
                .map_err(err)?
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({"approved": [], "rejected": []}));
            let tail = &k[k.len().saturating_sub(20)..];
            if !responses["approved"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == tail))
            {
                if !responses["approved"].is_array() {
                    responses["approved"] = json!([]);
                }
                responses["approved"]
                    .as_array_mut()
                    .expect("an array")
                    .push(json!(tail));
            }
            let doc = replace_top_level(&doc, "customApiKeyResponses", &responses).map_err(err)?;
            replace_top_level(&doc, "primaryApiKey", &json!(k)).map_err(err)?
        }
    };
    write_atomic_private(&paths.global_config, &doc, 0o600)?;
    Ok(())
}

/// §9.4 step 7: activating an API key drops the credential entry's account-scoped keys and keeps
/// its machine-shared ones, and CC then runs on the key: it sends it, to the stand-in.
pub fn api_key_entry(ctx: &mut Ctx) -> Result<Outcome, HarnessError> {
    Ok(Probe::run(|p| {
        let live = ctx.live();
        let (bytes, place) = ctx
            .read_credential(&live)?
            .ok_or_else(|| harness("the default home holds no credential"))?;
        let mut v: Value = serde_json::from_slice(&bytes)
            .map_err(|_| harness("the live credential is not JSON"))?;
        v["mcpOAuth"] = json!({"tagteam-compat|0": {
            "serverName": "tagteam-compat",
            "serverUrl": "http://127.0.0.1:9/mcp",
            "accessToken": "tagteam-compat-mcp-dummy",
            "expiresAt": 0
        }});
        ctx.write_credential(
            &live,
            &place,
            &serde_json::to_vec(&v).expect("a Value serializes"),
        )?;
        let key = ctx.add_dummy_api_key()?;
        p.note("switch", ctx.switch(ALIAS_API_KEY)?);
        match ctx.read_credential(&live)? {
            Some((b, at)) => {
                let entry: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                p.expect_eq(
                    "the entry keeps only its machine-shared keys",
                    json!(["mcpOAuth"]),
                    json!(keys(&entry)),
                );
                p.note("the entry", at.describe());
            }
            None => {
                p.expect(
                    "the entry is kept for its machine-shared key",
                    false,
                    json!(null),
                );
            }
        }
        if ctx.macos {
            let stored = ctx.item(&live, ItemKind::ManagedKey)?.read();
            p.expect(
                "the key is in the managed-key item",
                matches!(&stored, Read::Present(b) if b.as_slice() == key.as_bytes()),
                json!(read_name(&stored)),
            );
        } else {
            let stored = get_top_level(&fs::read(ctx.paths(&live).global_config)?, "primaryApiKey")
                .ok()
                .flatten();
            p.expect(
                "the key is primaryApiKey",
                stored == Some(json!(key)),
                json!(stored.is_some()),
            );
        }
        let v = ctx
            .claude(&live, &STATUS)
            .run(&ctx.roots)?
            .json()
            .unwrap_or(Value::Null);
        p.expect_eq(
            "auth status: authMethod",
            "api_key",
            v["authMethod"].clone(),
        );
        p.note(
            "auth status: apiKeySource",
            ctx.redact.value(&v["apiKeySource"]),
        );
        let capture = Capture::start()?;
        let ran = ctx
            .claude(&live, &REQUEST)
            .var("ANTHROPIC_BASE_URL", capture.base_url())
            .timeout(Duration::from_secs(120))
            .run(&ctx.roots)?;
        p.note("claude -p against the stand-in", ran.summary());
        p.expect_eq(
            "CC sent the key",
            Sent::ApiKey(fingerprint(&key)).to_json(),
            sent_json(capture.next_message(0, Duration::from_secs(5))),
        );
        ctx.drop_dummy_api_key()?;
        if let Some((b, at)) = ctx.read_credential(&live)? {
            let mut entry: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
            if let Some(o) = entry.as_object_mut() {
                o.remove("mcpOAuth");
            }
            ctx.write_credential(
                &live,
                &at,
                &serde_json::to_vec(&entry).expect("a Value serializes"),
            )?;
        }
        Ok("the entry kept its machine-shared key and CC ran on the key")
    }))
}

/// §9.4 and Appendix A.7 (*2.1.292*): with the managed-key item and `primaryApiKey` both set,
/// which CC sends; with the item gone, `primaryApiKey`; and CC reads the managed key once and
/// caches it for the life of the process, so when `primaryApiKey` changes a running session keeps
/// sending the key it started with and a new process sends the changed one, which is why the
/// hint for an API-key account is "restart Claude Code to apply".
pub fn managed_key_precedence(ctx: &mut Ctx) -> Result<Outcome, HarnessError> {
    Ok(Probe::run(|p| {
        let live = ctx.live();
        ctx.seed_trust(&live)?;
        let k1 = ctx.add_dummy_api_key()?;
        p.note("switch", ctx.switch(ALIAS_API_KEY)?);
        let k2 = dummy_key("k2")?;
        set_primary_api_key(ctx, Some(&k2))?;
        let capture = Capture::start()?;
        let request = |ctx: &Ctx| -> Result<Option<Sent>, HarnessError> {
            let n = capture.messages();
            ctx.claude(&ctx.live(), &REQUEST)
                .var("ANTHROPIC_BASE_URL", capture.base_url())
                .timeout(Duration::from_secs(120))
                .run(&ctx.roots)?;
            Ok(capture.next_message(n, Duration::from_secs(5)))
        };
        p.expect_eq(
            "both set: CC sends the managed-key item's key",
            Sent::ApiKey(fingerprint(&k1)).to_json(),
            sent_json(request(ctx)?),
        );
        ctx.item(&live, ItemKind::ManagedKey)?.delete()?;
        p.expect_eq(
            "the item gone: CC sends primaryApiKey",
            Sent::ApiKey(fingerprint(&k2)).to_json(),
            sent_json(request(ctx)?),
        );
        let k3 = dummy_key("k3")?;
        let mut changed = false;
        match session_on(ctx, &capture)? {
            None => {
                p.expect("a session: it started", false, json!(null));
            }
            Some(mut pty) => {
                p.expect_eq(
                    "a session: its first message carries primaryApiKey",
                    Sent::ApiKey(fingerprint(&k2)).to_json(),
                    sent_json(prompt(&mut pty, &capture)?),
                );
                set_primary_api_key(ctx, Some(&k3))?;
                p.expect_eq(
                    "a session: the next message still carries the key it started with (cached for the process, 2.1.292)",
                    Sent::ApiKey(fingerprint(&k2)).to_json(),
                    sent_json(prompt(&mut pty, &capture)?),
                );
                let _ = pty.line("/exit");
                pty.finish(Duration::from_secs(30))?;
                changed = true;
            }
        }
        // After the session has ended, so that no request of its can be read as the new
        // process's.
        if changed {
            p.expect_eq(
                "a new process: it carries the changed primaryApiKey",
                Sent::ApiKey(fingerprint(&k3)).to_json(),
                sent_json(request(ctx)?),
            );
        }
        set_primary_api_key(ctx, None)?;
        ctx.drop_dummy_api_key()?;
        Ok(
            "CC read the managed keys in the order tagteam assumes, and a changed key reached only a new process",
        )
    }))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use super::*;
    use crate::compat::report::{Redactor, Status};

    /// A `Ctx` whose default home holds an empty global config and whose `claude` is `script`.
    fn ctx_with_claude(script: &str) -> (Ctx, PathBuf) {
        let scratch = crate::compat::layout::make_scratch().unwrap();
        let fake = scratch.join("claude");
        fs::write(
            &fake,
            format!("#!/bin/sh\nhome=\"$CLAUDE_CONFIG_DIR\"\n{script}\n"),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let mut ctx = Ctx::offline(
            &scratch,
            Path::new("/nonexistent/state"),
            PathBuf::from("/nonexistent/tagteam"),
            Redactor::default(),
        );
        ctx.claude = fake;
        fs::write(ctx.layout.live().join(".claude.json"), "{}\n").unwrap();
        (ctx, scratch)
    }

    /// Like CC 2.1.318 with `CLAUDE_CODE_CONFIG_LOCK_WAIT_MS` set: waits for the lock to go, then
    /// saves the server. Without that variable at 60000 it gives up, as CC does when its backoff
    /// runs out.
    const WAITS_FOR_THE_LOCK: &str = r#"case "$1 $2" in
"mcp add")
    [ "$CLAUDE_CODE_CONFIG_LOCK_WAIT_MS" = 60000 ] || exit 1
    while [ -d "$home/.claude.json.lock" ]; do sleep 0.1; done
    printf '{"mcpServers":{"tagteam-compat-probe":{}}}' > "$home/.claude.json" ;;
"mcp remove") : > "$home/removed" ;;
esac"#;

    /// The 2.1.292 behaviour the check no longer accepts: the save lands under the held lock.
    const SAVES_AT_ONCE: &str = r#"case "$1 $2" in
"mcp add") printf '{"mcpServers":{"tagteam-compat-probe":{}}}' > "$home/.claude.json" ;;
"mcp remove") : > "$home/removed" ;;
esac"#;

    /// CC's own start-up write lands under the held lock, then `mcp add` waits for the lock.
    const STARTS_UP_THEN_WAITS_FOR_THE_LOCK: &str = r#"case "$1 $2" in
"mcp add")
    printf '{"numStartups":1}' > "$home/.claude.json"
    [ "$CLAUDE_CODE_CONFIG_LOCK_WAIT_MS" = 60000 ] || exit 1
    while [ -d "$home/.claude.json.lock" ]; do sleep 0.1; done
    printf '{"numStartups":1,"mcpServers":{"tagteam-compat-probe":{}}}' > "$home/.claude.json" ;;
"mcp remove") : > "$home/removed" ;;
esac"#;

    /// `mcp add` whose backoff ran out: it saves nothing and exits 1.
    const GIVES_UP: &str = r#"case "$1 $2" in
"mcp add") echo "add the server again" >&2; exit 1 ;;
"mcp remove") : > "$home/removed" ;;
esac"#;

    fn label<'o>(o: &'o Outcome, text: &str) -> &'o crate::compat::report::Evidence {
        o.evidence
            .iter()
            .find(|e| e.label.contains(text))
            .unwrap_or_else(|| panic!("no evidence line {text:?} in {:?}", o.evidence))
    }

    /// The check on a `claude` that leaves `written` as the global config, after an activation
    /// that made tagteam's file holding only `oauthAccount`.
    fn fresh_global_config_on(written: &str) -> (Outcome, PathBuf) {
        let (mut ctx, scratch) =
            ctx_with_claude(r#"cp "${0%/*}/written.json" "$home/.claude.json""#);
        fs::write(scratch.join("written.json"), written).unwrap();
        ctx.activation_config = Some(tagteam_config());
        let out = fresh_global_config(&mut ctx).unwrap();
        (out, scratch)
    }

    fn account() -> Value {
        json!({"emailAddress": "alex@example.com", "organizationName": "Example"})
    }

    /// The file tagteam creates on a fresh machine.
    fn tagteam_config() -> Vec<u8> {
        replace_top_level(b"{}\n", "oauthAccount", &account()).unwrap()
    }

    /// `tagteam_config` with a second key whose value CC wrote with a `\uXXXX` escape.
    fn with_escaped(key: &str) -> String {
        let value = json!({"emailAddress": "alex@example.com", "text": "a\u{2014}b"});
        let bytes = replace_top_level(&tagteam_config(), key, &value).unwrap();
        String::from_utf8(bytes)
            .unwrap()
            .replace('\u{2014}', "\\u2014")
    }

    #[test]
    fn an_escaped_value_tagteam_never_writes_is_a_note_and_not_a_failure() {
        let _serial = crate::compat::sys::serial();
        let (out, scratch) = fresh_global_config_on(&with_escaped("cachedFeatureFlags"));
        assert_eq!(out.status, Status::Pass, "{:?}", out.evidence);
        let rendered = label(&out, "renders as tagteam renders it");
        assert_eq!((rendered.ok, &rendered.value), (Some(true), &json!([])));
        let other = label(&out, "differently");
        assert_eq!(other.ok, None, "a note, not an expectation");
        assert_eq!(other.value, json!(["cachedFeatureFlags"]));
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn an_escape_in_a_value_tagteam_writes_fails_the_rendering_expectation() {
        let _serial = crate::compat::sys::serial();
        let (out, scratch) = fresh_global_config_on(&with_escaped("oauthAccount"));
        assert_eq!(out.status, Status::Fail, "{:?}", out.evidence);
        let rendered = label(&out, "renders as tagteam renders it");
        assert_eq!(
            (rendered.ok, &rendered.value),
            (Some(false), &json!(["oauthAccount"]))
        );
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_file_holding_none_of_the_keys_tagteam_writes_fails_the_presence_expectation() {
        let _serial = crate::compat::sys::serial();
        let (out, scratch) =
            fresh_global_config_on(r#"{"cachedFeatureFlags":{"text":"a\u2014b"}}"#);
        assert_eq!(out.status, Status::Fail, "{:?}", out.evidence);
        let held = label(&out, "holds at least one");
        assert_eq!((held.ok, &held.value), (Some(false), &json!([])));
        fs::remove_dir_all(&scratch).unwrap();
    }

    /// A `Ran` of a `/bin/sh` stand-in: `script` run as the stand-in `claude`.
    fn ran(script: &str) -> Ran {
        let (ctx, scratch) = ctx_with_claude(script);
        let ran = ctx.claude(&ctx.live(), &REQUEST).run(&ctx.roots).unwrap();
        fs::remove_dir_all(&scratch).unwrap();
        ran
    }

    const WARNING: &str =
        "warning: could not refresh alex@example.com (position 1) to read its usage: ambiguous";

    /// What `tagteam list --json` printed for the account, and what it said on stderr.
    fn listing(usage: &str, stderr: &str) -> Ran {
        let row = json!({"alias": ALIAS_OAUTH, "usageStatus": usage.split('/').next(),
            "usageError": usage.split('/').nth(1)});
        ran(&format!(
            "echo '{}'\necho '{stderr}' >&2",
            json!({"accounts": [row]})
        ))
    }

    fn observed(renewed: &str, usage: &str, stderr: &str) -> TagteamFirst {
        let held = Some("1d2dc8da1e40".to_owned());
        TagteamFirst {
            paused: true,
            locked: true,
            cc_early: false,
            tt: listing(usage, stderr),
            cc: ran("exit 0"),
            consumed: json!("1d2dc8da1e40"),
            renewed: Some(renewed.to_owned()),
            vault: held.clone(),
            held,
        }
    }

    const RENEWED: &str = "tagteam first: tagteam renewed the login itself";

    fn judged(seen: &TagteamFirst) -> Outcome {
        Probe::run(|p| {
            judge_tagteam_first(p, seen);
            Ok("done")
        })
    }

    #[test]
    fn the_offline_run_that_renewed_nothing_fails_on_the_renewal_alone() {
        let _serial = crate::compat::sys::serial();
        let seen = observed("1d2dc8da1e40", "unavailable/refresh-failed", WARNING);
        let out = judged(&seen);
        assert_eq!(out.status, Status::Fail, "{:?}", out.evidence);
        let failed: Vec<&str> = out
            .evidence
            .iter()
            .filter(|e| e.ok == Some(false))
            .map(|e| e.label.as_str())
            .collect();
        assert_eq!(failed, [RENEWED]);
    }

    #[test]
    fn the_online_run_that_renewed_passes() {
        let _serial = crate::compat::sys::serial();
        let mut seen = observed("106917a53125", "ok/", "");
        seen.consumed = json!("dd4ad5a754a9");
        seen.vault = Some("106917a53125".into());
        seen.held = seen.vault.clone();
        let out = judged(&seen);
        assert_eq!(out.status, Status::Pass, "{:?}", out.evidence);
        assert_eq!(label(&out, RENEWED).ok, Some(true));
    }

    #[test]
    fn each_sign_of_no_renewal_fails_it_on_its_own() {
        let _serial = crate::compat::sys::serial();
        let moved = "106917a53125";
        for (what, seen) in [
            (
                "the vault did not move",
                observed("1d2dc8da1e40", "ok/", ""),
            ),
            (
                "the row shows a failed refresh",
                observed(moved, "unavailable/refresh-failed", ""),
            ),
            (
                "the row asks for a new login",
                observed(moved, "relogin_required/", ""),
            ),
            (
                "stderr says it could not refresh",
                observed(moved, "ok/", WARNING),
            ),
            ("the vault is empty", {
                let mut s = observed(moved, "ok/", "");
                s.renewed = None;
                s
            }),
        ] {
            let out = judged(&seen);
            assert_eq!(label(&out, RENEWED).ok, Some(false), "{what}");
        }
        let other = observed("106917a53125", "unavailable/rate-limited", "");
        assert_eq!(label(&judged(&other), RENEWED).ok, Some(true));
    }

    const NOT_SAVED_UNDER_LOCK: &str = "claude mcp add did not save while tagteam held";
    const SAVED_AFTER_RELEASE: &str = "it waited for the lock and saved once it was released";

    fn removed(ctx: &Ctx) -> bool {
        ctx.paths(&ctx.live())
            .global_config
            .with_file_name("removed")
            .exists()
    }

    #[test]
    fn an_mcp_add_that_waits_for_the_lock_and_saves_after_its_release_passes() {
        let _serial = crate::compat::sys::serial();
        let (mut ctx, scratch) = ctx_with_claude(WAITS_FOR_THE_LOCK);
        let out = config_lock_within(&mut ctx, Duration::from_millis(800)).unwrap();
        assert_eq!(out.status, Status::Pass, "{:?}", out.evidence);
        let held = label(&out, NOT_SAVED_UNDER_LOCK);
        assert_eq!(
            (held.ok, &held.value),
            (Some(true), &json!("not saved while the lock was held"))
        );
        assert_eq!(label(&out, SAVED_AFTER_RELEASE).ok, Some(true));
        assert_eq!(
            label(&out, "when the server first appeared").value,
            json!(null)
        );
        assert_eq!(
            label(&out, "claude mcp add had exited while the lock was held").value,
            json!(false)
        );
        let untested = label(&out, "CC's own start-up writes");
        assert_eq!(untested.ok, None, "a note, not an expectation");
        assert!(untested.value.to_string().contains("not tested"));
        assert!(removed(&ctx), "the probe server was removed");
        assert!(
            !ctx.paths(&ctx.live()).config_lock.exists(),
            "the lock is released"
        );
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn an_mcp_add_that_saves_under_the_held_lock_fails_the_first_expectation() {
        let _serial = crate::compat::sys::serial();
        let (mut ctx, scratch) = ctx_with_claude(SAVES_AT_ONCE);
        let out = config_lock_within(&mut ctx, Duration::from_secs(2)).unwrap();
        assert_eq!(out.status, Status::Fail, "{:?}", out.evidence);
        let held = label(&out, NOT_SAVED_UNDER_LOCK);
        assert_eq!(
            (held.ok, &held.value),
            (Some(false), &json!("saved under the held lock"))
        );
        assert!(
            label(&out, "when the server first appeared")
                .value
                .is_number()
        );
        assert!(removed(&ctx), "an added server is removed even on failure");
        assert!(!ctx.paths(&ctx.live()).config_lock.exists());
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_start_up_write_under_the_held_lock_is_not_mcp_add_s_save() {
        let _serial = crate::compat::sys::serial();
        let (mut ctx, scratch) = ctx_with_claude(STARTS_UP_THEN_WAITS_FOR_THE_LOCK);
        let out = config_lock_within(&mut ctx, Duration::from_millis(800)).unwrap();
        assert_eq!(out.status, Status::Pass, "{:?}", out.evidence);
        assert_eq!(label(&out, NOT_SAVED_UNDER_LOCK).ok, Some(true));
        assert_eq!(label(&out, SAVED_AFTER_RELEASE).ok, Some(true));
        assert!(!ctx.paths(&ctx.live()).config_lock.exists());
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn an_mcp_add_that_exits_1_without_saving_fails_the_second_expectation_and_is_no_harness_error()
    {
        let _serial = crate::compat::sys::serial();
        let (mut ctx, scratch) = ctx_with_claude(GIVES_UP);
        let out = config_lock_within(&mut ctx, Duration::from_millis(300)).unwrap();
        assert_eq!(out.status, Status::Fail, "{:?}", out.evidence);
        assert_eq!(label(&out, NOT_SAVED_UNDER_LOCK).ok, Some(true));
        let waited = label(&out, SAVED_AFTER_RELEASE);
        assert_eq!(waited.ok, Some(false));
        assert!(
            waited.value.to_string().contains("add the server again"),
            "{}",
            waited.value
        );
        assert!(!removed(&ctx), "nothing was added, so nothing is removed");
        assert!(!ctx.paths(&ctx.live()).config_lock.exists());
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn an_error_after_the_first_half_keeps_its_evidence_and_leaves_the_live_token_fresh() {
        let _serial = crate::compat::sys::serial();
        let (mut ctx, scratch) = ctx_with_claude("exit 0");
        let live = ctx.live();
        let file = Path::new(&live).join(".credentials.json");
        let was = now_ms() + 8 * 3_600_000;
        fs::write(
            &file,
            format!(
                r#"{{"claudeAiOauth":{{"accessToken":"at","refreshToken":"rt","expiresAt":{was}}}}}"#
            ),
        )
        .unwrap();
        // A store with no vault: the check expires the token, then meets a harness error.
        ctx.layout.state = scratch.join("state");
        let data = ctx.layout.data_dir();
        fs::create_dir_all(&data).unwrap();
        rusqlite::Connection::open(data.join("tagteam.db"))
            .unwrap()
            .execute_batch(include_str!(
                "../../../../tagteam-engine/src/store/schema.sql"
            ))
            .unwrap();
        let out = refresh_lock_interop(&mut ctx).unwrap();
        assert_eq!(out.status, Status::Error, "{:?}", out.evidence);
        assert!(out.summary.contains("vault file"), "{}", out.summary);
        assert_eq!(
            label(&out, "expired").ok,
            None,
            "the evidence gathered before the error is kept"
        );
        let bytes = fs::read(&file).unwrap();
        assert_eq!(
            crate::compat::ctx::expires_at(&bytes),
            Some(was),
            "the live token was left fresh"
        );
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_panic_inside_the_check_still_leaves_the_live_token_fresh() {
        let _serial = crate::compat::sys::serial();
        let (ctx, scratch) = ctx_with_claude("exit 0");
        let live = ctx.live();
        let file = Path::new(&live).join(".credentials.json");
        let was = now_ms() + 8 * 3_600_000;
        fs::write(
            &file,
            format!(
                r#"{{"claudeAiOauth":{{"accessToken":"at","refreshToken":"rt","expiresAt":{was}}}}}"#
            ),
        )
        .unwrap();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let token = LiveToken::new(&ctx);
            token.expire().unwrap();
            assert!(crate::compat::ctx::expires_at(&fs::read(&file).unwrap()).unwrap() < now_ms());
            panic!("the check panicked");
        }));
        assert!(unwound.is_err());
        assert_eq!(
            crate::compat::ctx::expires_at(&fs::read(&file).unwrap()),
            Some(was)
        );
        // Nothing remembered, nothing restored.
        let token = LiveToken::new(&ctx);
        assert_eq!(token.restore(), Ok(None));
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_token_with_little_life_is_put_back_too_after_an_error_and_the_note_says_so() {
        let _serial = crate::compat::sys::serial();
        let (mut ctx, scratch) = ctx_with_claude("exit 0");
        let live = ctx.live();
        let file = Path::new(&live).join(".credentials.json");
        // Less than MIN_LIFE_MS left: the check still expires it, meets its error (no vault)
        // and must not leave the artificial expiry behind.
        let was = now_ms() + 2 * 60_000;
        fs::write(
            &file,
            format!(
                r#"{{"claudeAiOauth":{{"accessToken":"at","refreshToken":"rt","expiresAt":{was}}}}}"#
            ),
        )
        .unwrap();
        ctx.layout.state = scratch.join("state");
        let data = ctx.layout.data_dir();
        fs::create_dir_all(&data).unwrap();
        rusqlite::Connection::open(data.join("tagteam.db"))
            .unwrap()
            .execute_batch(include_str!(
                "../../../../tagteam-engine/src/store/schema.sql"
            ))
            .unwrap();
        let out = refresh_lock_interop(&mut ctx).unwrap();
        assert_eq!(out.status, Status::Error);
        assert_eq!(
            crate::compat::ctx::expires_at(&fs::read(&file).unwrap()),
            Some(was),
            "put back, not left expired"
        );
        assert_eq!(
            label(&out, "its expiry before the check had little life left").ok,
            None
        );
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_second_expiry_of_the_same_generation_keeps_the_first_record_and_of_another_replaces_it() {
        let _serial = crate::compat::sys::serial();
        let (ctx, scratch) = ctx_with_claude("exit 0");
        let live = ctx.live();
        let file = Path::new(&live).join(".credentials.json");
        let write = |refresh: &str, expires: i64| {
            fs::write(
                &file,
                format!(
                    r#"{{"claudeAiOauth":{{"accessToken":"at","refreshToken":"{refresh}","expiresAt":{expires}}}}}"#
                ),
            )
            .unwrap();
        };
        let read = || crate::compat::ctx::expires_at(&fs::read(&file).unwrap()).unwrap();

        // Nothing refreshed it between: the second call saw the artificial expiry.
        let first = now_ms() + 2 * 60_000;
        write("rtA", first);
        let token = LiveToken::new(&ctx);
        token.expire().unwrap();
        token.expire().unwrap();
        assert_eq!(token.restore(), Ok(Some(Restore::RestoredShort)));
        assert_eq!(read(), first);

        // Generation A replaced by B between the two calls, B with life to spare.
        write("rtA", first);
        token.expire().unwrap();
        let refreshed = now_ms() + 8 * 3_600_000;
        write("rtB", refreshed);
        token.expire().unwrap();
        assert_eq!(token.restore(), Ok(Some(Restore::Restored)));
        assert_eq!(read(), refreshed);

        // The same with B short of life: the record must still follow B, or the restore sees a
        // generation mismatch and leaves B expired.
        write("rtA", first);
        token.expire().unwrap();
        let short = now_ms() + 3 * 60_000;
        write("rtB", short);
        token.expire().unwrap();
        assert!(read() < now_ms(), "B is artificially expired");
        assert_eq!(token.restore(), Ok(Some(Restore::RestoredShort)));
        assert_eq!(read(), short, "B is put back, not left expired");
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_failed_restore_is_an_error_after_a_check_that_ran_and_a_note_after_one_that_did_not() {
        let fail = || Err(harness("could not leave it fresh"));
        let mut p = Probe::new();
        let e = settle_token(&mut p, Ok("fine"), fail()).unwrap_err();
        assert_eq!(e.0, "could not leave it fresh");

        let mut p = Probe::new();
        let e = settle_token(&mut p, Err(harness("the run's own")), fail()).unwrap_err();
        assert_eq!(e.0, "the run's own");
        let out = Outcome::error(e.0, p.into_evidence());
        assert_eq!(
            label(&out, "the live token could not be left fresh").value,
            json!("could not leave it fresh")
        );

        let mut p = Probe::new();
        assert_eq!(
            settle_token(&mut p, Ok("fine"), Ok(Some(Restore::Restored))),
            Ok("fine")
        );
        assert_eq!(
            settle_token(&mut p, Ok("fine"), Ok(Some(Restore::Fresh))),
            Ok("fine")
        );
        let out = p.finish("done");
        assert_eq!(out.evidence.len(), 1, "only a restore is noted");
    }
}
