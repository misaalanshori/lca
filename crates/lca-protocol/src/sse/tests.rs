//! The one parser's rows (gh #624 §2). Each row is a rule the three old copies
//! disagreed about.

use super::*;

/// Feed a whole body and return the frames it dispatched.
fn frames(body: &str) -> Vec<Frame> {
    let mut parser = SseParser::new();
    let mut out = Vec::new();
    parser.feed(body.as_bytes(), &mut |frame| out.push(frame));
    out
}

// Verifies: gh #624 §2 (a CRLF stream parses)
#[test]
fn a_crlf_stream_is_parsed() {
    let out = frames("data: {\"a\":1}\r\n\r\ndata: {\"b\":2}\r\n\r\n");
    assert_eq!(out.len(), 2, "both frames dispatch: {out:?}");
    assert_eq!(out[0].data, "{\"a\":1}");
    assert_eq!(out[1].data, "{\"b\":2}");
}

// Verifies: gh #624 §2 (a `\r` alone is a line break, per the spec)
#[test]
fn a_bare_cr_stream_is_parsed() {
    let out = frames("data: {\"a\":1}\r\rdata: {\"b\":2}\r\r");
    assert_eq!(out.len(), 2, "old-Mac line endings dispatch too: {out:?}");
    assert_eq!(out[1].data, "{\"b\":2}");
}

// Verifies: gh #624 §2 (a frame boundary split across reads reassembles)
#[test]
fn a_frame_split_across_reads_is_reassembled() {
    let body = "data: {\"a\":1}\r\n\r\ndata: {\"b\":2}\r\n\r\n";
    // One byte at a time: every boundary, every terminator, splits.
    let mut parser = SseParser::new();
    let mut out = Vec::new();
    for byte in body.as_bytes() {
        parser.feed(&[*byte], &mut |frame| out.push(frame));
    }
    assert_eq!(out.len(), 2, "byte-at-a-time yields both frames: {out:?}");
    assert_eq!(out[0].data, "{\"a\":1}");
    assert_eq!(out[1].data, "{\"b\":2}");
    assert_eq!(parser.finish(), Tail::Empty);
}

// Verifies: gh #624 §2 (multi-line `data:` is one payload, joined with `\n`)
#[test]
fn a_multiline_data_frame_concatenates_with_newlines() {
    let out = frames("data: {\"a\":1,\ndata: \"b\":2}\n\n");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].data, "{\"a\":1,\n\"b\":2}");
    assert!(
        serde_json::from_str::<serde_json::Value>(&out[0].data).is_ok(),
        "the joined payload is the JSON the server meant: {:?}",
        out[0].data
    );
}

// Verifies: gh #624 §2 (a comment and an `event:` field are not data)
#[test]
fn a_comment_and_an_event_field_are_not_data() {
    let out = frames(":keep-alive\nevent: message\ndata: {\"a\":1}\n\n");
    assert_eq!(out.len(), 1, "one frame, not three: {out:?}");
    assert_eq!(out[0].data, "{\"a\":1}", "the event name is not payload");
    assert_eq!(out[0].event.as_deref(), Some("message"));
}

// Verifies: gh #624 §2 (`data:` and `data: ` are the same field)
#[test]
fn the_space_after_the_field_name_is_optional() {
    let out = frames("data:{\"a\":1}\n\ndata:  two\n\n");
    assert_eq!(out[0].data, "{\"a\":1}");
    // Exactly one leading space is the spec's; the second belongs to the value.
    assert_eq!(out[1].data, " two");
}

// Verifies: gh #359 / gh #624 §2 (a frame that lost its blank line still parses)
#[test]
fn a_tail_that_lost_its_blank_line_still_parses() {
    let mut parser = SseParser::new();
    let mut out = Vec::new();
    parser.feed(b"data: {\"a\":1}", &mut |frame| out.push(frame));
    assert!(out.is_empty(), "no blank line yet");
    match parser.finish() {
        Tail::Frame(frame) => assert_eq!(frame.data, "{\"a\":1}"),
        other => panic!("a complete data line is a parsable tail, got {other:?}"),
    }
}

// Verifies: gh #359 (a tail with no data line is reported, never silent)
#[test]
fn a_tail_with_no_data_is_reported() {
    let mut parser = SseParser::new();
    parser.feed(b"{\"partial\":", &mut |_| panic!("nothing dispatches"));
    match parser.finish() {
        Tail::Truncated(text) => assert_eq!(text, "{\"partial\":"),
        other => panic!("a non-frame tail is truncation, got {other:?}"),
    }
}

// Verifies: gh #337 (a codepoint split across reads decodes intact)
#[test]
fn a_codepoint_split_across_reads_decodes_from_the_complete_frame() {
    let mut parser = SseParser::new();
    let mut out = Vec::new();
    parser.feed(b"data: \xF0\x9F", &mut |frame| out.push(frame));
    assert!(out.is_empty(), "the frame is not complete yet");
    parser.feed(b"\x98\x80\n\n", &mut |frame| out.push(frame));
    assert_eq!(out.len(), 1);
    assert!(out[0].data.contains('\u{1F600}'), "{:?}", out[0].data);
    assert!(!out[0].data.contains('\u{FFFD}'), "{:?}", out[0].data);
}
