//! The extension-UI bridge for `--mode rpc` (gh #407 §4.8): a question becomes
//! a JSONL record, and the answer comes back on the channel that carries the
//! commands.
//!
//! # Why it exists
//!
//! Every UI seam in this agent used to assume a human at a tty: the interface
//! answers `ui-dialogs` on its own chrome, print mode denies, and a non-tty host
//! (an IDE plugin, a custom TUI, a script) could only get the denial. That is
//! fine for a run nobody is watching, and wrong for a frontend that *is*
//! watching - it has a picker, a yes/no box and a text field, it just has no
//! terminal to draw them on.
//!
//! So: in RPC mode an intent that would open a modal becomes one
//! `extension_ui_request` record on the existing event stream, and the asking
//! thread **waits** for an `extension_ui_response` carrying the same `id`. The
//! id is the whole correlation rule - an unknown, duplicate or late id resolves
//! nothing and says why (`gh #632`'s discipline, in this seam: guessing is the
//! wrong-answer bug). Fire-and-forget calls (`notify`) are records with no
//! answer expected, and they never block the turn.
//!
//! # The fence is structural
//!
//! The record exists **only** where [`install`] put the prompter: `rpc()`. The
//! interface installs its own prompter and answers on its chrome, and the print
//! modes install nothing (an empty [`lca_permissions::SharedDialogs`] slot
//! answers the denied values at once). One prompt per process, chosen by the
//! frontend, so "interactive host emits no record" is a property of what was
//! installed and not of a runtime check that could drift.
//!
//! # Two ways a wait ends that is not an answer
//!
//! A cancelled turn, a shut-down session and an answer that never comes all
//! resolve the intent as **denied** (the existing non-tty behaviour) rather than
//! hanging the turn, and each says which happened: the host-resolved cases emit
//! one `extension_ui_cancelled` record with the reason, and the deadline case
//! names its own deadline in that record. The wait itself is
//! [`crate::dialog_wait::wait_for_answer_until`] - the same 50 ms poll the
//! interface's modal bridge uses (gh #634/#635), not a second one.

use std::collections::HashMap;
use std::io::BufRead;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use lca_permissions::{Answer, AnswerPick, DialogPrompt, Question, SharedDialogs};
use lca_protocol::{DialogAnswer, UiAnswer, UiDialog, UiQuestion};
use lca_tools::CancelFlag;

/// How long one dialog request may wait for its answer (gh #407 §4.8).
///
/// The interface's own countdown (FR-UI-18) charges an *unanswered permission*
/// 30 seconds; a dialog belongs to an extension and a human may be in another
/// window, so this is the ceiling of the ceiling: what keeps a forgotten request
/// from parking a turn forever. It is also the `timeout` the request record
/// carries, so the client knows the budget without guessing.
pub(crate) const UI_TIMEOUT: Duration = Duration::from_secs(300);

/// The record type a question crosses as (pi's name, `docs/headless.md`).
pub(crate) const REQUEST: &str = "extension_ui_request";
/// The record type the answer arrives as.
pub(crate) const RESPONSE: &str = "extension_ui_response";
/// The record type the host uses to close a request it gave up on.
pub(crate) const CANCELLED: &str = "extension_ui_cancelled";

/// The reason a request carries when the answer channel closed with the session.
pub(crate) const SHUTTING_DOWN: &str = "the session is shutting down";
/// The reason a request carries when the turn it belonged to was cancelled.
pub(crate) const TURN_CANCELLED: &str = "the turn was cancelled";
/// The reason a request carries when the turn ended underneath it.
pub(crate) const TURN_ENDED: &str = "the turn ended before the question was answered";

/// One request the client has not answered yet.
struct PendingAsk {
    /// The question as it was asked: its `method` for the refusal text, and its
    /// denial for every path that answers nothing.
    dialog: UiDialog,
    /// Where the answer goes: exactly one message, from exactly one resolver.
    reply: SyncSender<Resolution>,
}

/// How one pending request ended.
enum Resolution {
    /// The client answered, and the answer matched the method it was asked with.
    Answered(DialogAnswer),
    /// The host closed it (cancel, shutdown, turn end). The reason was already
    /// emitted on the stream by the resolver that claimed the id.
    Closed,
}

