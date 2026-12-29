//! The ABI conformance extension (NFR-25), `tool` world.
//!
//! One mode-dispatching probe covers every host path, and the dispatch
//! itself is shared code: the WASM guest and the native twin both run
//! [`run_shared`] against a [`Cap`] implementation, so their results are
//! identical by construction — the property the Phase 2 exit test diffs.
//!
//! Guest-only modes (`trap`, `loop`, `log`, `alloc`, `polite`) exercise the
//! host's trap/fuel/memory/log/cancel-grace handling (FR-EXT-3/4/5/10/13) and
//! have no native twin: a native panic would take the process with it.
//!
//! # Unsafe-code exemption
//!
//! Generated `wit-bindgen` export shims are `unsafe extern "f"` items;
//! the three world modules below carry the allowance (and nothing else in
//! this crate does). Review: phase 2 review.

#![deny(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
use lca_protocol::ToolCall;
use lca_protocol::{CapabilityError, ToolResult};

/// The capability surface a delivery mode provides to the probe.
pub trait Cap {
    /// Read a file inside a granted scope.
    fn fs_read(&self, scope: &str, path: &str) -> Result<Vec<u8>, CapabilityError>;
    /// Write a file inside a granted scope.
    fn fs_write(&self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), CapabilityError>;
    /// Stat a path inside a granted scope; returns `(is_dir, len)`.
    fn fs_stat(&self, scope: &str, path: &str) -> Result<(bool, u64), CapabilityError>;
    /// List a directory inside a granted scope.
    fn fs_list(&self, scope: &str, path: &str) -> Result<Vec<String>, CapabilityError>;
    /// List the extension's own resource entries under a prefix.
    fn resource_list(&self, prefix: &str) -> Result<Vec<(String, u64)>, CapabilityError>;
    /// Read one of the extension's own resources.
    fn resource_read(&self, path: &str) -> Result<Vec<u8>, CapabilityError>;
    /// Read one key from the extension's own state bag (absence is `None`).
    fn state_read(&self, key: &str) -> Result<Option<Vec<u8>>, CapabilityError>;
    /// Write one key into the extension's own state bag.
    fn state_write(&self, key: &str, value: &[u8]) -> Result<(), CapabilityError>;
    /// Delete one key from the extension's own state bag.
    fn state_delete(&self, key: &str) -> Result<(), CapabilityError>;
    /// List the extension's own state bag.
    fn state_list(&self) -> Result<Vec<(String, u64)>, CapabilityError>;
    /// Ask a host-rendered yes/no question (gh #124): the WASM twin
    /// crosses the `ui-dialogs` import, the native twin answers through
    /// its own injected prompter, and both report the same verdict.
    fn dialog_confirm(&self, title: &str, message: &str) -> Result<bool, String>;
    /// Ask a host-rendered picker (gh #407 §4.8): the same two crossings as
    /// [`Cap::dialog_confirm`]. `None` is a dismissal - and the denied value a
    /// host with no answer channel returns.
    fn dialog_select(&self, title: &str, options: &[String]) -> Result<Option<String>, String>;
    /// Ask a host-rendered single-line field (gh #407 §4.8). `None` is a
    /// dismissal, or an empty submit, which this vocabulary treats the same.
    fn dialog_input(
        &self,
        label: &str,
        placeholder: Option<&str>,
    ) -> Result<Option<String>, String>;
    /// Ask a host-rendered multi-line editor (gh #407 §4.8), prefilled when the
    /// call names text. `None` is a dismissal.
    fn dialog_editor(&self, title: &str, prefill: Option<&str>) -> Result<Option<String>, String>;
    /// Ask a tabbed questionnaire (gh #407): same two crossings as
    /// [`Cap::dialog_confirm`], and the answers must agree because both
    /// twins are handed the same scripted prompter.
    fn dialog_questionnaire(
        &self,
        title: &str,
        questions: &[lca_protocol::UiQuestion],
    ) -> Result<Option<Vec<lca_protocol::UiAnswer>>, String>;
    /// Call another tool through the host (gh #77): the WASM twin
    /// crosses the `tools` import, the native twin sends to the turn's
    /// slot. Both report the nested outcome as data, never a rejection.
    fn tools_execute(&self, parent_call_id: &str, name: &str, args: &str) -> ModeOutcome;
    /// Spawn a program in a granted scope.
    fn process_spawn(
        &self,
        program: &str,
        args: &[String],
        cwd: &str,
    ) -> Result<u32, CapabilityError>;
    /// Read stdout until EOF.
    fn process_read_stdout(
        &self,
        handle: u32,
        max: usize,
    ) -> Result<Option<Vec<u8>>, CapabilityError>;
    /// Read stderr until EOF.
    fn process_read_stderr(
        &self,
        handle: u32,
        max: usize,
    ) -> Result<Option<Vec<u8>>, CapabilityError>;
    /// Write to the child's stdin.
    fn process_write_stdin(&self, handle: u32, bytes: &[u8]) -> Result<u64, CapabilityError>;
    /// Wait for exit.
    fn process_wait(&self, handle: u32) -> Result<i32, CapabilityError>;
    /// Release the handle.
    fn process_kill(&self, handle: u32) -> Result<(), CapabilityError>;
    /// Spawn on a pseudo-terminal.
    fn pty_spawn(
        &self,
        program: &str,
        args: &[String],
        cwd: &str,
        rows: u16,
        cols: u16,
    ) -> Result<u32, CapabilityError>;
    /// Read terminal bytes until EOF.
    fn pty_read(&self, handle: u32, max: usize) -> Result<Option<Vec<u8>>, CapabilityError>;
    /// Forward keystrokes to the program.
    fn pty_write(&self, handle: u32, bytes: &[u8]) -> Result<u64, CapabilityError>;
    /// Resize the terminal.
    fn pty_resize(&self, handle: u32, rows: u16, cols: u16) -> Result<(), CapabilityError>;
    /// Wait for exit.
    fn pty_wait(&self, handle: u32) -> Result<i32, CapabilityError>;
    /// Release the handle.
    fn pty_kill(&self, handle: u32) -> Result<(), CapabilityError>;
    /// A whole GET through the mode's `net` path (gh #302): the `tool`
    /// world gained the `net` import, so the conformance obligation is
    /// that a tool-world guest reaches the network through it -
    /// granted, denied, and unlisted host alike. One method, not five:
    /// the point is that the whole sequence crosses, and a guest that
    /// delegated only `request` would pass a narrower probe while still
    /// being unable to fetch.
    fn net_fetch(&self, url: &str) -> Result<(u16, Vec<u8>), CapabilityError>;
    /// Read one environment variable by name (gh #170). `None` means absent -
    /// distinct from `Some("")`, because absence and emptiness are different
    /// facts and an empty API key that looks present is how a provider sends a
    /// blank credential.
    ///
    /// Both delivery modes answer this through their own environment: a
    /// component through `wasi:cli/environment` (which the host populated from
    /// the manifest's declared names), a native twin through the process. The
    /// comparison is the point, not an accident.
    fn env_get(&self, name: &str) -> Option<String>;
}

