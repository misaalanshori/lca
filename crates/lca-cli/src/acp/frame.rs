//! Newline-delimited JSON framing for the ACP stdio transport (`docs/acp.md`).
//!
//! Messages are UTF-8 JSON objects separated by `\n`. The splitter works over
//! raw byte chunks, so one message may span several reads and one read may
//! carry several messages. A trailing `\r` is stripped so CRLF inputs work.
//! Lines are split on LF only: `U+2028`/`U+2029` inside a JSON string are
//! ordinary payload, not separators.

/// One decoded line: text, or the UTF-8 refusal naming what failed.
pub(crate) type Line = Result<String, String>;

/// A streaming LF line splitter.
#[derive(Default)]
pub(crate) struct Framer {
    buf: Vec<u8>,
}

impl Framer {
    /// A splitter with no buffered bytes.
    pub(crate) fn new() -> Framer {
        Framer { buf: Vec::new() }
    }

    /// Feed one arbitrary byte chunk and return every complete line it ended.
    ///
    /// Blank lines (whitespace only) are dropped here; a JSON-RPC peer that
    /// sends an empty line gets no error record for it.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<Line> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(decoded) = decode_line(line) {
                out.push(decoded);
            }
        }
        out
    }

    /// Flush an unterminated final line at EOF, if any.
    pub(crate) fn finish(&mut self) -> Option<Line> {
        if self.buf.is_empty() {
            return None;
        }
        let mut line = std::mem::take(&mut self.buf);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        decode_line(line)
    }
}

fn decode_line(bytes: Vec<u8>) -> Option<Line> {
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => return Some(Err(format!("invalid UTF-8 in message: {err}"))),
    };
    if text.trim().is_empty() {
        return None;
    }
    Some(Ok(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: #1 (ACP framing) - the stdio splitter survives arbitrary
    // chunk boundaries, merged writes, escaped newlines inside a JSON
    // string, CRLF and blank lines, and never splits a message on a payload
    // newline. The chunking is deterministic pseudo-random over the same
    // payload, so a regression in buffering fails without scheduler luck.
    #[test]
    fn the_stdio_framer_handles_split_merged_and_escaped_newline_messages() {
        let messages = [
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/prompt",
                "params": {"text": "line one\nline two\r\nthird \u{2028} and \u{2029}"}
            }),
            serde_json::json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s-1"}}),
        ];
        let mut wire = Vec::new();
        wire.extend_from_slice(b"\r\n\n");
        for (index, message) in messages.iter().enumerate() {
            if index > 0 {
                wire.extend_from_slice(b"\n\r\n");
            }
            wire.extend_from_slice(
                serde_json::to_string(message)
                    .expect("compact JSON")
                    .as_bytes(),
            );
            if index == 0 {
                wire.extend_from_slice(b"\r\n");
            } else {
                wire.extend_from_slice(b"\n");
            }
        }
        // Every single byte also arrives split, and the whole wire arrives in
        // one read; both must yield the same three messages in order.
        let expected: Vec<serde_json::Value> = messages.to_vec();
        for chunk_size in [1usize, 2, 3, 7, 19, 64, wire.len()] {
            let mut framer = Framer::new();
            let mut got = Vec::new();
            for chunk in wire.chunks(chunk_size.max(1)) {
                for line in framer.push(chunk) {
                    let text = line.expect("valid UTF-8 line");
                    assert!(
                        !text.contains('\n') && !text.contains('\r'),
                        "one frame is one physical line: {text:?}"
                    );
                    got.push(serde_json::from_str::<serde_json::Value>(&text).expect("JSON"));
                }
            }
            if let Some(last) = framer.finish() {
                let text = last.expect("valid UTF-8 tail");
                got.push(serde_json::from_str::<serde_json::Value>(&text).expect("JSON"));
            }
            assert_eq!(
                got, expected,
                "chunk size {chunk_size} preserves every message"
            );
            assert_eq!(
                got[1]["params"]["text"], "line one\nline two\r\nthird \u{2028} and \u{2029}",
                "escaped newlines round-trip through the transport"
            );
        }
    }

    // Verifies: #1 (ACP framing) - a final message without a trailing newline
    // is delivered at EOF, a blank tail is not, and invalid UTF-8 is reported
    // as a line error rather than silently discarded.
    #[test]
    fn the_framer_flushes_an_unterminated_tail_and_refuses_invalid_utf8() {
        let mut framer = Framer::new();
        assert!(
            framer
                .push(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}")
                .is_empty()
        );
        let tail = framer.finish().expect("the tail line");
        assert!(tail.expect("valid").contains("initialize"));

        let mut blank = Framer::new();
        assert!(blank.push(b"\r").is_empty());
        assert!(blank.finish().is_none(), "a whitespace tail is dropped");

        let mut bad = Framer::new();
        let lines = bad.push(b"\xff\xfe\n");
        assert_eq!(lines.len(), 1);
        let error = lines[0].as_ref().expect_err("invalid UTF-8 is refused");
        assert!(
            error.contains("UTF-8"),
            "the error names the encoding: {error}"
        );
    }
}
