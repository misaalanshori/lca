//! The **session-archive** capability domain (gh #5): the `tool` world's
//! import over prior sessions of this project.
//!
//! Every call goes through `self.cap`'s session-query gate; the host import
//! only maps the engine's types to the WIT records. An ungranted call is the
//! engine's recorded refusal, never data.

use lca_ext_abi::host::tool::lca::host::session_archive::{
    Error as ArchiveError, Host, SessionHit, SessionSummary,
};
use lca_ext_abi::host::tool::lca::host::types::{Message, MessageRole};
use lca_protocol::CapabilityError;

use crate::HostState;

// The world's `types` import has no functions; the `Host` impl only satisfies
// the generated linker's bound (the same empty impl `bags.rs` gives the
// extension-side types interface).
impl lca_ext_abi::host::tool::lca::host::types::Host for HostState {}

fn archive_error(err: CapabilityError) -> ArchiveError {
    match err {
        CapabilityError::NotGranted(detail) | CapabilityError::Permission(detail) => {
            ArchiveError::NotGranted(detail)
        }
        CapabilityError::Invalid(detail)
        | CapabilityError::NotFound(detail)
        | CapabilityError::Timeout(detail) => ArchiveError::Invalid(detail),
        CapabilityError::Io(detail) => ArchiveError::Io(detail),
    }
}

fn role_of(role: lca_protocol::MessageRole) -> MessageRole {
    match role {
        lca_protocol::MessageRole::System => MessageRole::System,
        lca_protocol::MessageRole::User => MessageRole::User,
        lca_protocol::MessageRole::Assistant => MessageRole::Assistant,
        lca_protocol::MessageRole::Tool => MessageRole::Tool,
    }
}

fn host_message(message: lca_tools::TurnMessage) -> Message {
    Message {
        role: role_of(message.role),
        content: message.text,
        tool_calls: message
            .tool_calls
            .into_iter()
            .map(|call| lca_ext_abi::host::tool::lca::host::types::ToolCall {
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

impl Host for HostState {
    fn list_sessions(&mut self, limit: u32) -> Vec<SessionSummary> {
        self.cap
            .session_archive_list(limit)
            .into_iter()
            .map(|row| SessionSummary {
                id: row.id,
                title: row.title,
                updated_ms: row.updated_ms,
                messages: row.messages,
            })
            .collect()
    }

    fn read_session(
        &mut self,
        session_id: String,
        max_turns: u32,
    ) -> Result<Vec<Message>, ArchiveError> {
        self.cap
            .session_archive_read(&session_id, max_turns)
            .map(|messages| messages.into_iter().map(host_message).collect())
            .map_err(archive_error)
    }

    fn search_sessions(
        &mut self,
        query: String,
        limit: u32,
    ) -> Result<Vec<SessionHit>, ArchiveError> {
        self.cap
            .session_archive_search(&query, limit)
            .map(|hits| {
                hits.into_iter()
                    .map(|hit| SessionHit {
                        session_id: hit.session_id,
                        role: role_of(hit.role),
                        turn: hit.turn,
                        snippet: hit.snippet,
                    })
                    .collect()
            })
            .map_err(archive_error)
    }
}
