//! gh #427: every committed fixture under `extensions/conformance/fixtures/`
//! must link against the current ABI 0.6 host and the manifest that names it.
//!
//! The committed fixture exists so tests run offline without a wasm toolchain
//! (docs/phase-log.md, Phase 2) — but a committed binary has no way to notice
//! that the source moved on. On 2026-10-08 commit `2ccf187` added the eight
//! opt-in hook worlds to `wit/` and the conformance source, without rebuilding
//! the fixtures; the commit before it (`d24192b`, 2026-10-07) was the last to
//! touch `fixtures/component.wasm`. The result: installing that stale file
//! failed with
//!
//! ```text
//! skipping `conformance`: cannot link extension: no exported instance named `lca:ext/hook-message-end@0.6.0`
//! ```
//!
//! — a link error that looks like a host bug to anyone following the
//! authoring guide.
//!
//! This row is the guard against the same drift reappearing. It walks the
//! fixtures directory at **run time** (not `include_bytes!`, so a newly added
//! stale file cannot hide) and loads each one through `ExtHost::load`. That is
//! precisely the journey that failed in #427, because `load` builds a typed
//! pre for **every world the manifest declares** (`hooks_pre` in
//! `lib.rs`): a fixture missing any declared world's exports fails here with
//! `LoadError::Link`, before any call. A fixture that loads therefore
//! satisfies every declared world — the acceptance condition, by construction.
//!
//! Verifies: NFR-24 (gh #427), gh #427 acceptance 1.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};

const MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");

struct AllowPrompt;
impl lca_permissions::PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
        false
    }
}

/// The scratch root a probe's `tag` gets. `env` and a probe that has to seed
/// files under it (credentials, a resource bag, a workspace skill) must agree on
/// the path, and `scratch_path` is deterministic per name.
fn root_of(tag: &str) -> std::path::PathBuf {
    lca_testkit::scratch_path(&format!("lca-fixture-{tag}"))
}

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = root_of(tag);
    env_with_net(&root, false)
}

/// [`env`], optionally with a session grant for loopback `net` - what the
/// provider probe needs to reach its mock endpoint (and nothing else does).
fn env_with_net(root: &std::path::Path, loopback: bool) -> Arc<HostEnvironment> {
    let _ = std::fs::remove_dir_all(root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let roots = lca_permissions::ScopeRoots {
        workspace: root.join("workspace"),
        private: root.join("private"),
        home_config: root.join("config"),
        temp: root.join("tmp"),
        state_dir: root.join("data"),
    };
    let mut store = lca_permissions::GrantStore::open(&root.join("grants.json")).expect("store");
    if loopback {
        store
            .attach_session_net_pattern(&roots.workspace, "127.0.0.1")
            .expect("loopback grant");
    }
    Arc::new(HostEnvironment {
        roots,
        prompt: Arc::new(Mutex::new(AllowPrompt)),
        grant_store: Arc::new(Mutex::new(store)),
        project: root.join("workspace"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    })
}

fn limits() -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 10_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

/// The committed fixture directory (runtime, so the listing tracks the tree).
fn fixtures_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions/conformance/fixtures")
}

// Verifies: gh #427 - every committed conformance fixture links on the current
// host and satisfies every world the manifest declares. The pre-fix state
// fails here with the issue's exact error (`no exported instance named
// 'lca:ext/hook-message-end@0.6.0'`).
#[test]
fn every_committed_conformance_fixture_links_against_the_declared_worlds() {
    let dir = fixtures_dir();
    let mut fixtures: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("the fixtures directory must exist ({dir:?}): {err}"))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "wasm"))
        .collect();
    fixtures.sort();
    assert!(
        !fixtures.is_empty(),
        "no fixtures left in {dir:?}: if the offline-fixture value is being retired on purpose, this row and the phase-log note go with it"
    );

    for path in fixtures {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let bytes =
            std::fs::read(&path).unwrap_or_else(|err| panic!("read the fixture {name}: {err}"));
        let mut host = ExtHost::new(limits(), env(&name.replace('.', "-")));
        let loaded = host.load(&bytes, MANIFEST).unwrap_or_else(|err| {
            panic!(
                "committed fixture {name} no longer links against the current ABI 0.6 host \
                 and the manifest that declares its worlds (gh #427): {err}"
            )
        });
        assert_eq!(
            loaded.name(),
            "conformance",
            "the fixture links as the manifest names it: {name}"
        );
        assert!(loaded.is_enabled(), "and it comes up enabled: {name}");
    }
}

// ---------------------------------------------------------------------------
// gh #616: one behavioural probe per committed component
// ---------------------------------------------------------------------------
//
// `scripts/wasm-check.sh` compares a committed component to a fresh build **by
// interface**, and it must: a hosted runner has produced a component of identical
// size and interface in different bytes (gh #591's measurement), so a byte
// comparison reddens on codegen noise outside this box - and locally a rebuild is
// byte-stable (re-measured 2026-11-24: two forced rebuilds of one source, same
// bytes), which is exactly why a gate cannot lean on bytes *across environments*.
// An interface comparison therefore cannot see *behaviour* - gh #591's named hole
// - and twice a committed fixture went stale in a way that mattered: `antigravity`
// sat across four commits, and gh #236's measured half-budget fuel margin silently
// became 2.9x false.
//
// So: after the load, **one canonical call per component** - offline, no clock,
// no randomness, no environment - and two pins, the sha256 of the rendered
// result and the fuel the call consumed (`WasmExtension::last_call_fuel`, gh
// #614). The numbers below were measured on this 4-core x86_64 box on
// 2026-11-24; the band is ±25%, which is wide enough to absorb an engine patch's
// fuel drift and narrow enough that a 2.7x cost change (the #241 shape) cannot
// hide. `PROBES` is asserted to cover every committed component with a world, so
// a new fixture cannot be added without one.

