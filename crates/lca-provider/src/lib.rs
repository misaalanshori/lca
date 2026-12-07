//! The provider trait, streaming types, and the host-side tool-call
//! accumulator.
//!
//! The core calls providers through this trait; the accumulator here joins
//! argument fragments keyed by call identifier, because the host is the side
//! that knows the tool schema (ADR-0004). No vendor logic lives in this
//! crate (FR-PROV-1).

#![forbid(unsafe_code)]

use std::future::Future;
use std::pin::Pin;

use lca_protocol::{StreamEvent, ToolCall};

// The provider-world data types live in the protocol crate now that the
// dispatch trait needs them; re-exported here so existing call sites do
// not change.
pub use lca_protocol::{CompletionRequest, ModelInfo};

/// A boxed future, the hand-rolled async surface that keeps this crate on
/// the documented dependency list.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Where a provider's events go: a bounded channel the host drains while
/// rendering (streaming is host-driven polling, ADR-0004).
pub type EventSender = tokio::sync::mpsc::Sender<StreamEvent>;

/// The zero-provider state (FR-PROV-9): a valid state the interface opens
/// into, reports "no model" for, and recovers from interactively. It is
/// the fallback when no enabled provider answers the configured name, so
/// the interactive surface is never lockable from the inside - a user who
/// disables the only provider still has a UI to bring one back with.
///
/// Every call fails with a typed, non-retryable error naming the fix. A
/// turn can never silently succeed against nothing.
pub struct NoProvider {
    name: String,
}

impl NoProvider {
    /// A stand-in for the configured provider `name`.
    pub fn new(name: impl Into<String>) -> Self {
        NoProvider { name: name.into() }
    }
}

impl Provider for NoProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn list_models(&self) -> Vec<ModelInfo> {
        Vec::new()
    }

    fn stream(
        &self,
        _request: CompletionRequest,
        _tx: EventSender,
    ) -> BoxFuture<Result<(), ProviderError>> {
        let name = self.name.clone();
        Box::pin(async move {
            Err(ProviderError::new(
                format!(
                    "No model is available: no enabled provider answers `{name}`. \
                     Use /login to sign in to one, or `lca ext enable <name>`."
                ),
                "no-model",
                false,
            ))
        })
    }
}

/// How a provider call failed. `retryable` decides whether the core retries
/// (FR-CORE-6) and feeds the headless `error` envelope's class.
///
/// **`#[non_exhaustive]` (gh #560).** A struct literal outside this crate could
/// pair `class: "auth"` with `retryable: true` - a failure that says "permanent,
/// do not retry" and "retry me" at once - and every consumer downstream
/// (`StopReason`, the headless envelope, the retry loop) would believe both.
/// The three fields are one classification, so the only way to build one from
/// outside is [`ProviderError::new`], which keeps the class vocabulary open
/// (`&'static str` is a documented contract, `docs/headless.md`) while making
/// the inconsistent combination unrepresentable.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
#[non_exhaustive]
pub struct ProviderError {
    /// What went wrong, human-readable.
    pub message: String,
    /// Class for the headless envelope (`docs/headless.md`).
    pub class: &'static str,
    /// Whether a retry could succeed (FR-CORE-6).
    pub retryable: bool,
}

impl ProviderError {
    /// A failure, classified.
    ///
    /// The class is a **string, not an enum**, because `docs/headless.md` pins
    /// its values as the headless envelope's contract: a kit may report a class
    /// the core has not enumerated (`no-model`, a wire kit's own `rate-limit`)
    /// and the envelope must still carry it. `retryable` is the caller's
    /// judgement of that same fact.
    #[must_use]
    pub fn new(message: impl Into<String>, class: &'static str, retryable: bool) -> Self {
        ProviderError {
            message: message.into(),
            class,
            retryable,
        }
    }

    /// A retryable transport failure.
    pub fn transport(message: impl Into<String>) -> Self {
        ProviderError::new(message, "transport", true)
    }

    /// A permanent authentication failure.
    pub fn auth(message: impl Into<String>) -> Self {
        ProviderError::new(message, "auth", false)
    }

    /// A permanent invalid-request failure.
    pub fn invalid(message: impl Into<String>) -> Self {
        ProviderError::new(message, "invalid", false)
    }
}

/// What the core calls to obtain a completion. The Phase 1 shape covers the
/// compiled-in backend and the fake (ADR-0013); Phase 3 wraps this same
/// trait around the `provider` world's ABI.
pub trait Provider: Send + Sync {
    /// Extension-style name, e.g. `openai-compatible`.
    fn name(&self) -> &str;

    /// Models to offer in the picker (FR-PROV-2).
    fn list_models(&self) -> Vec<ModelInfo>;

