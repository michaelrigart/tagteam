//! `tagteam displaced` through the binary (§6.3), with Review Focus 3. Needs
//! `--features test-support`.
#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{cmd, login, seed_home};
use serde_json::{Value, json};
use tagteam_cc::usage::format_iso8601;
use tagteam_engine::EngineError;
use tagteam_provider::{Env, FileKeychain};

fn displaced_dir(root: &Path) -> PathBuf {
    Env::for_test(root).data_dir().join("displaced")
}

fn listing(root: &Path) -> Value {
    let out = cmd(root)
        .args(["displaced", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&out).unwrap()
}

/// `a@x.co` stored at position 1, then a stranger's login that `switch 1 --force` displaced
/// (§9.4 step 2). This gives one real entry, as a user meets one. Returns its ID.
fn forced_over_a_stranger(root: &Path) -> String {
    let env = Env::for_test(root);
    let kc = FileKeychain::new(root.join("keychain"));
    seed_home(&env);
    login(&env, &kc, "a@x.co", "", "rt-a");
    cmd(root).arg("add").assert().success();
    login(&env, &kc, "stranger@x.co", "", "rt-s");
    cmd(root)
        .args(["switch", "1", "--force"])
        .assert()
        .success();
    listing(root)["displaced"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// `stdout` is exactly one line, and it holds every token and none of `absent`.
fn assert_one_line(stdout: &[u8], tokens: &[&str], absent: &[&str]) {
    let text = String::from_utf8_lossy(stdout);
    assert!(
        text.ends_with('\n') && text.matches('\n').count() == 1,
        "{text:?}"
    );
    for token in tokens {
        assert!(text.contains(token), "{token}: {text:?}");
    }
    for token in absent {
        assert!(!text.contains(token), "{token}: {text:?}");
    }
}

/// The second an ID carries, as the listing prints it.
fn when(id: &str) -> String {
    format_iso8601(id.split('-').next().unwrap().parse().unwrap())
}

/// The fingerprint's 12 hex digits an ID carries.
fn fp12(id: &str) -> &str {
    id.split('-').nth(1).unwrap()
}

#[test]
fn the_listing_joins_the_row_and_its_file() {
    let d = tempfile::tempdir().unwrap();
    let id = forced_over_a_stranger(d.path());
    let v = listing(d.path());
    let fingerprint = v["displaced"][0]["fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        fingerprint.starts_with(&format!("sha256:{}", fp12(&id))),
        "{fingerprint}"
    );
    assert_eq!(
        v,
        json!({
            "schemaVersion": 1,
            "dir": displaced_dir(d.path()).to_str().unwrap(),
            "displaced": [{
                "id": id, "provider": "claude-code", "at": when(&id), "reason": "forced-activation",
                "fingerprint": fingerprint,
                "identity": {"emailAddress": "stranger@x.co", "organizationUuid": "",
                             "accountUuid": "uuid-stranger@x.co-"},
                "account": null, "file": "present", "recorded": true,
            }]
        })
    );
    assert!(displaced_dir(d.path()).join(format!("{id}.json")).is_file());
}

#[test]
fn the_human_listing_names_each_column_and_the_directory() {
    let d = tempfile::tempdir().unwrap();
    let id = forced_over_a_stranger(d.path());
    let out = cmd(d.path())
        .arg("displaced")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).unwrap();
    let table = format!(
        "ID                              WHEN                  PROVIDER     REASON             IDENTITY       ACCOUNT  FP\n\
         {id}  {}  claude-code  forced-activation  stranger@x.co  —        {}\n\
         \n",
        when(&id),
        fp12(&id),
    );
    // The note after the table names where the files are: the directory and its file pattern.
    let note = text
        .strip_prefix(&table)
        .unwrap_or_else(|| panic!("the table\n{table}is not the start of\n{text}"));
    assert!(
        note.ends_with('\n') && note.matches('\n').count() == 1,
        "{note:?}"
    );
    assert!(
        note.contains(&format!("{}/<ID>.json", displaced_dir(d.path()).display())),
        "{note:?}"
    );
}

#[test]
fn a_fresh_machine_lists_nothing_and_creates_nothing() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let out = cmd(d.path())
        .arg("displaced")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_one_line(&out, &["displaced"], &["WHEN"]);
    assert_eq!(
        listing(d.path()),
        json!({"schemaVersion": 1, "dir": displaced_dir(d.path()).to_str().unwrap(), "displaced": []})
    );
    assert!(
        fs::read_dir(&home).unwrap().next().is_none(),
        "HOME must stay empty"
    );
}

const NEEDS_YES: &str =
    "displaced credentials cannot be recovered once deleted; pass --yes to delete them";
const YES_ALONE: &str = "--yes confirms --purge; name the entries to delete with --purge ID...";

#[test]
fn purge_with_yes_deletes_the_file_and_the_row() {
    let d = tempfile::tempdir().unwrap();
    let id = forced_over_a_stranger(d.path());
    let out = cmd(d.path())
        .args(["displaced", "--purge", &id, "--yes"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_one_line(&out, &[&id], &[]);
    assert!(!displaced_dir(d.path()).join(format!("{id}.json")).exists());
    let out = cmd(d.path())
        .arg("displaced")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_one_line(&out, &["displaced"], &["WHEN"]);
}

#[test]
fn without_a_terminal_or_under_json_a_purge_needs_yes() {
    let d = tempfile::tempdir().unwrap();
    let id = forced_over_a_stranger(d.path());
    let file = displaced_dir(d.path()).join(format!("{id}.json"));
    cmd(d.path())
        .args(["displaced", "--purge", &id])
        .assert()
        .code(1)
        .stdout("")
        .stderr(format!("tagteam: {NEEDS_YES}\n"));
    let out = cmd(d.path())
        .args(["displaced", "--purge", &id, "--json"])
        .assert()
        .code(1)
        .stderr("")
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<Value>(&out).unwrap(),
        json!({"schemaVersion": 1, "error": {"type": "needs-confirmation", "message": NEEDS_YES}})
    );
    assert!(file.exists());
    let out = cmd(d.path())
        .args(["displaced", "--purge", &id, "--yes", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<Value>(&out).unwrap(),
        json!({"schemaVersion": 1, "ok": true, "deleted": [id]})
    );
    assert!(!file.exists());
}

#[test]
fn an_id_that_names_no_entry_is_refused_and_nothing_is_deleted() {
    // Review Focus 3: refused before any path is built, even beside a valid ID. A file whose
    // name differs only in case exists, and is still no entry.
    let d = tempfile::tempdir().unwrap();
    let id = forced_over_a_stranger(d.path());
    let upper = format!("{}-{}-AAAAAA", id.split('-').next().unwrap(), fp12(&id));
    fs::write(
        displaced_dir(d.path()).join(format!("{upper}.json")),
        "not an entry",
    )
    .unwrap();
    for bad in ["../../tagteam.db", "x", "", upper.as_str()] {
        for ids in [[id.as_str(), bad], [bad, id.as_str()]] {
            let out = cmd(d.path())
                .args(["displaced", "--json", "--yes", "--purge"])
                .args(ids)
                .assert()
                .code(1)
                .stderr("")
                .get_output()
                .stdout
                .clone();
            assert_eq!(
                serde_json::from_slice::<Value>(&out).unwrap(),
                json!({"schemaVersion": 1, "error": {"type": "no-such-displaced",
                       "message": EngineError::NoSuchDisplaced(bad.to_owned()).to_string()}}),
                "{ids:?}"
            );
        }
    }
    cmd(d.path())
        .args(["displaced", "--purge", "../../tagteam.db", "--yes"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(format!(
            "tagteam: {}\n",
            EngineError::NoSuchDisplaced("../../tagteam.db".into())
        ));
    for name in [&id, &upper] {
        assert!(
            displaced_dir(d.path())
                .join(format!("{name}.json"))
                .exists(),
            "{name}"
        );
    }
    assert!(
        Env::for_test(d.path())
            .data_dir()
            .join("tagteam.db")
            .exists()
    );
    assert_eq!(listing(d.path())["displaced"][0]["id"], json!(id));
}

#[test]
fn yes_without_purge_is_a_usage_error() {
    let d = tempfile::tempdir().unwrap();
    cmd(d.path())
        .args(["displaced", "--yes"])
        .assert()
        .code(2)
        .stdout("")
        .stderr(format!("tagteam: {YES_ALONE}\n"));
    let out = cmd(d.path())
        .args(["displaced", "--yes", "--json"])
        .assert()
        .code(2)
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<Value>(&out).unwrap(),
        json!({"schemaVersion": 1, "error": {"type": "usage", "message": YES_ALONE}})
    );
    // `--purge` takes at least one ID.
    cmd(d.path())
        .args(["displaced", "--purge"])
        .assert()
        .code(2);
}

/// A second entry that cannot be deleted: a directory where its file belongs, so `remove_file`
/// fails on it. Returns its ID.
fn an_entry_that_cannot_be_deleted(root: &Path, first: &str) -> String {
    let id = format!(
        "{}-{}-zzzzzz",
        first.split('-').next().unwrap(),
        fp12(first)
    );
    fs::create_dir(displaced_dir(root).join(format!("{id}.json"))).unwrap();
    id
}

#[test]
fn a_purge_that_stops_part_way_names_what_it_deleted_and_what_failed() {
    let d = tempfile::tempdir().unwrap();
    let first = forced_over_a_stranger(d.path());
    let stuck = an_entry_that_cannot_be_deleted(d.path(), &first);
    let out = cmd(d.path())
        .args(["displaced", "--purge", &first, &stuck, "--yes"])
        .assert()
        .code(1)
        .get_output()
        .clone();
    assert_one_line(&out.stdout, &[&first], &[&stuck]);
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.starts_with("tagteam: "), "{err:?}");
    assert!(err.contains(&format!("{stuck}.json")), "{err:?}");
    assert_eq!(err.lines().count(), 1, "{err:?}");
    assert!(
        !displaced_dir(d.path())
            .join(format!("{first}.json"))
            .exists()
    );
}

#[test]
fn under_json_a_partial_purge_adds_the_deleted_ids_beside_the_error() {
    let d = tempfile::tempdir().unwrap();
    let first = forced_over_a_stranger(d.path());
    let stuck = an_entry_that_cannot_be_deleted(d.path(), &first);
    let out = cmd(d.path())
        .args(["displaced", "--purge", &first, &stuck, "--yes", "--json"])
        .assert()
        .code(1)
        .stderr("")
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["schemaVersion"], 1);
    assert_eq!(v["error"]["type"], "io");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&format!("{stuck}.json")),
        "{v}"
    );
    assert_eq!(v["deleted"], json!([first]));
    assert_eq!(v.as_object().unwrap().len(), 3, "{v}");
}

#[test]
fn a_purge_that_fails_on_its_first_entry_carries_no_deleted_key() {
    // The envelope stays as it was when nothing was deleted.
    let d = tempfile::tempdir().unwrap();
    let first = forced_over_a_stranger(d.path());
    let stuck = an_entry_that_cannot_be_deleted(d.path(), &first);
    let out = cmd(d.path())
        .args(["displaced", "--purge", &stuck, "--yes", "--json"])
        .assert()
        .code(1)
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert!(v.get("deleted").is_none(), "{v}");
    assert_eq!(v["error"]["type"], "io");
}