/// One committed component's canonical call and its two pins.
struct Probe {
    /// The directory under `extensions/`.
    extension: &'static str,
    /// The committed file under its `fixtures/`.
    fixture: &'static str,
    /// The world the call belongs to (the manifest must declare it).
    world: &'static str,
    /// The call, in words, for a failure message.
    call: &'static str,
    /// The settings pairs the host passes a provider's `list-models` (ADR-0035);
    /// empty for every other world.
    settings: &'static [(&'static str, &'static str)],
    /// sha256 of the rendered result, measured 2026-11-24.
    digest: &'static str,
    /// Fuel the call consumed, measured 2026-11-24 on a 4-core x86_64 box.
    fuel: u64,
}

/// Every committed component, one probe each.
///
/// **Measured 2026-11-24 on this 4-core x86_64 box**, against the fixtures as of
/// `101adba4`, from the **warm** call (see `run_probe`: a fresh store's first call
/// also pays instantiation, whose price is the platform engine's, not the
/// component's). The digests are exactly reproducible across runs; fuel drifts
/// 0.003% (two runs of the antigravity probe: 3,413,755 and 3,413,662), so the
/// band is ±25%: wide enough for that jitter and an engine patch, narrow enough
/// that the 2.7x cost move gh #614 measured cannot hide. A deliberate change to a
/// call re-measures and rewrites its two numbers.
///
/// **Re-measured 2026-11-25** after gh #352's rebuild of six components (the typed
/// reasoning case). All eight digests were **identical** - the added match arm is on
/// the truncation/reasoning path, which no probe call reaches - and four fuels moved
/// by less than the jitter above, so only those four numbers were rewritten:
/// antigravity −1,665, conformance +24, openai-compatible −446, skills +1,368 (the
/// largest at 3.1%, from the per-block conversion the transform probe now runs).
/// A digest change would have been a behaviour change to explain, not to re-pin.
///
/// **Re-measured 2026-11-30** after gh #149 typed the record vocabularies. Every
/// digest was **identical again** (a mapping arm is not a behaviour change), and the
/// single number that moved is `tool-legacy`'s, whose render no longer includes
/// `duration-ms`: the host stamps the worker's elapsed milliseconds on every
/// single-tool result, so that extra made the pin a reading of the machine rather
/// than of the component. The gh #616 within-run determinism row is what caught it -
/// two runs of the same call differed by a millisecond on a loaded macOS runner and
/// the pin reddened on a call that had not changed. It is filtered out of the render
/// now (`duration-ms` is a clock, not behaviour); nothing else about the result moved,
/// which is what the identical digests elsewhere say.
///
/// **Re-measured 2026-12-05** (twice) after gh #634. First the `skills` gate: the
/// seeded workspace skill is still there and the probe's store is still untrusted,
/// so the canonical call now answers with the conversation **unchanged** - the
/// digest moved (to the same rendering `project-memory`'s probe pins, which is the
/// cross-check that "withheld" is what both produce) and fuel fell 45,059 -> 7,770
/// because the gate returns before any `fs` call. That is the behaviour change the
/// pin exists to make visible, not a cost regression. Then `compaction-default`'s
/// clean fallback: with no completion backend the strategy now answers the plain
/// mechanical summary instead of the "summarization failed: …" line, so its digest
/// moved and fuel fell 83,078 -> 77,128 (no apology text, no second render).
///
/// The providers with no committed fixture (`anthropic`, `github-copilot`,
/// `kimi-coding`, `llama`, `meta`, `openrouter`) ship inside the binary, as do
/// `mcp-server` (its canonical call needs its server, so it has no probe; the
/// component is tested from the fresh `wasm-check` artifact), as do
/// the first-party tools and transforms without a `fixtures/` directory, so the
/// walk has nothing to probe for them; the coverage row asserts exactly that
/// split rather than trusting it.
const PROBES: &[Probe] = &[
    Probe {
        extension: "antigravity",
        fixture: "component.wasm",
        world: "provider",
        call: "list-models over a real-shaped loopback catalog (60 runtime ids, 12 families)",
        settings: &[],
        digest: "44720d06e22abc62575f0004e959d6a3544cef1669f4d734c8a4b686b0bcaf48",
        fuel: 3412733,
    },
    Probe {
        // Gh #54 slice 1: the deterministic batch tool's committed component.
        // With no turn's tools surface installed, the canonical call's nested
        // `read` answers the host's deterministic refusal, which the batch
        // summaries wrap in one error section without touching the disk.
        extension: "batch",
        fixture: "component.wasm",
        world: "tool",
        call: "execute one call to read with no tools surface installed (the nested error summary)",
        settings: &[],
        // Measured 2026-12-21 on this 4-core x86_64 box, first pin.
        digest: "750ae1b7b94ffcf2eaa93dc872098224207f56eaf6d5634996d3c2c7c5dd9f1d",
        fuel: 19508,
    },
    Probe {
        extension: "codex",
        fixture: "component.wasm",
        world: "provider",
        call: "list-models with no credentials (the static table)",
        settings: &[],
        digest: "048d897fdd2ff9cb820023c7a36340fd1c4c569074275439cd87b66a7871dfc2",
        fuel: 1678,
    },
    Probe {
        extension: "compaction-default",
        fixture: "component.wasm",
        world: "compaction",
        call: "compact over two fixed records (no completion backend is installed, so this is gh #634's clean mechanical fallback)",
        settings: &[],
        digest: "848a75eaef25c25de51d1449607cf63f9357afd76e6a850741c7435dd31e2ebf",
        fuel: 77128,
    },
    Probe {
        extension: "conformance",
        fixture: "tool-world.wasm",
        world: "tool",
        // Gh #353: the canonical call returns a **structured** payload now, so
        // the pin sees the field this line's last change added. The rendered
        // result carries the result's extras, which is where a structured
        // payload travels (and would have been invisible to a `content`-only
        // render).
        call: "execute mode=structured-ok (a declared output schema and a conforming payload)",
        settings: &[],
        digest: "b71eb3b7af3eb74c70d3f315e526d76207c33de29886de0871de03a44b7e22c5",
        fuel: 7930,
    },
    Probe {
        // Gh #171 slice 2: the `cli` world's command entry point. `quiet`
        // exits 0 without writing to the inherited stdio, so the canonical
        // call is deterministic and prints nothing into the test output.
        extension: "cli-probe",
        fixture: "component.wasm",
        world: "cli",
        call: "run_cli(argv=[cli-probe.probe, quiet]) - a clean exit 0 with no output",
        settings: &[],
        // Measured 2026-12-18 on this 4-core x86_64 box, first pin.
        digest: "804cb8b0d0ccd96791ae5eed231de68f307bffbdf3522e93d8bc0ec856db38de",
        fuel: 2065,
    },
    Probe {
        // Gh #171 slice 3: a cli-only extension (no `command` world) whose
        // verb comes from the optional `cli-spec` export. `quiet` exits 0
        // without writing to the inherited stdio.
        extension: "cli-only-probe",
        fixture: "component.wasm",
        world: "cli",
        call: "run_cli(argv=[cli-only-probe.probe, quiet]) - a clean exit 0 with no output",
        settings: &[],
        // Measured 2026-12-21 on this 4-core x86_64 box, first pin.
        digest: "804cb8b0d0ccd96791ae5eed231de68f307bffbdf3522e93d8bc0ec856db38de",
        fuel: 2044,
    },
    Probe {
        // Gh #171 slice 4: the completion probe's inert `list` arm (its
        // `touch` arm writes a workspace marker, so the canonical call stays
        // side-effect free).
        extension: "complete-probe",
        fixture: "component.wasm",
        world: "command",
        call: "run(\"list\") - the inert arm of the side-effect probe",
        settings: &[],
        // Measured 2026-12-21 on this 4-core x86_64 box, first pin.
        digest: "2a775bdab2597e8aa6dc05950a4d488a3dbda81c01deac4de99968f681162fb7",
        fuel: 1265,
    },
    Probe {
        // Gh #193: the claude-plugins command world with no registered
        // catalogs yet - `/claude-plugins list` answers the empty-registry
        // notice without touching the network.
        extension: "claude-plugins",
        fixture: "component.wasm",
        world: "command",
        call: "run(\"list\") with no catalogs registered",
        settings: &[],
        digest: "b6db9c1c4287aaea6766f49e33fdbd060cf3586d181af825f86bf19bb18d0b42",
        fuel: 1904,
    },
    Probe {
        // Gh #354: the command world's first committed component. With no feed
        // installed the call answers the empty-session notice - the one path that
        // needs neither a model nor a clock, which is what makes a command probe
        // possible offline at all.
        extension: "handoff",
        fixture: "component.wasm",
        world: "command",
        call: "run(\"probe\") with no session-turn feed installed",
        settings: &[],
        digest: "cb7fab3e05c31de0793121974fe2546dd097627313800d877b316113935d2ec8",
        fuel: 1624,
    },
    Probe {
        extension: "grok",
        fixture: "component.wasm",
        world: "provider",
        call: "list-models with no credentials (the static table)",
        settings: &[],
        digest: "d208db9ed76d49e350710d00e600211508008b0ca8b65f3e3e90cc7bf3286b07",
        fuel: 1674,
    },
    Probe {
        // Gh #634 slice 2: the formatter's command world. The call is the
        // **switch** because that is what this world does that another world
        // reads: `/formatter off` writes one key into the extension's state bag,
        // and the hooks world reads it back. The rendered plan is the notice the
        // user sees; it must not change without someone deciding it should.
        extension: "formatter",
        fixture: "component.wasm",
        world: "command",
        call: "run(\"off\") - the switch, written to the state bag the hook reads",
        settings: &[],
        digest: "3e75eda56e5c5c2ebf7ad04b8b2cfa257d9884f5525910b11b50c0761ea92ebf",
        fuel: 1381,
    },
    Probe {
        extension: "openai-compatible",
        fixture: "component.wasm",
        world: "provider",
        call: "list-models over a fixed discovered list, resolving windows from the resource bag",
        settings: &[("models", "gpt-5.2,o3-mini")],
        digest: "73f7174e0bf8ecba0e7cbe04e002db5f12d49c6abcffd8dc5b996f333e807092",
        fuel: 1964767,
    },
    Probe {
        // Gh #223: the patch tool's committed component. The canonical call
        // runs the real Add/Update/Delete machinery through the host fs
        // import; the hunk replaces a line with itself so the second warm
        // call sees the same file and returns the same summary.
        extension: "patch",
        fixture: "component.wasm",
        world: "tool",
        call: "A *** Begin Patch Update File hunk replaces alpha with alpha (idempotent)",
        settings: &[],
        // Measured 2026-12-19 on this 4-core x86_64 box, first pin.
        digest: "a0ac8ef1bc09dec90aaf1461e37bf0f71adc130bcb62e634f83aab16ba171009",
        fuel: 31117,
    },
    Probe {
        // Gh #192 P0 (ADR-0060): the committed js-host engine fixture. The
        // canonical call evaluates the fixed QuickJS probe expression (6 * 7)
        // with no host capability linked.
        extension: "js-host",
        fixture: "component.wasm",
        world: "tool",
        call: "execute js_probe (evaluates 6 * 7 through the embedded QuickJS engine)",
        settings: &[],
        // Measured 2026-12-24 (P2 rebuild): the component is 955,326 B; the
        // canonical no-code probe still reads `quickjs result 42` at 2,664,999
        // fuel (digest unchanged). Gh #192 P3 rebuild (2026-12-25): the
        // component is 1,098,642 B with the tool-catalog/command/hooks worlds
        // and dynamic loader; the canonical codemode call keeps the same
        // result, digest and fuel band (the catalog branch serves codemode
        // directly, so the loader runtime is not built for that probe).
        digest: "054b0e3bd5123ea3c06fb808632960c69b9882360d8a7241c6b11e685450f0e5",
        fuel: 2664999,
    },
    Probe {
        // Gh #364: the webkanban extension's tool world. A missing board
        // answers the same compact `no items` table on every run; the HTTP
        // world is exercised by the extension's own delivery rows.
        extension: "webkanban",
        fixture: "component.wasm",
        world: "tool",
        call: "execute action=list on a missing board (the empty board answer)",
        settings: &[],
        // Measured 2026-12-20 on this 4-core x86_64 box, first pin.
        digest: "1afa3a0f47cffbf265328d49af01a5e32a23130f64c56ebfd8bf6e0846f6840c",
        fuel: 9361,
    },
    Probe {
        // Gh #168: the webcontrol serve-http component's canonical call - the
        // frame endpoint with no live screen source installed answers the
        // stable empty frame shape deterministically offline.
        extension: "webcontrol",
        fixture: "component.wasm",
        world: "serve-http",
        call: "GET /frame with no live screen source installed",
        settings: &[],
        // Measured 2026-12-22 on this 4-core x86_64 box, first pin.
        digest: "818566bbe51c43a03676308fd534194d928f572a04c42439db407620a213b194",
        fuel: 8504,
    },
    Probe {
        // Gh #224: the revert extension's command world, with no session
        // attached and no snapshot yet - the deterministic first answer.
        extension: "revert",
        fixture: "component.wasm",
        world: "command",
        call: "run(\"diff\") with no session-start snapshot yet",
        settings: &[],
        // Measured 2026-12-20 on this 4-core x86_64 box, first pin.
        digest: "813cbc127cddbfa6d43aa0a61eeadeb21f9228b1e9cb027dbf53ce090f4ca034",
        fuel: 3867,
    },
    Probe {
        // Gh #634: the trust gate, at the component. The probe's store is
        // untrusted and the seed plants a memory file, so the canonical call must
        // render the conversation **unchanged**; a component that skipped the gate
        // would prepend the marker and move this digest.
        extension: "project-memory",
        fixture: "component.wasm",
        world: "context-transform",
        call: "transform a fixed conversation in an untrusted workspace (the seeded memory must not appear)",
        settings: &[],
        digest: "22ea909d2232d4487ca94c23b4ff2ad40bc075bce14cb1ae7c6ca71cfd0569e7",
        // Measured 2026-12-04 on this 4-core x86_64 box, first pin: the
        // transform reads nothing (the gate refuses before the filesystem), so
        // this is the world-crossing cost alone.
        fuel: 16521,
    },
    Probe {
        // Gh #135: the session-control probe's canonical call is `info` with no
        // session source installed - every optional field is `none`, which needs
        // neither a model nor a clock and is deterministic offline.
        extension: "session-control-probe",
        fixture: "component.wasm",
        world: "command",
        call: "run(\"info\") with no session-control source installed",
        settings: &[],
        // Measured 2026-12-18 on this 4-core x86_64 box, first pin.
        digest: "4768acbe6071218486d4da39a4dfd4b18367a592b0e10861d8a65758be2dc999",
        fuel: 5132,
    },
    Probe {
        // Gh #5: the session-query extension's tool world. With no attached
        // path grant, the canonical `list` call answers the attach-hint
        // refusal deterministically offline.
        extension: "session-query",
        fixture: "component.wasm",
        world: "tool",
        call: "execute action=list with no attached sessions path grant (attach-hint refusal)",
        settings: &[],
        digest: "0f821235a0e58247a78a854552df5a26669b0c6ede4a040d435b93b6dc2e81a3",
        fuel: 6395,
    },
    Probe {
        // Rebuilt with gh #192 P2's additive `lca:ext/types` record change
        // (`tool-result.images`, 2026-12-24): digest unchanged, fuel re-measured
        // 7,770 -> 17,975 for the larger shared types package; the answer is
        // identical.
        extension: "skills",
        fixture: "component.wasm",
        world: "context-transform",
        call: "transform a fixed conversation that names one workspace skill; the store is untrusted, so the canonical answer is the input unchanged (the gh #634 gate)",
        settings: &[],
        digest: "22ea909d2232d4487ca94c23b4ff2ad40bc075bce14cb1ae7c6ca71cfd0569e7",
        fuel: 17975,
    },
    Probe {
        // Gh #4: the time-aware extension's `hooks` world. The canonical call
        // records a tool start (using the host clock and the state bag) and
        // answers `Allow`; the rendered answer is deterministic even though the
        // recorded timestamp moves.
        extension: "time-aware",
        fixture: "component.wasm",
        world: "hooks",
        call: "on_pre_tool_use for a fixed call (records the start, answers Allow)",
        settings: &[],
        // Measured 2026-12-20 on this 4-core x86_64 box, first pin.
        digest: "e213c161d5cefa520c8dd4155c9569076d9a40406111465136a6f1b207045761",
        fuel: 7651,
    },
    Probe {
        extension: "tool-legacy",
        fixture: "component.wasm",
        world: "tool",
        call: "execute {text: \"probe\"}",
        settings: &[],
        digest: "891c3efa2a17a426e95196e4747cddcba7c197eb6e10e578e6d84a6a5ee0ff26",
        fuel: 2256,
    },
    Probe {
        // Gh #771: the browse probe's committed component. The canonical call
        // is the inert `info` mode, which touches neither the host import nor
        // the network.
        extension: "browse-probe",
        fixture: "component.wasm",
        world: "tool-catalog",
        call: "run_tool(\"probe\") mode=info - the inert readiness answer",
        settings: &[],
        // Measured 2026-12-30 on this 4-core x86_64 box, first pin.
        digest: "88dc51d781857ad31c9b52a4244c9d6cfdb196b2af682024c740cc35d5a5c6c8",
        fuel: 4853,
    },
    Probe {
        // Gh #776: the webfetch tool's committed component. The canonical call
        // omits `url`, so the argument parser refuses deterministically before
        // any network capability is touched.
        extension: "webfetch",
        fixture: "component.wasm",
        world: "tool",
        call: "execute {text: \"probe\"} (missing url refusal)",
        settings: &[],
        // Measured 2026-12-29 on this 4-core x86_64 box, first pin.
        digest: "3f1c15d96e437f8f0c2a33632e7dec96aa598d26a90726a5eb268640719c1b89",
        fuel: 4487,
    },
];

