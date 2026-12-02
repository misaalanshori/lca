//! One server-sent-events parser, shared by every consumer (gh #624 §2).
//!
//! Three parsers used to exist: the OpenAI kit's `FrameBuffer` (split on
//! `b"\n\n"`, one `data:` line per frame), the Anthropic kit's `parse_sse` (its
//! own `\n\n` split, one line per payload) and the MCP kit's
//! `parse_sse_messages` (complete bodies, `str::lines`). Each was right about
//! something the others were wrong about, which is how a divergence defect
//! ships: a CRLF stream (`\r\n\r\n`) never matched `b"\n\n"`, so the whole
//! completion buffered until EOF, and a multi-line `data:` frame was parsed
//! line by line and dropped as malformed JSON.
//!
//! This is the WHATWG shape, and it is **incremental**: a frame boundary split
//! across two reads, a codepoint split across two reads, and a `\r\n` split
//! across two reads all reassemble, because the parser keeps bytes and only
//! decodes a line once its terminator has arrived.
//!
//! Rules (each one is a row in `sse/tests.rs`):
//!
//! * a line ends at `\r\n`, `\n`, or `\r` - in any mix, and a boundary may
//!   straddle reads;
//! * a blank line dispatches the frame accumulated since the last blank line;
//! * several `data:` lines are **one** payload, joined with `\n` (the SSE spec);
//!   `data: x` and `data:x` are the same field;
//! * a `:` line is a comment and is skipped; `event:` is recorded as the
//!   frame's name and is never part of the payload;
//! * other fields (`id:`, `retry:`) are ignored, as the spec allows a consumer
//!   that does not need them.
//!
//! Nothing here invents an end-of-stream frame: [`SseParser::finish`] reports
//! what was left, and the caller decides whether a frame that lost its blank
//! line is parseable or truncated (gh #359's rule: received bytes are never
//! silently discarded).

/// One dispatched SSE frame.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Frame {
    /// The frame's `event:` field, when it carried one.
    pub event: Option<String>,
    /// The payload: every `data:` line, joined with `\n`.
    pub data: String,
}

/// What a body left behind when it ended without a blank line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tail {
    /// Nothing was buffered.
    Empty,
    /// A frame that lost its terminator. Its payload arrived in full, so it is
    /// parsed exactly like a dispatched frame.
    Frame(Frame),
    /// Bytes with no `data:` line: a frame that never finished arriving. The
    /// text is for the caller's report - received bytes are never silent.
    Truncated(String),
}

/// An incremental SSE parser: feed raw bytes, receive complete frames.
#[derive(Debug, Default)]
pub struct SseParser {
    /// The current line, still bytes. A codepoint may straddle a read boundary
    /// inside here, so nothing decodes it until the line ends (gh #337).
    line: Vec<u8>,
    /// The `event:` field of the frame being accumulated.
    event: Option<String>,
    /// The `data:` lines so far, joined with `\n` as they are absorbed.
    data: Vec<u8>,
    /// Whether any `data:` line arrived for this frame: an `event:`-only frame
    /// carries no payload for any consumer here.
    saw_data: bool,
    /// The previous byte was `\r`, so a `\n` now belongs to the same break.
    after_cr: bool,
}

impl SseParser {
    /// An empty parser.
    pub fn new() -> Self {
        SseParser::default()
    }

    /// Append raw bytes and hand every complete frame to `on_frame`.
    pub fn feed(&mut self, chunk: &[u8], on_frame: &mut dyn FnMut(Frame)) {
        for &byte in chunk {
            if self.after_cr {
                self.after_cr = false;
                if byte == b'\n' {
                    continue; // the LF half of a CRLF that ended the last line
                }
            }
            match byte {
                b'\r' => {
                    self.end_line(on_frame);
                    self.after_cr = true;
                }
                b'\n' => self.end_line(on_frame),
                other => self.line.push(other),
            }
        }
    }

    /// End of body: report what is left, without inventing a terminator.
    ///
    /// A tail whose `data:` lines arrived is a frame that lost its blank line -
    /// a proxy that dropped the terminator, or a body that simply ended - and it
    /// parses. A tail with no `data:` line is a frame that never finished
    /// arriving, and its bytes are returned so the caller can say so (gh #359).
    pub fn finish(&mut self) -> Tail {
        // The last line was never terminated; fold it in so a `data:` payload
        // that arrived whole is still parseable.
        let tail = std::mem::take(&mut self.line);
        let had_line = !tail.is_empty();
        if had_line {
            self.absorb(&tail);
        }
        if self.saw_data {
            return Tail::Frame(self.take_frame());
        }
        if let Some(name) = self.event.take() {
            // An `event:` name with no payload is still a frame the body cut
            // short; the caller reports it rather than parsing an empty payload.
            self.data.clear();
            return Tail::Truncated(format!("event: {name}"));
        }
        if had_line {
            // The last thing received was not a field the parser knows: a frame
            // that never finished arriving. It is returned, never dropped.
            return Tail::Truncated(String::from_utf8_lossy(&tail).into_owned());
        }
        Tail::Empty
    }

    /// Whether nothing is buffered (a parser between frames).
    pub fn is_empty(&self) -> bool {
        self.line.is_empty() && !self.saw_data && self.event.is_none()
    }

    /// One complete line: a field, a comment, or the blank line that ends a
    /// frame.
    fn end_line(&mut self, on_frame: &mut dyn FnMut(Frame)) {
        let line = std::mem::take(&mut self.line);
        if line.is_empty() {
            if self.saw_data {
                let frame = self.take_frame();
                on_frame(frame);
            } else {
                // A keep-alive blank line, or an `event:`-only frame nobody
                // consumes: clear the name so it cannot leak into the next frame.
                self.event = None;
            }
            return;
        }
        self.absorb(&line);
    }

    /// Fold one non-empty line into the frame being accumulated.
    fn absorb(&mut self, line: &[u8]) {
        if line[0] == b':' {
            return; // comment (keep-alive)
        }
        let (field, raw_value) = match line.iter().position(|byte| *byte == b':') {
            Some(at) => (&line[..at], &line[at + 1..]),
            None => (line, &[][..]),
        };
        // The spec strips exactly one leading space from the value.
        let value = raw_value.strip_prefix(b" ").unwrap_or(raw_value);
        match field {
            b"data" => {
                if self.saw_data {
                    self.data.push(b'\n');
                }
                self.data.extend_from_slice(value);
                self.saw_data = true;
            }
            b"event" => {
                self.event = Some(String::from_utf8_lossy(value).into_owned());
            }
            // `id:` and `retry:` are optional for a consumer that does not
            // reconnect; every transport here owns its own retry policy.
            _ => {}
        }
    }

    /// Take the accumulated frame and reset for the next one.
    fn take_frame(&mut self) -> Frame {
        let data = String::from_utf8_lossy(&self.data).into_owned();
        let event = self.event.take();
        self.data.clear();
        self.saw_data = false;
        Frame { event, data }
    }
}

impl Frame {
    /// A frame's payload lines, in order.
    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.data.split('\n')
    }
}

#[cfg(test)]
#[path = "sse/tests.rs"]
mod tests;
