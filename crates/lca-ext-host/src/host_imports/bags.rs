//! The **bags and state** capability domains: `log`, `resources`, `state`, the
//! `lca:ext/types` instantiation (ADR-0030/0032, FR-EXT-9), and the session's
//! own turn feed (gh #354, ADR-0052) - all four answer *what the extension may
//! read about itself*, which is the unit a reviewer reasons about here.

use lca_protocol::CapabilityError;

use crate::HostState;
use crate::lock;

/// Gh #4: the host's wall clock, in milliseconds since the Unix epoch.
///
/// Shared by the `lca:host/clock` import and the native delivery mode, so a
/// native twin and a WASM guest read the same clock. A system clock set before
/// the epoch answers `0` rather than wrapping to a huge value.
pub(crate) fn host_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

impl lca_ext_abi::host::hooks::lca::host::clock::Host for HostState {
    /// Gh #4: the host's system clock reading. Always granted like `log`:
    /// reading the clock is not a consent-gated act, so there is no grant
    /// check here and nothing to record.
    fn now_ms(&mut self) -> u64 {
        host_now_ms()
    }
}

impl lca_ext_abi::host::tool::lca::host::log::Host for HostState {
    fn trace(&mut self, message: String) {
        self.record_log(message);
    }
    fn debug(&mut self, message: String) {
        self.record_log(message);
    }
    fn info(&mut self, message: String) {
        self.record_log(message);
    }
    fn warn(&mut self, message: String) {
        self.record_log(message);
    }
    fn error(&mut self, message: String) {
        self.record_log(message);
    }
}

/// The `trust` import's two answers (gh #634, gh #192 P3): the live folder
/// trust bit and the one-line notify-once channel. The `tool` world is the
/// interface's canonical registration now, so this one Host impl serves the
/// tool, tool-catalog, command, hooks and context-transform worlds alike.
impl lca_ext_abi::host::tool::lca::host::trust::Host for HostState {
    /// Gh #634: the host's own trust answer, asked live. A guest that gates
    /// untrusted workspace content (memory files, project scripts) asks at the
    /// moment it reads, so a `/trust` mid-session is honoured on the next call.
    fn project_trusted(&mut self) -> bool {
        (self.trusted)()
    }

    /// Gh #634: one line, once per session per key, capped per extension.
    fn notify_once(&mut self, key: String, message: String) {
        let admitted = crate::lock(&self.notices).admit(&key);
        if admitted {
            lca_permissions::DialogPrompt::notify(&mut self.dialogs, &message, "info");
        }
    }
}

impl lca_ext_abi::host::tool::lca::host::resources::Host for HostState {
    fn list_resources(
        &mut self,
        prefix: String,
    ) -> Result<
        Vec<lca_ext_abi::host::tool::lca::host::resources::ResourceEntry>,
        lca_ext_abi::host::tool::lca::host::resources::Error,
    > {
        self.cap
            .resource_list(&prefix)
            .map(|entries| {
                entries
                    .into_iter()
                    .map(|(path, size)| {
                        lca_ext_abi::host::tool::lca::host::resources::ResourceEntry { path, size }
                    })
                    .collect()
            })
            .map_err(resources_error)
    }

    fn read(
        &mut self,
        path: String,
    ) -> Result<Vec<u8>, lca_ext_abi::host::tool::lca::host::resources::Error> {
        self.cap.resource_read(&path).map_err(resources_error)
    }
}

fn resources_error(err: CapabilityError) -> lca_ext_abi::host::tool::lca::host::resources::Error {
    use lca_ext_abi::host::tool::lca::host::resources::Error as E;
    match err {
        CapabilityError::Permission(detail) | CapabilityError::NotGranted(detail) => {
            E::Permission(detail)
        }
        CapabilityError::NotFound(detail) => E::NotFound(detail),
        CapabilityError::Io(detail)
        | CapabilityError::Invalid(detail)
        | CapabilityError::Timeout(detail) => E::Invalid(detail),
    }
}

impl lca_ext_abi::host::tool::lca::host::state::Host for HostState {
    fn read(&mut self, key: String) -> Option<Vec<u8>> {
        self.cap.state_read(&key).unwrap_or(None)
    }

    fn write(
        &mut self,
        key: String,
        value: Vec<u8>,
    ) -> Result<(), lca_ext_abi::host::tool::lca::host::state::Error> {
        self.cap.state_write(&key, &value).map_err(state_error)
    }

