//! Rows for the RPC UI bridge (gh #407 §4.8).
//!
//! Every row drives the **real** prompter the loop installs - not a stand-in -
//! because the contract is the bytes plus what the caller received, and a fake
//! prompter would pin neither. The event stream is read from the same
//! unbounded channel the loop's writer consumes, so what the rows assert is the
//! serialized record text an IDE plugin would parse.

use super::*;

/// How long a row's bridge waits for its answer: long enough for a loaded CI
/// runner to answer, short enough that a mutant which loses the answer fails an
/// assertion in a second instead of parking the sweep for [`UI_TIMEOUT`].
const SHORT: Duration = Duration::from_secs(2);

/// How long a row waits for a record that should already be on its way.
const RECORD_WAIT: Duration = Duration::from_secs(5);

/// A bridge over a fresh slot, its event stream, and the caller's half of it.
fn bridge(
    timeout: Duration,
) -> (
    RpcUi,
    SharedDialogs,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let slot = SharedDialogs::default();
    let ui = install_with(&slot, tx, timeout);
    (ui, slot, rx)
}

/// The next record as parsed JSON, within [`RECORD_WAIT`].
///
/// A bounded wait on purpose: a mutant that stops a record from being emitted
/// must fail **this assertion**, not park the test until the harness kills it.
/// "The harness timed it out" says the box was busy; "no record within five
/// seconds" says the bridge dropped it.
fn next_line(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
    let deadline = Instant::now() + RECORD_WAIT;
    loop {
        match rx.try_recv() {
            Ok(line) => return line,
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                assert!(
                    Instant::now() < deadline,
                    "no record on the stream within {RECORD_WAIT:?}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                panic!("the event stream closed with no record")
            }
        }
    }
}

/// The next record, parsed.
fn next_record(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> serde_json::Value {
    let line = next_line(rx);
    serde_json::from_str(&line).expect("every record is one JSON object per line")
}

// Verifies: gh #407 §4.8 - the deadline a client is told is the deadline the
// host uses: 300 s, in the constant and in the record. Asserted on the pure
// builder, so the sweep does not pay five minutes for a mutant that only moves
// the number.
#[test]
fn the_documented_deadline_is_the_one_the_record_carries() {
    assert_eq!(UI_TIMEOUT, Duration::from_secs(300));
    let record = request_record(
        "ui-1",
        &UiDialog::Select {
            title: "t".to_string(),
            options: vec!["a".to_string()],
        },
        UI_TIMEOUT,
    );
    assert_eq!(record["timeout"], 300_000);
}

// Verifies: gh #407 §4.8 - the **production** install is wired to the
// documented deadline: the bridge the loop builds asks with [`UI_TIMEOUT`], and
// the record says so. This is the one row that pays the real budget, so a mutant
// that loses the answer is a reported timeout rather than a survivor - the
// sanctioned trade (`.cargo/mutants.toml`).
#[test]
fn the_production_install_asks_with_the_documented_deadline() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut slot = SharedDialogs::default();
    let ui = install(&slot, tx);
    let asker = std::thread::spawn(move || slot.confirm("go?", "proceed?"));
    let asked = next_record(&mut rx);
    assert_eq!(
        asked["timeout"], 300_000,
        "the installed bridge uses the documented deadline"
    );
    ui.answer(&serde_json::json!({"id": asked["id"], "confirmed": true}))
        .expect("answered");
    assert!(asker.join().expect("the asker returns"));
}

// Verifies: gh #407 §4.8 - the round trip. A select intent crosses as pi's
// `extension_ui_request` (its exact fields, `timeout` included, because the
// client must not have to guess the budget), the response resolves *that* id,
// and the caller receives the pick the client made. Asserted on the serialized
// record and on the value the asking thread got back - the two halves the
// contract is.
#[test]
fn a_select_request_crosses_as_the_pi_shaped_record_and_the_caller_gets_the_pick() {
    let (ui, mut slot, mut rx) = bridge(SHORT);
    let asker = std::thread::spawn(move || slot.select("Pick one", &["a".into(), "b".into()]));
    let record = next_record(&mut rx);
    assert_eq!(
        record,
        serde_json::json!({
            "type": "extension_ui_request",
            "id": "ui-1",
            "method": "select",
            "title": "Pick one",
            "options": ["a", "b"],
            "timeout": SHORT.as_millis() as u64,
        }),
        "the record is pi's select shape, carrying the deadline it will truly use"
    );
    ui.answer(&serde_json::json!({
        "type": "extension_ui_response",
        "id": "ui-1",
        "value": "b",
    }))
    .expect("the answer resolves the waiting request");
    assert_eq!(
        asker.join().expect("the asker returns"),
        Some("b".to_string()),
        "the caller received exactly the option the client picked"
    );
}

