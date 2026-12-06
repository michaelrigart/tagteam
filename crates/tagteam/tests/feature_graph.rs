//! The binary `dist` ships is built without the features that exist for tests.

use std::path::Path;
use std::process::Command;

/// Every feature that only tests and the test binaries may switch on.
const TEST_FEATURES: [&str; 7] = [
    "test-support",
    "test-hooks",
    "file-keychain",
    "mock-server",
    "test-doubles",
    "lock-log",
    "real_keychain",
];

/// The crates that declare those features. A forward tree does not print the features a
/// workspace member's own features enable, so each declaring crate is inverted.
const DECLARING: [&str; 5] = [
    "tagteam",
    "tagteam-provider",
    "tagteam-engine",
    "tagteam-cc",
    "tagteam-daemon",
];

/// `dist` builds the whole workspace, so its features unify (`tagteam-provider/Cargo.toml`):
/// the graph is read for the workspace with no `--features`, over normal dependencies only.
#[test]
fn the_shipped_binary_is_built_without_test_features() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new(env!("CARGO"))
        .args(["tree", "--workspace", "-e", "normal,features"])
        .args(["--locked", "--offline"])
        .args(DECLARING.iter().flat_map(|c| ["-i", c]))
        .current_dir(&root)
        .output()
        .unwrap();
    let tree = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(tree.contains("tagteam-provider"), "{tree}");
    for feature in TEST_FEATURES {
        let line = format!("feature \"{feature}\"");
        let on: Vec<&str> = tree.lines().filter(|l| l.contains(&line)).collect();
        assert!(
            on.is_empty(),
            "the shipped build enables {feature}: {on:#?}"
        );
    }
}
