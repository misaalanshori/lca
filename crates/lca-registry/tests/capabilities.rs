//! The capability vocabulary (gh #307): `consent_lines` must handle
//! EXACTLY the names the manifest schema declares, so a capability added
//! to the normative source without a consent arm fails here — at the
//! vocabulary's growth point — instead of at a user's install.
//!
//! Split from `registry.rs` for the workspace file ceiling (gate 11).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

/// The normative capability vocabulary: the `capabilities` property names
/// in the manifest schema (per the SRDD, the schema is the manifest's
/// source of truth). Reading it in a test keeps every mirror honest at the
/// vocabulary's growth point.
fn schema_capability_names() -> Vec<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas/extension-manifest.schema.json");
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read schema"))
            .expect("schema parses");
    let mut names: Vec<String> = schema["properties"]["capabilities"]["properties"]
        .as_object()
        .expect("capabilities properties")
        .keys()
        .cloned()
        .collect();
    names.sort();
    names
}

/// A minimal manifest declaring exactly `capability` with a reason.
fn manifest_declaring(capability: &str) -> String {
    match capability {
        "fs" => "[capabilities.fs]\nsrc = \"read\"\n".to_string(),
        "net" => "[capabilities.net]\nhosts = [\"api.example.com\"]\n".to_string(),
        "net-local" | "pty" | "ui" | "credentials" | "oauth" => {
            format!("[capabilities.{capability}]\n")
        }
        "tool-renderer" => "[capabilities.tool-renderer]\ntools = [\"conformance\"]\nreason = \"Draws the probe's card.\"\n".to_string(),
        "autocomplete.trigger" => "[capabilities.\"autocomplete.trigger\"]\nreason = \"a reason long enough to parse\"\n".to_string(),
        other => format!("[capabilities.{other}]\nreason = \"a reason\"\n"),
    }
}

// Verifies: gh #307 (the drift class) - `consent_lines` must handle
// EXACTLY the schema's capability vocabulary. The schema is the normative
// manifest source, so a capability added there without a consent arm turns
// this red at the vocabulary's growth point instead of at a user's install.
#[test]
fn every_schema_capability_has_a_consent_line() {
    let names = schema_capability_names();
    assert!(
        names.len() >= 10,
        "the vocabulary should not shrink silently: {names:?}"
    );
    for name in &names {
        let manifest = format!(
            "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.6\"\nworlds = [\"tool\"]\ndescription = \"x\"\n\n{}",
            manifest_declaring(name)
        );
        let lines = lca_registry::consent_lines(&manifest).unwrap_or_else(|err| {
            panic!("schema capability `{name}` must have a consent line: {err}")
        });
        assert!(
            !lines.is_empty() && lines.iter().all(|line| !line.is_empty()),
            "`{name}` produces a non-empty consent sentence: {lines:?}"
        );
    }
}

// Verifies: gh #307 - the mirror holds the other way too: a capability the
// schema does NOT declare is still refused, so the wildcard arm stays.
#[test]
fn a_capability_outside_the_schema_vocabulary_is_still_refused() {
    let err = lca_registry::consent_lines(
        "name = \"x\"\n[capabilities.not-a-real-capability]\nreason = \"r\"\n",
    )
    .expect_err("a non-schema capability is refused");
    assert!(
        err.to_string().contains("not-a-real-capability"),
        "the error names the capability: {err}"
    );
}

// Verifies: gh #307 AC1/AC2 - a `[capabilities.tools]` manifest produces
// the documented consent sentence instead of `unknown capability`.
#[test]
fn the_tools_capability_has_its_consent_sentence() {
    let manifest = r#"name = "tool-caller"
version = "1.0.0"
abi = "0.6"
worlds = ["tool"]
description = "x"

[capabilities.tools]
reason = "Chains a second opinion."
"#;
    let lines = lca_registry::consent_lines(manifest).expect("tools is a known capability");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        lines[0],
        "Chains a second opinion. This lets it list, activate, and call other tools in the session."
    );
}