// Verifies: gh #407 §4.8 - gh #632's id discipline in this seam. A response
// naming an id nobody awaits is dropped **with a named reason** (not silently,
// as pi drops it: a client that mistyped an id has no other way to learn), and
// it clobbers nothing - the real request still resolves afterwards.
#[test]
fn an_unknown_response_id_is_dropped_with_a_reason() {
    let (ui, mut slot, mut rx) = bridge(SHORT);
    let asker = std::thread::spawn(move || slot.confirm("go?", "proceed?"));
    let asked = next_record(&mut rx);
    let id = asked["id"].as_str().expect("an id").to_string();

    let refused = ui
        .answer(&serde_json::json!({"id": "ui-999", "confirmed": true}))
        .expect_err("an unknown id resolves nothing");
    assert!(
        refused.contains("ui-999") && refused.contains("no request with id"),
        "the refusal names the id and the fact: {refused}"
    );

    ui.answer(&serde_json::json!({"id": id, "confirmed": true}))
        .expect("the real request is still waiting");
    assert!(
        asker.join().expect("the asker returns"),
        "the stray answer did not disturb the pending question"
    );
}

// Verifies: gh #407 §4.8 - a duplicate response resolves nothing. The id is
// claimable once, so the second answer is refused by name and the caller keeps
// the first value (a second resolution would be the wrong-answer bug: two
// answers for one question, and whichever raced last wins).
#[test]
fn a_duplicate_response_resolves_nothing() {
    let (ui, mut slot, mut rx) = bridge(SHORT);
    let asker = std::thread::spawn(move || slot.input("name", None));
    let asked = next_record(&mut rx);
    let id = asked["id"].as_str().expect("an id").to_string();

    ui.answer(&serde_json::json!({"id": id, "value": "first"}))
        .expect("the first answer resolves it");
    let refused = ui
        .answer(&serde_json::json!({"id": id, "value": "second"}))
        .expect_err("the duplicate resolves nothing");
    assert!(
        refused.contains("already answered"),
        "the refusal says which case it was: {refused}"
    );
    assert_eq!(
        asker.join().expect("the asker returns"),
        Some("first".to_string()),
        "the caller kept the first answer"
    );
}

// Verifies: gh #407 §4.8 - a response whose payload does not match the method
// that asked is **refused, never guessed**. Resolving a picker with a
// `confirmed` field would answer a question nobody answered; the request stays
// pending so the client can answer it properly.
#[test]
fn a_response_that_does_not_match_the_method_is_refused_not_guessed() {
    let (ui, mut slot, mut rx) = bridge(SHORT);
    let asker = std::thread::spawn(move || slot.select("Pick one", &["a".into()]));
    let asked = next_record(&mut rx);
    let id = asked["id"].as_str().expect("an id").to_string();

    let refused = ui
        .answer(&serde_json::json!({"id": id, "confirmed": true}))
        .expect_err("a confirm field does not answer a select");
    assert!(
        refused.contains("needs `value`"),
        "the refusal names the shape it wanted: {refused}"
    );
    ui.answer(&serde_json::json!({"id": id, "value": "a"}))
        .expect("the refusal did not consume the request");
    assert_eq!(
        asker.join().expect("the asker returns"),
        Some("a".to_string())
    );
}