    fn delete(
        &mut self,
        key: String,
    ) -> Result<(), lca_ext_abi::host::tool::lca::host::state::Error> {
        self.cap.state_delete(&key).map_err(state_error)
    }

    fn list_keys(
        &mut self,
    ) -> Result<
        Vec<lca_ext_abi::host::tool::lca::host::state::StateEntry>,
        lca_ext_abi::host::tool::lca::host::state::Error,
    > {
        self.cap
            .state_list()
            .map(|entries| {
                entries
                    .into_iter()
                    .map(
                        |(key, size)| lca_ext_abi::host::tool::lca::host::state::StateEntry {
                            key,
                            size,
                        },
                    )
                    .collect()
            })
            .map_err(state_error)
    }
}

fn state_error(err: CapabilityError) -> lca_ext_abi::host::tool::lca::host::state::Error {
    use lca_ext_abi::host::tool::lca::host::state::Error as E;
    match err {
        CapabilityError::Invalid(detail) => E::Invalid(detail),
        CapabilityError::Permission(detail) | CapabilityError::NotGranted(detail) => {
            E::Permission(detail)
        }
        CapabilityError::NotFound(detail)
        | CapabilityError::Io(detail)
        | CapabilityError::Timeout(detail) => E::Io(detail),
    }
}

impl lca_ext_abi::host::tool::lca::ext::types::Host for HostState {}
/// The tool world's `lca:host/types` marker (gh #192 P2): `session-turns`
/// uses the host package's message record.
impl lca_ext_abi::host::tool::lca::host::types::Host for HostState {}

/// The `session-turns` import (gh #354, ADR-0052): the conversation the command
/// guest is running in, through the same display view the transcript reads.
///
/// No consent text and no manifest capability: reading the session one is
/// already inside is not a grant-gated act. What *is* enforced here is the
/// bound - [`lca_tools::MAX_TURNS`], [`lca_tools::MAX_TURN_TEXT`] and
/// [`lca_tools::MAX_FEED_TEXT`] - because the guest author's obligation (not to
/// quote what the untrusted-project rule excludes) is theirs, while "one
/// command cannot pull an unbounded document" is the host's.
impl lca_ext_abi::host::command::lca::host::session_turns::Host for HostState {
    /// Gh #224: the active session's id, always granted like the feed. Both
    /// the command and hooks worlds read it to key a per-session snapshot store
    /// in the extension's own `private` scope.
    fn session_id(&mut self) -> Option<String> {
        self.cap.current_session_id()
    }

    fn get_recent_turns(
        &mut self,
        max_turns: u32,
    ) -> Vec<lca_ext_abi::host::command::lca::host::types::Message> {
        self.cap
            .recent_turns(max_turns)
            .into_iter()
            .map(to_host_turn)
            .collect()
    }

    fn current_turn(
        &mut self,
    ) -> Option<lca_ext_abi::host::command::lca::host::session_turns::TurnIdentity> {
        self.cap.current_turn_identity().map(to_host_turn_identity)
    }

    fn turn_at(
        &mut self,
        number: u32,
    ) -> Option<lca_ext_abi::host::command::lca::host::session_turns::TurnIdentity> {
        self.cap.turn_identity_at(number).map(to_host_turn_identity)
    }

    fn turn_of_record(
        &mut self,
        record_id: String,
    ) -> Option<lca_ext_abi::host::command::lca::host::session_turns::TurnIdentity> {
        self.cap
            .turn_identity_of_record(&record_id)
            .map(to_host_turn_identity)
    }
}

/// The `session-turns` import for the `tool` world (gh #192 P2): added
/// additively so `js-host` can key its `store`/`load` state by the active
/// session id. Same always-granted contract and the same host answer as the
/// command world's copy above; only the generated record types differ.
impl lca_ext_abi::host::tool::lca::host::session_turns::Host for HostState {
    fn session_id(&mut self) -> Option<String> {
        self.cap.current_session_id()
    }

    fn get_recent_turns(
        &mut self,
        max_turns: u32,
    ) -> Vec<lca_ext_abi::host::tool::lca::host::types::Message> {
        self.cap
            .recent_turns(max_turns)
            .into_iter()
            .map(to_tool_host_turn)
            .collect()
    }

    fn current_turn(
        &mut self,
    ) -> Option<lca_ext_abi::host::tool::lca::host::session_turns::TurnIdentity> {
        self.cap
            .current_turn_identity()
            .map(to_tool_host_turn_identity)
    }

