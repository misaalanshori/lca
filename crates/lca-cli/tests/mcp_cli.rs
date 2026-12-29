//! gh #418 Phase F (gh #73): `lca mcp add|remove|list|login|logout`.
//!
//! These rows drive the **real binary** (`CARGO_BIN_EXE_lca`) because the
//! surface is the CLI: a unit row on the manager would pass while the parser,
//! the trust gate, or the exit code was wrong. The fixture is the spawn-probe
//! server, which answers `initialize`/`tools/list` the way a real one does.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

// Gh #722: two MCP processes renew one login once.
#[path = "mcp_cli/gh722.rs"]
mod gh722;
#[path = "mcp_cli/protocol.rs"]
mod protocol;

use std::path::{Path, PathBuf};

use common::sandbox;

fn fixture() -> String {
    // Forward slashes everywhere: a Windows backslash path would read as a
    // JSON escape inside `mcp.json`.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../lca-mcp/fixtures/spawn-probe-mcp-server.py")
        .to_string_lossy()
        .replace('\\', "/")
}

/// The same forward-slash shape for a named fixture (gh #585 needs a server that
/// offers resources and one that does not, side by side in one report).
fn fixture_named(name: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../lca-mcp/fixtures")
        .join(name)
        .to_string_lossy()
        .replace('\\', "/")
}

fn python3_available() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

/// Run one `lca mcp ...` verb in the sandbox's project directory.
fn mcp(sandbox: &common::Sandbox, args: &[&str]) -> std::process::Output {
    let mut full = vec!["mcp"];
    full.extend_from_slice(args);
    sandbox.run(None, &full)
}

/// Everything a failing `mcp` invocation can tell a reader, in one string.
///
/// Gh #582: the row that opened this issue failed on Windows with `Some(1)` and an empty
/// stderr, which is the signature of *either* a child that never started *or* a deadline
/// that expired — and nothing in the message could tell them apart, so every fire of it
/// was a blind re-run. `mcp list` prints its report on **stdout** (an empty stderr is
/// normal and proves nothing), so the failure message has to carry stdout, stderr, the
/// exit status, and how long the call took. The last one is what names the real cause:
/// a deadline shows up as "as long as the budget".
fn diagnostics(label: &str, output: &std::process::Output, elapsed: std::time::Duration) -> String {
    format!(
        "{label}: exit={:?} in {:.2}s\n  stdout: {}\n  stderr: {}",
        output.status.code(),
        elapsed.as_secs_f64(),
        common::stdout(output).replace('\n', "\n          "),
        match common::stderr(output).is_empty() {
            true => "(empty — `mcp list` reports on stdout, so this proves nothing)".to_string(),
            false => common::stderr(output).replace('\n', "\n          "),
        }
    )
}

/// The user-level `mcp.json`, parsed.
fn user_config(home: &Path) -> serde_json::Value {
    let path = home.join(".lca/mcp.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".to_string());
    serde_json::from_str(&text).expect("json")
}

// Verifies: gh #418 Phase F (gh #73) - `add` writes the user file, the entry
// parses back through the same loader a session uses, and the command exits 0.
#[test]
fn add_writes_a_stdio_entry_to_the_user_file() {
    let sandbox = sandbox("mcp-add-stdio");
    let output = mcp(&sandbox, &["add", "echo", "--", "python3", &fixture()]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "add succeeds: {}",
        common::stderr(&output)
    );
    let config = user_config(&sandbox.home);
    let entry = &config["mcpServers"]["echo"];
    assert_eq!(entry["command"], "python3", "{config}");
    assert_eq!(entry["args"][0], fixture(), "{config}");
    // The reply names the file it wrote, so a script can find it.
    let text = common::stdout(&output);
    assert!(
        text.contains("Added user MCP server \"echo\""),
        "the confirmation names the scope and the server: {text}"
    );
}

// Verifies: gh #418 Phase F - `add --local` writes the project file, and an
// untrusted project gets the FR-PERM-9 note (the file is inert until trust).
#[test]
fn add_local_writes_the_project_file_and_notes_untrusted_projects() {
    let sandbox = sandbox("mcp-add-local");
    let output = mcp(&sandbox, &["add", "local", "--local", "--", "true"]);
    assert_eq!(output.status.code(), Some(0), "{}", common::stderr(&output));
    let path = sandbox.project().join(".lca/mcp.json");
    assert!(path.is_file(), "the project file exists");
    let config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
    assert_eq!(config["mcpServers"]["local"]["command"], "true", "{config}");
    let text = common::stdout(&output);
    assert!(
        text.contains("not trusted") && text.contains("ignored until"),
        "an untrusted project's file is inert, and the note says so: {text}"
    );
}