/// The pending-request table plus the mint of its ids.
#[derive(Default)]
struct Table {
    asks: Mutex<HashMap<String, PendingAsk>>,
    next: AtomicU64,
    /// Set once the host has closed every pending request: a question asked
    /// *after* that (a tool that asked twice before it noticed the cancel) must
    /// answer denied at once instead of waiting out [`UI_TIMEOUT`]. Cleared when
    /// the next turn opens the bridge.
    closed: Mutex<Option<String>>,
}

impl Table {
    /// The next request id: `ui-1`, `ui-2`, … Unique for the process, and
    /// opaque to the client, which matches by equality and nothing else.
    fn next_id(&self) -> String {
        format!("ui-{}", self.next.fetch_add(1, Ordering::SeqCst) + 1)
    }

    /// Mint an id and register the request in one step, so the record cannot be
    /// emitted before its id is matchable.
    fn register(&self, dialog: UiDialog, reply: SyncSender<Resolution>) -> String {
        let id = self.next_id();
        lock(&self.asks).insert(id.clone(), PendingAsk { dialog, reply });
        id
    }

    /// Take one request, so exactly one resolver can claim it.
    fn claim(&self, id: &str) -> Option<PendingAsk> {
        lock(&self.asks).remove(id)
    }

    /// Take every request (cancel, shutdown, turn end).
    fn take_all(&self) -> Vec<(String, PendingAsk)> {
        lock(&self.asks).drain().collect()
    }
}

