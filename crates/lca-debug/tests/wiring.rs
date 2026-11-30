//! Subscriber wiring (gh #258 §5): domains reach their file, the
//! explicit filter overrides defaults, garbage falls back. Scoped
//! subscribers (`with_default`) so tests never fight over the global.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code
#![cfg(feature = "debug-trace")]

use lca_debug::{DebugPaths, Domain};

// Verifies: gh #258 - internal domains land in debug.log, wire
// domains in debug-wire.log, through the real subscriber.
#[test]
fn domains_reach_their_file() {
    let root = lca_testkit::scratch_path("debug-files");
    let paths = DebugPaths::in_dir(&root);
    let config = lca_debug::DebugConfig {
        paths: paths.clone(),
        filter: None,
    };
    let subscriber = lca_debug::subscriber(&config).expect("subscriber");
    tracing::subscriber::with_default(subscriber, || {
        lca_debug::core::event("turn.start", "id=1");
        lca_debug::net::event("http.request", "GET https://x.test/");
    });
    let log = std::fs::read_to_string(&paths.log).expect("log");
    let wire = std::fs::read_to_string(&paths.wire).expect("wire");
    assert!(
        log.contains("turn.start"),
        "core lands in debug.log:\n{log}"
    );
    assert!(!log.contains("http.request"), "wire stays out:\n{log}");
    assert!(
        wire.contains("http.request"),
        "net lands in debug-wire.log:\n{wire}"
    );
    assert!(!wire.contains("turn.start"), "core stays out:\n{wire}");
}

// Verifies: gh #258 - an explicit filter (a flag or LCA_LOG) takes
// control of both files; below-threshold events vanish.
#[test]
fn explicit_filter_overrides_and_silences() {
    let root = lca_testkit::scratch_path("debug-filter");
    let paths = DebugPaths::in_dir(&root);
    let config = lca_debug::DebugConfig {
        paths: paths.clone(),
        filter: Some("lca_core=off,lca_net=trace".to_string()),
    };
    let subscriber = lca_debug::subscriber(&config).expect("subscriber");
    tracing::subscriber::with_default(subscriber, || {
        lca_debug::core::event("turn.start", "id=1");
        lca_debug::net::event("http.request", "GET https://x.test/");
    });
    let log = std::fs::read_to_string(&paths.log).unwrap_or_default();
    let wire = std::fs::read_to_string(&paths.wire).expect("wire");
    assert!(!log.contains("turn.start"), "off wins:\n{log}");
    assert!(wire.contains("http.request"), "trace passes:\n{wire}");
}

// Verifies: gh #258 - the DebugConfig type and file routing agree.
#[test]
fn file_for_matches_the_layers() {
    let root = lca_testkit::scratch_path("debug-routing");
    let paths = DebugPaths::in_dir(&root);
    assert_eq!(paths.file_for(Domain::Core), &paths.log);
    assert_eq!(paths.file_for(Domain::Net), &paths.wire);
}

// Verifies: gh #415 - every domain that writes the *log* file lands there, not
// just `core`: `permissions`, `session` and `ui` each had a facade whose body
// was replaceable by `()` and no row observing them, so "the event is emitted"
// was untested for three of the six domains. The shape is `domains_reach_their_file`'s.
#[test]
fn every_log_domain_reaches_the_log_file() {
    let root = lca_testkit::scratch_path("debug-all-log-domains");
    let paths = DebugPaths::in_dir(&root);
    let config = lca_debug::DebugConfig {
        paths: paths.clone(),
        filter: None,
    };
    let subscriber = lca_debug::subscriber(&config).expect("subscriber");
    tracing::subscriber::with_default(subscriber, || {
        lca_debug::permissions::event("rule.deny", "pattern=/etc/*");
        lca_debug::session::event("record.append", "type=user");
        lca_debug::ui::event("meta_card.empty", "tool=read");
    });
    let log = std::fs::read_to_string(&paths.log).expect("log");
    for (target, needle) in [
        ("lca_permissions", "rule.deny"),
        ("lca_session", "record.append"),
        ("lca_ui", "meta_card.empty"),
    ] {
        assert!(
            log.contains(needle),
            "{target} lands in debug.log ({needle}):\n{log}"
        );
    }
    // And each carries its own target, so the filter can name it.
    assert!(log.contains("lca_permissions"), "{log}");
    assert!(log.contains("lca_session"), "{log}");
    assert!(log.contains("lca_ui"), "{log}");
}