// Verifies: gh #170 - the `env` consent line names every key, because an
// environment variable is often a secret and the list is the whole gate. A line
// that said "read some variables" would be a consent screen that says nothing,
// the same reasoning that refuses a wildcard grant.
#[test]
fn the_env_consent_line_names_every_key() {
    let manifest = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.6\"\nworlds = [\"tool\"]\ndescription = \"x\"\n\n[capabilities.env]\nkeys = [\"ZEBRA_KEY\", \"ALPHA_KEY\"]\nreason = \"Reads the keys its documentation names.\"\n";
    let lines = lca_registry::consent_lines(manifest).expect("a consent line exists");
    let env_line = lines
        .iter()
        .find(|line| line.contains("environment"))
        .expect("the env capability has a line");
    for key in ["ZEBRA_KEY", "ALPHA_KEY"] {
        assert!(
            env_line.contains(key),
            "the consent line must name `{key}`, since the names are what the user \
             is approving: {env_line}"
        );
    }
    // An empty grant is a declaration that grants nothing (the gh #302
    // `hosts = []` precedent), and must not claim otherwise.
    let empty = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.6\"\nworlds = [\"tool\"]\ndescription = \"x\"\n\n[capabilities.env]\nkeys = []\nreason = \"Nothing yet.\"\n";
    let lines = lca_registry::consent_lines(empty).expect("parses");
    assert!(
        lines
            .iter()
            .any(|line| line.contains("environment") && line.contains("none")),
        "an empty declaration grants nothing and says so: {lines:?}"
    );
}

/// Gh #363 / ADR-0049: the `serve-http` consent line must state the reach
/// honestly.
///
/// "On this machine" is not "private to LCA": any program on the machine can
/// connect to a loopback port, and a web page the user has open can POST to it.
/// A line that implied otherwise would be a consent screen that understates what
/// is being approved, which is worse than no line at all - the whole capability
/// model depends on people reading these.
#[test]
fn the_serve_http_consent_line_names_the_reach_and_leads_with_the_reason() {
    let manifest = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.6\"\nworlds = [\"serve-http\"]\ndescription = \"x\"\n\n[capabilities.serve-http]\nreason = \"Serves the browser mirror of this session.\"\n";
    let lines = lca_registry::consent_lines(manifest).expect("a consent line exists");
    let line = lines
        .iter()
        .find(|line| line.contains("web interface"))
        .unwrap_or_else(|| panic!("the serve-http capability has a line: {lines:?}"));
    // The reason leads, so the user reads what it is FOR before what it reaches.
    assert!(
        line.starts_with("Serves the browser mirror of this session."),
        "the reason must lead the line: {line}"
    );
    // The reach, in words a user can evaluate: not "local" but "on this
    // machine, reachable by any program on it".
    assert!(
        line.contains("on this machine") && line.contains("any program"),
        "the line must not imply the port is private to LCA: {line}"
    );
}

// Verifies: gh #645 phase 2 found it - a `net` grant with **no** hosts (gh #302's
// consent-first shape, which `webfetch` and the MCP mount ship) used to print
// "Connect to . HTTPS only." That is a sentence with no object: the user is being
// asked to approve a grant whose text they cannot evaluate. The empty list is
// exactly the case where the honest line is about the ask, and it must never read
// as though the install grants a host.
#[test]
fn the_net_consent_line_for_an_empty_host_list_names_the_ask_not_the_grant() {
    let manifest = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"tool\"]\ndescription = \"x\"\n\n[capabilities.net]\nhosts = []\n";
    let lines = lca_registry::consent_lines(manifest).expect("a consent line exists");
    let line = lines
        .iter()
        .find(|line| line.starts_with("Connect to"))
        .unwrap_or_else(|| panic!("the net capability has a line: {lines:?}"));
    assert!(
        line.contains("no host by default"),
        "the line says the install grants nothing: {line}"
    );
    assert!(
        line.contains("approval"),
        "and it says where a host comes from instead: {line}"
    );
    assert!(
        !line.contains("Connect to ."),
        "the empty list must not be rendered as an unnamed host: {line}"
    );
    // The named-host case is unchanged, so the fix is scoped to the empty list.
    let named = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"tool\"]\ndescription = \"x\"\n\n[capabilities.net]\nhosts = [\"api.example.com\", \"*.example-cdn.com\"]\n";
    let lines = lca_registry::consent_lines(named).expect("parses");
    assert!(
        lines.iter().any(|line| line
            == "Connect to api.example.com, and any subdomain of example-cdn.com. HTTPS only."),
        "the named pattern line is byte-identical to before: {lines:?}"
    );
}