// Verifies: gh #407 §4.8 - a request whose answer never comes denies at the
// deadline instead of parking the turn, and the refusal **names the timeout**:
// one `extension_ui_cancelled` record carrying the deadline it hit.
#[test]
fn an_unanswered_request_denies_at_the_deadline() {
    let (_ui, mut slot, mut rx) = bridge(Duration::from_millis(80));
    let started = Instant::now();
    let asker = std::thread::spawn(move || slot.select("Pick one", &["a".into()]));
    let asked = next_record(&mut rx);
    assert_eq!(
        asked["timeout"], 80,
        "the record advertises the real budget"
    );
    assert_eq!(
        asker.join().expect("the asker returns"),
        None,
        "an unanswered select is denied, never hung"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the deadline is what ended the wait"
    );
    let cancelled = next_record(&mut rx);
    assert_eq!(cancelled["type"], "extension_ui_cancelled");
    assert_eq!(cancelled["id"], asked["id"]);
    assert!(
        cancelled["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("no answer arrived within")),
        "the reason names the deadline: {cancelled}"
    );
}

// Verifies: gh #407 §4.8 - a cancelled turn denies its pending request (the
// #621/#629 rule in this seam): the wait returns the denied value, one record
// says the turn was cancelled, and closing twice emits nothing twice.
#[test]
fn a_cancelled_turn_denies_its_pending_request() {
    let (ui, mut slot, mut rx) = bridge(SHORT);
    let asker = std::thread::spawn(move || slot.confirm("go?", "proceed?"));
    let asked = next_record(&mut rx);

    ui.close_all(TURN_CANCELLED);
    assert!(
        !asker.join().expect("the asker returns"),
        "a cancelled turn's question answers the denied value"
    );
    let cancelled = next_record(&mut rx);
    assert_eq!(cancelled["id"], asked["id"]);
    assert_eq!(cancelled["reason"], TURN_CANCELLED);
    ui.close_all(TURN_CANCELLED);
    assert!(
        rx.try_recv().is_err(),
        "a second close has no request left to name"
    );
}

// Verifies: gh #407 §4.8 - a question asked after the bridge closed (a tool
// that asks twice before it notices the cancel) answers denied at once and
// emits no request: a record nobody will read is a modal a client would show
// for a turn that is already over.
#[test]
fn a_question_asked_after_the_close_denies_without_a_record() {
    let (ui, mut slot, mut rx) = bridge(SHORT);
    ui.close_all(SHUTTING_DOWN);
    let started = Instant::now();
    assert!(
        !slot.confirm("go?", "proceed?"),
        "a closed bridge answers the denied value"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "it answers at once, not at the deadline"
    );
    assert!(rx.try_recv().is_err(), "nothing was emitted");
    ui.open();
    let asker = std::thread::spawn(move || slot.confirm("go?", "again?"));
    let asked = next_record(&mut rx);
    ui.answer(&serde_json::json!({"id": asked["id"], "confirmed": true}))
        .expect("the next turn's question is answered normally");
    assert!(asker.join().expect("the asker returns"));
}

// Verifies: gh #407 §4.8's framing rule - records are split on LF (`0x0A`) and
// nothing else. U+2028/U+2029 are valid inside a JSON string, and a generic
// line reader cuts the record in half at the first one (Node's `readline` does
// exactly this). Both the reader and the writer are proven: the reader keeps a
// U+2028-bearing line whole, and a request whose title carries one is emitted
// as one LF-terminated record.
#[test]
fn a_record_containing_u2028_is_not_split() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let payload = "line\u{2028}break\u{2029}here";
    let first = serde_json::json!({
        "type": "extension_ui_response",
        "id": "ui-1",
        "value": payload,
    })
    .to_string();
    assert!(
        first.contains('\u{2028}') && first.contains('\u{2029}'),
        "serde_json leaves the separators raw - which is exactly why a generic reader breaks: {first:?}"
    );
    assert!(!first.contains('\n'), "the record itself is one line");
    let second = r#"{"type":"extension_ui_response","id":"ui-2","value":"second"}"#;
    feed_lines(
        std::io::Cursor::new(format!("{first}\n{second}\n").into_bytes()),
        tx.clone(),
    );
    let got = rx.try_recv().expect("first line").expect("valid UTF-8");
    assert_eq!(
        got, first,
        "the separator inside the string was not a split"
    );
    let parsed: serde_json::Value = serde_json::from_str(&got).expect("still valid JSON");
    assert_eq!(parsed["value"], payload, "the payload survived intact");
    assert_eq!(
        rx.try_recv().expect("second line").expect("valid UTF-8"),
        second,
        "the separator did not eat the record that followed"
    );

    // The writer's half: a title carrying the same separators is one record.
    let (ui, mut slot, mut records) = bridge(SHORT);
    let asker = std::thread::spawn(move || slot.input("a\u{2028}b", Some("c\u{2029}d")));
    let line = next_line(&mut records);
    assert!(!line.contains('\n'), "one record, one line: {line:?}");
    let parsed: serde_json::Value = serde_json::from_str(&line).expect("valid JSON");
    assert_eq!(parsed["title"], "a\u{2028}b");
    let id = parsed["id"].as_str().expect("an id").to_string();
    ui.answer(&serde_json::json!({"id": id, "cancelled": true}))
        .expect("dismissed");
    let _ = asker.join();
}