// Verifies: gh #415 - a `scoped` filter accepts a target *subtree*
// (`lca_net::wire`) and nothing else: the comparison is `equals || starts_with
// "::"`, and its `==` was mutable into `!=`, which would pass everything.
#[test]
fn a_scoped_filter_takes_the_target_and_its_subtree_only() {
    let root = lca_testkit::scratch_path("debug-scoped-subtree");
    let paths = DebugPaths::in_dir(&root);
    let config = lca_debug::DebugConfig {
        paths: paths.clone(),
        filter: None,
    };
    let subscriber = lca_debug::subscriber(&config).expect("subscriber");
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "lca_net::wire", event = "subtree.event", "x");
        tracing::info!(target: "lca_netx", event = "not.the.subtree", "x");
    });
    let wire = std::fs::read_to_string(&paths.wire).expect("wire");
    assert!(
        wire.contains("subtree.event"),
        "a child target of a wire domain is the wire domain:\n{wire}"
    );
    assert!(
        !wire.contains("not.the.subtree"),
        "a name that only shares the prefix is not:\n{wire}"
    );
}

// Verifies: gh #415 - a rotating writer's cap is inclusive at the boundary: a
// file at exactly the cap rotates on the next write. `size < cap` → `<=` would
// let the file grow one byte past the cap before rotating.
#[test]
fn the_log_rotates_at_the_cap_not_past_it() {
    use std::io::Write as _;
    let root = lca_testkit::scratch_path("debug-rotate-cap");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let path = root.join("debug.log");
    let mut writer = lca_debug::RotatingWriter::with_cap(&path, 4).expect("writer");
    writer.write_all(b"ab").expect("write");
    writer.write_all(b"cd").expect("write");
    // Exactly at the cap: the next write rotates, so the live file holds 2.
    writer.write_all(b"ef").expect("write");
    writer.flush().expect("flush");
    drop(writer);
    let live = std::fs::read_to_string(&path).expect("live file");
    let spare = std::fs::read_to_string(root.join("debug.log.1")).expect("spare");
    assert_eq!(live, "ef", "the live file is what came after the rotation");
    assert_eq!(spare, "abcd", "and the full file is the spare");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #415 - `redact_header`'s word test is a *contains* chain: a
// header whose name holds `key`/`token`/`auth` anywhere is secret-bearing.
// `||` → `&&` made it require all three, so `X-Api-Key` leaked verbatim.
#[test]
fn any_sensitive_word_in_a_header_name_masks_it() {
    for (name, value) in [
        ("X-Api-Key", "sk-live-123456"),
        ("Authorization", "Bearer sk-live-123456"),
        ("X-Auth-Token", "sk-live-123456"),
        // One word each: a name with `token` and no `auth`, and one with `auth`
        // and no `token`. A `||` chain that only loses one link still masks any
        // name carrying both, so the single-word names are what pin the chain.
        ("X-Request-Token", "sk-live-123456"),
        ("X-Auth-Id", "sk-live-123456"),
        ("Set-Cookie", "session=sk-live-123456"),
    ] {
        let masked = lca_debug::redact::redact_header(name, value);
        assert!(
            !masked.contains("sk-live-123456"),
            "{name} masked: {masked}"
        );
        assert!(masked.contains(name), "the name survives: {masked}");
    }
    // A name with none of the words is left alone (the row is not "mask all").
    assert_eq!(
        lca_debug::redact::redact_header("Content-Type", "text/plain"),
        "Content-Type: text/plain"
    );
}

// Verifies: gh #415 - `redact_url` keeps the query separator: the head is
// `..query_start + 1` (including the `?`), which `+` → `-`/`*` breaks by
// dropping a character or the whole query start.
#[test]
fn a_redacted_url_keeps_its_shape() {
    let masked = lca_debug::redact::redact_url("https://x.test/cb?token=sk-live-123456&state=ok");
    assert_eq!(
        masked, "https://x.test/cb?token=sk-live...[REDACTED]&state=ok",
        "the head keeps its last character before the `?`, the sensitive value is masked, \
         and every other parameter is untouched"
    );
    // No query at all: unchanged.
    assert_eq!(
        lca_debug::redact::redact_url("https://x.test/cb"),
        "https://x.test/cb"
    );
}

// Verifies: gh #415 - `init` reports what it could not do: `AlreadySet` when
// the process already traces, and a successful install reports nothing. Its body
// was replaceable by `Ok(())`, which would claim success for a second install.
#[test]
fn a_second_install_reports_already_set() {
    let root = lca_testkit::scratch_path("debug-init-once");
    let paths = DebugPaths::in_dir(&root);
    let config = lca_debug::DebugConfig {
        paths,
        filter: None,
    };
    lca_debug::init(&config).expect("first install");
    // `InitError` is deliberately not exported (the caller's remedy is "keep the
    // first"), so the row reads the sentence a user would see.
    let err = lca_debug::init(&config).expect_err("a second install cannot take");
    assert!(
        err.to_string().contains("already initialized"),
        "the message says what happened: {err}"
    );
}
