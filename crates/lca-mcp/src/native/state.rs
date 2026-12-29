//! What one managed MCP server *is* (gh #632), and the view the `/mcp` rows
//! render.
//!
//! The live session lives **inside** `ServerState::Connected`, so "connected
//! with nothing live" - the pair the old two-field row could be observed in - is
//! not a state this type can express. The names are re-exported from
//! `native.rs`, so every caller still says `crate::native::ManagedServer`.

use super::LiveServer;

/// One worker's report: the generation it was started for, and the row it
/// produced (gh #632 §2). The generation travels **with** the row so a stale
/// worker cannot land into a newer table.
pub(crate) type Landed = (u64, ManagedServer);

/// What one managed server is doing (the `/mcp` rows read these).
#[derive(Debug, Clone)]
pub struct ServerStatus {
    /// pi's server name.
    pub name: String,
    /// How the model reaches its tools.
    pub exposure: crate::config::McpExposure,
    /// Which file defined it (edits persist there, or to the
    /// project override).
    pub source: crate::config::ServerSource,
    /// Whether it is switched on.
    pub enabled: bool,
    /// The connection state.
    pub state: ServerStateKind,
    /// How many tools the server **listed** (gh #586): `hidden` entries count,
    /// because the server does have them - they are simply not offered to the
    /// model. Zero unless connected. Counting registered specs made a `hidden`
    /// server read `0 tools` while the server had one, and the same word then
    /// meant two different numbers in two surfaces.
    pub tools: usize,
    /// Whether the live handshake offered resources (gh #585).
    ///
    /// False unless connected: no connection, no claim. That is not the same
    /// statement as "connected and said no" - a server still connecting has
    /// not been asked yet, so the reader must not take `false` as a denial.
    pub offers_resources: bool,
    /// Connection notes: a list that was cut short, a protocol version this
    /// LCA does not know (gh #734). Empty when there is nothing to say.
    pub notes: Vec<String>,
    /// The protocol version the live connection speaks (gh #767); `None`
    /// unless connected.
    pub protocol: Option<String>,
}

/// The one connected-state label every surface shows (gh #734):
/// `connected (120 tools)` or `connected (120 tools; list cut short: ...)`.
pub(crate) fn connected_label(tools: usize, notes: &[String]) -> String {
    if notes.is_empty() {
        format!("connected ({tools} tools)")
    } else {
        format!("connected ({tools} tools; {})", notes.join("; "))
    }
}

/// One managed server's connection state.
#[derive(Debug, Clone)]
pub enum ServerStateKind {
    /// Handshook and listed.
    Connected,
    /// Kept without connecting.
    Disabled,
    /// A background worker is connecting it (gh #418 Phase E: a slow or
    /// hanging server must not hold up the interface, so startup returns
    /// immediately and the row says so instead of lying about "Failed").
    Connecting,
    /// The handshake failed; the string names the cause.
    Failed(String),
    /// The server wants OAuth; the string says which scopes.
    NeedsSignIn(String),
}

/// What one managed server *is* (gh #632): the live handle lives **inside**
/// `Connected`, so "connected with nothing live" cannot be written down.
///
/// The old shape kept `state: ServerStateKind` and `live: Option<LiveServer>` as
/// two independent fields, and a reader could observe the pair
/// `(Connected, None)` - "connected (0 tools)" - in the window
/// `rebuild_connecting` opened between shutting a session down and installing
/// its replacement. Encoding the handle in the variant removes the window rather
/// than narrowing it: there is no `live` field to be out of step with a state.
pub enum ServerState {
    /// Kept without connecting.
    Disabled,
    /// A background worker of this **generation** is connecting it (gh #418
    /// Phase E: a slow server must not hold up the interface).
    Connecting {
        /// The rebuild that spawned the worker. A landing is accepted only by
        /// the placeholder of its own generation (gh #632 §2), so a worker from
        /// before a `/mcp logout` cannot resurrect the session it was built for.
        generation: u64,
    },
    /// Handshook and listed. The live handle is the state.
    Connected {
        /// The session, owned by the row.
        live: LiveServer,
    },
    /// The handshake failed; the string names the cause.
    Failed(String),
    /// The server wants OAuth; the string says which scopes.
    NeedsSignIn(String),
}

impl ServerState {
    /// The public view of this state (no handle: [`ServerStatus`] is what
    /// surfaces render).
    pub(crate) fn kind(&self) -> ServerStateKind {
        match self {
            ServerState::Disabled => ServerStateKind::Disabled,
            ServerState::Connecting { .. } => ServerStateKind::Connecting,
            ServerState::Connected { .. } => ServerStateKind::Connected,
            ServerState::Failed(err) => ServerStateKind::Failed(err.clone()),
            ServerState::NeedsSignIn(detail) => ServerStateKind::NeedsSignIn(detail.clone()),
        }
    }

    /// The live session, when this row has one.
    pub(crate) fn live(&self) -> Option<&LiveServer> {
        match self {
            ServerState::Connected { live } => Some(live),
            _ => None,
        }
    }

    pub(crate) fn is_connecting(&self) -> bool {
        matches!(self, ServerState::Connecting { .. })
    }
}

/// One managed server: its entry and what it is doing.
///
/// Crate-visible because a background worker hands its finished row back to
/// the manager through a channel (gh #418 Phase E); the type never leaves the
/// crate, and [`McpBridge::statuses`] is the public view.
pub struct ManagedServer {
    pub(crate) entry: crate::config::ServerEntry,
    pub(crate) state: ServerState,
}

impl ManagedServer {
    pub(crate) fn status(&self) -> ServerStatus {
        ServerStatus {
            name: self.entry.name.clone(),
            exposure: self.entry.exposure,
            source: self.entry.source,
            enabled: self.entry.enabled,
            state: self.state.kind(),
            tools: self
                .state
                .live()
                .map(|live| live.listing().len())
                .unwrap_or(0),
            offers_resources: self.state.live().is_some_and(LiveServer::offers_resources),
            notes: self
                .state
                .live()
                .map(|live| live.notes().to_vec())
                .unwrap_or_default(),
            protocol: self.state.live().map(|live| live.protocol().to_string()),
        }
    }

    /// Close this row's session, if it has one.
    ///
    /// The row becomes `Disabled` because it no longer is anything: every caller
    /// replaces or clears it on the next line, and leaving it `Connected` with
    /// no session was exactly the state gh #632 removed.
    pub(crate) fn shutdown(&mut self) {
        if let ServerState::Connected { live } =
            std::mem::replace(&mut self.state, ServerState::Disabled)
        {
            live.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #734 - one connected label renders the notes for every surface.
    #[test]
    fn connected_label_includes_the_connection_notes() {
        assert_eq!(connected_label(120, &[]), "connected (120 tools)");
        assert_eq!(
            connected_label(120, &["list cut short: stopped after 50 pages".to_string()]),
            "connected (120 tools; list cut short: stopped after 50 pages)"
        );
    }
}
