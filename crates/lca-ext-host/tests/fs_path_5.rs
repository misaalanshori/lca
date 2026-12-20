//! Gh #5: the empty `[capabilities.fs]` declaration and the manifest side of
//! ad hoc path grants. A manifest can declare the fs capability with no fixed
//! scope (the consent-first shape) and can never carry a path itself.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_ext_host::Manifest;

fn manifest(capabilities: &str) -> String {
    format!(
        "name = \"probe\"\nversion = \"1.0.0\"\nabi = \"0.7\"\n\
         worlds = [\"tool\"]\ndescription = \"x\"\n\n{capabilities}"
    )
}

// Verifies: gh #5 - an empty `[capabilities.fs]` table is a declaration (not
// an absence): it sets fs_declared with no fixed scopes, and ad hoc path
// grants stay empty in the manifest-derived grant set.
#[test]
fn an_empty_fs_table_declares_fs_with_no_fixed_scopes() {
    let empty = Manifest::parse(&manifest("[capabilities.fs]\n")).expect("empty fs parses");
    assert!(empty.fs.is_empty());
    assert!(empty.fs_declared);
    let grants = empty.capability_grants();
    assert!(grants.fs_declared);
    assert!(grants.fs.is_empty());
    assert!(
        grants.adhoc_fs.is_empty(),
        "a manifest cannot carry a path grant"
    );

    let absent = Manifest::parse(&manifest("")).expect("no capabilities parses");
    assert!(!absent.fs_declared);
    assert!(!absent.capability_grants().fs_declared);

    let fixed = Manifest::parse(&manifest("[capabilities.fs]\nworkspace = \"read\"\n"))
        .expect("fixed fs parses");
    assert!(fixed.fs_declared);
    assert_eq!(fixed.fs.len(), 1);
    assert_eq!(fixed.capability_grants().fs[0].scope, "workspace");
}

// Verifies: gh #5 - a manifest trying to smuggle a path into `[capabilities.fs]`
// is refused (only the four fixed scopes are vocabulary entries).
#[test]
fn a_manifest_cannot_declare_a_path_scope() {
    let err = Manifest::parse(&manifest("[capabilities.fs]\nsessions = \"read\"\n"))
        .expect_err("unknown fixed scope refused");
    assert!(
        err.to_string().contains("sessions") || err.to_string().contains("scope"),
        "{err}"
    );
}