/// The identity probe's capability surface: credentials plus the loopback
/// oauth flow, one impl per delivery mode (the [`Cap`] pattern; NFR-25).
/// The generic `lca_protocol::ProviderCap`/`OauthCap` pair does not fit
/// here because `ProviderCap` also bundles the net methods this probe never
/// uses.
pub trait IdentityCap {
    /// Set a key in this extension's own credential namespace.
    fn credentials_set(&self, key: &str, value: &str) -> Result<(), CapabilityError>;
    /// Read a key back (`None` when absent, or when the capability is denied).
    fn credentials_get(&self, key: &str) -> Result<Option<String>, CapabilityError>;
    /// Delete a key.
    fn credentials_delete(&self, key: &str) -> Result<(), CapabilityError>;
    /// Bind the loopback listener; returns `(redirect_url, handle)`.
    fn oauth_begin(
        &self,
        redirect_path: &str,
        state: &str,
    ) -> Result<(String, u32), CapabilityError>;
    /// Ask the host to open a URL in the browser (best effort).
    fn oauth_open(&self, url: &str) -> Result<(), CapabilityError>;
    /// Block for the callback's parsed query parameters.
    fn oauth_await(&self, handle: u32) -> Result<Vec<(String, String)>, CapabilityError>;
    /// Abandon a flow.
    fn oauth_end(&self, handle: u32) -> Result<(), CapabilityError>;
    /// Read one of the extension's own resources (gh #314): the provider
    /// world imports `lca:host/resources`, and a guest that does not
    /// delegate to it silently reports `not-found` for its own bag.
    fn resource_read(&self, path: &str) -> Result<Vec<u8>, CapabilityError>;
    /// The response's headers (gh #314): the provider world imports
    /// `lca:host/net`, and a guest that does not delegate loses
    /// `retry-after` - and with it any server-directed backoff.
    fn net_response_headers(&self, handle: u32) -> Result<Vec<(String, String)>, CapabilityError>;
    /// A whole GET through the mode's `net` path (gh #302): start,
    /// status, headers, body, close. The `tool` world gained this
    /// import, so the conformance obligation is that a tool-world guest
    /// reaches the network through it - granted, denied, and unlisted
    /// host alike. One method, not five, because the point is that the
    /// whole sequence crosses; a guest that delegates only `request`
    /// would pass a narrower probe while still being unable to fetch.
    fn net_fetch(&self, url: &str) -> Result<(u16, Vec<u8>), CapabilityError>;
}

/// The resource the provider probe reads, proving the delegation crossed
/// both delivery modes (gh #314). Baked into the extension's own bag.
pub const PROBE_RESOURCE: &str = "probe/provider.txt";

/// What [`PROBE_RESOURCE`] contains, so the outcome is comparable.
pub const PROBE_RESOURCE_BODY: &str = "provider-resource-ok";

/// The URL the provider probe requests to prove the `net` delegation
/// crosses (gh #314). The fixture manifest grants exactly this host; no
/// test asserts the response's content, only that the *call reaches the
/// capability layer* in both modes - a guest that never delegates gets a
/// `not-granted`/`not-found` shape the report names.
pub const PROBE_HEADER_URL: &str = "https://conformance.example.com/probe-headers";