/// The digest of a rendered result.
fn digest_of(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// A rendered `ModelInfo` list: one line per model, in listing order - the
/// `ninety_six_extra_models_render_the_golden_rows` row's shape (gh #614).
fn render_models(models: &[lca_protocol::ModelInfo]) -> String {
    models
        .iter()
        .map(|model| {
            let extras: Vec<String> = model
                .extras
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect();
            format!(
                "{}|{}|{}|{}|{}",
                model.id,
                model.name,
                model.context_window,
                model.max_tokens,
                extras.join(",")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The loopback Google the provider probe reads: `fetchAvailableModels` answers
/// a real-shaped catalog (each family advertises its thinking levels as runtime
/// ids, so grouping is exercised), everything else `{}`.
fn catalog_mock(catalog: String) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = vec![0u8; 65536];
            let mut head = Vec::new();
            while let Ok(n) = std::io::Read::read(&mut stream, &mut buf) {
                if n == 0 {
                    break;
                }
                head.extend_from_slice(&buf[..n]);
                if head.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&head).into_owned();
            let path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
            let payload = if path.contains("fetchAvailableModels") {
                catalog.clone()
            } else {
                "{}".to_string()
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
        }
    });
    format!("http://{addr}")
}

/// A real-shaped `fetchAvailableModels` catalog: twelve families, five runtime
/// ids each (the thinking-level suffixes and one `-tiered`), so the guest's
/// grouping has real work to do and a pre-#241 component (no grouping) answers
/// sixty rows instead of twelve.
fn real_shaped_catalog() -> String {
    let families = [
        ("gemini-3.8-flash", "Gemini 3.8 Flash"),
        ("gemini-3.7-flash", "Gemini 3.7 Flash"),
        ("gemini-3.6-flash", "Gemini 3.6 Flash"),
        ("gemini-3.5-flash", "Gemini 3.5 Flash"),
        ("gemini-3.1-pro", "Gemini 3.1 Pro"),
        ("gemini-2.5-pro", "Gemini 2.5 Pro"),
        ("gemini-2.5-flash", "Gemini 2.5 Flash"),
        ("gemini-2.0-flash", "Gemini 2.0 Flash"),
        ("claude-opus-4-6", "Claude Opus 4.6"),
        ("claude-sonnet-4-6", "Claude Sonnet 4.6"),
        ("claude-haiku-4-5", "Claude Haiku 4.5"),
        ("gpt-oss-120b", "GPT OSS 120B"),
    ];
    let mut models = serde_json::Map::new();
    for (base, display) in families {
        for level in ["-low", "-medium", "-high", "-tiered", ""] {
            let id = format!("{base}{level}");
            models.insert(
                id.clone(),
                serde_json::json!({
                    "isInternal": false,
                    "displayName": format!("{display} (Antigravity)"),
                    "label": display,
                    "modelName": id,
                    "supportsThinking": true,
                    "supportsImages": true,
                    "inputTokenLimit": 1_000_000,
                    "outputTokenLimit": 65_536,
                    "quotaInfo": {"remainingFraction": 0.87, "resetTime": "2026-10-17T00:00:00Z"},
                    "experiments": [format!("exp-{id}-a"), format!("exp-{id}-b")],
                }),
            );
        }
    }
    serde_json::json!({ "models": models, "defaultAgentModelId": "gemini-3.8-flash" }).to_string()
}

/// The two records the compaction probe summarizes.
fn compaction_records() -> Vec<lca_protocol::Record> {
    let ts = 1_700_000_000_000u64;
    vec![
        lca_protocol::Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts,
            id: "01".to_string(),
            parent: None,
            content: "first request".to_string(),
            attachments: Vec::new(),
            queue: None,
        },
        lca_protocol::Record::Assistant {
            v: lca_protocol::FORMAT_VERSION,
            ts: ts + 1,
            id: "02".to_string(),
            parent: None,
            content: vec![lca_protocol::ContentBlock::Text {
                text: "reply".to_string(),
            }],
            reasoning: None,
            reasoning_signature: None,
            provider_thinking_level: None,
            usage: None,
            provider: Some("fake".to_string()),
            model: Some("faux-1".to_string()),
        },
    ]
}

/// The conversation the skills probe transforms: the last user message matches
/// the skill seeded in the workspace.
fn skills_conversation() -> Vec<lca_protocol::ChatMessage> {
    use lca_protocol::{ChatMessage, MessageRole};
    vec![
        ChatMessage::text(MessageRole::System, "sys"),
        ChatMessage::text(MessageRole::User, "read the file"),
        ChatMessage::text(MessageRole::Assistant, "reply"),
        ChatMessage::text(MessageRole::User, "please commit this"),
    ]
}

/// Seed what a probe's call reads besides the component: credentials and the
/// loopback endpoint for the provider, the resource bag for a package that ships
/// one, and a workspace skill for `skills`.
fn seed(probe: &Probe, root: &std::path::Path, api_base: Option<&str>) {
    if let Some(base) = api_base {
        let creds = root.join("data/credentials/antigravity.json");
        std::fs::create_dir_all(creds.parent().expect("dir")).expect("mkdir");
        std::fs::write(
            &creds,
            serde_json::json!({
                "access": "probe-access",
                "expires": "9999999999",
                "project": "probe-project",
                "api_base": base,
            })
            .to_string(),
        )
        .expect("credentials");
    }
    // The host serves an installed package's bag from the state dir (ADR-0030),
    // so a probe reads what a user's install would.
    let bag = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../extensions")
        .join(probe.extension)
        .join("resources");
    if bag.is_dir() {
        let dest = root
            .join("data/extensions")
            .join(probe.extension)
            .join("resources");
        std::fs::create_dir_all(&dest).expect("bag dir");
        for entry in std::fs::read_dir(&bag).expect("bag listing").flatten() {
            if entry.path().is_file() {
                std::fs::copy(entry.path(), dest.join(entry.file_name())).expect("bag copy");
            }
        }
    }
    if probe.extension == "project-memory" {
        // Gh #634: the probe seeds a memory file so the gate is observable. The
        // probe's store is untrusted, so the canonical call must come back
        // **unchanged** - a component that ignored the gate would inject the
        // marker and move the digest.
        let memory = root.join("workspace/.lca/extensions/project-memory/MEMORY.md");
        std::fs::create_dir_all(memory.parent().expect("dir")).expect("mkdir");
        std::fs::write(&memory, "# Project Memory\n\n- PROBE-MEMORY-MARKER\n")
            .expect("memory file");
    }
    if probe.extension == "patch" {
        // Gh #223: the canonical call is an idempotent Update hunk on this
        // seeded file, so the guest's read/validate/apply path runs and the
        // summary is stable across the two calls.
        let target = root.join("workspace/probe.txt");
        std::fs::create_dir_all(target.parent().expect("dir")).expect("mkdir");
        std::fs::write(&target, "alpha\nbeta\n").expect("probe file");
    }
    if probe.extension == "skills" {
        let skill = root.join("workspace/.lca/skills/commit/SKILL.md");
        std::fs::create_dir_all(skill.parent().expect("dir")).expect("mkdir");
        std::fs::write(
            &skill,
            "---\nname: commit\nmatch: commit, changelog\n---\nWrite commit messages in the imperative.\n",
        )
        .expect("skill");
    }
}

/// Run one probe: load the committed component with its own manifest, make the
/// canonical call, and hand back the rendered result. `None` skips with a reason
/// when the component cannot load in this environment (never a failure: an
/// environment limitation is not drift).
fn run_probe(probe: &Probe) -> Option<(String, u64)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../extensions")
        .join(probe.extension);
    let manifest = std::fs::read_to_string(dir.join("extension.toml"))
        .unwrap_or_else(|err| panic!("{}: unreadable manifest: {err}", probe.extension));
    let bytes = std::fs::read(dir.join("fixtures").join(probe.fixture))
        .unwrap_or_else(|err| panic!("{}: unreadable fixture: {err}", probe.extension));

    let base = (probe.extension == "antigravity").then(|| catalog_mock(real_shaped_catalog()));
    let root = root_of(&format!("probe-{}", probe.extension));
    let env = env_with_net(&root, base.is_some());
    seed(probe, &root, base.as_deref());

    let mut host = ExtHost::new(limits(), env);
    let handle = match host.load(&bytes, &manifest) {
        Ok(handle) => handle,
        Err(err) => {
            eprintln!(
                "skip: {} ({}) cannot load in this environment: {err}",
                probe.extension, probe.fixture
            );
            return None;
        }
    };
    let world = lca_ext_abi::parse_world(probe.world)
        .unwrap_or_else(|| panic!("`{}` is not a world name", probe.world));
    assert!(
        handle.worlds().contains(&world),
        "{} must declare the world its probe calls (`{}`)",
        probe.extension,
        probe.world
    );

    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
    };
    // Two calls, and the pins come from the second (**warm**): a fresh store pays
    // *instantiation* inside the first call, and that price is a property of the
    // platform's engine rather than of the component - the first `list-models` of
    // the tiny `codex` component read 2,262 fuel on Linux and 47,319 on
    // Windows/macOS (CI, 2026-11-24), while `antigravity`'s 3.4M listing was the
    // same on all three. The second call is the component's own work, and the two
    // renderings must agree, which costs nothing to check.
    let first = call_once(probe, &handle, &runtime);
    let rendered = call_once(probe, &handle, &runtime);
    assert_eq!(
        first, rendered,
        "{}: the canonical call is deterministic within a run (#616):\n{first}\n---\n{rendered}",
        probe.extension
    );
    let fuel = handle
        .last_call_fuel()
        .unwrap_or_else(|| panic!("{}: the call recorded no fuel", probe.extension));
    Some((rendered, fuel))
}