/// Gh #135: the session-control capability is in the normative schema and has
/// a consent line that leads with the author's reason and names the authority
/// it grants. The generic guard above checks the line exists; this row pins
/// the capability's actual copy and schema entry.
#[test]
fn the_session_control_capability_is_in_the_schema_and_has_a_consent_line() {
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../schemas/extension-manifest.schema.json"),
        )
        .expect("read schema"),
    )
    .expect("schema parses");
    assert!(
        schema["properties"]["capabilities"]["properties"]
            .get("session-control")
            .is_some(),
        "session-control is a capability property in the manifest schema"
    );
    assert!(
        schema["$defs"].get("sessionControlCapability").is_some(),
        "and has its own $defs shape"
    );
    let manifest = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"command\", \"session-control\"]\ndescription = \"x\"\n\n[capabilities.session-control]\nreason = \"Drives the session from a browser mirror.\"\n";
    let lines = lca_registry::consent_lines(manifest).expect("session-control has a consent line");
    assert_eq!(
        lines,
        vec![
            "Drives the session from a browser mirror. This lets it submit prompts into your session, abort the running turn, switch sessions, and read the session's model and context usage."
                .to_string()
        ]
    );
}

/// Gh #194: the stream-guard capability is in the normative schema, is a flag
/// with a required reason, and has a consent line that leads with the author's
/// reason and names the live interception authority.
#[test]
fn the_stream_guard_capability_is_in_the_schema_and_has_a_consent_line() {
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../schemas/extension-manifest.schema.json"),
        )
        .expect("read schema"),
    )
    .expect("schema parses");
    assert!(
        schema["properties"]["capabilities"]["properties"]
            .get("stream-guard")
            .is_some(),
        "stream-guard is a capability property in the manifest schema"
    );
    assert!(
        schema["$defs"].get("streamGuardCapability").is_some(),
        "and has its own $defs shape"
    );
    assert!(
        schema["properties"]["worlds"]["items"]["enum"]
            .as_array()
            .expect("worlds enum")
            .iter()
            .any(|world| world.as_str() == Some("hooks-stream-guard")),
        "and the world is in the worlds enum"
    );
    let manifest = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"hooks-stream-guard\"]\ndescription = \"x\"\n\n[capabilities.stream-guard]\nreason = \"Inspects streaming replies and cancels a rule violation.\"\n";
    let lines = lca_registry::consent_lines(manifest).expect("stream-guard has a consent line");
    assert_eq!(
        lines,
        vec![
            "Inspects streaming replies and cancels a rule violation. This lets it inspect the live model stream and cancel it with a corrective reminder when one of its rules matches."
                .to_string()
        ]
    );
}

/// Gh #408: the autocomplete.trigger capability is in the normative schema, is
/// a flag with a required reason, and has a consent line that leads with the
/// author's reason and names what the guest can see and complete.
#[test]
fn the_autocomplete_trigger_capability_is_in_the_schema_and_has_a_consent_line() {
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../schemas/extension-manifest.schema.json"),
        )
        .expect("read schema"),
    )
    .expect("schema parses");
    assert!(
        schema["properties"]["capabilities"]["properties"]
            .get("autocomplete.trigger")
            .is_some(),
        "autocomplete.trigger is a capability property in the manifest schema"
    );
    assert!(
        schema["$defs"]
            .get("autocompleteTriggerCapability")
            .is_some(),
        "and has its own $defs shape"
    );
    let manifest = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"autocomplete-trigger\"]\ndescription = \"x\"\n\n[capabilities.\"autocomplete.trigger\"]\nreason = \"Completes issue tokens as you type.\"\n";
    let lines =
        lca_registry::consent_lines(manifest).expect("autocomplete.trigger has a consent line");
    assert_eq!(
        lines,
        vec![
            "Completes issue tokens as you type. This lets it complete suggestions in the prompt editor when you type one of its trigger prefixes, and read the text after that prefix."
                .to_string()
        ]
    );
}