/// How the provider probe reports the two crossings (gh #314).
///
/// `resource=` is the bytes the guest read from its own bag - the exact
/// assertion that `resources::read` is delegated. `headers=` reports what
/// the `net::response_headers` *import* did: the delegation itself is what
/// gh #314 fixed, and an unknown handle answering `not-found` (rather than
/// an empty list) is the observable proof the call crossed into the host.
/// Both modes must produce the same string.
pub fn probe_capability_report(cap: &dyn IdentityCap) -> String {
    let resource = match cap.resource_read(PROBE_RESOURCE) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(err) => format!("<resource failed: {err}>"),
    };
    // Handle 0 was never issued by anyone, so the host must answer with a
    // *failure*: only a delegated call can do that. The trait default this
    // replaced answered `Ok(vec![])`, which is how the omission stayed
    // invisible (a caller reads an empty list as "no headers").
    //
    // Both modes classify the failure the same way here on purpose. The
    // WIT `net::error` variant has no not-found case, so the host folds it
    // into `invalid`; reporting the fold is what makes the two modes'
    // strings identical, and the report's `failed` prefix is what proves the
    // call crossed at all. (The un-folded vocabulary gap is noted in this
    // cycle's report; widening the variant is an ABI change, not a bug fix.)
    let headers = match cap.net_response_headers(0) {
        Ok(headers) => format!("<answered {headers:?}>"),
        Err(CapabilityError::NotFound(reason)) => format!("failed({reason})"),
        Err(CapabilityError::Invalid(reason)) => format!("failed({reason})"),
        Err(other) => format!("<{other}>"),
    };
    format!("resource={resource};headers={headers}")
}

/// The redirect path the identity probe's oauth flow uses (the manifest
/// declares the same).
pub const CALLBACK_PATH: &str = "/callback";

/// The code the test injects into the callback. The probe accepts only
/// this exact value, so the outcome is deterministic across modes (no port
/// or URL leaks into the parity comparison).
pub const FIXTURE_CODE: &str = "fixture-code";

/// The CSRF `state` the conformance flow registers and the injected callback
/// carries (gh #629: the host refuses a callback whose state is not the
/// flow's own, so the fixture must send the one it registered).
pub const FIXTURE_STATE: &str = "fixture-state";

/// The authorization URL the probe asks the host to open. It is never
/// fetched; a test replaces the browser launcher with a recorder.
pub const AUTHORIZE_URL: &str = "https://conformance.example.com/authorize";

/// What a mode produced: success plus the deterministic text both modes
/// must agree on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeOutcome {
    /// Whether the probe succeeded.
    pub ok: bool,
    /// The text handed back to the model.
    pub text: String,
    /// Structured side data, carried verbatim to programmatic callers
    /// (#49: the model reads `text`, programs read `extras`). Empty
    /// unless a mode sets it.
    pub extras: std::collections::BTreeMap<String, String>,
}

pub(crate) fn fail(err: CapabilityError) -> ModeOutcome {
    ModeOutcome {
        ok: false,
        text: err.text(),
        extras: Default::default(),
    }
}

/// The tool whose `hooks-tool-result` handler echoes the status it received
/// (gh #149). The name is the whole trigger: the handler is installed for every
/// call, so it needs a way to tell the probe apart from a real result.
pub const STATUS_ECHO_TOOL: &str = "conformance-status-echo";

/// The round count that turns the settle echo on (gh #149). An ordinary turn must
/// stay inert - a row asserts `SettleDecision::default()` for one - so the echo is
/// marker-gated the way the fixture's other levers are (`model-no-warm`,
/// `tag-mutate`).
pub const TURN_STATUS_ECHO_ROUNDS: u32 = 149;

/// The status a mode reported, read from the fixture's own extras channel
/// (gh #149). `status` is the lever that makes all four `tool-status` cases cross
/// the boundary: without it, a mapping arm that sent `denied` to `error` would be
/// invisible to every row, because no probe could produce a `denied`.
pub fn mode_status(outcome: &ModeOutcome) -> lca_protocol::ToolResultStatus {
    match outcome.extras.get("status").map(String::as_str) {
        Some("denied") => lca_protocol::ToolResultStatus::Denied,
        Some("timeout") => lca_protocol::ToolResultStatus::Timeout,
        Some("error") => lca_protocol::ToolResultStatus::Error,
        Some("ok") => lca_protocol::ToolResultStatus::Ok,
        _ if outcome.ok => lca_protocol::ToolResultStatus::Ok,
        _ => lca_protocol::ToolResultStatus::Error,
    }
}

/// The redaction token (gh #45): message and result hooks rewrite
/// exactly this, so journeys asserting the rewritten text prove
/// composition ran. Absent everywhere else by construction.
pub fn redact_text(text: &str) -> Option<String> {
    text.contains("conformance-secret")
        .then(|| text.replace("conformance-secret", "conformance-redacted"))
}

/// The live stream-guard script both delivery modes run (gh #194): a tail
/// carrying the marker trips the fixed conformance rule, anything else
/// continues. Shared so the cross-mode diff compares one decision.
pub fn stream_guard_verdict(tail: &str) -> lca_protocol::StreamGuardVerdict {
    if tail.contains("conformance-stream-trip") {
        lca_protocol::StreamGuardVerdict::Trip(lca_protocol::StreamGuardTrip {
            rule_id: "conformance-rule".to_string(),
            reminder: "conformance course correction".to_string(),
        })
    } else {
        lca_protocol::StreamGuardVerdict::Continue
    }
}