// Verifies: gh #418 Phase F - `add --url` writes an HTTP entry with the
// headers, the bearer-token env indirection, and the OAuth settings.
#[test]
fn add_writes_an_http_entry_with_headers_and_oauth() {
    let sandbox = sandbox("mcp-add-http");
    let output = mcp(
        &sandbox,
        &[
            "add",
            "remote",
            "--url",
            "https://example.invalid/mcp",
            "--header",
            "X-Tenant=acme",
            "--bearer-token-env-var",
            "SOME_TOKEN",
            "--oauth-client-id",
            "cid",
            "--oauth-client-name",
            "my-lca",
            "--exposure",
            "deferred",
            "--description",
            "Docs server.",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", common::stderr(&output));
    let config = user_config(&sandbox.home);
    let entry = &config["mcpServers"]["remote"];
    assert_eq!(entry["url"], "https://example.invalid/mcp", "{config}");
    assert_eq!(entry["headers"]["X-Tenant"], "acme", "{config}");
    assert_eq!(
        entry["headers"]["Authorization"], "Bearer ${SOME_TOKEN}",
        "the bearer env var becomes an indirection, not a value: {config}"
    );
    assert_eq!(entry["oauth"]["clientId"], "cid", "{config}");
    assert_eq!(entry["oauth"]["clientName"], "my-lca", "{config}");
    assert_eq!(entry["exposure"], "deferred", "{config}");
    assert_eq!(entry["description"], "Docs server.", "{config}");
}

// Verifies: gh #418 Phase F - an option that belongs to the other transport is
// a usage error naming the transport, not a silently ignored flag (pi's rule).
#[test]
fn add_refuses_an_option_that_belongs_to_the_other_transport() {
    let sandbox = sandbox("mcp-add-misplaced");
    let output = mcp(
        &sandbox,
        &["add", "x", "--url", "https://e.invalid/mcp", "--env", "K=V"],
    );
    assert_eq!(output.status.code(), Some(1), "{}", common::stdout(&output));
    let text = common::stderr(&output);
    assert!(
        text.contains("--env") && text.contains("stdio"),
        "the error names the flag and where it belongs: {text}"
    );
    // Nothing was written: a refused command mutates nothing.
    assert!(
        !sandbox.home.join(".lca/mcp.json").is_file(),
        "a refused add writes no file"
    );
}

// Verifies: gh #418 Phase F - `add` needs exactly one transport.
#[test]
fn add_refuses_both_or_neither_transport() {
    let sandbox = sandbox("mcp-add-transport");
    for args in [
        vec!["add", "x"],
        vec!["add", "x", "--url", "https://e.invalid/mcp", "--", "true"],
    ] {
        let output = mcp(&sandbox, &args);
        assert_eq!(
            output.status.code(),
            Some(1),
            "refused: {args:?}: {}",
            common::stderr(&output)
        );
        let text = common::stderr(&output);
        assert!(
            text.contains("--url") && text.contains("-- <command>"),
            "the usage names both shapes: {text}"
        );
    }
}

// Verifies: gh #418 Phase F - `remove` exits 0 and the entry is gone; asking
// the wrong scope exits 1 with the flag that would reach the right one (pi's
// hint).
#[test]
fn remove_reports_the_other_scope_and_exits_one() {
    let sandbox = sandbox("mcp-remove-scope");
    let added = mcp(&sandbox, &["add", "echo", "--", "true"]);
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));

    let wrong = mcp(&sandbox, &["remove", "echo", "--local"]);
    assert_eq!(
        wrong.status.code(),
        Some(1),
        "the wrong scope fails: {}",
        common::stdout(&wrong)
    );
    let text = common::stderr(&wrong);
    assert!(
        text.contains("omit --local"),
        "the hint names the flag that would work: {text}"
    );

    let right = mcp(&sandbox, &["remove", "echo"]);
    assert_eq!(right.status.code(), Some(0), "{}", common::stderr(&right));
    let config = user_config(&sandbox.home);
    assert!(
        config["mcpServers"].get("echo").is_none(),
        "the entry is gone: {config}"
    );
}

// Verifies: gh #582 - **a failing `mcp` invocation says why.** The row that opened this
// issue failed on Windows with `Some(1)` and an empty stderr, and that message cannot
// distinguish "the child never started" from "a deadline expired" — so every fire was a
// blind re-run. This row drives the failure path deliberately (a command that cannot
// resolve) and asserts the diagnostic carries the child-side error, not just the code.
//
// It is a test of the *diagnostic*, not of the product: the same string is what a red CI
// run will now show, which is the durable half of the fix.
#[test]
fn a_failing_list_names_the_cause_not_just_the_exit_code() {
    let sandbox = sandbox("mcp-list-diagnosable");
    let added = mcp(
        &sandbox,
        &["add", "ghost", "--", "definitely-not-a-real-program-582"],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    let started = std::time::Instant::now();
    let output = mcp(&sandbox, &["list"]);
    let message = diagnostics("a server that cannot start", &output, started.elapsed());
    assert_eq!(output.status.code(), Some(1), "{message}");
    // The cause, as the product words it: the spawn error names the program.
    assert!(
        message.contains("did not start") && message.contains("definitely-not-a-real-program-582"),
        "the message carries the spawn error, not just a code: {message}"
    );
    // And the shape of the report is in it too, so the reader can see the state.
    assert!(
        message.contains("ghost: failed"),
        "the report's own state line is in the message: {message}"
    );
    // An empty stderr is explained rather than left to look like silence.
    assert!(
        message.contains("reports on stdout"),
        "a reader is told why stderr is empty: {message}"
    );
}

// Verifies: gh #418 Phase F - `list` connects and reports a tool, exiting 0.
#[test]
fn list_reports_a_connected_server_and_exits_zero() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let sandbox = sandbox("mcp-list-ok");
    let added = mcp(&sandbox, &["add", "echo", "--", "python3", &fixture()]);
    assert_eq!(
        added.status.code(),
        Some(0),
        "{}",
        diagnostics("mcp add", &added, std::time::Duration::from_secs(0))
    );
    let started = std::time::Instant::now();
    let output = mcp(&sandbox, &["list"]);
    let elapsed = started.elapsed();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        diagnostics("a connected server exits 0", &output, elapsed)
    );
    let text = common::stdout(&output);
    assert!(
        text.contains("echo: connected, 1 tool"),
        "the row reports the state and count: {text}"
    );
    // The qualified name is `mcp__<server>__<tool>`: the server is named
    // `echo` here and the fixture's tool is `probe`.
    assert!(
        text.contains("mcp__echo__probe"),
        "the tool name is listed: {text}"
    );
}