    /// Start a completion: push typed events into `tx` as they arrive, then
    /// return. Dropping the sender (or aborting the task that runs this
    /// future) cancels the stream (FR-CONC-3).
    fn stream(
        &self,
        request: CompletionRequest,
        tx: EventSender,
    ) -> BoxFuture<Result<(), ProviderError>>;
}

/// Failures the host records when a provider's stream breaks the protocol.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    /// An argument delta arrived with no open start (FR-PROV-8).
    #[error("argument delta for `{call_id}` with no open start event")]
    DeltaWithoutStart {
        /// The offending call identifier.
        call_id: String,
    },
    /// An end event arrived with no open start.
    #[error("tool call end for `{call_id}` with no open start event")]
    EndWithoutStart {
        /// The offending call identifier.
        call_id: String,
    },
    /// Two starts for one identifier (ADR-0004 failure-path list).
    #[error("duplicate tool call start for `{call_id}`")]
    DuplicateStart {
        /// The duplicated call identifier.
        call_id: String,
    },
    /// The stream ended while a call was still open; the call is discarded
    /// (`docs/flows.md`, streaming pipeline).
    #[error("stream ended with tool call `{call_id}` still open")]
    StreamEndedWithOpenCall {
        /// The abandoned call identifier.
        call_id: String,
    },
    /// A second start arrived for an id that had **already ended** (gh #624).
    ///
    /// Distinct from [`ProtocolError::DuplicateStart`], which is two starts
    /// while the call was still open: this one is a reused identifier, and it is
    /// the case that used to re-open a closed slot and publish the same call
    /// twice.
    #[error("tool call `{call_id}` started again after it had ended")]
    ReopenedClosedCall {
        /// The reused call identifier.
        call_id: String,
    },
}

/// One tool-call id's state for the whole response (gh #624, ADR-0004).
///
/// The old shape kept only the *open* calls in a `Vec`, so "never seen",
/// "already ended" and "discarded" were all the same state: a reused call id
/// re-opened a slot that had already been reported closed, and the response
/// ended with the same call twice. A slot is never removed - a `Closed` or
/// `Discarded` entry is a tombstone that keeps the id unusable for the rest of
/// the response.
#[derive(Debug)]
enum Slot {
    /// A start arrived and no end has.
    Open {
        /// The tool name the start declared.
        name: String,
        /// The fragments joined so far.
        arguments: String,
        /// A second start arrived for this id (gh #305): the fragments may be
        /// stitched across a reset boundary, so the call never runs.
        poisoned: bool,
    },
    /// Ended cleanly: its `ToolCall` is in `closed`, and the id is a tombstone.
    Closed,
    /// Ended while poisoned, or re-opened after an end: nothing here may run.
    Discarded,
}

/// What one finished stream yielded (gh #624).
#[derive(Debug, Default)]
pub struct Accumulated {
    /// The calls that opened and closed cleanly, in the order they closed.
    pub calls: Vec<ToolCall>,
    /// Every protocol violation the stream committed.
    pub errors: Vec<ProtocolError>,
    /// Calls still open when the stream ended, in start order. They are **not**
    /// in `calls`, and a non-empty list means the response was cut mid-call: the
    /// host must treat it as a truncation, never run the batch, and never let a
    /// decoder invent the missing end.
    pub incomplete: Vec<String>,
}

/// Accumulates streamed tool-call fragments keyed by call identifier
/// (ADR-0004: argument accumulation belongs to the host).
#[derive(Debug, Default)]
pub struct ToolCallAccumulator {
    /// Every id ever seen, in start order, with its state (gh #624).
    slots: Vec<(String, Slot)>,
    closed: Vec<ToolCall>,
    errors: Vec<ProtocolError>,
}

impl ToolCallAccumulator {
    fn slot_mut(&mut self, call_id: &str) -> Option<&mut Slot> {
        self.slots
            .iter_mut()
            .find(|(id, _)| id == call_id)
            .map(|(_, slot)| slot)
    }