// Verifies: gh #407 §4.8 - a fire-and-forget call never blocks the turn. A
// notify emits one record, registers nothing to wait on, and the next question
// in the same turn is asked (and answered) normally.
#[test]
fn a_fire_and_forget_call_does_not_block_the_turn() {
    let (ui, mut slot, mut rx) = bridge(SHORT);
    let started = Instant::now();
    slot.notify("blocked by user", "warning");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "notify returns without waiting for anything"
    );
    assert!(
        lock(&ui.table.asks).is_empty(),
        "nothing was registered for an answer"
    );
    let record = next_record(&mut rx);
    assert_eq!(
        record,
        serde_json::json!({
            "type": "extension_ui_request",
            "id": "ui-1",
            "method": "notify",
            "message": "blocked by user",
            "notifyType": "warning",
        }),
        "the notice crosses as pi's notify, with no deadline to answer"
    );

    let asker = std::thread::spawn(move || slot.input("name", None));
    let asked = next_record(&mut rx);
    ui.answer(&serde_json::json!({"id": asked["id"], "value": "lca"}))
        .expect("the turn carried on to its next question");
    assert_eq!(
        asker.join().expect("the asker returns"),
        Some("lca".to_string())
    );
}

// Verifies: gh #407 §4.8 - the multi-line intent. `editor` carries its prefill
// out and the answer's **newlines** back in: a host that re-split the payload on
// anything but LF would answer a different question than the one it asked, and
// this is the only dialog whose answer can hold a line break.
#[test]
fn an_editor_answer_keeps_its_newlines() {
    let (ui, mut slot, mut rx) = bridge(SHORT);
    let asker = std::thread::spawn(move || slot.editor("Edit the note", Some("first line")));
    let asked = next_record(&mut rx);
    assert_eq!(asked["method"], "editor");
    assert_eq!(asked["title"], "Edit the note");
    assert_eq!(
        asked["prefill"], "first line",
        "the client opens its editor on the text the caller named"
    );
    ui.answer(&serde_json::json!({
        "id": asked["id"],
        "value": "first line\nsecond line\nthird",
    }))
    .expect("a multi-line answer resolves the request");
    assert_eq!(
        asker.join().expect("the asker returns"),
        Some("first line\nsecond line\nthird".to_string()),
        "every line arrived, in order"
    );
}

// Verifies: gh #407 §4.8 - the exit release. `shutdown()` is what a close hook's
// question meets at teardown: nobody can answer it, and the process is leaving,
// so the wait ends **now** with the shut-down reason rather than at the
// deadline. A row the sweep asked for: removing the cancel left the other rows
// green, because every one of them answers before it matters.
#[test]
fn the_bridge_releases_a_question_at_exit() {
    // A long budget on purpose: the deadline must not be what ends this wait,
    // or the row would pass with `shutdown()` doing nothing at all.
    let (ui, mut slot, mut rx) = bridge(Duration::from_secs(60));
    let asker = std::thread::spawn(move || slot.confirm("go?", "a close hook asks"));
    let _asked = next_record(&mut rx);
    ui.shutdown();
    let cancelled = next_record(&mut rx);
    assert_eq!(cancelled["type"], "extension_ui_cancelled");
    assert_eq!(
        cancelled["reason"], SHUTTING_DOWN,
        "the give-up names the exit, not the deadline"
    );
    assert!(
        !asker.join().expect("the asker returns"),
        "a question at exit answers the denied value"
    );
}

// Verifies: gh #407 §4.8 - the questionnaire crosses as its **typed** shape, both
// ways: the questions go out with their headers/options/`multiple` flags, and the
// answers come back as `picks`, each marked custom or not (gh #634's shape, which
// is why a typed answer containing a comma is still one pick). A row the
// shard-2 sweep asked for: `questionnaire -> None` survived every other row
// because nothing drove this method over the wire at all.
#[test]
fn a_questionnaire_answer_crosses_with_its_typed_picks() {
    let (ui, mut slot, mut rx) = bridge(SHORT);
    let asker = std::thread::spawn(move || {
        slot.questionnaire(
            "Release check",
            &[
                Question {
                    header: "Store".to_string(),
                    prompt: "Which store?".to_string(),
                    options: vec!["sqlite".to_string(), "postgres".to_string()],
                    multiple: false,
                },
                Question {
                    header: "Extras".to_string(),
                    prompt: "Which extras?".to_string(),
                    options: vec!["a".to_string(), "b".to_string()],
                    multiple: true,
                },
            ],
        )
    });
    let asked = next_record(&mut rx);
    assert_eq!(asked["method"], "questionnaire");
    assert_eq!(asked["title"], "Release check");
    assert_eq!(asked["questions"][0]["header"], "Store");
    assert_eq!(asked["questions"][0]["options"][1], "postgres");
    assert_eq!(asked["questions"][1]["multiple"], true);

    ui.answer(&serde_json::json!({
        "id": asked["id"],
        "answers": [
            {"header": "Store", "picks": [{"text": "sqlite", "custom": false}]},
            {"header": "Extras", "picks": [
                {"text": "a", "custom": false},
                {"text": "typed, with a comma", "custom": true},
            ]},
        ],
    }))
    .expect("typed answers resolve the request");
    let answers = asker
        .join()
        .expect("the asker returns")
        .expect("an answered questionnaire is not a dismissal");
    assert_eq!(answers[0].header, "Store");
    assert_eq!(answers[0].picks[0].text, "sqlite");
    assert!(!answers[0].picks[0].custom);
    assert_eq!(
        answers[1].picks[1].text, "typed, with a comma",
        "a typed answer keeps its comma as one pick"
    );
    assert!(answers[1].picks[1].custom);
}