// Verifies: gh #582 - **a slow but healthy server is not called dead.** This is the row
// that would have caught the red `main`: `list`'s budget was the 10-second *first-turn*
// window, so a child that needs 11 s to answer was reported `connecting`, exited 1, and
// stayed that way on every re-run.
//
// Why it reproduces CI's failure rather than approximating it: the failing job's own
// timing says the handshake did not finish inside 10 s (`FAIL 10.561s`, while a whole
// turn using the same fixture `PASS 7.542s` on the same runner). The fixture's
// `LCA_PROBE_DELAY` makes exactly that shape deterministic at any speed — the delay is
// the *child's*, not the machine's, so the row asserts the same thing on an idle box.
//
// The delay is one second past the old budget and the row asserts the outcome, not the
// wall clock: 11 s is not a performance claim, it is "longer than the number that used to
// be here". A future budget smaller than the handshake window fails this row again.
#[test]
fn a_slow_but_healthy_server_is_not_called_dead() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let sandbox = sandbox("mcp-list-slow-healthy");
    let added = mcp(
        &sandbox,
        &[
            "add",
            "slowpoke",
            "--env",
            "LCA_PROBE_DELAY=11",
            "--",
            "python3",
            &fixture(),
        ],
    );
    assert_eq!(
        added.status.code(),
        Some(0),
        "{}",
        diagnostics("mcp add", &added, std::time::Duration::from_secs(0))
    );
    let started = std::time::Instant::now();
    let output = mcp(&sandbox, &["list"]);
    let message = diagnostics("an 11 s handshake", &output, started.elapsed());
    assert_eq!(
        output.status.code(),
        Some(0),
        "a server that answers eventually is connected, not failed: {message}"
    );
    assert!(
        common::stdout(&output).contains("slowpoke: connected, 1 tool"),
        "and the report says so: {message}"
    );
}

// Verifies: gh #482 facts
#[test]
fn list_exits_one_when_a_server_cannot_connect() {
    let sandbox = sandbox("mcp-list-fail");
    let added = mcp(
        &sandbox,
        &["add", "broken", "--", "definitely-not-a-real-program-f"],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    let output = mcp(&sandbox, &["list"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "a failing server exits 1: {}",
        common::stdout(&output)
    );
    let text = common::stdout(&output);
    assert!(text.contains("broken: failed"), "{text}");
}

// Verifies: gh #585 - `lca mcp list` reports whether a server offers resources,
// and it reports the **connection's** answer, not a constant.
//
// The defect: `cli.rs::transport_of` returned `(description, offers_resources)` and
// both arms hard-coded `false`. It read a config entry, so it could not know - and
// the surface a script reads said "no resources" about every server, forever.
// `pi 1.3.0` prints `offers resources` for this same fixture, so the two agents
// disagreed about a fact neither of them was guessing at.
//
// One row asserts **both renderings from one report**, because the two drifting
// apart (text true, JSON false) is the failure mode a pair of separate rows would
// leave open. Three servers in one invocation, so the row also pins that the flag is
// per-server rather than a report-wide mood:
//
//   * `echo`  - advertises `capabilities.resources` (offers)
//   * `probe` - advertises only tools (does not)
//   * `ghost` - never connects (not asked)
//
// The ghost case is the one that needs the docs sentence: `false` there means "no
// connection, no claim", never "we asked and it said no".
#[test]
fn list_reports_offers_resources_from_the_connection() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let sandbox = sandbox("mcp-list-resources");
    for (name, command) in [
        ("echo", fixture_named("echo-mcp-server.py")),
        ("probe", fixture_named("spawn-probe-mcp-server.py")),
    ] {
        let added = mcp(&sandbox, &["add", name, "--", "python3", &command]);
        assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    }
    mcp(
        &sandbox,
        &["add", "ghost", "--", "definitely-not-a-real-program-585"],
    );

    let started = std::time::Instant::now();
    let text_output = mcp(&sandbox, &["list"]);
    let text = common::stdout(&text_output);
    let message = diagnostics("mcp list", &text_output, started.elapsed());
    assert_eq!(
        text_output.status.code(),
        Some(1),
        "the unconnectable server still decides the exit code: {message}"
    );

    // The text form: `echo` says it offers resources, and its `false` neighbours do
    // not pretend otherwise. Each check reads the lines that belong to one row, so a
    // flag printed anywhere in the report cannot make the assertion pass.
    let row_lines = |name: &str| -> String {
        let mut inside = false;
        let mut taken = String::new();
        for line in text.lines() {
            // A header is `<server>: <state> (<exposure>, <scope>)`; its indented
            // continuation lines belong to it.
            if !line.starts_with(' ') && line.ends_with(')') {
                inside = line.starts_with(&format!("{name}: "));
            }
            if inside {
                taken.push_str(line);
                taken.push('\n');
            }
        }
        taken
    };
    assert!(
        text.contains("echo: connected") && text.contains("  offers resources"),
        "a connected server that advertises resources says so: {message}"
    );
    assert!(
        row_lines("echo").contains("  offers resources"),
        "the flag is inside the echo row: {message}"
    );
    assert!(
        !row_lines("probe").contains("offers resources"),
        "a server that advertises only tools does not claim resources: {message}"
    );
    assert!(
        !row_lines("ghost").contains("offers resources"),
        "a server that never connected claims nothing: {message}"
    );

    // The JSON form: the same facts, from the same value. A script reads this.
    let json_output = mcp(&sandbox, &["list", "--json"]);
    let report: serde_json::Value =
        serde_json::from_str(&common::stdout(&json_output)).expect("the output is JSON");
    let by_name = |name: &str| {
        report["servers"]
            .as_array()
            .expect("servers is an array")
            .iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("{name} is in the report: {report}"))
    };
    assert_eq!(by_name("echo")["resources"], true, "{report}");
    assert_eq!(by_name("probe")["resources"], false, "{report}");
    // Not connected, so not asked: `false` here is "no connection, no claim".
    assert_eq!(by_name("ghost")["resources"], false, "{report}");
    // The field is always present, so a `--json` consumer sees one shape.
    for row in report["servers"].as_array().expect("servers is an array") {
        assert!(
            row["resources"].is_boolean(),
            "`resources` is a bool on every row, never absent: {row}"
        );
    }
}