    /// Feed one stream event; only the tool-call cases matter here.
    pub fn handle(&mut self, event: StreamEvent) {
        match event {
            StreamEvent::ToolCallStart { call_id, name } => {
                // Poison rather than rebrand (gh #305). Overwriting the name and
                // clearing the fragments is what made the truncated call look
                // runnable: `ToolCallEnd` then moved it into `closed` with
                // arguments assembled from the wrong start.
                let seen = match self.slot_mut(&call_id) {
                    Some(Slot::Open { poisoned, .. }) => {
                        *poisoned = true;
                        Ok(())
                    }
                    // Gh #624: an id that already ended is a tombstone. A second
                    // start is discarded and reported - re-opening it is what
                    // published one call twice in `calls`.
                    Some(Slot::Closed | Slot::Discarded) => Err(()),
                    None => {
                        self.slots.push((
                            call_id.clone(),
                            Slot::Open {
                                name,
                                arguments: String::new(),
                                poisoned: false,
                            },
                        ));
                        return;
                    }
                };
                self.errors.push(if seen.is_ok() {
                    ProtocolError::DuplicateStart { call_id }
                } else {
                    ProtocolError::ReopenedClosedCall { call_id }
                });
            }
            StreamEvent::ToolCallArgDelta { call_id, delta } => {
                match self.slot_mut(&call_id) {
                    Some(Slot::Open { arguments, .. }) => arguments.push_str(&delta),
                    // A fragment for an ended or discarded call is as orphaned
                    // as one for an id never seen: it may not attach to
                    // anything.
                    Some(Slot::Closed | Slot::Discarded) | None => self
                        .errors
                        .push(ProtocolError::DeltaWithoutStart { call_id }),
                }
            }
            StreamEvent::ToolCallArgsReplace { call_id, arguments } => {
                match self.slot_mut(&call_id) {
                    // Gh #624: the provider's terminal event is its last word on the
                    // payload, so it **replaces** rather than appends - that is how a
                    // rewritten `.done` reaches the call the host will run.
                    Some(Slot::Open {
                        arguments: held, ..
                    }) => *held = arguments,
                    Some(Slot::Closed | Slot::Discarded) | None => self
                        .errors
                        .push(ProtocolError::DeltaWithoutStart { call_id }),
                }
            }
            StreamEvent::ToolCallEnd { call_id } => {
                let taken = match self.slot_mut(&call_id) {
                    Some(Slot::Open {
                        name,
                        arguments,
                        poisoned,
                    }) => Some((std::mem::take(name), std::mem::take(arguments), *poisoned)),
                    _ => None,
                };
                match taken {
                    Some((name, arguments, false)) => {
                        // Gh #641: a tool with no parameters streams no
                        // `input_json_delta`, so the joined string is empty - and
                        // the wire's own spelling for an empty argument object is
                        // `{}`. Without this the closed call carried `""` and
                        // `validate_arguments` refused every parameterless tool
                        // with `EOF while parsing a value`.
                        let arguments = if arguments.is_empty() {
                            "{}".to_string()
                        } else {
                            arguments
                        };
                        self.closed.push(ToolCall {
                            call_id: call_id.clone(),
                            name,
                            arguments,
                            parent_call_id: None,
                        });
                        if let Some(slot) = self.slot_mut(&call_id) {
                            *slot = Slot::Closed;
                        }
                    }
                    Some((_, _, true)) => {
                        if let Some(slot) = self.slot_mut(&call_id) {
                            *slot = Slot::Discarded;
                        }
                    }
                    None => self.errors.push(ProtocolError::EndWithoutStart { call_id }),
                }
            }
            _ => {}
        }
    }

    /// Wrap up after the stream: every call still open is **incomplete**, never
    /// a call. The decoders do not invent the missing end (gh #624): a provider
    /// whose protocol ends a call at EOF states that in its own framing, so an
    /// end that never arrived means the response was cut.
    ///
    /// A poisoned call was already reported as [`ProtocolError::DuplicateStart`]
    /// and is discarded without counting as a truncation - one defect, one
    /// report.
    pub fn finish(mut self) -> Accumulated {
        let mut incomplete = Vec::new();
        for (call_id, slot) in &mut self.slots {
            if let Slot::Open { poisoned, .. } = slot {
                if *poisoned {
                    *slot = Slot::Discarded;
                } else {
                    incomplete.push(call_id.clone());
                }
            }
        }
        for call_id in &incomplete {
            self.errors.push(ProtocolError::StreamEndedWithOpenCall {
                call_id: call_id.clone(),
            });
        }
        Accumulated {
            calls: self.closed,
            errors: self.errors,
            incomplete,
        }
    }

    /// Errors recorded so far, without consuming the accumulator.
    pub fn errors(&self) -> &[ProtocolError] {
        &self.errors
    }
}

/// Parse a completed call's joined argument string: the host parses once,
/// after joining (ADR-0004).
pub fn validate_arguments(call: &ToolCall) -> Result<serde_json::Value, serde_json::Error> {
    serde_json::from_str(&call.arguments)
}

/// Why a tool call's arguments failed schema validation (extension
/// authoring guide; the host validates before it calls `execute`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchemaError {
    /// The argument string is not valid JSON.
    #[error("not valid JSON: {0}")]
    Json(String),
    /// A value's JSON type does not match the schema's `type`.
    ///
    /// Gh #353 added `found`: a refusal that names only what was wanted leaves
    /// the author guessing whether they sent a string where a number goes or a
    /// number where a string does, and the same copy now serves the *result*
    /// crossing, where the payload may not be in front of the reader.
    #[error("{path}: expected {expected}, found {found}")]
    Type {
        /// The dotted path (or array index) that failed.
        path: String,
        /// The schema's expected JSON type.
        expected: String,
        /// The JSON type the value actually had.
        found: String,
    },
    /// A schema-required key is absent.
    #[error("{path}.{key} is required")]
    Required {
        /// The object's dotted path.
        path: String,
        /// The missing key.
        key: String,
    },
}

