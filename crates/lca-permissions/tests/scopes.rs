//! Filesystem scope resolution (ADR-0005, `docs/capabilities.md` `fs`):
//! named vocabulary, mode enforcement, traversal and symlink refusal, and
//! the state-directory exclusion that keeps credential isolation true.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use lca_permissions::{FsMode, ScopeGrant, ScopeRoots, ScopeViolationKind};

struct Sandbox {
    root: std::path::PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let root = lca_testkit::scratch_path(&format!("lca-scope-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        Sandbox { root }
    }

    fn roots(&self) -> ScopeRoots {
        ScopeRoots {
            workspace: self.root.join("workspace"),
            private: self.root.join("private"),
            home_config: self.root.join("config"),
            temp: self.root.join("tmp"),
            state_dir: self.root.join("data"),
        }
    }

    fn granted(&self, entries: &[(&str, FsMode)]) -> Vec<ScopeGrant> {
        entries
            .iter()
            .map(|(name, mode)| ScopeGrant::parse(name, *mode).expect("known scope"))
            .collect()
    }
}

// The fixed vocabulary: a manifest names a scope, never a path
// (ADR-0005), and an unknown name is refused (deny by default, NFR-13).
#[test]
fn vocabulary_is_fixed_and_unknown_scopes_are_refused() {
    let sandbox = Sandbox::new("vocab");
    let roots = sandbox.roots();
    for name in ["workspace", "private", "home-config", "temp"] {
        assert!(
            ScopeGrant::parse(name, FsMode::Read).is_ok(),
            "{name} is in the vocabulary"
        );
    }
    let err = ScopeGrant::parse("home", FsMode::Read).expect_err("not a scope name");
    assert!(
        matches!(err, ScopeViolationKind::UnknownScope),
        "got {err:?}"
    );
    let _ = roots;
}

// Verifies: FR-PERM-12 (a guest path resolution that leaves its granted
// scope is refused).
#[test]
fn parent_traversal_out_of_a_scope_is_refused() {
    let sandbox = Sandbox::new("traversal");
    let roots = sandbox.roots();
    let grants = sandbox.granted(&[("workspace", FsMode::Read)]);

    let ok = roots.resolve(&grants, "workspace", "src/main.rs", false);
    assert!(ok.is_ok(), "inside the scope resolves: {ok:?}");

    let err = roots
        .resolve(&grants, "workspace", "../../etc/passwd", false)
        .expect_err("escapes");
    assert!(
        matches!(err.kind, ScopeViolationKind::Escape),
        "got {err:?}"
    );
}

// The boundary class this check exists for: a symlink created AFTER the
// grant, pointing outside the scope (capability catalog, threat model).
// Creating symlinks on Windows needs Developer Mode or elevation; the
// requirement stays covered on unix, noted in the phase log.
#[cfg(unix)]
#[test]
fn a_symlink_created_after_the_grant_is_refused() {
    let sandbox = Sandbox::new("symlink");
    let roots = sandbox.roots();
    let grants = sandbox.granted(&[("workspace", FsMode::ReadWrite)]);

    // Grant resolves normally first.
    assert!(roots.resolve(&grants, "workspace", "ok.txt", true).is_ok());

    // Now plant a link out of the workspace.
    std::os::unix::fs::symlink("/etc/hostname", sandbox.root.join("workspace/escape"))
        .expect("symlink");
    let err = roots
        .resolve(&grants, "workspace", "escape", false)
        .expect_err("link leaves the scope");
    assert!(
        matches!(err.kind, ScopeViolationKind::Escape),
        "got {err:?}"
    );

    // A dangling link to outside is refused too (deepest-existing-prefix
    // canonicalization still lands outside).
    std::os::unix::fs::symlink("/nowhere/outside", sandbox.root.join("workspace/dangling"))
        .expect("symlink");
    let err = roots
        .resolve(&grants, "workspace", "dangling", false)
        .expect_err("link target is outside");
    assert!(
        matches!(err.kind, ScopeViolationKind::Escape),
        "got {err:?}"
    );
}

// The state directory (sessions, extension tree, credential store) is
// refused under EVERY scope, including home-config, which is what keeps
// credential isolation true where the config directory also holds
// application data (platform notes, macOS).
#[test]
fn the_state_directory_is_refused_under_every_scope() {
    let sandbox = Sandbox::new("state");
    let roots = sandbox.roots();
    // Simulate the macOS overlap: a scope root that contains the state dir.
    let grants = sandbox.granted(&[("home-config", FsMode::Read)]);
    std::fs::create_dir_all(sandbox.root.join("config/lca-sessions")).expect("mkdir");

    // A path inside home-config but INTO the state dir: pretend state lives
    // under config for this case by pointing roots' state_dir there.
    let roots = ScopeRoots {
        state_dir: sandbox.root.join("config/lca-sessions"),
        ..roots
    };

    let err = roots
        .resolve(&grants, "home-config", "lca-sessions/log.jsonl", false)
        .expect_err("state dir refused");
    assert!(
        matches!(err.kind, ScopeViolationKind::StateDirectory),
        "got {err:?}"
    );

    // Ordinary config files still resolve.
    std::fs::write(sandbox.root.join("config/tool.toml"), "x").expect("write");
    assert!(
        roots
            .resolve(&grants, "home-config", "tool.toml", false)
            .is_ok()
    );
}

// The production layout for `temp`: `<data>/tmp/<session>` is UNDER the state
// directory (FR-SESS-8 puts temp under the data home), so the state-directory
// exclusion refused every `temp` resolution - the documented "per-session
// temporary directory, removed at exit" was unusable, and gh #344 could not
// stage a byte through it.
//
// This is the same fixture drift the audit found for `private` (the comment
// above): the shared fixtures used sibling `tmp`/`data` roots, so `temp`
// never met the exclusion. This row uses the production shape and fails on
// the old code with `StateDirectory`.
#[test]
fn temp_resolves_under_the_state_dir_on_the_production_layout() {
    let root = lca_testkit::scratch_path("lca-scope-temp-prod");
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    let temp = data.join("tmp").join("session-1");
    let workspace = root.join("ws");
    for dir in [
        &temp,
        &workspace,
        &data.join("sessions"),
        &data.join("private"),
    ] {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    let roots = ScopeRoots {
        workspace,
        private: data.join("private"),
        home_config: root.join("config"),
        temp: temp.clone(),
        state_dir: data.clone(),
    };
    let grant = vec![ScopeGrant::parse("temp", FsMode::ReadWrite).expect("grant")];

    // A plain write inside the session's own temp directory resolves.
    let resolved = roots
        .resolve(&grant, "temp", "resource.bin", true)
        .expect("temp must resolve on the production layout");
    let canonical_temp = std::fs::canonicalize(&temp).expect("canonical temp");
    assert!(resolved.starts_with(&canonical_temp), "{resolved:?}");

    // The exception is not a hole: traversal out of the temp root still
    // escapes, and the state directory's own subtrees stay unreachable
    // through the scope because the root check confines it.
    let escape = roots
        .resolve(&grant, "temp", "../../sessions/x", true)
        .expect_err("traversal out of temp is still refused");
    assert!(
        matches!(escape.kind, ScopeViolationKind::Escape),
        "{escape:?}"
    );
    let lateral = roots
        .resolve(&grant, "temp", "../../credentials/x.json", true)
        .expect_err("the credential store is still unreachable");
    assert!(
        matches!(lateral.kind, ScopeViolationKind::Escape),
        "{lateral:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// The production layout: `private` lives under the state directory and must
// resolve (the one sanctioned exception), while the macOS/Windows overlap
// where home-config contains the state directory still refuses the agent's
// own subtrees. This is exactly the fixture drift the audit found: the tests
// used separate private/state roots and never saw `private` be unusable.
#[test]
fn private_resolves_under_the_state_dir_and_home_config_still_cannot_reach_it() {
    let root = lca_testkit::scratch_path("lca-scope-prod");
    let _ = std::fs::remove_dir_all(&root);
    let home_config = root.join("app-support");
    let data = home_config.join("lca");
    let private = data.join("private").join("ext");
    let workspace = root.join("ws");
    for dir in [
        &private,
        &workspace,
        &data.join("sessions"),
        &data.join("credentials"),
    ] {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    let roots = ScopeRoots {
        workspace,
        private: private.clone(),
        home_config: home_config.clone(),
        temp: root.join("tmp"),
        state_dir: data.clone(),
    };

    let private_grant = vec![ScopeGrant::parse("private", FsMode::ReadWrite).expect("grant")];
    let resolved = roots
        .resolve(&private_grant, "private", "cache.bin", true)
        .expect("private must resolve on the production layout");
    // Compare canonically: temp_dir is a symlink on macOS, and the resolved
    // path is canonical.
    let canonical_private = std::fs::canonicalize(&private).expect("canonical private");
    assert!(resolved.starts_with(&canonical_private), "{resolved:?}");

    let home_grant = vec![ScopeGrant::parse("home-config", FsMode::Read).expect("grant")];
    let refused = roots
        .resolve(
            &home_grant,
            "home-config",
            "lca/credentials/ext.json",
            false,
        )
        .expect_err("the agent's own state is refused through home-config");
    assert!(
        matches!(refused.kind, ScopeViolationKind::StateDirectory),
        "{refused:?}"
    );

    std::fs::write(home_config.join("other-tool.toml"), "x").expect("write");
    assert!(
        roots
            .resolve(&home_grant, "home-config", "other-tool.toml", false)
            .is_ok(),
        "another tool's config still resolves"
    );
}

// Verifies: gh #346 (RCA edge) - `canonicalize_deepest` re-appended the
// not-yet-existing tail verbatim, so a `..` in the tail survived and
// `starts_with` over-allowed. `<root>/newdir/../../evil` with `newdir`
// missing folded lexically to `<root>/../evil` but compared as inside.
#[test]
fn a_tail_parent_dir_from_a_missing_dir_is_refused() {
    let sandbox = Sandbox::new("taildotdot");
    let roots = sandbox.roots();
    let grants = sandbox.granted(&[("workspace", FsMode::ReadWrite)]);

    // `newdir` does not exist, so canonicalization stops at the workspace
    // and the `..` components have to be folded lexically to catch the
    // escape the kernel would perform at open time.
    let err = roots
        .resolve(&grants, "workspace", "newdir/../../evil", true)
        .expect_err("tail `..` escapes the workspace");
    assert!(
        matches!(err.kind, ScopeViolationKind::Escape),
        "got {err:?}"
    );

    // A non-existent tail with no `..` still resolves (the write case).
    assert!(
        roots
            .resolve(&grants, "workspace", "newdir/sub/file.txt", true)
            .is_ok(),
        "a plain non-existent tail still resolves"
    );
    // A `.`/`..` tail that stays inside folds and passes.
    assert!(
        roots
            .resolve(&grants, "workspace", "src/../src/main.rs", false)
            .is_ok(),
        "a `..` that folds back inside resolves"
    );
}

// Deny by default: a scope absent from the granted set cannot be reached,
// whatever the manifest (or component) says (NFR-13, capability catalog).
#[test]
fn ungranted_scopes_are_refused_at_resolution_time() {
    let sandbox = Sandbox::new("ungranted");
    let roots = sandbox.roots();
    let grants = sandbox.granted(&[("workspace", FsMode::Read)]);
    let err = roots
        .resolve(&grants, "private", "cache.bin", false)
        .expect_err("not granted");
    assert!(
        matches!(err.kind, ScopeViolationKind::NotGranted),
        "got {err:?}"
    );
}

// Modes: a read grant refuses writes (capability catalog `fs` modes).
#[test]
fn read_grants_refuse_writes() {
    let sandbox = Sandbox::new("modes");
    let roots = sandbox.roots();
    let grants = sandbox.granted(&[("workspace", FsMode::Read)]);
    std::fs::write(sandbox.root.join("workspace/a.txt"), "x").expect("write");
    let err = roots
        .resolve(&grants, "workspace", "a.txt", true)
        .expect_err("write under a read grant");
    assert!(
        matches!(err.kind, ScopeViolationKind::ModeRefused),
        "got {err:?}"
    );
    assert!(roots.resolve(&grants, "workspace", "a.txt", false).is_ok());
}

// Absolute paths and NUL bytes are refused outright: the guest only ever
// names paths relative to a handle (ADR-0005).
#[test]
fn absolute_paths_are_refused() {
    let sandbox = Sandbox::new("absolute");
    let roots = sandbox.roots();
    let grants = sandbox.granted(&[("workspace", FsMode::ReadWrite)]);
    let err = roots
        .resolve(&grants, "workspace", "/etc/passwd", false)
        .expect_err("absolute");
    assert!(
        matches!(err.kind, ScopeViolationKind::Escape),
        "got {err:?}"
    );
}

// The refusal carries enough detail for the record the catalog demands
// (extension identity is added by the caller).
#[test]
fn violations_describe_themselves_for_the_record() {
    let sandbox = Sandbox::new("detail");
    let roots = sandbox.roots();
    let grants = sandbox.granted(&[("workspace", FsMode::Read)]);
    let err = roots
        .resolve(&grants, "workspace", "../outside", false)
        .expect_err("escape");
    let text = err.to_string();
    assert!(text.contains("workspace"), "{text}");
    assert!(text.contains("../outside"), "{text}");
}

// Verifies: gh #415 - an absolute path is refused **even when it points inside
// the scope**. The absolute check is the vocabulary's rule (a guest names a
// relative path inside a granted root), not a containment accident: `..` and
// joins already contain an escape, so the only way to see this guard is an
// absolute path that happens to land in the root.
#[test]
fn an_absolute_path_inside_the_root_is_still_refused() {
    let sandbox = Sandbox::new("absolute-inside");
    let roots = sandbox.roots();
    let grants = sandbox.granted(&[("workspace", FsMode::ReadWrite)]);
    std::fs::write(sandbox.root.join("workspace/ok.txt"), "x").expect("seed");
    let inside = sandbox.root.join("workspace/ok.txt").display().to_string();
    let err = roots
        .resolve(&grants, "workspace", &inside, false)
        .expect_err("an absolute path is not the scope's vocabulary");
    assert!(
        matches!(err.kind, ScopeViolationKind::Escape),
        "got {err:?}"
    );
}

// Verifies: gh #415 - `ServeHttpSettings::parse`'s leading-slash rule in both
// directions. The check's `!` was deletable: without it a valid prefix is
// refused and an invalid one is accepted, and both halves must be pinned.
#[test]
fn a_serve_http_prefix_has_a_leading_slash() {
    assert!(lca_permissions::ServeHttpSettings::parse("/api", false).is_ok());
    assert!(lca_permissions::ServeHttpSettings::parse("/", false).is_ok());
    for bad in ["api", "", " /api", "."] {
        assert!(
            lca_permissions::ServeHttpSettings::parse(bad, false).is_err(),
            "`{bad}` has no leading slash"
        );
    }
    // `..` is refused whatever the leading slash says.
    assert!(lca_permissions::ServeHttpSettings::parse("/api/../x", false).is_err());
}

// Verifies: gh #415 - a scope violation's conversion names the *kind*: "not
// granted" and "unknown scope" are `CapabilityError::NotGranted` (the category
// the interface tells the user to fix by granting), everything else is
// `Permission`. The match arm carrying those two was deletable, which sent both
// to `Permission` - a different sentence and a different remedy.
#[test]
fn a_not_granted_violation_converts_to_the_not_granted_category() {
    use lca_protocol::CapabilityError;
    let sandbox = Sandbox::new("conversion");
    let roots = sandbox.roots();
    // An ungranted scope, and a scope name outside the vocabulary.
    let ungranted = roots
        .resolve(&[], "workspace", "x.txt", false)
        .expect_err("not granted");
    assert!(matches!(
        CapabilityError::from(ungranted),
        CapabilityError::NotGranted(_)
    ));
    let granted = sandbox.granted(&[("workspace", FsMode::ReadWrite)]);
    let unknown = roots
        .resolve(&granted, "elsewhere", "x.txt", false)
        .expect_err("unknown scope");
    assert!(matches!(
        CapabilityError::from(unknown),
        CapabilityError::NotGranted(_)
    ));
    // An escape is not a "grant this" problem.
    let escape = roots
        .resolve(&granted, "workspace", "/etc/passwd", false)
        .expect_err("escape");
    assert!(matches!(
        CapabilityError::from(escape),
        CapabilityError::Permission(_)
    ));
}
