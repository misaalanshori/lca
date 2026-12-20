//! The ACP permission bridge: LCA's synchronous approval path becomes an
//! agent→client `session/request_permission` request and a blocking wait.
//!
//! The turn runs on the session worker thread, so blocking there is fine as
//! long as the protocol loop is free to read the client's answer. The callback
//! registers a pending request, sends a `WorkerEvent::PermissionAsk` through
//! the same ordered channel as the turn's `session/update` rows, and waits on a
//! standard channel until the loop resolves it, the turn is cancelled, or the
//! connection closes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, MutexGuard};

use lca_permissions::{Action, Decision, PermissionPrompt, ProposalDiff};
use lca_tools::CancelFlag;
use serde_json::{Value, json};

use super::worker::WorkerEvent;

/// The option ids this server offers in `session/request_permission`.
pub(crate) const ALLOW_ONCE: &str = "allow-once";
pub(crate) const ALLOW_ALWAYS: &str = "allow-always";
pub(crate) const REJECT_ONCE: &str = "reject-once";

/// Process-wide request id mint: one id sequence across every session so a
/// response cannot resolve another session's pending ask.
static NEXT_PERMISSION: AtomicU64 = AtomicU64::new(1);

struct Pending {
    reply: SyncSender<Decision>,
}

/// The shared table one session's permission callbacks and the protocol loop
/// see. Every field is independent; no lock is held across I/O or a wait.
pub(crate) struct PermissionBridge {
    session_id: Mutex<String>,
    events: tokio::sync::mpsc::UnboundedSender<WorkerEvent>,
    pending: Mutex<HashMap<String, Pending>>,
    active_cancel: Mutex<Option<CancelFlag>>,
    closed: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl PermissionBridge {
    /// A bridge for one session; the worker fills the session id as soon as
    /// `Session::create`/`resume` returns it.
    pub(crate) fn new(
        events: tokio::sync::mpsc::UnboundedSender<WorkerEvent>,
        session_id: String,
    ) -> PermissionBridge {
        PermissionBridge {
            session_id: Mutex::new(session_id),
            events,
            pending: Mutex::new(HashMap::new()),
            active_cancel: Mutex::new(None),
            closed: AtomicBool::new(false),
        }
    }

    /// Record the LCA session id this bridge's requests carry.
    pub(crate) fn set_session_id(&self, id: &str) {
        *lock(&self.session_id) = id.to_string();
    }

    /// Point the bridge at the turn that is running now (or clear it).
    pub(crate) fn set_active_cancel(&self, cancel: Option<CancelFlag>) {
        *lock(&self.active_cancel) = cancel;
    }

    /// Whether a request id is still waiting for its answer.
    pub(crate) fn has_pending(&self, id: &str) -> bool {
        lock(&self.pending).contains_key(id)
    }

    /// Ask the client about one action and block until it answers, the turn is
    /// cancelled, or the connection closes. A closed bridge denies at once.
    pub(crate) fn ask(&self, display: &str) -> Decision {
        if self.closed.load(Ordering::SeqCst) {
            return Decision::Denied;
        }
        let id = format!("perm-{}", NEXT_PERMISSION.fetch_add(1, Ordering::SeqCst));
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        lock(&self.pending).insert(id.clone(), Pending { reply });
        let session_id = lock(&self.session_id).clone();
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": {
                "sessionId": session_id,
                "toolCall": {
                    "toolCallId": id,
                    "title": display,
                    "kind": "other",
                    "status": "pending",
                    "rawInput": Value::Null
                },
                "options": [
                    {"optionId": ALLOW_ONCE, "name": "Allow once", "kind": "allow_once"},
                    {"optionId": ALLOW_ALWAYS, "name": "Always allow this pattern", "kind": "allow_always"},
                    {"optionId": REJECT_ONCE, "name": "Deny", "kind": "reject_once"}
                ]
            }
        });
        if self
            .events
            .send(WorkerEvent::PermissionAsk {
                session_id: session_id.clone(),
                id: id.clone(),
                request,
            })
            .is_err()
        {
            lock(&self.pending).remove(&id);
            return Decision::Denied;
        }
        let cancel = lock(&self.active_cancel).clone().unwrap_or_default();
        match crate::dialog_wait::wait_for_answer_until(&answer, &cancel, None) {
            Some(decision) => decision,
            None => {
                lock(&self.pending).remove(&id);
                Decision::Denied
            }
        }
    }

    /// Resolve one `session/request_permission` response.
    ///
    /// A malformed or unknown option is refused by name and leaves the pending
    /// request in place, so the client can send a valid answer. A JSON-RPC
    /// `error` answer is treated as a denial.
    pub(crate) fn answer(&self, id: &str, value: &Value) -> Result<(), String> {
        if !self.has_pending(id) {
            return Err(format!("no pending permission request with id `{id}`"));
        }
        if value.get("error").is_some() {
            self.resolve(id, Decision::Denied);
            return Ok(());
        }
        let Some(result) = value.get("result") else {
            return Err("permission response is missing `result`".to_string());
        };
        let Some(outcome) = result.get("outcome") else {
            return Err("permission response is missing `outcome`".to_string());
        };
        let Some(kind) = outcome.get("outcome").and_then(Value::as_str) else {
            return Err("permission response `outcome` needs an `outcome` field".to_string());
        };
        match kind {
            "cancelled" => {
                self.resolve(id, Decision::Denied);
                Ok(())
            }
            "selected" => {
                let Some(option) = outcome.get("optionId").and_then(Value::as_str) else {
                    return Err("selected permission outcome needs an `optionId`".to_string());
                };
                let decision = match option {
                    ALLOW_ONCE => Decision::Once,
                    ALLOW_ALWAYS => Decision::Always,
                    REJECT_ONCE => Decision::Denied,
                    other => {
                        return Err(format!(
                            "unknown permission option `{other}`; expected one of `{ALLOW_ONCE}`, `{ALLOW_ALWAYS}`, `{REJECT_ONCE}`"
                        ));
                    }
                };
                self.resolve(id, decision);
                Ok(())
            }
            other => Err(format!(
                "permission response `outcome` must be `selected` or `cancelled`, got `{other}`"
            )),
        }
    }

    /// Resolve one pending request with a decision, if it is still pending.
    fn resolve(&self, id: &str, decision: Decision) {
        if let Some(pending) = lock(&self.pending).remove(id) {
            let _ = pending.reply.send(decision);
        }
    }

    /// Deny every pending permission request for this turn (a cancel).
    pub(crate) fn cancel_pending(&self) {
        for (_, pending) in lock(&self.pending).drain() {
            let _ = pending.reply.send(Decision::Denied);
        }
    }

    /// Close the bridge for good: new asks deny immediately and every pending
    /// wait is released as denied.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.cancel_pending();
    }
}

/// `PermissionPrompt` adapter for capability engines built by the registry
/// (provider network consent, extension calls): routes through the same ACP
/// request flow as the SDK's tool permission callback.
pub(crate) struct BridgePrompt {
    bridge: Arc<PermissionBridge>,
    yolo: bool,
}

impl BridgePrompt {
    /// Wrap one session's bridge; `yolo` answers `Always` without a request.
    pub(crate) fn new(bridge: Arc<PermissionBridge>, yolo: bool) -> BridgePrompt {
        BridgePrompt { bridge, yolo }
    }
}

impl PermissionPrompt for BridgePrompt {
    fn ask(&mut self, action: &Action) -> Decision {
        if self.yolo {
            Decision::Always
        } else {
            self.bridge.ask(&action.display())
        }
    }

    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}