/// The mutation markers (gh #45): `tag-mutate` rewrites in place,
/// `tag-block` vetoes with a reason. Both inert unless asked.
pub fn mutate_args(arguments: &str) -> lca_protocol::ToolCallPatch {
    if arguments.contains("tag-block") {
        lca_protocol::ToolCallPatch {
            arguments: None,
            block: Some("conformance blocked this call".to_string()),
        }
    } else if arguments.contains("tag-mutate") {
        lca_protocol::ToolCallPatch {
            arguments: Some(arguments.replace("tag-mutate", "tag-mutated")),
            block: None,
        }
    } else {
        lca_protocol::ToolCallPatch::default()
    }
}

/// The guest-side dispatch both tool worlds share (gh #77): the
/// divergent modes (`trap`, `loop`) live here so the catalog serves
/// exactly what the single-tool world serves, trap for trap.
#[allow(clippy::panic)] // the trap probe traps by design (NFR-25's trap row).
pub fn run_tool_mode(
    cap: &dyn Cap,
    parent_call_id: &str,
    nested_parent: Option<&str>,
    mode: &str,
    args: &serde_json::Value,
) -> ModeOutcome {
    match mode {
        // Gh #629 §3: hold a live handle, then trap. Guest-only by design - a native
        // panic would take the host process with it - and it is the shape the trap
        // drain exists for: the store is dropped without a checkin.
        "spawn-trap" => {
            if let (Some(program), Some(cwd)) = (
                args.get("program").and_then(|v| v.as_str()),
                args.get("cwd").and_then(|v| v.as_str()),
            ) {
                let program_args = string_list(args.get("args"));
                if let Ok(handle) = cap.process_spawn(program, &program_args, cwd) {
                    // Read one byte before trapping: the child is then provably
                    // **up** (a shell that has run its first command), so a row can
                    // observe that the trap killed it. Without this the trap can win
                    // the race against the child's own first instruction, which is
                    // how this row passed on Linux and failed on macOS CI.
                    let _ = cap.process_read_stdout(handle, 1);
                }
            }
            panic!("conformance spawn-trap requested")
        }
        "trap" => panic!("conformance trap requested"),
        "loop" => loop {
            std::hint::spin_loop();
        },
        "log" => ModeOutcome {
            ok: true,
            text: "logged".to_string(),
            extras: Default::default(),
        },
        "alloc" => {
            let mut hog: Vec<Vec<u8>> = Vec::new();
            for i in 0..64u64 {
                let mut block = vec![0u8; 4 * 1024 * 1024];
                block[0] = i as u8;
                hog.push(block);
            }
            let _ = hog;
            ModeOutcome {
                ok: true,
                text: "allocated".to_string(),
                extras: Default::default(),
            }
        }
        // Gh #769 part 4: a guest that reacts to a cancelled blocking import
        // by returning normally, so its instance keeps its state.
        "polite" => {
            let url = args
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("https://conformance.example.com/");
            match cap.net_fetch(url) {
                Err(_) => ModeOutcome {
                    ok: true,
                    text: "stopped".to_string(),
                    extras: Default::default(),
                },
                Ok((status, _)) => ModeOutcome {
                    ok: true,
                    text: format!("answered {status}"),
                    extras: Default::default(),
                },
            }
        }
        _ => run_shared(cap, parent_call_id, nested_parent, mode, args),
    }
}

/// The variable names this package declares under `capabilities.env`
/// (gh #170), read from the manifest the host also reads.
///
/// A native twin has no `WasiCtx` to forward into, so it must apply the same
/// declared list itself - otherwise "compiled-in" would be a way to read a
/// variable the sandbox refuses, and the two modes would differ for a reason
/// nobody chose.
///
/// Parsed by scanning the one `[capabilities.env]` block's `keys = [...]` line
/// rather than by pulling a TOML parser into this crate: the block is three
/// lines of our own file, and the alternative is a dependency for a test
/// fixture. A missing block reads as "declares nothing", which is the honest
/// answer for a manifest without the grant.
pub fn declared_env_names() -> Vec<String> {
    let manifest = include_str!("../extension.toml");
    let Some(block) = manifest.split("[capabilities.env]").nth(1) else {
        return Vec::new();
    };
    let Some(keys_line) = block
        .lines()
        .find(|line| line.trim_start().starts_with("keys"))
    else {
        return Vec::new();
    };
    let Some(list) = keys_line
        .split_once('[')
        .and_then(|(_, rest)| rest.split_once(']'))
    else {
        return Vec::new();
    };
    list.0
        .split(',')
        .map(|key| key.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|key| !key.is_empty())
        .collect()
}

/// Parse the `mode` argument; anything absent means `ok`.
pub fn mode_and_args(arguments: &str) -> (String, serde_json::Value) {
    let value = serde_json::from_str::<serde_json::Value>(arguments).unwrap_or_default();
    let mode = value
        .get("mode")
        .and_then(|m| m.as_str())
        .unwrap_or("ok")
        .to_string();
    (mode, value)
}

