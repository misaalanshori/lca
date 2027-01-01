//! The ACP permission bridge: LCA's synchronous approval path becomes an
//! agent→client `session/request_permission` request and a blocking wait.
//!
//! The turn runs on the session worker thread, so blocking there is fine as
//! long as the protocol loop is free to read the client's answer. The callback
//! drains the turn's ordered writer (so the model's text and the `tool_call`
//! come before the question; gh #738), writes the question through the same
//! writer, registers a pending entry, and waits on a standard channel until
//! the loop resolves it, the turn is cancelled, or the connection closes.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Condvar, Mutex};

use lca_protocol::sync::lock;

use lca_permissions::{Action, Decision, PermissionPrompt, ProposalDiff};
use lca_tools::CancelFlag;
use serde_json::Value;

use super::mapping::session_update;
use super::turn_writer::TurnWriter;
use super::{Out, json_str};

/// The option ids this server offers in `session/request_permission`.
pub(crate) const ALLOW_ONCE: &str = "allow-once";
pub(crate) const ALLOW_ALWAYS: &str = "allow-always";
pub(crate) const ALLOW_PUBLIC_SITES: &str = "allow_public_sites";
pub(crate) const REJECT_ONCE: &str = "reject-once";

/// Process-wide request id mint: one id sequence across every session so a
/// response cannot resolve another session's pending ask.
static NEXT_PERMISSION: AtomicU64 = AtomicU64::new(1);

struct Pending {
    id: String,
    reply: SyncSender<Decision>,
}

/// The shared table one session's permission callbacks and the protocol loop
/// see. Every field is independent; no lock is held across I/O or a wait.
pub(crate) struct PermissionBridge {
    session_id: Mutex<Option<String>>,
    session_id_ready: Condvar,
    out: Arc<Out>,
    pending: Mutex<Vec<Pending>>,
    active_cancel: Mutex<Option<CancelFlag>>,
    turn: Mutex<Option<Arc<Mutex<TurnWriter>>>>,
    closed: AtomicBool,
}

impl PermissionBridge {
    /// A bridge for one session; the worker fills the session id as soon as
    /// `Session::create`/`resume` returns it.
    pub(crate) fn new(out: Arc<Out>, session_id: Option<String>) -> PermissionBridge {
        PermissionBridge {
            session_id: Mutex::new(session_id),
            session_id_ready: Condvar::new(),
            out,
            pending: Mutex::new(Vec::new()),
            active_cancel: Mutex::new(None),
            turn: Mutex::new(None),
            closed: AtomicBool::new(false),
        }
    }

    /// Record the LCA session id this bridge's requests carry.
    pub(crate) fn set_session_id(&self, id: &str) {
        *lock(&self.session_id) = Some(id.to_string());
        self.session_id_ready.notify_all();
    }