/// Validate a tool call's arguments against its JSON-schema `parameters`
/// before the host calls `execute` (extension authoring guide). Covers the
/// subset the project's tools declare - `object`/`array`/`string`/`integer`/
/// `number`/`boolean`/`null` types, union type arrays, `enum`, `required`, and
/// `items` - and names the offending field. Unknown type keywords are ignored
/// rather than rejected.
///
/// Two omissions were live before gh #306: a `type` given as an *array*
/// (`["string", "null"]`, the standard spelling for nullable) made the
/// `let-else` fall through, so the whole subtree went unvalidated; and `enum`
/// was never inspected, so `extensions/project-memory`'s
/// `"scope": {"enum": ["project", "global"]}` accepted anything.
pub fn validate_against_schema(
    schema: &serde_json::Value,
    arguments: &str,
) -> Result<(), SchemaError> {
    let value: serde_json::Value =
        serde_json::from_str(arguments).map_err(|err| SchemaError::Json(err.to_string()))?;
    validate_value(schema, &value, "$")
}

/// The JSON type name of a value, for a refusal that says what it found.
fn type_name(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
    .to_string()
}

/// Whether `value` satisfies one JSON Schema type name. An unrecognized name
/// matches everything: the validator models the vocabulary the project ships
/// and leaves newer keywords alone rather than rejecting them.
fn matches_type_name(expected: &str, value: &serde_json::Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

/// Check a schema's `type` (a name or a union of names) against `value`.
fn check_type(
    schema: &serde_json::Value,
    value: &serde_json::Value,
    path: &str,
) -> Result<(), SchemaError> {
    match schema.get("type") {
        Some(serde_json::Value::String(expected)) => {
            if matches_type_name(expected, value) {
                Ok(())
            } else {
                Err(SchemaError::Type {
                    path: path.to_string(),
                    expected: expected.clone(),
                    found: type_name(value),
                })
            }
        }
        Some(serde_json::Value::Array(types)) => {
            let names: Vec<&str> = types.iter().filter_map(serde_json::Value::as_str).collect();
            // An array with no usable names constrains nothing, same rule as
            // an unknown keyword.
            if names.is_empty() || names.iter().any(|name| matches_type_name(name, value)) {
                Ok(())
            } else {
                Err(SchemaError::Type {
                    path: path.to_string(),
                    expected: names.join(" | "),
                    found: type_name(value),
                })
            }
        }
        _ => Ok(()),
    }
}

/// Check a schema's `enum`, when present. Any JSON value may be a member.
fn check_enum(
    schema: &serde_json::Value,
    value: &serde_json::Value,
    path: &str,
) -> Result<(), SchemaError> {
    let Some(allowed) = schema.get("enum").and_then(serde_json::Value::as_array) else {
        return Ok(());
    };
    if allowed.is_empty() || allowed.iter().any(|candidate| candidate == value) {
        return Ok(());
    }
    Err(SchemaError::Type {
        path: path.to_string(),
        expected: format!("one of {allowed:?}"),
        found: type_name(value),
    })
}

fn validate_value(
    schema: &serde_json::Value,
    value: &serde_json::Value,
    path: &str,
) -> Result<(), SchemaError> {
    // Both constraints run regardless of how `type` is spelled, and both run
    // even when `type` is absent: an `enum` is a constraint on its own, and a
    // `type`-less schema may still carry `properties` (gh #306).
    check_type(schema, value, path)?;
    check_enum(schema, value, path)?;
    // Structural recursion keys off the *value*, not the declared type, so an
    // object admitted by `["object", "null"]` - or by a schema with no `type`
    // at all - still has its children validated.
    match value {
        serde_json::Value::Object(map) => {
            if let Some(required) = schema.get("required").and_then(|r| r.as_array()) {
                for key in required.iter().filter_map(serde_json::Value::as_str) {
                    if !map.contains_key(key) {
                        return Err(SchemaError::Required {
                            path: path.to_string(),
                            key: key.to_string(),
                        });
                    }
                }
            }
            if let Some(properties) = schema.get("properties").and_then(|p| p.as_object()) {
                for (key, subschema) in properties {
                    if let Some(sub) = map.get(key) {
                        validate_value(subschema, sub, &format!("{path}.{key}"))?;
                    }
                }
            }
        }
        serde_json::Value::Array(items) => {
            if let Some(item_schema) = schema.get("items") {
                for (index, item) in items.iter().enumerate() {
                    validate_value(item_schema, item, &format!("{path}[{index}]"))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}