pub(crate) fn string_list(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The delivery-independent probe logic. `ok`/`fs-read`/`fs-list`/
/// `spawn`/`pty` run here in both modes; anything else is the caller's
/// to handle (guest-only modes).
pub fn run_shared(
    cap: &dyn Cap,
    parent_call_id: &str,
    nested_parent: Option<&str>,
    mode: &str,
    args: &serde_json::Value,
) -> ModeOutcome {
    match mode {
        // Gh #149: what this call was handed as `parent`. The probe reports it,
        // because that is the only way a row can see whether a nested call kept its
        // link across the crossing.
        "parent" => ModeOutcome {
            ok: true,
            text: format!("parent={}", nested_parent.unwrap_or("none")),
            extras: Default::default(),
        },
        "ok" => ModeOutcome {
            ok: true,
            text: "conformance ok".to_string(),
            extras: Default::default(),
        },
        // Gh #353: a structured result. Three modes, because the boundary has
        // three answers to give: a payload that conforms to the declaration, one
        // that does not (refused, with the failing path named), and one that is
        // not checked at all because the tool declares no schema.
        "structured-ok" => ModeOutcome {
            ok: true,
            text: "conformance structured ok".to_string(),
            extras: std::collections::BTreeMap::from([(
                lca_protocol::ToolSpec::STRUCTURED_CONTENT_KEY.to_string(),
                structured_ok(),
            )]),
        },
        "structured-bad" => ModeOutcome {
            ok: true,
            text: "conformance structured bad".to_string(),
            extras: std::collections::BTreeMap::from([(
                lca_protocol::ToolSpec::STRUCTURED_CONTENT_KEY.to_string(),
                structured_bad(),
            )]),
        },
        // Gh #149: every case of the `tool-status` vocabulary, so the crossing is
        // exercised once per case in both worlds and both delivery modes.
        "status" => {
            let status = args
                .get("value")
                .and_then(|value| value.as_str())
                .unwrap_or("error");
            ModeOutcome {
                ok: status == "ok",
                text: format!("conformance status {status}"),
                extras: std::collections::BTreeMap::from([(
                    "status".to_string(),
                    status.to_string(),
                )]),
            }
        }
        // gh #170: the `env` grant, as a whole probe. Both delivery modes read
        // through `std::env::var`, which in a component is served by
        // `wasi:cli/environment` from the `WasiCtx` the host built - so this
        // compares the *host's* grant, not one mode's private path.
        //
        // Reported as `present:<value>` or `absent`, which makes the three
        // interesting answers distinct: a granted-and-set key shows its value,
        // a declared-but-unset key and an undeclared key both show `absent`,
        // and neither can be confused with an empty string.
        "env-get" => {
            let name = args
                .get("name")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            match cap.env_get(name) {
                Some(value) => ModeOutcome {
                    ok: true,
                    text: format!("present:{value}"),
                    extras: Default::default(),
                },
                None => ModeOutcome {
                    ok: true,
                    text: "absent".to_string(),
                    extras: Default::default(),
                },
            }
        }
        // gh #302: fetch one URL through the mode's `net` path. The
        // reply is `status:bytes`, so granted, denied, and unlisted all
        // compare across delivery modes - a denial is an error outcome
        // carrying the host's own sentence.
        "net-fetch" => {
            let url = args
                .get("url")
                .and_then(|value| value.as_str())
                .unwrap_or("https://example.com/");
            match cap.net_fetch(url) {
                Ok((status, body)) => ModeOutcome {
                    ok: true,
                    text: format!(
                        "status {status}: {}",
                        String::from_utf8_lossy(&body)
                            .chars()
                            .take(120)
                            .collect::<String>()
                    ),
                    extras: Default::default(),
                },
                Err(err) => ModeOutcome {
                    ok: false,
                    text: err.to_string(),
                    extras: Default::default(),
                },
            }
        }
        // #49: declared structured output. The model reads `text`;
        // the `structured_content` extras key carries the JSON
        // verbatim for programmatic callers. `ok: false` keeps its
        // data too (isError-with-data).
        "structured" => {
            let ok = args
                .get("ok")
                .and_then(|value| value.as_bool())
                .unwrap_or(true);
            let mut extras = std::collections::BTreeMap::new();
            extras.insert(
                "structured_content".to_string(),
                r#"{"answer":42,"unit":"parsecs"}"#.to_string(),
            );
            ModeOutcome {
                ok,
                text: if ok {
                    "the answer is 42 parsecs".to_string()
                } else {
                    "the sensor failed, but here is what it reported".to_string()
                },
                extras,
            }
        }
        // #103 (QA-017): the guest-side call counter. Mode-gated so
        // no other probe observes it, and asserted relatively (each
        // call returns one more than the last on the same guest), so
        // the native twin's process-wide counter and the WASM guest's
        // per-instance one both qualify without agreeing absolutely.
        // A fresh instance per call answers 1 every time; a cached one
        // counts up - the statefulness probe.
        "call-count" => {
            static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            ModeOutcome {
                ok: true,
                text: format!("call {n}"),
                extras: Default::default(),
            }
        }
        // Gh #124's acceptance: a tool asking `ui.confirm`, reporting
        // the verdict as data (a denial is `ok` too - the question was
        // asked and answered, which is what the mode probes).
        "ask-confirm" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("conformance");
            let message = args
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("proceed?");
            match cap.dialog_confirm(title, message) {
                Ok(verdict) => ModeOutcome {
                    ok: true,
                    text: format!("confirm: {verdict}"),
                    extras: Default::default(),
                },
                Err(err) => fail(CapabilityError::Invalid(err)),
            }
        }
        // Gh #407's tabbed questionnaire: N questions in one call, and the
        // answers reported as data. A dismissal is `ok` too - the question was
        // asked and answered (with nothing), which is what the mode probes.
        "ask-questionnaire" => ask_questionnaire(cap, args),
        // Gh #407 §4.8's picker and text field: the probes the RPC receipt
        // drives, one per answering intent.
        "ask-select" => dialogs::ask_select(cap, args),
        "ask-input" => dialogs::ask_input(cap, args),
        "ask-editor" => dialogs::ask_editor(cap, args),
        // Gh #77's nested path: call the sibling tool through the
        // host and report what came back, id included.
        "nested" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .unwrap_or("conformance-deferred");
            let nested_args = args
                .get("nested-args")
                .and_then(|v| v.as_str())
                .unwrap_or(r#"{"mode":"ok"}"#);
            let outcome = cap.tools_execute(parent_call_id, target, nested_args);
            ModeOutcome {
                ok: outcome.ok,
                text: format!("nested: {}", outcome.text),
                extras: Default::default(),
            }
        }
        // Gh #45's redaction marker: the tool-result hook rewrites
        // exactly this token, so a journey asserting the redacted
        // text proves composition ran live.
        "spill-secret" => ModeOutcome {
            ok: true,
            text: "the token is conformance-secret, handle with care".to_string(),
            extras: Default::default(),
        },
        "fs-read" => {
            let (Some(scope), Some(path)) = (
                args.get("scope").and_then(|v| v.as_str()),
                args.get("path").and_then(|v| v.as_str()),
            ) else {
                return fail(CapabilityError::Invalid(
                    "fs-read needs scope and path".to_string(),
                ));
            };
            match cap.fs_read(scope, path) {
                Ok(bytes) => ModeOutcome {
                    ok: true,
                    text: format!("fs: {}", String::from_utf8_lossy(&bytes)),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        "fs-list" => {
            let scope = args
                .get("scope")
                .and_then(|v| v.as_str())
                .unwrap_or("workspace");
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            match cap.fs_list(scope, path) {
                Ok(names) => ModeOutcome {
                    ok: true,
                    text: format!("list: {}", names.join(",")),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        "resource-list" => {
            let prefix = args.get("prefix").and_then(|v| v.as_str()).unwrap_or("");
            match cap.resource_list(prefix) {
                Ok(entries) => ModeOutcome {
                    ok: true,
                    text: format!(
                        "resources: {}",
                        entries
                            .iter()
                            .map(|(path, size)| format!("{path}:{size}"))
                            .collect::<Vec<_>>()
                            .join(",")
                    ),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        "resource-read" => {
            let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
                return fail(CapabilityError::Invalid(
                    "resource-read needs path".to_string(),
                ));
            };
            match cap.resource_read(path) {
                Ok(bytes) => ModeOutcome {
                    ok: true,
                    text: format!("resource: {}", String::from_utf8_lossy(&bytes)),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        "state-write" => {
            let (Some(key), Some(value)) = (
                args.get("key").and_then(|v| v.as_str()),
                args.get("value").and_then(|v| v.as_str()),
            ) else {
                return fail(CapabilityError::Invalid(
                    "state-write needs key and value".to_string(),
                ));
            };
            match cap.state_write(key, value.as_bytes()) {
                Ok(()) => ModeOutcome {
                    ok: true,
                    text: format!("state wrote {key}"),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        "state-read" => {
            let Some(key) = args.get("key").and_then(|v| v.as_str()) else {
                return fail(CapabilityError::Invalid("state-read needs key".to_string()));
            };
            match cap.state_read(key) {
                Ok(Some(bytes)) => ModeOutcome {
                    ok: true,
                    text: format!("state: {}", String::from_utf8_lossy(&bytes)),
                    extras: Default::default(),
                },
                Ok(None) => ModeOutcome {
                    ok: true,
                    text: "state: <none>".to_string(),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        "state-delete" => {
            let Some(key) = args.get("key").and_then(|v| v.as_str()) else {
                return fail(CapabilityError::Invalid(
                    "state-delete needs key".to_string(),
                ));
            };
            match cap.state_delete(key) {
                Ok(()) => ModeOutcome {
                    ok: true,
                    text: format!("state deleted {key}"),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        "state-list" => match cap.state_list() {
            Ok(entries) => ModeOutcome {
                ok: true,
                text: format!(
                    "state: {}",
                    entries
                        .iter()
                        .map(|(key, size)| format!("{key}:{size}"))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                extras: Default::default(),
            },
            Err(err) => fail(err),
        },
        // Gh #629 §2: wait on, and kill, a handle another call holds. The capability
        // row is the real proof; these modes exist so a real pane can drive the
        // product's own lifecycle (a wait cancelled by the user, then a kill).
        // The process and pty probes live in `process_modes` (gh #629's second file
        // split at gate 11): one subject, one file, both delivery modes through the
        // same functions.
        "spawn" | "spawn-hold" | "wait-handle" | "kill-handle" | "pty" => {
            crate::process_modes::run(cap, mode, args)
        }
        "fs-write" => {
            let (Some(scope), Some(path)) = (
                args.get("scope").and_then(|v| v.as_str()),
                args.get("path").and_then(|v| v.as_str()),
            ) else {
                return fail(CapabilityError::Invalid(
                    "fs-write needs scope and path".to_string(),
                ));
            };
            let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
            match cap
                .fs_write(scope, path, content.as_bytes())
                .and_then(|()| cap.fs_stat(scope, path))
            {
                Ok((is_dir, len)) => ModeOutcome {
                    ok: true,
                    text: format!("fs-write: dir={is_dir} len={len}"),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        // Exercises `process.write-stdin` and `read-stderr` alongside spawn;
        // the report is boolean so the two delivery modes agree regardless of
        // how much the child printed.
        "process-io" => {
            let (Some(program), Some(cwd)) = (
                args.get("program").and_then(|v| v.as_str()),
                args.get("cwd").and_then(|v| v.as_str()),
            ) else {
                return fail(CapabilityError::Invalid(
                    "process-io needs program and cwd".to_string(),
                ));
            };
            let program_args = string_list(args.get("args"));
            let stdin = args.get("stdin").and_then(|v| v.as_str()).unwrap_or("");
            let handle = match cap.process_spawn(program, &program_args, cwd) {
                Ok(handle) => handle,
                Err(err) => return fail(err),
            };
            let wrote = cap.process_write_stdin(handle, stdin.as_bytes()).is_ok();
            let read_err = cap.process_read_stderr(handle, 4096).is_ok();
            let _ = cap.process_kill(handle);
            ModeOutcome {
                ok: true,
                text: format!("process-io stdin={wrote} stderr={read_err}"),
                extras: Default::default(),
            }
        }
        // Exercises `pty.write` and `pty.resize`; no output is read or waited
        // on, so the two modes agree without depending on terminal timing.
        "pty-io" => {
            let (Some(program), Some(cwd)) = (
                args.get("program").and_then(|v| v.as_str()),
                args.get("cwd").and_then(|v| v.as_str()),
            ) else {
                return fail(CapabilityError::Invalid(
                    "pty-io needs program and cwd".to_string(),
                ));
            };
            let program_args = string_list(args.get("args"));
            let handle = match cap.pty_spawn(program, &program_args, cwd, 24, 80) {
                Ok(handle) => handle,
                Err(err) => return fail(err),
            };
            let resized = cap.pty_resize(handle, 30, 100).is_ok();
            let wrote = cap.pty_write(handle, b"\r").is_ok();
            let _ = cap.pty_kill(handle);
            ModeOutcome {
                ok: true,
                text: format!("pty-io resize={resized} write={wrote}"),
                extras: Default::default(),
            }
        }
        _ => ModeOutcome {
            ok: false,
            text: format!("unknown mode {mode}"),
            extras: Default::default(),
        },
    }
}

/// The pre-tool policy both modes run: tool names carry the verdict so
/// a native and a wasm build agree without configuration.
pub fn pre_tool_action(name: &str) -> lca_protocol::HookAction {
    use lca_protocol::HookAction;
    if name.starts_with("probe-deny") {
        HookAction::Deny("conformance policy denied this tool".to_string())
    } else {
        HookAction::Allow
    }
}

/// Build a protocol result from an outcome (the native path).
pub fn outcome_to_result(call_id: &str, outcome: ModeOutcome) -> ToolResult {
    ToolResult {
        call_id: call_id.to_string(),
        status: mode_status(&outcome),
        content: outcome.text,
        truncated: false,
        images: Vec::new(),
        extras: outcome.extras,
        // Gh #214: stamped by the turn's dispatch timer (native
        // handles run inside it).
        duration_ms: None,
        exit_code: None,
        full_output_path: None,
        nested: Vec::new(),
    }
}

mod autocomplete_trigger_shared;
mod dialogs;
mod questionnaire;
use questionnaire::ask_questionnaire;
mod editor_component_shared;
mod scripts;
mod tool_card_shared;

pub use autocomplete_trigger_shared::prefixes as autocomplete_trigger_prefixes;
pub use editor_component_shared::{editor_component_script, editor_component_should_trap};
pub use scripts::{
    compact_excerpts, compact_script, provider_models, provider_models_default, reasoning_report,
    scripted_events, scripted_events_for, scripted_login, scripted_login_options,
    scripted_login_submit, scripted_logout, scripted_usage, scripted_usage_report,
    scripted_usage_report_with, transform_script, ui_event_script, ui_script,
};
pub use tool_card_shared::{tool_card_script, tool_card_should_trap};

// ---------------------------------------------------------------------------
// Native delivery mode (compiled into the host, unsandboxed, labeled so)
// ---------------------------------------------------------------------------

mod command;
// Gh #353: the declared output schema and its payloads, split off for gate 11
// with the names re-exported below so `crate::OUTPUT_SCHEMA` and friends keep
// their paths.
mod process_modes;
mod specs;
mod structured;

// The command fixture's two names, at the crate root where their callers (the
// native handle, the wasm bridge, the conformance diff) already name them.
pub use command::{command_leaf, invoke_command, invoke_command_argv};
pub use specs::{catalog_specs, schema_json};
pub use structured::{
    OUTPUT_SCHEMA, output_schema_value, schema_extras, structured_bad, structured_ok,
};

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
pub use native::{NativeCap, NativeConformance};

// ---------------------------------------------------------------------------
// WASM delivery mode
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// WASM delivery mode: one component exporting every world
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod tool_world;

// ---------------------------------------------------------------------------
// WASM delivery mode: the tool-catalog world (gh #77)
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod catalog_world;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod command_world;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod command_argv_world;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod hooks_world;
// ---------------------------------------------------------------------------
// WASM delivery mode: the new hooks worlds (gh #45)
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod hooks_message;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod hooks_tool_call;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod hooks_tool_result;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod hooks_stream;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod hooks_stream_guard;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod hooks_settle;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod hooks_compaction;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod hooks_cache;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod hooks_trust;

// ---------------------------------------------------------------------------
// WASM delivery mode: the provider world
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod provider_world;

// ---------------------------------------------------------------------------
// WASM delivery mode: the compaction world
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod compaction_world;

// ---------------------------------------------------------------------------
// WASM delivery mode: the context-transform world
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod transform_world;

// ---------------------------------------------------------------------------
// WASM delivery mode: the ui world
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod ui_world;

// ---------------------------------------------------------------------------
// WASM delivery mode: the serve-http world (gh #363, ADR-0049)
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod serve_http_world;

// ---------------------------------------------------------------------------
// WASM delivery mode: the tool-renderer world (gh #407 §4.4)
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod tool_card_world;

// ---------------------------------------------------------------------------
// WASM delivery mode: the editor-component world (gh #407 §4.4)
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod editor_component_world;

// ---------------------------------------------------------------------------
// WASM delivery mode: the autocomplete-trigger world (gh #408)
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod autocomplete_trigger_world;

// ---------------------------------------------------------------------------
// The `serve-http` script both delivery modes share (NFR-25)
// ---------------------------------------------------------------------------

/// One request as the conformance probe receives it, in the mode-independent
/// shape both halves convert from (WIT records on one side, the host's own
/// record on the other).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServeHttpProbe {
    /// Request method.
    pub method: String,
    /// The stripped path the host handed over.
    pub path: String,
    /// Everything after `?`.
    pub query: String,
    /// Headers with lower-cased names.
    pub headers: Vec<(String, String)>,
    /// Request body.
    pub body: Vec<u8>,
}

/// What the probe answers, identical in both delivery modes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServeHttpOutcome {
    /// A real response.
    Answer {
        /// Status code.
        status: u16,
        /// Headers.
        headers: Vec<(String, String)>,
        /// Body.
        body: Vec<u8>,
    },
    /// The capability was not granted (the WIT `error::not-granted` case).
    NotGranted(String),
    /// The handler failed (the WIT `error::failed` case).
    Failed(String),
}

/// The path the probe expects to be stripped *to*, so a host that forwarded the
/// mounted path produces a visibly different answer rather than a plausible one.
pub const SERVE_HTTP_PREFIX_PATH: &str = "/index.html";

/// The shared `serve-http` script: one function, two delivery modes.
///
/// The three answers the obligation requires:
///
/// - **Granted**: the mounted path `/index.html` reaches the handler as
///   `/index.html`, and the answer names it. This is the prefix-stripping
///   contract, and a host that passed `/<session>/<ext>/index.html` through
///   would fail it in both modes at once.
/// - **Parameter mismatch**: a path that is not the expected one still answers,
///   but with a distinguishing body, so a wrong route is visible rather than
///   silently accepted.
/// - **Denied**: a request carrying the denial marker answers `not-granted`,
///   which is the shape a host that revoked the grant produces.
pub fn serve_http_answer(base_url: &str, request: &ServeHttpProbe) -> ServeHttpOutcome {
    // A host that revoked the grant mid-session produces this: the guest's own
    // refusal path, exercised without needing a second manifest.
    if request
        .headers
        .iter()
        .any(|(name, value)| name.eq_ignore_ascii_case("x-conformance-deny") && value == "1")
    {
        return ServeHttpOutcome::NotGranted("serve-http is not granted".to_string());
    }
    if request.method != "GET" {
        return ServeHttpOutcome::Failed(format!(
            "the probe only answers GET, got {}",
            request.method
        ));
    }
    // The stripping assertion. `base_url` is the mount point the host
    // computed, so echoing both proves the two agree without either side
    // having to construct the other's value.
    let body = if request.path == SERVE_HTTP_PREFIX_PATH {
        format!(
            "stripped={};base={base_url};query={}",
            request.path, request.query
        )
    } else {
        format!("unexpected path {};base={base_url}", request.path)
    };
    ServeHttpOutcome::Answer {
        status: 200,
        headers: vec![(
            "content-type".to_string(),
            "text/plain; charset=utf-8".to_string(),
        )],
        body: body.into_bytes(),
    }
}