/// Gh #5: an empty `[capabilities.fs]` table is a declared capability with no
/// fixed scopes, its consent line says paths arrive only by user attachment,
/// and the ad hoc path-grant consent line names the exact path, scope and mode.
#[test]
fn an_empty_fs_table_and_an_adhoc_path_grant_have_honest_consent_lines() {
    let manifest = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"tool\"]\ndescription = \"x\"\n\n[capabilities.fs]\n";
    let lines = lca_registry::consent_lines(manifest).expect("empty fs has a consent line");
    assert_eq!(
        lines,
        vec![
            "Files: no fixed scopes. It can only reach paths you attach to it yourself as ad hoc grants."
                .to_string()
        ]
    );
    let facts = lca_registry::authority(manifest).expect("authority");
    assert!(facts.contains("fs:declared"), "{facts:?}");

    let read_line = lca_registry::fs_path_grant_line(
        "session-query",
        "sessions",
        std::path::Path::new("/home/u/.lca/sessions"),
        "read",
    )
    .expect("read line");
    assert_eq!(
        read_line,
        "This lets session-query read `/home/u/.lca/sessions` through fs scope `sessions`."
    );
    let rw_line = lca_registry::fs_path_grant_line(
        "session-query",
        "sessions",
        std::path::Path::new("/home/u/.lca/sessions"),
        "read-write",
    )
    .expect("rw line");
    assert_eq!(
        rw_line,
        "This lets session-query read and write `/home/u/.lca/sessions` through fs scope `sessions`."
    );
    assert!(
        lca_registry::fs_path_grant_line(
            "session-query",
            "sessions",
            std::path::Path::new("/x"),
            "admin"
        )
        .is_err(),
        "an unknown mode is refused"
    );
}

/// Gh #168: the screen capability is in the normative schema, has its own
/// `$defs` shape with a required reason, emits one authority fact, and its
/// consent line names both reading the rendered screen and sending keys.
#[test]
fn the_screen_capability_is_in_the_schema_and_has_a_consent_line() {
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../schemas/extension-manifest.schema.json"),
        )
        .expect("read schema"),
    )
    .expect("schema parses");
    assert!(
        schema["properties"]["capabilities"]["properties"]
            .get("screen")
            .is_some(),
        "screen is a capability property in the manifest schema"
    );
    assert!(
        schema["$defs"].get("screenCapability").is_some(),
        "and has its own $defs shape"
    );
    let manifest = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"serve-http\"]\ndescription = \"x\"\n\n[capabilities.screen]\nreason = \"Mirrors the session screen in a browser.\"\n";
    let lines = lca_registry::consent_lines(manifest).expect("screen has a consent line");
    let line = lines
        .iter()
        .find(|line| line.contains("rendered session screen"))
        .unwrap_or_else(|| panic!("screen has a consent line: {lines:?}"));
    assert!(
        line.starts_with("Mirrors the session screen in a browser."),
        "the author's reason leads: {line}"
    );
    assert!(
        line.contains("read the rendered session screen")
            && line.contains("send keys")
            && line.contains("permission"),
        "the line states both powers and the prompt risk: {line}"
    );
    let facts = lca_registry::authority(manifest).expect("authority");
    assert!(
        facts.contains("capability:screen"),
        "the screen grant is one authority fact: {facts:?}"
    );
}

/// Gh #771: the browse capability is in the schema, the worlds enum carries
/// its opt-in world, its consent line leads with the author's reason and
/// states what a page may load, and it is one authority fact.
#[test]
fn the_browse_line_says_what_a_page_may_do() {
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../schemas/extension-manifest.schema.json"),
        )
        .expect("read schema"),
    )
    .expect("schema parses");
    assert!(
        schema["properties"]["capabilities"]["properties"]
            .get("browse")
            .is_some(),
        "browse is a capability property in the manifest schema"
    );
    assert!(
        schema["$defs"].get("browseCapability").is_some(),
        "and has its own $defs shape"
    );
    assert!(
        schema["properties"]["worlds"]["items"]["enum"]
            .as_array()
            .expect("worlds enum")
            .iter()
            .any(|world| world.as_str() == Some("browse")),
        "and the browse world is in the worlds enum"
    );
    let manifest = "name = \"p\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"tool-catalog\", \"browse\"]\ndescription = \"x\"\n\n[capabilities.browse]\nreason = \"Opens documentation pages for the model.\"\n";
    let lines = lca_registry::consent_lines(manifest).expect("browse has a consent line");
    assert_eq!(
        lines,
        vec![
            "Opens documentation pages for the model. It opens web pages you approve. A page you approve can load files from any other public website. HTTPS only, except on your own computer and network."
                .to_string()
        ]
    );
    let facts = lca_registry::authority(manifest).expect("authority");
    assert!(
        facts.contains("capability:browse"),
        "the browse grant is one authority fact: {facts:?}"
    );
}