/// The refusal one unanswered id earns: the three facts that produce it, named.
fn unknown(id: &str) -> String {
    format!(
        "no request with id `{id}` is waiting; it was already answered, cancelled, or never asked"
    )
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The loop's handle on the bridge: what answers a response line, what closes
/// the requests a turn abandoned, and what releases the wait at exit.
pub(crate) struct RpcUi {
    table: std::sync::Arc<Table>,
    out: tokio::sync::mpsc::UnboundedSender<String>,
    /// Cancelled once, at exit: a question asked by a close hook must not wait.
    shutdown: CancelFlag,
}

impl RpcUi {
    /// Open the bridge for a new turn: questions may be asked again.
    pub(crate) fn open(&self) {
        *lock(&self.table.closed) = None;
    }

    /// Resolve one `extension_ui_response`.
    ///
    /// `Ok(())` means a waiting request took the answer. `Err(reason)` means
    /// nothing did - an unknown id, a duplicate, a late answer, or a payload
    /// that does not match the method that asked - and the caller answers the
    /// client with that reason. A refusal **never** guesses: resolving a picker
    /// with a `confirmed` field would answer a question nobody answered.
    pub(crate) fn answer(&self, value: &serde_json::Value) -> Result<(), String> {
        let id = value.get("id").and_then(|id| id.as_str()).ok_or_else(|| {
            "an extension_ui_response needs the id of the request it answers".to_string()
        })?;
        // Read the question **before** claiming it: a payload that does not
        // match its method is refused, and the request must survive a bad
        // answer (a client that sent the wrong shape can still send the right
        // one - dropping the request would park the asker until the deadline).
        let dialog = lock(&self.table.asks)
            .get(id)
            .map(|ask| ask.dialog.clone())
            .ok_or_else(|| unknown(id))?;
        let answer = accept(&dialog, value)?;
        let Some(ask) = self.table.claim(id) else {
            return Err(unknown(id));
        };
        // A send failure means the asker gave up between the claim and here;
        // the claim is what makes that harmless (nobody else can be handed it).
        let _ = ask.reply.send(Resolution::Answered(answer));
        Ok(())
    }

    /// Close every pending request with `reason` (cancel, EOF, shutdown, turn
    /// end), and refuse new ones until [`Self::open`].
    ///
    /// **One record per id**: the claim is the drain, so the waiter's own
    /// give-up path (which also claims) cannot emit a second record for a
    /// request this call already closed.
    pub(crate) fn close_all(&self, reason: &str) {
        *lock(&self.table.closed) = Some(reason.to_string());
        for (id, ask) in self.table.take_all() {
            self.emit(cancelled_record(&id, reason));
            let _ = ask.reply.send(Resolution::Closed);
        }
    }

    /// Release every wait at exit (a close hook's question is not a question).
    pub(crate) fn shutdown(&self) {
        self.shutdown.cancel();
    }

    /// Ship one record down the event stream.
    fn emit(&self, record: serde_json::Value) {
        let _ = self.out.send(record.to_string());
    }
}

/// The `DialogPrompt` the RPC frontend installs: a question becomes a record.
struct RequestDialogs {
    table: std::sync::Arc<Table>,
    out: tokio::sync::mpsc::UnboundedSender<String>,
    shutdown: CancelFlag,
    /// How long one request waits; [`UI_TIMEOUT`] in production, short in the
    /// rows that have to reach the deadline without a five-minute test.
    timeout: Duration,
}

impl RequestDialogs {
    /// Ask one question over the wire and wait for its answer.
    fn ask(&self, dialog: UiDialog) -> DialogAnswer {
        // A question asked after the host closed the bridge belongs to the turn
        // that is already over: answer at once, and do not emit a request nobody
        // will read (the interface's dead-loop path, on this side of the fence).
        if lock(&self.table.closed).is_some() {
            return dialog.denied();
        }
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        let id = self.table.register(dialog.clone(), reply);
        let _ = self
            .out
            .send(request_record(&id, &dialog, self.timeout).to_string());
        let deadline = Instant::now() + self.timeout;
        match crate::dialog_wait::wait_for_answer_until(&response, &self.shutdown, Some(deadline)) {
            Some(Resolution::Answered(answer)) => answer,
            // The resolver that closed it emitted the record: emitting again
            // would be a second fact for one id.
            Some(Resolution::Closed) => dialog.denied(),
            None => {
                // Claim it, so a request closed concurrently by `close_all`
                // emits its record exactly once.
                if self.table.claim(&id).is_some() {
                    let reason = if self.shutdown.is_cancelled() {
                        SHUTTING_DOWN.to_string()
                    } else {
                        format!(
                            "no answer arrived within {}ms; the question answered its default",
                            self.timeout.as_millis()
                        )
                    };
                    let _ = self.out.send(cancelled_record(&id, &reason).to_string());
                }
                dialog.denied()
            }
        }
    }

    /// Emit a call that expects no answer: one record, no id to match, no wait.
    ///
    /// The id is still minted (pi does, and a client may key a toast by it), but
    /// nothing ever registers it, so an answer to one is refused as unknown
    /// rather than resolving whatever happens to be pending.
    fn fire(&self, dialog: UiDialog) {
        let id = self.table.next_id();
        let _ = self
            .out
            .send(request_record(&id, &dialog, self.timeout).to_string());
    }
}

impl DialogPrompt for RequestDialogs {
    fn confirm(&mut self, title: &str, message: &str) -> bool {
        matches!(
            self.ask(UiDialog::Confirm {
                title: title.to_string(),
                message: message.to_string(),
            }),
            DialogAnswer::Confirm(true)
        )
    }

    fn select(&mut self, title: &str, options: &[String]) -> Option<String> {
        match self.ask(UiDialog::Select {
            title: title.to_string(),
            options: options.to_vec(),
        }) {
            DialogAnswer::Select(choice) => choice,
            _ => None,
        }
    }

    fn input(&mut self, label: &str, placeholder: Option<&str>) -> Option<String> {
        match self.ask(UiDialog::Input {
            label: label.to_string(),
            placeholder: placeholder.map(str::to_string),
        }) {
            DialogAnswer::Input(value) => value,
            _ => None,
        }
    }

    /// The multi-line editor (gh #407 §4.8): the same round trip as `input`,
    /// with the prefill carried so the client opens its editor on that text.
    fn editor(&mut self, title: &str, prefill: Option<&str>) -> Option<String> {
        match self.ask(UiDialog::Editor {
            title: title.to_string(),
            prefill: prefill.map(str::to_string),
        }) {
            DialogAnswer::Editor(text) => text,
            _ => None,
        }
    }

    /// A notification is fire and forget: a record, no wait, no id to answer.
    fn notify(&mut self, message: &str, level: &str) {
        self.fire(UiDialog::Notify {
            message: message.to_string(),
            level: level.to_string(),
        });
    }

    fn questionnaire(&mut self, title: &str, questions: &[Question]) -> Option<Vec<Answer>> {
        let asked: Vec<UiQuestion> = questions
            .iter()
            .map(|question| UiQuestion {
                header: question.header.clone(),
                prompt: question.prompt.clone(),
                options: question.options.clone(),
                multiple: question.multiple,
            })
            .collect();
        match self.ask(UiDialog::Questionnaire {
            title: title.to_string(),
            questions: asked,
        }) {
            DialogAnswer::Questionnaire(Some(answers)) => Some(
                answers
                    .into_iter()
                    .map(|answer| Answer {
                        header: answer.header,
                        picks: answer
                            .picks
                            .into_iter()
                            .map(|pick| AnswerPick {
                                text: pick.text,
                                custom: pick.custom,
                            })
                            .collect(),
                    })
                    .collect(),
            ),
            _ => None,
        }
    }
}

/// Install the bridge on a session's dialog slot and return the loop's handle.
///
/// Call it once, before the first turn: every handle assembled afterwards
/// shares this slot, so extensions loaded later ask through the same channel.
pub(crate) fn install(
    slot: &SharedDialogs,
    out: tokio::sync::mpsc::UnboundedSender<String>,
) -> RpcUi {
    install_with(slot, out, UI_TIMEOUT)
}

/// [`install`] with an explicit deadline, which is what the deadline row needs
/// and the only reason production has two.
fn install_with(
    slot: &SharedDialogs,
    out: tokio::sync::mpsc::UnboundedSender<String>,
    timeout: Duration,
) -> RpcUi {
    let table = std::sync::Arc::new(Table::default());
    let shutdown = CancelFlag::new();
    slot.set(std::sync::Arc::new(std::sync::Mutex::new(RequestDialogs {
        table: table.clone(),
        out: out.clone(),
        shutdown: shutdown.clone(),
        timeout,
    })));
    RpcUi {
        table,
        out,
        shutdown,
    }
}

/// The record one dialog crosses as (pi's shape, `docs/headless.md`).
fn request_record(id: &str, dialog: &UiDialog, timeout: Duration) -> serde_json::Value {
    let mut record = serde_json::json!({
        "type": REQUEST,
        "id": id,
        "method": dialog.method(),
    });
    let Some(fields) = record.as_object_mut() else {
        return record;
    };
    match dialog {
        UiDialog::Confirm { title, message } => {
            fields.insert("title".to_string(), title.clone().into());
            fields.insert("message".to_string(), message.clone().into());
        }
        UiDialog::Select { title, options } => {
            fields.insert("title".to_string(), title.clone().into());
            fields.insert(
                "options".to_string(),
                serde_json::to_value(options).unwrap_or_default(),
            );
        }
        // The ABI's `label` crosses as pi's `title`, so a client written
        // against pi's schema renders it without a mapping of its own.
        UiDialog::Input { label, placeholder } => {
            fields.insert("title".to_string(), label.clone().into());
            if let Some(placeholder) = placeholder {
                fields.insert("placeholder".to_string(), placeholder.clone().into());
            }
        }
        UiDialog::Editor { title, prefill } => {
            fields.insert("title".to_string(), title.clone().into());
            if let Some(prefill) = prefill {
                fields.insert("prefill".to_string(), prefill.clone().into());
            }
        }
        UiDialog::Notify { message, level } => {
            fields.insert("message".to_string(), message.clone().into());
            fields.insert("notifyType".to_string(), level.clone().into());
            return record;
        }
        UiDialog::Questionnaire { title, questions } => {
            fields.insert("title".to_string(), title.clone().into());
            fields.insert(
                "questions".to_string(),
                serde_json::to_value(questions).unwrap_or_default(),
            );
        }
    }
    fields.insert("timeout".to_string(), (timeout.as_millis() as u64).into());
    record
}

/// The record the host uses to close a request it gave up on.
fn cancelled_record(id: &str, reason: &str) -> serde_json::Value {
    serde_json::json!({"type": CANCELLED, "id": id, "reason": reason})
}

/// The response record that carries a refusal back to the client.
pub(crate) fn refusal(id: Option<&str>, reason: &str) -> String {
    let mut record = serde_json::json!({
        "type": "response",
        "command": RESPONSE,
        "success": false,
        "error": reason,
    });
    if let (Some(id), Some(fields)) = (id, record.as_object_mut()) {
        fields.insert("id".to_string(), id.into());
    }
    record.to_string()
}

/// Whether `value` is a response line rather than a command.
pub(crate) fn is_response(value: &serde_json::Value) -> bool {
    value.get("type").and_then(|kind| kind.as_str()) == Some(RESPONSE)
}

/// Turn a client's response into the answer the *method that asked* needs.
///
/// The method decides the shape, never the payload: a picker answered with
/// `confirmed` is refused rather than guessed at (gh #632's rule). A
/// `cancelled: true` is the dismissal every method shares, and it answers the
/// same denied value a dismissal does everywhere else.
fn accept(dialog: &UiDialog, response: &serde_json::Value) -> Result<DialogAnswer, String> {
    if response
        .get("cancelled")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        return Ok(dialog.denied());
    }
    let shape = |needs: &str| {
        format!(
            "request `{}` needs {needs}, or `cancelled: true`",
            dialog.method()
        )
    };
    match dialog {
        UiDialog::Confirm { .. } => response
            .get("confirmed")
            .and_then(serde_json::Value::as_bool)
            .map(DialogAnswer::Confirm)
            .ok_or_else(|| shape("`confirmed` (a boolean)")),
        UiDialog::Select { .. } => value_of(response)
            .map(DialogAnswer::Select)
            .ok_or_else(|| shape("`value` (the chosen option, or null)")),
        UiDialog::Input { .. } => value_of(response)
            .map(DialogAnswer::Input)
            .ok_or_else(|| shape("`value` (the text, or null)")),
        UiDialog::Editor { .. } => value_of(response)
            .map(DialogAnswer::Editor)
            .ok_or_else(|| shape("`value` (the edited text, or null)")),
        UiDialog::Questionnaire { .. } => match response.get("answers") {
            None => Err(shape("`answers` (one entry per question, or null)")),
            Some(serde_json::Value::Null) => Ok(DialogAnswer::Questionnaire(None)),
            Some(answers) => serde_json::from_value::<Vec<UiAnswer>>(answers.clone())
                .map(|answers| DialogAnswer::Questionnaire(Some(answers)))
                .map_err(|err| format!("request `questionnaire` needs typed answers: {err}")),
        },
        // A notify is never pending: it is emitted and forgotten.
        UiDialog::Notify { .. } => Err(shape("no answer at all")),
    }
}