    fn turn_at(
        &mut self,
        number: u32,
    ) -> Option<lca_ext_abi::host::tool::lca::host::session_turns::TurnIdentity> {
        self.cap
            .turn_identity_at(number)
            .map(to_tool_host_turn_identity)
    }

    fn turn_of_record(
        &mut self,
        record_id: String,
    ) -> Option<lca_ext_abi::host::tool::lca::host::session_turns::TurnIdentity> {
        self.cap
            .turn_identity_of_record(&record_id)
            .map(to_tool_host_turn_identity)
    }
}

/// The tool world's generated turn identity (gh #192 P2).
fn to_tool_host_turn_identity(
    identity: lca_tools::TurnIdentity,
) -> lca_ext_abi::host::tool::lca::host::session_turns::TurnIdentity {
    lca_ext_abi::host::tool::lca::host::session_turns::TurnIdentity {
        number: identity.number,
        record_id: identity.record_id,
    }
}

/// The tool world's generated feed message (gh #192 P2).
fn to_tool_host_turn(
    message: lca_tools::TurnMessage,
) -> lca_ext_abi::host::tool::lca::host::types::Message {
    use lca_ext_abi::host::tool::lca::host::types as host_types;
    use lca_ext_abi::host::tool::lca::host::types::MessageRole as host_role;
    host_types::Message {
        role: match message.role {
            lca_protocol::MessageRole::System => host_role::System,
            lca_protocol::MessageRole::User => host_role::User,
            lca_protocol::MessageRole::Assistant => host_role::Assistant,
            lca_protocol::MessageRole::Tool => host_role::Tool,
        },
        content: message.text,
        tool_calls: message
            .tool_calls
            .into_iter()
            .map(|call| host_types::ToolCall {
                call_id: call.call_id,
                name: call.name,
                arguments: call.arguments,
                parent: call.parent_call_id,
                extras: Vec::new(),
            })
            .collect(),
        tool_call_id: message.tool_call_id,
        extras: Vec::new(),
    }
}

/// One active-branch turn identity -> the ABI record (gh #667).
fn to_host_turn_identity(
    identity: lca_tools::TurnIdentity,
) -> lca_ext_abi::host::command::lca::host::session_turns::TurnIdentity {
    lca_ext_abi::host::command::lca::host::session_turns::TurnIdentity {
        number: identity.number,
        record_id: identity.record_id,
    }
}

/// One feed message -> the ABI's `lca:host/types.message` (ADR-0052's crossing).
///
/// The last place a reasoning block could reappear is here, so this is where the
/// feed's promise is kept: [`lca_tools::TurnMessage`] carries a *text* string
/// that a source built from text blocks only, and `extras` is empty because the
/// feed has no reserved keys to publish.
fn to_host_turn(
    message: lca_tools::TurnMessage,
) -> lca_ext_abi::host::command::lca::host::types::Message {
    use lca_ext_abi::host::command::lca::host::types as host_types;
    use lca_ext_abi::host::command::lca::host::types::MessageRole as host_role;
    host_types::Message {
        role: match message.role {
            lca_protocol::MessageRole::System => host_role::System,
            lca_protocol::MessageRole::User => host_role::User,
            lca_protocol::MessageRole::Assistant => host_role::Assistant,
            lca_protocol::MessageRole::Tool => host_role::Tool,
        },
        content: message.text,
        tool_calls: message
            .tool_calls
            .into_iter()
            .map(|call| host_types::ToolCall {
                call_id: call.call_id,
                name: call.name,
                arguments: call.arguments,
                // Gh #149: the feed hands the parent over instead of making the
                // guest split `<parent>/<n>` out of the id.
                parent: call.parent_call_id,
                extras: Vec::new(),
            })
            .collect(),
        tool_call_id: message.tool_call_id,
        extras: Vec::new(),
    }
}

impl HostState {
    pub(crate) fn record_log(&mut self, message: String) {
        let truncated = truncate_bytes(&message, self.log_limit);
        lock(&self.logs).push(truncated);
    }
}

pub(crate) fn truncate_bytes(message: &str, limit: usize) -> String {
    const MARKER: &str = "... [truncated]";
    if message.len() <= limit {
        return message.to_string();
    }
    let keep = limit.saturating_sub(MARKER.len());
    let mut cut = keep.min(message.len());
    while cut > 0 && !message.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{}", &message[..cut], MARKER)
}