// Verifies: gh #407 §4.8 - the two pure builders the loop leans on, asserted
// directly. `refusal` is the envelope a client's mistake comes back in (name the
// command, the id and the reason), and `is_response` is the classifier that
// decides whether a line answers a question or carries a command - a classifier
// that answered `true` for everything would turn every command into a refused
// response. The shard-3 sweep found both only exercised end to end, where the
// filter could not see them.
#[test]
fn the_refusal_envelope_and_the_line_classifier_are_exact() {
    let record: serde_json::Value =
        serde_json::from_str(&refusal(Some("ui-9"), "no request is waiting")).expect("one record");
    assert_eq!(record["type"], "response");
    assert_eq!(record["command"], RESPONSE);
    assert_eq!(record["success"], false);
    assert_eq!(record["error"], "no request is waiting");
    assert_eq!(
        record["id"], "ui-9",
        "the id it could not resolve rides back"
    );
    let anonymous: serde_json::Value =
        serde_json::from_str(&refusal(None, "a line with no id")).expect("one record");
    assert!(
        anonymous.get("id").is_none(),
        "a refusal for a line without an id does not invent one: {anonymous}"
    );

    assert!(is_response(&serde_json::json!({
        "type": RESPONSE,
        "id": "ui-1",
        "value": "a",
    })));
    assert!(
        !is_response(&serde_json::json!({"type": "prompt", "message": "hi"})),
        "a command is not an answer"
    );
    assert!(
        !is_response(&serde_json::json!({"type": REQUEST, "id": "ui-1"})),
        "the host's own request is not an answer"
    );
    assert!(
        !is_response(&serde_json::json!({"message": "no type at all"})),
        "an unclassified line is a command, which the loop then answers as one"
    );
}

// Verifies: gh #407 §4.8 - `{"value": null}` is an answer, not a bad line: the
// documented way to pick nothing (`docs/headless.md`'s table says "one of
// `options`, or `null`"). Refusing it would make a dismissal indistinguishable
// from a client bug. Shard 3's survivor: nothing sent a null value.
#[test]
fn an_explicit_null_value_dismisses_the_question() {
    let (ui, mut slot, mut rx) = bridge(SHORT);
    let asker = std::thread::spawn(move || slot.select("Pick one", &["a".to_string()]));
    let asked = next_record(&mut rx);
    ui.answer(&serde_json::json!({"id": asked["id"], "value": null}))
        .expect("a null value is a dismissal, not a refusal");
    assert_eq!(
        asker.join().expect("the asker returns"),
        None,
        "the caller reads a dismissal"
    );
}

// Verifies: gh #743 - a line that is not UTF-8 is an error, not end of input,
// and the next line is still read.
#[test]
fn an_invalid_utf8_line_is_an_error_and_the_next_line_is_read() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    feed_lines(
        std::io::Cursor::new(b"{\"a\":\"\xff\"}\n{\"b\":1}\r\nlast".to_vec()),
        tx,
    );
    let first = rx.try_recv().expect("bad line");
    let err = first.expect_err("invalid UTF-8 is an error");
    assert!(
        err.contains("not valid UTF-8 at byte"),
        "the reason names the fault: {err}"
    );
    assert_eq!(
        rx.try_recv().expect("second line").expect("valid UTF-8"),
        "{\"b\":1}"
    );
    assert_eq!(
        rx.try_recv().expect("last line").expect("valid UTF-8"),
        "last"
    );
    assert!(rx.try_recv().is_err(), "nothing after the last line");
}