/// `Some(None)` for a present `null`, `Some(Some(text))` for a string, `None`
/// for anything else - the three cases a text-ish request can be answered with.
fn value_of(response: &serde_json::Value) -> Option<Option<String>> {
    match response.get("value") {
        Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(text)) => Some(Some(text.clone())),
        _ => None,
    }
}

/// One stdin record, or why it cannot be read as text.
pub(crate) type InputLine = Result<String, String>;

/// One stdin line reader, and the **only** place a byte stream becomes records
/// (gh #407 §4.8's framing rule).
///
/// Framing is LF (`0x0A`) and nothing else. A generic "line" reader splits on
/// Unicode separators too - U+2028 and U+2029 are valid inside a JSON string -
/// and would cut a perfectly good record in half at the first paragraph
/// separator an LLM wrote into a title. LF only, one trailing `\r` is removed
/// (pi's reader does the same, for a CRLF client), and a line that is not valid
/// UTF-8 is reported rather than ending the session (gh #743).
///
/// Taking the reader as an argument rather than reading stdin inline is what
/// makes the framing a row instead of a comment.
pub(crate) fn feed_lines(reader: impl BufRead, tx: tokio::sync::mpsc::UnboundedSender<InputLine>) {
    let mut reader = reader;
    loop {
        let mut bytes = Vec::new();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) | Err(_) => break, // end of input, or a broken pipe
            Ok(_) => {}
        }
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        }
        let line = String::from_utf8(bytes)
            .map_err(|err| format!("not valid UTF-8 at byte {}", err.utf8_error().valid_up_to()));
        if tx.send(line).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests;
