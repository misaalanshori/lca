//! Gh #744: saving one setting changes one key and never drops another,
//! replaces the file, or crashes the session.
//!
//! Verifies: FR-CFG-1, NFR-14. The rows drive the real writer and reload the
//! result through the real loader, so a file that cannot be read back fails.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

use lca_cli::{persist_project_setting, project_config_file};
use lca_config::{Config, LoadInput};

fn scratch(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("lca-744-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(".lca")).expect("mkdir");
    root
}

fn seed(root: &Path, body: &str) -> PathBuf {
    let path = project_config_file(root);
    std::fs::write(&path, body).expect("seed");
    path
}

fn load(path: &Path) -> Config {
    Config::load(&LoadInput {
        user_file: Some(path.to_path_buf()),
        ..Default::default()
    })
    .expect("loads")
}

// Verifies: gh #744 - saving a thinking level keeps the budgets, in section,
// dotted and inline shapes, and clearing keeps the budgets too.
#[test]
fn saving_a_thinking_level_keeps_the_budgets() {
    for (tag, body) in [
        ("section", "[thinking.budgets]\nhigh = 32000\n"),
        ("dotted", "thinking.budgets.high = 32000\n"),
        ("inline", "thinking = { budgets = { high = 32000 } }\n"),
    ] {
        let root = scratch(tag);
        let path = seed(&root, body);
        persist_project_setting(&root, "thinking", Some("high")).expect("save high");
        let loaded = load(&path);
        assert_eq!(loaded.thinking(), Some("high"), "{tag}");
        assert_eq!(
            loaded.thinking_budgets().get("high"),
            Some(&32000),
            "{tag}: budgets survive the save"
        );
        persist_project_setting(&root, "thinking", None).expect("clear thinking");
        let loaded = load(&path);
        assert_eq!(loaded.thinking(), None, "{tag}");
        assert_eq!(
            loaded.thinking_budgets().get("high"),
            Some(&32000),
            "{tag}: budgets survive the clear"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

// Verifies: gh #744 - editing the retry limit keeps a bare provider value,
// stores the longer key once in quoted form, and updates it in place.
#[test]
fn editing_the_retry_limit_keeps_the_provider() {
    let root = scratch("retry");
    let path = seed(&root, "provider = \"anthropic\"\n");
    persist_project_setting(&root, "provider.retry_limit", Some("5")).expect("save 5");
    let loaded = load(&path);
    assert_eq!(loaded.provider(), "anthropic");
    assert_eq!(loaded.provider_retry_limit(), 5);
    persist_project_setting(&root, "provider.retry_limit", Some("7")).expect("save 7");
    let loaded = load(&path);
    assert_eq!(loaded.provider(), "anthropic");
    assert_eq!(loaded.provider_retry_limit(), 7);
    let text = std::fs::read_to_string(&path).expect("read");
    assert_eq!(
        text.matches("provider.retry_limit").count(),
        1,
        "the quoted key is written once: {text}"
    );
    persist_project_setting(&root, "provider.retry_limit", None).expect("clear retry limit");
    let loaded = load(&path);
    assert_eq!(
        loaded.provider(),
        "anthropic",
        "clearing keeps the provider value"
    );
    assert_eq!(
        loaded.provider_retry_limit(),
        Config::defaults().provider_retry_limit(),
        "the retry limit is back to its default"
    );
    let text = std::fs::read_to_string(&path).expect("read");
    assert!(
        !text.contains("retry_limit"),
        "the quoted key is gone: {text}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #744 - a setting in an inline table is updated in place and
// the table stays inline with its other key.
#[test]
fn a_setting_in_an_inline_table_is_updated() {
    let root = scratch("inline");
    let path = seed(&root, "ui = { theme = \"dark\" }\n");
    persist_project_setting(&root, "ui.color", Some("never")).expect("save color");
    persist_project_setting(&root, "ui.theme", Some("light")).expect("save theme");
    let loaded = load(&path);
    assert!(matches!(loaded.ui_color(), lca_config::ColorMode::Never));
    assert_eq!(loaded.ui_theme(), Some("light"));
    let text = std::fs::read_to_string(&path).expect("read");
    assert!(
        text.contains("ui = {") && text.contains("color = \"never\""),
        "still one inline table: {text}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #744 - a file that cannot be decoded, parsed or written is
// left byte-identical and the error names the file.
#[test]
fn an_unreadable_config_is_left_alone() {
    let cases: [(&str, &[u8]); 2] = [
        ("latin1", b"# caf\xe9\nprovider = \"x\"\n"),
        ("broken", b"[provider\nretry_limit = 1\n"),
    ];
    for (tag, bytes) in cases {
        let root = scratch(tag);
        let path = project_config_file(&root);
        std::fs::write(&path, bytes).expect("seed");
        let err = persist_project_setting(&root, "ui.theme", Some("light"))
            .expect_err("refuses the bad file");
        assert!(
            err.to_string().starts_with(&path.display().to_string()),
            "{tag}: error names the path: {err}"
        );
        assert_eq!(std::fs::read(&path).expect("read"), bytes, "{tag}");
        let _ = std::fs::remove_dir_all(&root);
    }
    let root = scratch("readonly");
    let path = seed(&root, "ui.theme = \"dark\"\n");
    let before = std::fs::read(&path).expect("read");
    let mut permissions = std::fs::metadata(&path).expect("meta").permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).expect("read-only");
    let err = persist_project_setting(&root, "ui.theme", Some("light"))
        .expect_err("refuses a read-only file");
    assert!(err.to_string().contains("read-only"), "{err}");
    assert_eq!(std::fs::read(&path).expect("read"), before);
    let mut permissions = std::fs::metadata(&path).expect("meta").permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&path, permissions).expect("writable again");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #744 - a linked config stays a link and its target gains the
// change.
#[cfg(unix)]
#[test]
fn a_linked_config_stays_a_link() {
    let root = scratch("link");
    let dotfiles = root.join("dotfiles");
    std::fs::create_dir_all(&dotfiles).expect("mkdir");
    let target = dotfiles.join("lca.toml");
    std::fs::write(&target, "ui.theme = \"dark\"\n").expect("seed target");
    let path = project_config_file(&root);
    std::os::unix::fs::symlink(&target, &path).expect("symlink");
    persist_project_setting(&root, "ui.theme", Some("light")).expect("save through link");
    assert!(
        std::fs::symlink_metadata(&path)
            .expect("meta")
            .file_type()
            .is_symlink(),
        "the link stays a link"
    );
    let loaded = load(&target);
    assert_eq!(loaded.ui_theme(), Some("light"));
    let _ = std::fs::remove_dir_all(&root);
}