// Verifies: gh #418 Phase F - `list --json` is machine-readable and carries
// the same facts, including the error, so a script needs no screen-scraping.
#[test]
fn list_json_carries_state_tools_and_errors() {
    let sandbox = sandbox("mcp-list-json");
    mcp(
        &sandbox,
        &["add", "broken", "--", "definitely-not-a-real-program-f"],
    );
    let output = mcp(&sandbox, &["list", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "the JSON report keeps the exit code: {}",
        common::stdout(&output)
    );
    let report: serde_json::Value =
        serde_json::from_str(&common::stdout(&output)).expect("the output is JSON");
    assert_eq!(report["servers"][0]["name"], "broken", "{report}");
    assert_eq!(report["servers"][0]["state"], "failed", "{report}");
    assert!(
        report["servers"][0]["error"].is_string(),
        "the failure carries its cause: {report}"
    );
    assert_eq!(report["servers"][0]["scope"], "user", "{report}");
}

// Verifies: gh #418 Phase F, design decision 4 - the client secret never
// appears in the command's output, and it is not written to `mcp.json`
// either: it goes to the extension's credential namespace.
#[test]
fn add_never_echoes_or_files_the_oauth_client_secret() {
    let sandbox = sandbox("mcp-add-secret");
    let secret = "SUPERSECRET-do-not-print-9f3a";
    let output = mcp(
        &sandbox,
        &[
            "add",
            "remote",
            "--url",
            "https://example.invalid/mcp",
            "--oauth-client-id",
            "cid",
            "--oauth-client-secret",
            secret,
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", common::stderr(&output));
    let combined = common::stdout(&output) + &common::stderr(&output);
    assert!(
        !combined.contains(secret),
        "the secret never echoes back: {combined}"
    );
    let config = std::fs::read_to_string(sandbox.home.join(".lca/mcp.json")).expect("mcp.json");
    assert!(
        !config.contains(secret),
        "the secret is not in mcp.json (a config file gets copied and committed): {config}"
    );
    // It did go somewhere: the extension's credential namespace.
    let credentials =
        std::fs::read_to_string(sandbox.home.join(".lca/credentials/mcp.json")).unwrap_or_default();
    assert!(
        credentials.contains(secret),
        "the secret lands in the credential namespace: {credentials}"
    );
}

// Verifies: gh #418 Phase F - `logout` clears the stored credentials and exits
// 0; a server that never signed in says so and still exits 0 (pi's rule).
#[test]
fn logout_clears_credentials_and_exits_zero() {
    let sandbox = sandbox("mcp-logout");
    let added = mcp(
        &sandbox,
        &["add", "remote", "--url", "https://example.invalid/mcp"],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));

    let never = mcp(&sandbox, &["logout", "remote"]);
    assert_eq!(
        never.status.code(),
        Some(0),
        "no stored credentials is not a failure: {}",
        common::stderr(&never)
    );
    assert!(
        common::stdout(&never).contains("No stored credentials"),
        "{}",
        common::stdout(&never)
    );
}

// Verifies: gh #418 Phase F - the verbs work when the session's MCP is
// disabled. Management is how a user *fixes* a disabled setup, so `--no-mcp`
// and the enablement record must not gate it (design decision 2).
#[test]
fn the_verbs_ignore_the_enablement_record() {
    let sandbox = sandbox("mcp-disabled-verbs");
    sandbox.approve_loopback_net(serde_json::json!({
        "extensions": { "mcp": false },
    }));
    // `true` is not a portable executable (macOS has no such binary, and the
    // failure there was a silently empty report). The row is about enablement,
    // not spawning, so it uses the fixture and asserts only that the
    // *configured* server is listed.
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let added = mcp(&sandbox, &["add", "echo", "--", "python3", &fixture()]);
    assert_eq!(
        added.status.code(),
        Some(0),
        "add works with MCP disabled: {}",
        common::stderr(&added)
    );
    let listed = mcp(&sandbox, &["list"]);
    let text = common::stdout(&listed) + &common::stderr(&listed);
    assert!(
        text.contains("echo"),
        "list shows the configured server with MCP disabled: {text}"
    );
}

// Verifies: gh #418 Phase F - `logout` on a stdio server is a clear error, not
// a crash or a silent success.
#[test]
fn logout_refuses_a_stdio_server_with_a_named_reason() {
    let sandbox = sandbox("mcp-logout-stdio");
    let added = mcp(&sandbox, &["add", "echo", "--", "true"]);
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    let output = mcp(&sandbox, &["logout", "echo"]);
    assert_eq!(output.status.code(), Some(1), "{}", common::stdout(&output));
    assert!(
        common::stderr(&output).contains("stdio"),
        "the reason names the transport: {}",
        common::stderr(&output)
    );
}

// Verifies: gh #418 Phase F - the `login` journey against a two-host mock IdP
// (the Phase D harness shape): an MCP server whose 401 names a
// `resource_metadata` document on an *identity-provider* host signs in, and the
// command reports the tool count afterwards.
// Unix-only: the row stands in for a desktop browser with an `xdg-open`
// shim and a loopback callback. Windows launches through a different path
// (no `xdg-open`), so the row would wait out its own timeout there rather
// than test anything.
#[cfg(unix)]
#[test]
fn login_signs_in_against_an_identity_provider_on_another_host() {
    // The MCP host 401s with a challenge pointing at the IdP, and the IdP
    // serves RFC 9728 + RFC 8414 + registration + token on its own host.
    let idp = common::oauth_idp_host();
    let metadata_url = format!("{}/.well-known/oauth-protected-resource", idp.base);
    // The 401's challenge is the hint discovery follows (the RFC 9728
    // pointer to a host that is *not* the MCP server's).
    let challenge = format!(r#"Bearer resource_metadata="{metadata_url}", scope="resources:read""#);
    let _ = common::CHALLENGE.set(challenge);
    let mcp = common::scripted_host("127.0.0.1", move |_path| {
        (
            401,
            r#"{"jsonrpc":"2.0","id":0,"error":{"code":-32001,"message":"unauthorized"}}"#
                .to_string(),
        )
    });
    let sandbox = sandbox("mcp-login-two-host");
    common::write_oauth_mcp_config(&sandbox.home, &format!("{}/mcp", mcp.base), &idp.base);
    sandbox.approve_loopback_net(serde_json::json!({}));

    // A browser that records the authorize URL and answers the callback the
    // way a desktop would: the CLI publishes the URL and waits on the
    // loopback, so the test has to be the browser.
    let browser = sandbox.root.join("bin");
    std::fs::create_dir_all(&browser).expect("mkdir");
    // The launcher name is platform-specific: `xdg-open` on Linux, `open` on
    // macOS (`lca_tools::url_launchers`). Both are written, so this row is a
    // real browser on either.
    let shim = "#!/bin/bash\npython3 - \"$1\" <<'PY'\nimport sys, urllib.parse, urllib.request\nurl = sys.argv[1]\nq = urllib.parse.parse_qs(urllib.parse.urlparse(url).query)\nredirect = q[\"redirect_uri\"][0]\nstate = q[\"state\"][0]\nurllib.request.urlopen(redirect + \"?\" + urllib.parse.urlencode({\"code\": \"cli-code\", \"state\": state}), timeout=20).read()\nPY\n";
    for name in ["xdg-open", "open"] {
        let script = browser.join(name);
        std::fs::write(&script, shim).expect("write browser shim");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
        }
    }

    let path_env = format!(
        "{}:{}",
        browser.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = sandbox.run_env(
        None,
        &["mcp", "login", "remote", "--timeout", "30"],
        &[("PATH", path_env.as_str())],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "the cross-host sign-in completes: stdout={} stderr={}",
        common::stdout(&output),
        common::stderr(&output)
    );
    // The IdP host was actually reached, in order. The configured metadata
    // document is discovered first (step 1), so the row never reaches the
    // RFC 9728 pointer or the origin fallback - the same path on every OS
    // (gh #467: it used to depend on which step won, which diverged by
    // platform). The `oauth-protected-resource` document is therefore *not*
    // fetched here; the challenge is still captured, and `oauth_multihost`
    // covers the pointer step.
    let seen = idp.paths.lock().expect("paths").clone();
    for needle in ["oauth-authorization-server", "/register", "/token"] {
        assert!(
            seen.iter().any(|path| path.contains(needle)),
            "{needle} ran on the IdP host: {seen:?}"
        );
    }
    assert!(
        !seen
            .iter()
            .any(|path| path.contains("oauth-protected-resource")),
        "the configured document wins, so the RFC 9728 pointer is not followed: {seen:?}"
    );
    // The token is stored, so a later session picks it up.
    let credentials =
        std::fs::read_to_string(sandbox.home.join(".lca/credentials/mcp.json")).unwrap_or_default();
    assert!(
        credentials.contains("cli-access"),
        "the access token is stored: {credentials}"
    );
}

// Verifies: gh #418 Phase F - a file-only or credential-only verb never
// spawns the server it is editing. The first version of `remove` opened a manager (which connects),
// so deleting a server *started* it: the spawn-probe marker appeared, and on a
// piped stdout the orphaned child could take the process down with SIGPIPE.
#[test]
fn removing_a_server_never_spawns_it() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let sandbox = sandbox("mcp-remove-no-spawn");
    let marker = sandbox.root.join("spawns.txt");
    let marker_env = marker.to_str().expect("utf8").to_string();
    // The fixture writes the marker as its first statement, so its presence
    // proves a spawn happened.
    let added = sandbox.run_env(
        None,
        &["mcp", "add", "echo", "--", "python3", &fixture()],
        &[("LCA_SPAWN_MARKER", marker_env.as_str())],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap_or_default(),
        "",
        "`add` writes config and starts nothing"
    );
    let removed = sandbox.run_env(
        None,
        &["mcp", "remove", "echo"],
        &[("LCA_SPAWN_MARKER", marker_env.as_str())],
    );
    assert_eq!(
        removed.status.code(),
        Some(0),
        "{}",
        common::stderr(&removed)
    );
    // A background connect would land the marker *after* `remove` exits, so
    // give a stray worker a moment before asserting: a guard that can only
    // fail on a slow machine is not a guard.
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap_or_default(),
        "",
        "`remove` never spawns the server it is deleting"
    );

    // `logout` is the same class: it clears a credential, so it needs the
    // store and nothing else (gh #418 Phase F).
    let added = sandbox.run_env(
        None,
        &["mcp", "add", "echo", "--", "python3", &fixture()],
        &[("LCA_SPAWN_MARKER", marker_env.as_str())],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    let logged_out = sandbox.run_env(
        None,
        &["mcp", "logout", "echo"],
        &[("LCA_SPAWN_MARKER", marker_env.as_str())],
    );
    // A stdio server has no credentials, so the verb refuses (exit 1) — but
    // it must refuse *without* spawning it.
    assert_eq!(
        logged_out.status.code(),
        Some(1),
        "{}",
        common::stdout(&logged_out)
    );
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap_or_default(),
        "",
        "`logout` never spawns the server whose credentials it clears"
    );
}

// Verifies: gh #418 Phase F - an empty credential file means "nothing stored
// yet", not corruption. macOS CI produced exactly this during a `login` (a
// store created but not yet written), and the old reader turned it into a
// permanent "credential store corrupt" error that made every later sign-in
// fail until the file was deleted by hand.
#[test]
fn an_empty_credential_file_reads_as_no_credentials() {
    let sandbox = sandbox("mcp-empty-credentials");
    let credentials = sandbox.home.join(".lca/credentials");
    std::fs::create_dir_all(&credentials).expect("mkdir");
    std::fs::write(credentials.join("mcp.json"), "").expect("write empty store");
    let added = mcp(
        &sandbox,
        &["add", "remote", "--url", "https://example.invalid/mcp"],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    // `logout` reads the store before clearing it: with the old reader this
    // failed with "credential store corrupt".
    let output = mcp(&sandbox, &["logout", "remote"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "an empty store is nothing stored, not corruption: {}",
        common::stderr(&output)
    );
    assert!(
        common::stdout(&output).contains("No stored credentials"),
        "{}",
        common::stdout(&output)
    );
}

// Verifies: gh #418 Phase F fix-up - `remove` on a server that exists in
// **neither** scope is a named refusal, exit 1, claiming nothing. The first
// version read "no `elsewhere`" as "removed", so a remove that removed nothing
// printed `Removed …` and exited 0.
#[test]
fn removing_a_missing_server_claims_nothing_and_exits_one() {
    let sandbox = sandbox("mcp-remove-missing");
    let output = mcp(&sandbox, &["remove", "ghost"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "a remove that removed nothing must fail: stdout={} stderr={}",
        common::stdout(&output),
        common::stderr(&output)
    );
    let combined = common::stdout(&output) + &common::stderr(&output);
    assert!(
        !combined.contains("Removed"),
        "nothing was removed, so nothing may claim it was: {combined}"
    );
    assert!(
        combined.contains("ghost"),
        "the refusal names the server: {combined}"
    );
    // The copy tells the user what to do (the jargon purge: an error says the
    // next action, not the subsystem's internal name).
    assert!(
        combined.contains("lca mcp list"),
        "the refusal names the command that shows what exists: {combined}"
    );
    // Neither file was created by a refused remove.
    assert!(!sandbox.home.join(".lca/mcp.json").is_file());
    assert!(!sandbox.project().join(".lca/mcp.json").is_file());
}

// Verifies: gh #418 Phase F fix-up - the `--local`-shaped scopes each refuse a
// missing server the same way (the user-scope case above, the project scope
// here), so neither direction can regress alone.
#[test]
fn removing_a_missing_server_with_local_also_exits_one() {
    let sandbox = sandbox("mcp-remove-missing-local");
    let output = mcp(&sandbox, &["remove", "ghost", "--local"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "stdout={} stderr={}",
        common::stdout(&output),
        common::stderr(&output)
    );
    let combined = common::stdout(&output) + &common::stderr(&output);
    assert!(!combined.contains("Removed"), "{combined}");
    assert!(combined.contains("ghost"), "{combined}");
}

// Verifies: gh #418 Phase F fix-up - the §3.3 cross-scope case: absent from the
// target scope but present in the other one, so the refusal names that scope
// and the flag that would reach it, exit 1, and removes nothing.
#[test]
fn removing_a_server_that_lives_only_in_the_other_scope_hints_and_exits_one() {
    // Both up front, and qualified: the first binding shadows the `sandbox`
    // function for the rest of the scope.
    let sandbox = common::sandbox("mcp-remove-only-elsewhere");
    let mirror_box = common::sandbox("mcp-remove-only-elsewhere-mirror");
    // The entry lives in the PROJECT file, so a user-scope remove must point
    // at `--local`.
    let added = mcp(&sandbox, &["add", "local-only", "--local", "--", "true"]);
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    let project_file = sandbox.project().join(".lca/mcp.json");
    let before = std::fs::read_to_string(&project_file).expect("read");

    let output = mcp(&sandbox, &["remove", "local-only"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "the entry is in the other scope: stdout={} stderr={}",
        common::stdout(&output),
        common::stderr(&output)
    );
    let text = common::stderr(&output);
    assert!(
        text.contains("use --local"),
        "the hint names the flag that would work: {text}"
    );
    assert!(
        !common::stdout(&output).contains("Removed"),
        "nothing was removed: {}",
        common::stdout(&output)
    );
    assert_eq!(
        std::fs::read_to_string(&project_file).expect("read"),
        before,
        "the other scope's file is untouched"
    );

    // And the mirror: a project-scope remove of a user-scope entry says
    // `omit --local`.
    let added = mcp(&mirror_box, &["add", "user-only", "--", "true"]);
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    let user_file = mirror_box.home.join(".lca/mcp.json");
    let before = std::fs::read_to_string(&user_file).expect("read");
    let output = mcp(&mirror_box, &["remove", "user-only", "--local"]);
    assert_eq!(output.status.code(), Some(1), "{}", common::stdout(&output));
    assert!(
        common::stderr(&output).contains("omit --local"),
        "{}",
        common::stderr(&output)
    );
    assert_eq!(
        std::fs::read_to_string(&user_file).expect("read"),
        before,
        "the user file is untouched"
    );
}

/// A fixture that lists exactly one tool, with the server's own spelling
/// (`probe`), so a per-tool exposure rule has something to match.
fn probe_fixture() -> String {
    fixture_named("spawn-probe-mcp-server.py")
}

// Verifies: gh #586 - the `[exposure]` annotation prints the tool's
// **effective** exposure, taken from the connection.
//
// The defect: `print_list` looked a *qualified* name (`mcp__probe__probe`) up in
// `tool_exposure`, which is keyed by the **config rule** name (`probe`), so the
// lookup was `None` forever and the annotation never printed - a fact `--json`
// carried and the text form silently dropped. `pi 1.3.0` prints
// `tools: probe [deferred]` for this same config.
//
// The check is per line: the annotation has to sit in the `tools:` line of that
// server's row, not anywhere in the report.
#[test]
fn a_per_tool_override_prints_its_effective_exposure() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let sandbox = sandbox("mcp-list-annotation");
    let added = mcp(
        &sandbox,
        &["add", "probe", "--", "python3", &probe_fixture()],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    // The rule names the server's own tool, the way `mcp.json` carries it.
    let config_path = sandbox.home.join(".lca/mcp.json");
    let mut config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config_path).expect("read")).expect("json");
    config["mcpServers"]["probe"]["toolExposure"] = serde_json::json!({"probe": "deferred"});
    std::fs::write(
        &config_path,
        serde_json::to_vec_pretty(&config).expect("serialize"),
    )
    .expect("rewrite");

    let started = std::time::Instant::now();
    let output = mcp(&sandbox, &["list"]);
    let message = diagnostics("mcp list", &output, started.elapsed());
    let text = common::stdout(&output);
    let tools_line = text
        .lines()
        .find(|line| line.trim_start().starts_with("tools: "))
        .unwrap_or_else(|| panic!("the row lists its tools: {message}"));
    assert!(
        tools_line.contains("[deferred]"),
        "the effective exposure is annotated on the tool: {message}"
    );
    assert!(
        tools_line.contains("mcp__probe__probe"),
        "and on the name the model calls: {message}"
    );
    // The JSON keeps pi's meaning: overrides keyed by the server's own name.
    let json_output = mcp(&sandbox, &["list", "--json"]);
    let report: serde_json::Value =
        serde_json::from_str(&common::stdout(&json_output)).expect("the output is JSON");
    assert_eq!(
        report["servers"][0]["tool_exposure"]["probe"], "deferred",
        "`tool_exposure` is still keyed by the server's spelling: {report}"
    );
}

// Verifies: gh #586 - a server default exposure prints **no** annotation, which
// is pi's rule (an inherited value is not an override).
#[test]
fn a_server_default_prints_no_annotation() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let sandbox = sandbox("mcp-list-no-annotation");
    let added = mcp(
        &sandbox,
        &["add", "probe", "--", "python3", &probe_fixture()],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    let started = std::time::Instant::now();
    let output = mcp(&sandbox, &["list"]);
    let text = common::stdout(&output);
    let tools_line = text
        .lines()
        .find(|line| line.trim_start().starts_with("tools: "))
        .unwrap_or_else(|| panic!("the row lists its tools: {text}"));
    assert!(
        !tools_line.contains('['),
        "an inherited exposure is not an override and prints nothing: {}",
        diagnostics("mcp list", &output, started.elapsed())
    );
}

// Verifies: gh #586 - a `hidden` server reports the tools its **listing**
// carried, not the ones that survived registration.
//
// The defect: `status.tools` counted `live.specs()`, and qualification drops
// `hidden` tools, so a hidden server read `connected, 0 tools` while `pi` read
// `connected, 1 tool` - the same word meaning two different numbers in two
// surfaces. A hidden tool is not offered to the model; it still exists.
#[test]
fn a_hidden_server_reports_its_listed_tool_count() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let sandbox = sandbox("mcp-list-hidden");
    let added = mcp(
        &sandbox,
        &["add", "quiet", "--", "python3", &echo_fixture()],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    let config_path = sandbox.home.join(".lca/mcp.json");
    let mut config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config_path).expect("read")).expect("json");
    config["mcpServers"]["quiet"]["exposure"] = serde_json::json!("hidden");
    std::fs::write(
        &config_path,
        serde_json::to_vec_pretty(&config).expect("serialize"),
    )
    .expect("rewrite");

    let started = std::time::Instant::now();
    let output = mcp(&sandbox, &["list"]);
    let message = diagnostics("mcp list", &output, started.elapsed());
    let text = common::stdout(&output);
    assert!(
        text.contains("quiet: connected, 1 tool"),
        "a hidden server's listing still counts: {message}"
    );
    // The row lists the tool, and - like pi - prints no annotation: a hidden
    // *server* makes every tool hidden, and the annotation marks an **override**
    // against the server's own exposure, so an inherited value says nothing.
    // Measured against `pi 1.3.0`, same config: `tools: echo` with no bracket.
    let tools_line = text
        .lines()
        .find(|line| line.trim_start().starts_with("tools: "))
        .unwrap_or_else(|| panic!("the hidden row lists its tool: {message}"));
    assert!(
        tools_line.contains("mcp__quiet__echo"),
        "the hidden row names its tool: {message}"
    );
    assert!(
        !tools_line.contains('['),
        "a server-wide hidden exposure is not an override, so nothing is annotated: {message}"
    );
    let json_output = mcp(&sandbox, &["list", "--json"]);
    let report: serde_json::Value =
        serde_json::from_str(&common::stdout(&json_output)).expect("the output is JSON");
    assert_eq!(
        report["servers"][0]["tools"]
            .as_array()
            .expect("tools is an array")
            .len(),
        1,
        "the JSON carries the listed tool too: {report}"
    );
}

fn echo_fixture() -> String {
    fixture_named("echo-mcp-server.py")
}

// Verifies: gh #734 - `lca mcp list` prints each connection note under tools:
// and carries it in --json, while an empty notes list stays out of the JSON.
#[test]
fn a_cut_tool_list_shows_its_note_in_mcp_list() {
    let server = lca_testkit::LoopbackServer::start(|request| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        match method {
            "initialize" => lca_testkit::LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "cut", "version": "1"},
                },
            })),
            "notifications/initialized" => {
                lca_testkit::LoopbackResponse::new(202, "text/plain", "")
            }
            "tools/list" => lca_testkit::LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "tools": [{"name": "t1", "description": "", "inputSchema": {"type": "object"}}],
                    "nextCursor": "same",
                },
            })),
            _ => lca_testkit::LoopbackResponse::new(202, "text/plain", ""),
        }
    });
    let cut_box = sandbox("mcp-list-cut-note");
    let added = mcp(
        &cut_box,
        &["add", "cut", "--url", &format!("{}/mcp", server.url())],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    let started = std::time::Instant::now();
    let output = mcp(&cut_box, &["list"]);
    let text = common::stdout(&output);
    let message = diagnostics("mcp list", &output, started.elapsed());
    let note_line = text
        .lines()
        .find(|line| line.trim() == "list cut short: the server repeated a page marker");
    assert!(
        note_line.is_some(),
        "the note is printed under the tools row: {message}"
    );
    let json_output = mcp(&cut_box, &["list", "--json"]);
    let report: serde_json::Value =
        serde_json::from_str(&common::stdout(&json_output)).expect("the output is JSON");
    assert_eq!(
        report["servers"][0]["notes"][0], "list cut short: the server repeated a page marker",
        "{report}"
    );

    // A normal server prints no note and omits the JSON field.
    let quiet_box = sandbox("mcp-list-no-note");
    let added = mcp(
        &quiet_box,
        &["add", "probe", "--", "python3", &probe_fixture()],
    );
    assert_eq!(added.status.code(), Some(0), "{}", common::stderr(&added));
    if python3_available() {
        let json_output = mcp(&quiet_box, &["list", "--json"]);
        let report: serde_json::Value =
            serde_json::from_str(&common::stdout(&json_output)).expect("the output is JSON");
        assert!(
            report["servers"][0].get("notes").is_none(),
            "an empty notes list is left out of JSON: {report}"
        );
    }
}