    /// Wait until the session id exists or the bridge closes (gh #786).
    fn wait_for_session_id(&self) -> Option<String> {
        let mut guard = lock(&self.session_id);
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(id) = guard.as_ref() {
                return Some(id.clone());
            }
            guard = self
                .session_id_ready
                .wait(guard)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// Point the bridge at the turn that is running now (or clear it).
    pub(crate) fn set_active_cancel(&self, cancel: Option<CancelFlag>) {
        *lock(&self.active_cancel) = cancel;
    }

    /// Point the bridge at the turn's ordered writer (gh #738).
    pub(crate) fn set_turn(&self, turn: Option<Arc<Mutex<TurnWriter>>>) {
        *lock(&self.turn) = turn;
    }

    /// Whether a request id is still waiting for its answer.
    pub(crate) fn has_pending(&self, id: &str) -> bool {
        lock(&self.pending).iter().any(|pending| pending.id == id)
    }

    /// Ask the client about one action and block until it answers, the turn is
    /// cancelled, or the connection closes. A closed bridge denies at once.
    ///
    /// Gh #777: a public-site question offers the fourth option
    /// `allow_public_sites`; no option exists for "everywhere".
    pub(crate) fn ask(&self, display: &str, public_site: bool) -> Decision {
        let Some(session_id) = self.wait_for_session_id() else {
            return Decision::Denied;
        };
        if self.closed.load(Ordering::SeqCst) {
            return Decision::Denied;
        }
        let id = format!("perm-{}", NEXT_PERMISSION.fetch_add(1, Ordering::SeqCst));
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        lock(&self.pending).push(Pending {
            id: id.clone(),
            reply,
        });
        let turn = lock(&self.turn).clone();
        let mut own_call = false;
        let tool_call_id = if let Some(writer) = &turn {
            let mut writer = lock(writer);
            writer.drain();
            let tool_call_id = match writer.asking_call().map(str::to_string) {
                Some(call) => call,
                None => {
                    own_call = true;
                    writer.write_update(question_call(&id, display));
                    id.clone()
                }
            };
            let request = permission_request(&id, &session_id, &tool_call_id, display, public_site);
            self.out.line(request);
            tool_call_id
        } else {
            if !session_id.is_empty() {
                own_call = true;
                self.out
                    .line(session_update(&session_id, question_call(&id, display)));
            }
            let request = permission_request(&id, &session_id, &id, display, public_site);
            self.out.line(request);
            id.clone()
        };
        let cancel = lock(&self.active_cancel).clone().unwrap_or_default();
        let decision = match crate::dialog_wait::wait_for_answer_until(&answer, &cancel, None) {
            Some(decision) => decision,
            None => {
                lock(&self.pending).retain(|pending| pending.id != id);
                Decision::Denied
            }
        };
        if let Some(writer) = &turn {
            let status = if own_call {
                Some(if matches!(decision, Decision::Denied) {
                    "failed"
                } else {
                    "completed"
                })
            } else if matches!(decision, Decision::Denied) {
                None
            } else {
                Some("in_progress")
            };
            if let Some(status) = status {
                lock(writer).write_update(format!(
                    r#"{{"sessionUpdate":"tool_call_update","toolCallId":{},"status":{}}}"#,
                    json_str(&tool_call_id),
                    json_str(status)
                ));
            }
        }
        decision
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
                    ALLOW_PUBLIC_SITES => {
                        Decision::PublicSites(lca_permissions::PublicSitesScope::Project)
                    }
                    REJECT_ONCE => Decision::Denied,
                    other => {
                        return Err(format!(
                            "unknown permission option `{other}`; expected one of `{ALLOW_ONCE}`, `{ALLOW_ALWAYS}`, `{ALLOW_PUBLIC_SITES}`, `{REJECT_ONCE}`"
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
        let pending = {
            let mut pending = lock(&self.pending);
            pending
                .iter()
                .position(|entry| entry.id == id)
                .map(|index| pending.remove(index))
        };
        if let Some(pending) = pending {
            let _ = pending.reply.send(decision);
        }
    }

    /// Deny every pending permission request for this turn (a cancel).
    pub(crate) fn cancel_pending(&self) {
        let drained = std::mem::take(&mut *lock(&self.pending));
        for pending in drained {
            let _ = pending.reply.send(Decision::Denied);
        }
    }

    /// Close the bridge for good: new asks deny immediately and every pending
    /// wait is released as denied.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.session_id_ready.notify_all();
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

/// The `tool_call` update a permission question outside a tool call brings for
/// itself (gh #738).
fn question_call(id: &str, display: &str) -> String {
    format!(
        r#"{{"sessionUpdate":"tool_call","toolCallId":{},"title":{},"kind":"other","status":"pending"}}"#,
        json_str(id),
        json_str(display)
    )
}

/// The `session/request_permission` request line; only changed `toolCall`
/// fields are sent, so a real call's own values are never overwritten (gh #738).
fn permission_request(
    id: &str,
    session_id: &str,
    tool_call_id: &str,
    display: &str,
    public_site: bool,
) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{},"method":"session/request_permission","params":{{"sessionId":{},"toolCall":{{"toolCallId":{},"title":{},"status":"pending"}},"options":[{{"optionId":"{}","name":"Allow once","kind":"allow_once"}},{{"optionId":"{}","name":"Always allow this pattern","kind":"allow_always"}},{{"optionId":"{}","name":"Deny","kind":"reject_once"}}{}]}}}}"#,
        json_str(id),
        json_str(session_id),
        json_str(tool_call_id),
        json_str(display),
        ALLOW_ONCE,
        ALLOW_ALWAYS,
        REJECT_ONCE,
        options_extra(public_site)
    )
}

/// The extra fourth option JSON for a public-site question (gh #777): a
/// leading comma makes it append cleanly to the three-option list.
fn options_extra(public_site: bool) -> String {
    if public_site {
        format!(
            r#",{{"optionId":"{}","name":"Allow all public sites in this project","kind":"allow_always"}}"#,
            ALLOW_PUBLIC_SITES
        )
    } else {
        String::new()
    }
}

impl PermissionPrompt for BridgePrompt {
    fn ask(&mut self, action: &Action) -> Decision {
        if self.yolo {
            Decision::Always
        } else {
            let public_site = matches!(
                action,
                Action::Net {
                    public_site: true,
                    ..
                }
            );
            self.bridge.ask(&action.display(), public_site)
        }
    }

    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #786 - a permission request waits for the session id and
    // never writes an empty `sessionId`; closing the bridge denies a waiting
    // request without writing anything.
    #[test]
    fn a_permission_request_waits_for_the_session_id_and_never_writes_empty() {
        let (out, bytes) = crate::acp::capture_out();
        let bridge = Arc::new(PermissionBridge::new(out, None));
        let asking = {
            let bridge = bridge.clone();
            std::thread::spawn(move || bridge.ask("needs approval", false))
        };
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            lock(&bytes).is_empty(),
            "nothing is written before the session id exists: {}",
            String::from_utf8_lossy(&lock(&bytes))
        );
        bridge.set_session_id("session-786");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !String::from_utf8_lossy(&lock(&bytes)).contains("session/request_permission") {
            assert!(
                std::time::Instant::now() < deadline,
                "request was not written"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let written = String::from_utf8_lossy(&lock(&bytes)).into_owned();
        assert!(
            written.contains(r#""sessionId":"session-786""#),
            "the request carries the real id: {written}"
        );
        assert!(!written.contains(r#""sessionId":"""#), "{written}");
        bridge.close();
        assert_eq!(asking.join().expect("ask thread"), Decision::Denied);

        let (out, bytes) = crate::acp::capture_out();
        let waiting = Arc::new(PermissionBridge::new(out, None));
        let ask = {
            let waiting = waiting.clone();
            std::thread::spawn(move || waiting.ask("never answered", false))
        };
        std::thread::sleep(std::time::Duration::from_millis(50));
        waiting.close();
        assert_eq!(ask.join().expect("ask thread"), Decision::Denied);
        assert!(
            lock(&bytes).is_empty(),
            "a closed bridge writes no request: {}",
            String::from_utf8_lossy(&lock(&bytes))
        );
    }

    // Verifies: gh #777 - the fourth option is offered only for a public-site
    // question, with the documented id, name and kind; no option exists for
    // "everywhere".
    #[test]
    fn the_option_is_offered_for_public_sites_only() {
        let public = options_extra(true);
        assert!(public.contains(ALLOW_PUBLIC_SITES), "{public}");
        assert!(
            public.contains("Allow all public sites in this project"),
            "{public}"
        );
        assert!(public.contains("\"kind\":\"allow_always\""), "{public}");
        assert!(!public.contains("everywhere") && !public.contains("Everywhere"));
        assert!(
            options_extra(false).is_empty(),
            "other questions have three options"
        );
    }
}
