//! GitHub #673: `--offline` / `LCA_OFFLINE=1` reaches the TUI `/extensions`
//! hub and `lca update`, so an air-gapped run performs no automatic catalog or
//! update requests and refuses remote installs before any network call.
//!
//! The behavioural receipts live beside the binary:
//! `crates/lca-cli/tests/e2e_673_offline.rs` (the update refusal, a tmux hub
//! over a loopback catalog sentinel, warm/cold cache and install refusal) and
//! `crates/lca-cli/src/tui/hub.rs` (cache-only `fetch_all` rows and notice).
//! This guard pins the wiring that connects the one resolved flag to both
//! surfaces so a later split cannot silently drop it again.
//!
//! Verifies: gh #673.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

fn read(rel: &str) -> String {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

fn production(rel: &str) -> String {
    let source = read(rel);
    match source.find("\n#[cfg(test)]\nmod tests {") {
        Some(at) => source[..at].to_string(),
        None => source,
    }
}

// Verifies: gh #673 - one resolved offline flag reaches `lca update`, the hub
// fetch (cache-only, honest notice), and the hub confirm path (refusal before
// `spawn_install`/`resolve_oci`); `LCA_OFFLINE=1` resolves through the same
// `CliFlags::offline` bit.
#[test]
fn offline_update_and_hub_perform_no_network_and_refuse_remote_installs() {
    let run = production("crates/lca-cli/src/run.rs");
    assert!(
        run.contains("crate::update::run(") && run.contains("flags.offline"),
        "Route::Update forwards the one resolved offline flag to update::run"
    );

    let update = production("crates/lca-cli/src/update.rs");
    assert!(
        update.contains("pub async fn run(plan: UpdatePlan, offline: bool)"),
        "update::run accepts offline mode"
    );
    assert!(
        update.contains("if offline {")
            && update.contains("run without --offline")
            && update.contains("return crate::exit::USAGE"),
        "offline update refuses with usage status and actionable copy before any request"
    );
    let gate = update
        .find("if offline {")
        .expect("offline gate exists in update::run");
    let run_start = update[..gate]
        .rfind("pub async fn run(")
        .expect("the gate is inside update::run");
    assert!(
        update[run_start..gate].contains("offline: bool"),
        "the gate belongs to update::run"
    );
    let block = &update[gate..gate + 300.min(update.len() - gate)];
    assert!(
        block.contains("return crate::exit::USAGE") && !block.contains("latest_release().await"),
        "the refusal returns before latest_release/installer/extensions/models jobs"
    );

    let install = production("crates/lca-cli/src/ext/install.rs");
    assert!(
        install.contains("run without --offline"),
        "the CLI ext refusal names the way to proceed"
    );

    let hub = production("crates/lca-cli/src/tui/hub.rs");
    assert!(
        hub.contains("pub fn fetch_all(") && hub.contains("offline: bool"),
        "fetch_all carries the offline policy"
    );
    assert!(
        hub.contains("lca_registry::read_cache(&cache)"),
        "offline fetch reads cached catalog documents instead of fetching"
    );
    assert!(
        hub.contains("offline - catalogs were not refreshed"),
        "offline fetch returns an honest offline notice, not the unreachable error"
    );
    assert!(
        hub.contains("self.flags.offline"),
        "the hub reads the resolved run flag"
    );
    let confirm = hub
        .find("pub(super) fn hub_confirm(")
        .expect("hub_confirm exists");
    let spawn = hub[confirm..]
        .find("spawn_install(")
        .map(|at| confirm + at)
        .expect("hub_confirm calls spawn_install");
    assert!(
        hub[confirm..spawn].contains("if self.flags.offline"),
        "hub_confirm refuses offline before spawning the install worker"
    );
    assert!(
        hub[confirm..spawn].contains("OFFLINE_REMOTE_REFUSAL"),
        "the hub refusal reuses the CLI's offline copy naming the mode and way out"
    );

    let cli = production("crates/lca-cli/src/cli_args.rs");
    let invoke = production("crates/lca-cli/src/invoke.rs");
    assert!(
        cli.contains("offline: cli.offline || crate::invoke::offline_env()"),
        "flag and LCA_OFFLINE resolve into the one CliFlags::offline bit"
    );
    assert!(
        invoke.contains("LCA_OFFLINE"),
        "the environment variable reaches the same resolution"
    );
}
