//! The consent surface (FR-DIST-7's comparison basis, FR-PERM-2's sentences):
//! the canonical grant hash, the consent lines a manifest earns, the update-widens
//! comparison, and the extension-name rule the install tree joins onto disk.
//!
//! Everything here is a *statement about a manifest*: none of it touches disk or
//! the network, which is why it reads as the consent contract on its own.

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};

use super::Error;

// ---------------------------------------------------------------------------
// The approved-grant hash (FR-DIST-7's comparison basis)
// ---------------------------------------------------------------------------

/// Canonical text for a TOML value: tables sorted by key at every depth,
/// so two manifests declaring the same grants in a different written
/// order hash the same, and any changed value hashes differently.
fn canonical(value: &toml::Value) -> String {
    match value {
        toml::Value::Table(table) => {
            let mut keys: Vec<&String> = table.keys().collect();
            keys.sort();
            let inner: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{key}={}", canonical(&table[key])))
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        toml::Value::Array(array) => {
            let inner: Vec<String> = array.iter().map(canonical).collect();
            format!("[{}]", inner.join(","))
        }
        other => other.to_string(),
    }
}

/// The extension's declared authority: every atomic fact its declarations
/// grant, as a sorted set (gh #631).
///
/// **The ordering is set inclusion, and it is the only ordering this crate
/// uses:** `new` widens `approved` when `new`'s fact set is not a subset of
/// `approved`'s. Two consequences fall out of that one rule rather than
/// needing their own: dropping a fact is a narrowing (never a prompt), and an
/// edit that emits no fact at all is cosmetic (never a prompt).
///
/// **A fact is one smallest thing a declaration grants.** `fs` emits `read`
/// for every scope and `write` only for `read-write`, so `read-write -> read`
/// loses a fact; `net`, `net-local` and `env` emit one fact per pattern, key
/// or address plus a `declared` fact for the table itself, because
/// `hosts = []` is a real declaration (the shape an extension ships when every
/// host arrives by consent, gh #302) and switching from no table to an empty
/// one is still a widening; `worlds` and `resources` emit one fact each, since
/// a new world is a new hook or tool surface and a new resource kind reaches
/// the model's prompt.
///
/// **What emits nothing, and why it is not authority:** `reason` and other
/// prose (a consent sentence is display - a typo fix must not re-prompt), and
/// `version`/`description`/`abi` (every update changes them). `[limits]` too:
/// it is a host-clamped resource hint that "never grants anything"
/// (`docs/extension-authoring.md`). `[login]` too: every host it may reach is
/// already a `net` fact, and the credential namespace is fixed to `name` by
/// the manifest invariants, so a preset cannot widen either.
pub fn authority(manifest: &str) -> Result<BTreeSet<String>, Error> {
    let parsed: toml::Value = manifest
        .parse()
        .map_err(|err| Error::Invalid(format!("manifest does not parse: {err}")))?;
    let mut facts = BTreeSet::new();
    if let Some(table) = parsed.get("capabilities").and_then(|c| c.as_table()) {
        for (name, value) in table {
            match name.as_str() {
                "fs" => {
                    if let Some(scopes) = value.as_table() {
                        if scopes.is_empty() {
                            // Gh #5: an empty fs table is a real declaration
                            // (fs, fixed scopes none; paths only by user
                            // attachment), so switching to or from it is a new
                            // authority fact. Non-empty tables keep their
                            // established per-scope facts unchanged.
                            facts.insert("fs:declared".to_string());
                        }
                        for (scope, mode) in scopes {
                            facts.insert(format!("fs:{scope}:read"));
                            match mode.as_str().unwrap_or("read") {
                                "read" => {}
                                "read-write" => {
                                    facts.insert(format!("fs:{scope}:write"));
                                }
                                // An unknown mode is kept verbatim: refusal is
                                // the loader's job, and a changed spelling is
                                // conservatively a new fact (a prompt).
                                other => {
                                    facts.insert(format!("fs:{scope}:{other}"));
                                }
                            }
                        }
                    }
                }
                "net" => {
                    facts.insert("net:declared".to_string());
                    push_strings(&mut facts, "net", value.get("hosts"));
                }
                "net-local" => {
                    facts.insert("net-local:declared".to_string());
                    push_strings(&mut facts, "net-local", value.get("addresses"));
                }
                "env" => {
                    facts.insert("env:declared".to_string());
                    push_strings(&mut facts, "env", value.get("keys"));
                }
                "credentials" => {
                    if let Some(namespace) = value.get("namespace").and_then(|v| v.as_str()) {
                        facts.insert(format!("credentials:{namespace}"));
                    }
                }
                "oauth" => {
                    if let Some(path) = value.get("redirect_path").and_then(|v| v.as_str()) {
                        facts.insert(format!("oauth:{path}"));
                    }
                }
                "tool-renderer" => {
                    facts.insert("tool-renderer:declared".to_string());
                    push_strings(&mut facts, "tool-renderer", value.get("tools"));
                }
                "editor-component" => {
                    facts.insert("capability:editor-component".to_string());
                }
                "serve-http" => match value.get("port").and_then(|v| v.as_integer()) {
                    Some(port) => {
                        facts.insert(format!("serve-http:{port}"));
                    }
                    None => {
                        facts.insert("serve-http".to_string());
                    }
                },
                // Flag capabilities: presence is the whole grant, and the
                // `reason` beside it is prose.
                "process"
                | "pty"
                | "ui"
                | "tools"
                | "completion"
                | "cli"
                | "session-control"
                | "screen"
                | "autocomplete.trigger"
                | "stream-guard"
                | "browse" => {
                    facts.insert(format!("capability:{name}"));
                }
                // An unknown capability keeps its canonical value, so any
                // change to a shape this version does not understand asks.
                other => {
                    facts.insert(format!("capability:{other}:{}", canonical(value)));
                }
            }
        }
    }
    for (key, prefix) in [("worlds", "world"), ("resources", "resource")] {
        if let Some(items) = parsed.get(key).and_then(|v| v.as_array()) {
            for item in items {
                if let Some(text) = item.as_str() {
                    facts.insert(format!("{prefix}:{text}"));
                }
            }
        }
    }
    Ok(facts)
}

/// Append `prefix:<value>` for every string in an array, ignoring anything
/// that is not a string (the loader refuses those; this only orders).
fn push_strings(facts: &mut BTreeSet<String>, prefix: &str, array: Option<&toml::Value>) {
    if let Some(items) = array.and_then(|v| v.as_array()) {
        for item in items {
            if let Some(text) = item.as_str() {
                facts.insert(format!("{prefix}:{text}"));
            }
        }
    }
}

/// Hash of a manifest's declared authority: exactly what the consent screen
/// showed (SRDD's extension-tree paragraph: ad hoc grants live in the user
/// grant store and stay out of this hash).
///
/// A hash over [`authority`], not over the manifest text, so a reordered,
/// re-commented, or re-worded manifest keeps the approval it already earned -
/// and anything that adds a fact cannot.
pub fn grant_hash(manifest: &str) -> Result<String, Error> {
    let mut text = String::new();
    for fact in authority(manifest)? {
        text.push_str(&fact);
        text.push('\n');
    }
    Ok(format!("sha256:{:x}", Sha256::digest(text.as_bytes())))
}

// ---------------------------------------------------------------------------
// Consent text (capabilities catalog: the manifest is the consent surface)
// ---------------------------------------------------------------------------

/// One consent line per declared capability, in the catalog's words.
pub fn consent_lines(manifest: &str) -> Result<Vec<String>, Error> {
    let parsed: toml::Value = manifest
        .parse()
        .map_err(|err| Error::Invalid(format!("manifest does not parse: {err}")))?;
    // ADR-0030: the package's `resources/` bag, shown as kind counts. A
    // data-only extension has no capabilities but still shows its bag.
    let resource_line = resource_consent(&parsed);
    let Some(table) = parsed.get("capabilities").and_then(|c| c.as_table()) else {
        return Ok(resource_line.into_iter().collect());
    };
    let mut lines = Vec::new();
    let reason = |table: &toml::Value, key: &str| {
        table
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    for (name, value) in table {
        match name.as_str() {
            "fs" => {
                let mut scopes = Vec::new();
                let mut writable = false;
                if let Some(table) = value.as_table() {
                    let mut keys: Vec<&String> = table.keys().collect();
                    keys.sort();
                    for scope in keys {
                        let mode = table[scope].as_str().unwrap_or("read");
                        if mode == "read-write" {
                            writable = true;
                        }
                        scopes.push(match mode {
                            "read-write" => format!("{scope} (read and write)"),
                            other => format!("{scope} ({other})"),
                        });
                    }
                }
                if scopes.is_empty() {
                    // Gh #5: empty declaration - no fixed scope. The exact path
                    // and mode arrive in a separate user attach action whose
                    // own consent line names both.
                    lines.push(
                        "Files: no fixed scopes. It can only reach paths you attach to it yourself as ad hoc grants."
                            .to_string(),
                    );
                } else {
                    lines.push(format!(
                        "Files: {}. {}",
                        scopes.join(", "),
                        if writable {
                            "It can read and write those files."
                        } else {
                            "It can read those files."
                        }
                    ));
                }
            }
            "process" => {
                // Gh #645: a manifest may name the programs it runs. Naming them
                // is the point of the field - "can run commands" is a consent
                // screen that says nothing - and the spawn enforces the list.
                let programs: Vec<String> = value
                    .get("programs")
                    .and_then(|p| p.as_array())
                    .map(|programs| {
                        programs
                            .iter()
                            .filter_map(|p| p.as_str())
                            .map(|p| format!("`{p}`"))
                            .collect()
                    })
                    .unwrap_or_default();
                if programs.is_empty() {
                    lines.push(format!(
                        "{} Each command still asks for your approval.",
                        reason(value, "reason")
                    ));
                } else {
                    lines.push(format!(
                        "{} It may run {}. Each command still asks for your approval.",
                        reason(value, "reason"),
                        programs.join(", ")
                    ));
                }
            }
            "pty" => lines.push(format!(
                "{} This gives it an interactive terminal session.",
                reason(value, "reason")
            )),
            "net" => {
                if let Some(hosts) = value.get("hosts").and_then(|h| h.as_array()) {
                    let names: Vec<String> = hosts
                        .iter()
                        .filter_map(|h| h.as_str())
                        .map(|h| h.replace("*.", "any subdomain of "))
                        .collect();
                    // Gh #645 phase 2: `hosts = []` is a declaration that grants
                    // nothing (gh #302's consent-first shape, which `webfetch`
                    // ships). It used to print "Connect to . HTTPS only.", which is
                    // a sentence a user cannot answer - the empty list is the one
                    // case where the honest line is about the ask, not the grant.
                    if names.is_empty() {
                        lines.push(
                            "Connect to no host by default: each host it needs is offered \
                             for your approval when a call asks for it, and nothing is \
                             granted by this install. HTTPS only."
                                .to_string(),
                        );
                    } else {
                        lines.push(format!("Connect to {}. HTTPS only.", names.join(", and ")));
                    }
                }
            }
            "net-local" => lines.push(
                "Connect to a device on your local network, your own machine, \
                 or your private tailnet."
                    .to_string(),
            ),
            "oauth" => lines.push(
                "Open a browser sign-in and receive the response on a local port.".to_string(),
            ),
            "credentials" => lines.push("Store and read its own saved credentials.".to_string()),
            // Gh #170: an environment variable is often a secret, so the line
            // names every key. "Read some variables" would be a consent screen
            // that says nothing - the same reasoning that refuses a wildcard
            // grant.
            "env" => {
                let mut keys: Vec<String> = value
                    .get("keys")
                    .and_then(|keys| keys.as_array())
                    .map(|keys| {
                        keys.iter()
                            .filter_map(|key| key.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                keys.sort();
                if keys.is_empty() {
                    lines.push(
                        "Read named environment variables, none of which are granted yet."
                            .to_string(),
                    );
                } else {
                    lines.push(format!(
                        "Read {} from your environment.",
                        keys.iter()
                            .map(|key| format!("`{key}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
            "completion" => lines.push(format!(
                "{} This lets it ask the current model for a response.",
                reason(value, "reason")
            )),
            // ABI 0.6 (gh #77): nested tool calling through the host. The arm
            // was missing while the WIT, the host manifest parser, and
            // `docs/capabilities.md` all knew it, so installing any package
            // that declared it failed at this match (gh #307). The
            // schema-vocabulary guard test now fails at the growth point
            // instead: a capability added to the schema without an arm here
            // turns `every_schema_capability_has_a_consent_line` red.
            "tools" => lines.push(format!(
                "{} This lets it list, activate, and call other tools in the session.",
                reason(value, "reason")
            )),
            "ui" => lines.push(
                "Show a segment in the status line and content in the side panel.".to_string(),
            ),
            "tool-renderer" => {
                let tools: Vec<&str> = value
                    .get("tools")
                    .and_then(|v| v.as_array())
                    .map(|items| items.iter().filter_map(|item| item.as_str()).collect())
                    .unwrap_or_default();
                let names = if tools.is_empty() {
                    "none".to_string()
                } else {
                    tools.join(", ")
                };
                lines.push(format!(
                    "{} This lets it draw the transcript cards for: {names}.",
                    reason(value, "reason")
                ));
            }
            // Gh #363 / ADR-0049: the inbound HTTP grant. The reach is stated
            // plainly - "on this machine" is not "private to LCA", and a user
            // approving a local port should know that any program on it can
            // connect, not just this agent. The port is not named here because
            // it is not known until the session starts (the fallback may land
            // elsewhere); the session's own notice names the one bound.
            "serve-http" => lines.push(format!(
                "{} Serve a web interface on this machine, reachable by any program on it.",
                reason(value, "reason")
            )),
            "editor-component" => lines.push(format!(
                "{} This lets it draw the composer while you type and read the current prompt draft.",
                reason(value, "reason")
            )),
            "cli" => lines.push(format!(
                "{} This lets it run as a command with your terminal's arguments, input and output.",
                reason(value, "reason")
            )),
            "session-control" => lines.push(format!(
                "{} This lets it submit prompts into your session, abort the running turn, switch sessions, and read the session's model and context usage.",
                reason(value, "reason")
            )),
            "screen" => lines.push(format!(
                "{} This lets it read the rendered session screen and send keys to the active session, including answers to permission and trust prompts.",
                reason(value, "reason")
            )),
            "autocomplete.trigger" => lines.push(format!(
                "{} This lets it complete suggestions in the prompt editor when you type one of its trigger prefixes, and read the text after that prefix.",
                reason(value, "reason")
            )),
            "stream-guard" => lines.push(format!(
                "{} This lets it inspect the live model stream and cancel it with a corrective reminder when one of its rules matches.",
                reason(value, "reason")
            )),
            "browse" => lines.push(format!(
                "{} It opens web pages you approve. A page you approve can load files from any other public website. HTTPS only, except on your own computer and network.",
                reason(value, "reason")
            )),
            other => {
                return Err(Error::Invalid(format!(
                    "unknown capability `{other}` in the manifest"
                )));
            }
        }
    }
    if let Some(line) = resource_line {
        lines.push(line);
    }
    Ok(lines)
}

/// The consent sentence for one ad hoc filesystem path grant (gh #5): names
/// the extension, the exact path, the guest-facing scope name, and whether the
/// grant is read-only or read-write. There is no manifest vocabulary entry to
/// summarize it under, so the path itself is always spelled out.
///
/// # Errors
///
/// [`Error::Invalid`] when `mode` is not `read` or `read-write`.
pub fn fs_path_grant_line(
    extension: &str,
    scope: &str,
    path: &std::path::Path,
    mode: &str,
) -> Result<String, Error> {
    let access = match mode {
        "read" => "read",
        "read-write" => "read and write",
        other => {
            return Err(Error::Invalid(format!(
                "path grant mode must be `read` or `read-write`, got `{other}`"
            )));
        }
    };
    Ok(format!(
        "This lets {extension} {access} `{}` through fs scope `{scope}`.",
        path.display()
    ))
}

/// The consent line for a manifest's declared resource kinds, when any.
fn resource_consent(parsed: &toml::Value) -> Option<String> {
    let kinds: Vec<String> = parsed
        .get("resources")
        .and_then(|v| v.as_array())?
        .iter()
        .filter_map(|item| item.as_str().map(str::to_string))
        .collect();
    if kinds.is_empty() {
        return None;
    }
    Some(format!(
        "Ship data files ({}). These are read by the extension, not code it runs.",
        kinds.join(", ")
    ))
}
/// The extension identifier rules the loader's manifest parser enforces
/// (`lca_ext_host::Manifest::parse`), mirrored at the install tree so the
/// name - taken from an attacker-influenced manifest and then joined onto
/// the filesystem - can never escape the tree. See [`crate::InstallTree::install`].
pub fn validate_extension_name(name: &str) -> Result<(), Error> {
    let ok = name.starts_with(|c: char| c.is_ascii_lowercase())
        && (2..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.contains("--")
        && !name.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "`{name}` is not a valid extension name (lowercase letters, digits, and single hyphens; 2-64 chars)"
        )))
    }
}
// ---------------------------------------------------------------------------
// Capability comparison for the update prompt (FR-DIST-7)
// ---------------------------------------------------------------------------

/// Whether updating to `new_manifest` would grant something the approved
/// authority does not already cover (FR-DIST-7's prompt rule).
///
/// Narrowing, removing, and re-wording never prompt: those are a subset of
/// the approved facts (see [`authority`] for the ordering).
pub fn update_widens_grants(approved_manifest: &str, new_manifest: &str) -> Result<bool, Error> {
    let approved = authority(approved_manifest)?;
    let incoming = authority(new_manifest)?;
    Ok(!incoming.is_subset(&approved))
}

/// What an update must do about consent (gh #631).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consent {
    /// The recorded approval covers every fact the new version declares:
    /// apply without asking.
    Covered,
    /// The new version declares something the approval does not cover: ask,
    /// and only apply on a yes.
    Widened,
    /// The tree on disk cannot be shown to be the approved one - its
    /// manifest does not hash to the recorded approval, because an update
    /// died mid-write, or the tree was edited by hand, or the approval
    /// predates the authority hash. Its own hash can never stand in for the
    /// approval, so the update asks.
    Unverified,
}

/// Decide what an update asks, from what the lockfile approved and what the
/// tree holds now (FR-DIST-7, gh #631).
///
/// **The approval is the lockfile's hash, never the on-disk manifest's own.**
/// Comparing the manifest to itself always agrees, which is exactly how a torn
/// install installed widened grants silently: the half-written `extension.toml`
/// (v2) was compared against the resolved v2, so nothing looked new.
pub fn update_consent(
    tree_manifest: &str,
    approved_hash: &str,
    incoming_manifest: &str,
) -> Result<Consent, Error> {
    match grant_hash(tree_manifest) {
        Ok(hash) if hash == approved_hash => {}
        _ => return Ok(Consent::Unverified),
    }
    Ok(if update_widens_grants(tree_manifest, incoming_manifest)? {
        Consent::Widened
    } else {
        Consent::Covered
    })
}