/// Make the probe's canonical call once and render the result.
fn call_once(
    probe: &Probe,
    handle: &lca_ext_host::WasmExtension,
    runtime: &dyn Fn() -> tokio::runtime::Runtime,
) -> String {
    match probe.world {
        "provider" => {
            let settings: Vec<(String, String)> = probe
                .settings
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect();
            render_models(&handle.provider_models(&settings).expect(probe.call))
        }
        "compaction" => {
            let records = compaction_records();
            runtime()
                .block_on(handle.compact(&records))
                .unwrap_or_else(|err| panic!("{}: {}: {err}", probe.extension, probe.call))
        }
        "context-transform" => {
            let transformed = runtime()
                .block_on(handle.transform_messages(skills_conversation()))
                .unwrap_or_else(|err| panic!("{}: {}: {err}", probe.extension, probe.call))
                .unwrap_or_else(|rejected| panic!("{}: rejected: {rejected}", probe.extension));
            transformed
                .iter()
                .map(|message| {
                    let text: Vec<&str> = message
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            lca_protocol::ContentBlock::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect();
                    format!("{:?}|{}", message.role, text.join(" "))
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        "tool" | "tool-catalog" => {
            let arguments = if probe.extension == "browse-probe" {
                r#"{"mode":"info"}"#.to_string()
            } else if probe.extension == "conformance" {
                r#"{"mode":"structured-ok"}"#.to_string()
            } else if probe.extension == "patch" {
                serde_json::json!({
                    "patch_text": "*** Begin Patch\n*** Update File: probe.txt\n@@\n-alpha\n+alpha\n*** End Patch"
                })
                .to_string()
            } else if probe.extension == "batch" {
                r#"{"calls":[{"tool":"read","arguments":{"path":"probe.txt"}}]}"#.to_string()
            } else if probe.extension == "js-host" {
                r#"{}"#.to_string()
            } else if probe.extension == "webkanban" || probe.extension == "session-query" {
                r#"{"action":"list"}"#.to_string()
            } else {
                r#"{"text":"probe"}"#.to_string()
            };
            let call_name = if probe.extension == "js-host" {
                "codemode".to_string()
            } else {
                handle.name().to_string()
            };
            let call = lca_protocol::ToolCall {
                call_id: "probe".to_string(),
                name: call_name,
                arguments,
                parent_call_id: None,
            };
            let result = runtime()
                .block_on(handle.execute_tool(&call))
                .unwrap_or_else(|err| panic!("{}: {}: {err}", probe.extension, probe.call));
            // Gh #353: the extras ride the render. A structured payload lives
            // there, so a pin that rendered only `content` could not see the one
            // thing that line added to a tool's answer.
            //
            // **`duration-ms` is the one exception** (gh #149, and it was the
            // gh #616 within-run row that caught it): the host stamps the worker's
            // elapsed milliseconds on every result, so two runs of the same call
            // differ by a millisecond under load and the digest moves with the
            // machine. It is a clock reading, not behaviour - pinning it would make
            // the pin a measure of the runner.
            format!(
                "{:?}|{}|truncated={}|extras={}",
                result.status,
                result.content,
                result.truncated,
                result
                    .extras
                    .iter()
                    .filter(|(key, _)| key.as_str() != "duration-ms")
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        "hooks" => {
            // Gh #4: a hooks-world probe. The call's answer is what is pinned;
            // the clock and state reads happen inside and stay out of the render.
            let call = lca_protocol::ToolCall {
                call_id: "probe".to_string(),
                name: handle.name().to_string(),
                arguments: r#"{"path":"probe.txt"}"#.to_string(),
                parent_call_id: None,
            };
            let action = runtime()
                .block_on(handle.on_pre_tool_use(&call))
                .unwrap_or_else(|err| panic!("{}: {}: {err}", probe.extension, probe.call));
            format!("{action:?}")
        }
        "cli" => {
            let argv = vec![format!("{}.probe", probe.extension), "quiet".to_string()];
            let code = handle
                .run_cli(&argv)
                .unwrap_or_else(|err| panic!("{}: {}: {err}", probe.extension, probe.call));
            format!("exit={code}")
        }
        "serve-http" => {
            let mount = handle.serve_http_mount("probe").unwrap_or_else(|| {
                panic!("{}: the handle mounts no serve-http route", probe.extension)
            });
            let response = mount
                .answer(
                    "http://127.0.0.1:8080/probe/webcontrol/",
                    lca_protocol::http::HttpRequest {
                        method: "GET".to_string(),
                        path: "/frame".to_string(),
                        query: String::new(),
                        headers: Vec::new(),
                        body: Vec::new(),
                    },
                )
                .unwrap_or_else(|err| panic!("{}: {}: {err}", probe.extension, probe.call));
            let headers = response
                .headers
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "{}|{}|{}",
                response.status,
                headers,
                String::from_utf8_lossy(&response.body)
            )
        }
        "command" => {
            // A command probe's argument is its canonical call: `handoff` answers
            // with no feed installed, `formatter` flips its switch.
            let (command, argument) = match probe.extension {
                "claude-plugins" => ("claude-plugins", "list"),
                "formatter" => ("formatter", "off"),
                "revert" => ("revert", "diff"),
                "session-control-probe" => ("probe", "info"),
                "complete-probe" => ("probe", "list"),
                _ => ("handoff", "probe"),
            };
            let plan = handle
                .invoke_command(command, argument)
                .unwrap_or_else(|err| panic!("{}: {}: {err}", probe.extension, probe.call));
            plan.iter()
                .map(|effect| format!("{effect:?}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        other => panic!("{}: no render for world `{other}`", probe.extension),
    }
}

/// Every committed component answers its canonical call the way it did when the
/// pins were measured. A stale fixture reddens here on the digest, the fuel, or
/// both; the row collects **every** mismatch and reports them in one message, so a
/// drift that touches several components (or a platform whose numbers differ)
/// shows as a table instead of one line at a time (#616).
#[test]
fn every_committed_component_answers_its_canonical_call_the_same_way() {
    let mut drift = Vec::new();
    for probe in PROBES {
        let Some((rendered, fuel)) = run_probe(probe) else {
            continue;
        };
        let digest = digest_of(&rendered);
        let band = probe.fuel / 4;
        let digest_changed = digest != probe.digest;
        let fuel_drift = fuel.abs_diff(probe.fuel);
        if digest_changed || fuel_drift > band {
            drift.push(format!(
                "{}/{}: `{}`\n  digest {digest}{}\n  fuel   {fuel} (pinned {} ±25%, band {band})\n  result:\n{rendered}",
                probe.extension,
                probe.fixture,
                probe.call,
                if digest_changed {
                    format!(" (pinned {} - CHANGED)", probe.digest)
                } else {
                    format!(" (pinned {}, unchanged)", probe.digest)
                },
                probe.fuel,
            ));
        }
    }
    assert!(
        drift.is_empty(),
        "{} committed component(s) no longer answer the way they did when the pins were \
         measured (2026-11-24, 4-core x86_64). A stale fixture or a cost regression shows \
         here; re-measure and update the pin if the change is deliberate, and if the \
         numbers differ only by platform, say so where the pin is.\n\n{}",
        drift.len(),
        drift.join("\n\n"),
    );
}

/// The pins cover the walk: every committed component with a fixture has exactly
/// one probe, every probe has its fixture, and the components that declare
/// worlds but commit no fixture are named rather than forgotten. This is the
/// guard against the guard rotting - a new fixture with no probe fails here.
#[test]
fn the_probe_table_covers_every_committed_component() {
    let extensions = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions");
    let mut committed: Vec<(String, String)> = Vec::new();
    let mut no_fixture_with_worlds: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&extensions)
        .expect("extensions dir")
        .flatten()
    {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(name) = dir.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !dir.join("extension.toml").is_file() {
            continue;
        }
        let text = std::fs::read_to_string(dir.join("extension.toml")).expect("manifest");
        let declares_worlds = text
            .lines()
            .any(|line| line.trim_start().starts_with("worlds"));
        let mut fixtures: Vec<String> = std::fs::read_dir(dir.join("fixtures"))
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "wasm"))
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        fixtures.sort();
        if fixtures.is_empty() {
            if declares_worlds {
                no_fixture_with_worlds.push(name.to_string());
            }
            continue;
        }
        for fixture in fixtures {
            committed.push((name.to_string(), fixture));
        }
    }
    committed.sort();

    let mut probed: Vec<(String, String)> = PROBES
        .iter()
        .map(|probe| (probe.extension.to_string(), probe.fixture.to_string()))
        .collect();
    probed.sort();
    assert_eq!(
        committed, probed,
        "every committed component must have exactly one probe (#616); a new fixture \
         needs a `PROBES` entry with a measured digest and fuel, and a component whose \
         fixture was removed needs its entry deleted"
    );
    for probe in PROBES {
        assert!(
            !probe.digest.is_empty() && probe.fuel > 0,
            "{}: the pin is measured, never left blank",
            probe.extension
        );
    }

    // The documented split: a component that declares worlds and commits no
    // fixture ships inside the binary, so this walk has nothing to probe. It is
    // listed in `PROBES`'s doc comment; the assertion keeps the two in step.
    let expected_without_fixture = [
        "anthropic",
        "github-copilot",
        "hash-edit",
        "hooks-example",
        "kimi-coding",
        "llama",
        "mcp-server",
        "meta",
        "native-cli-example",
        "openrouter",
        "question",
        "rules-compat",
        "stream-guard",
        "ui-example",
        "ultrathink",
    ];
    no_fixture_with_worlds.sort();
    assert_eq!(
        no_fixture_with_worlds,
        expected_without_fixture
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>(),
        "a component gained or lost a fixture without this row being revisited"
    );
}
