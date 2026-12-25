//! Masking for tool output that is still arriving (gh #715).

use super::tool_text::{is_opaque, partial_prefix_start, Cut, ToolText};
use super::REDACTED;

const RELEASE_AT: usize = 8 * 1024;
const GIVE_UP_AT: usize = 64 * 1024;
const CONTEXT: usize = 1024;
/// A long mixed value with capitals, digits and a dot: it completes every rule.
const PROBE: &str = "0A1B2C3D4E5F6G7H8J9K.0A1B2C3D";
const KEY_HEADER: &str = "-----BEGIN ";

/// Masks tool output while it is still arriving.
#[derive(Debug, Clone, Default)]
pub struct StreamRedactor {
    scan: ToolText,
    line: String,
    shown: usize,
    swallow: bool,
}

/// The length of the first complete line, when there is one.
fn line_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let at = bytes.iter().position(|b| matches!(b, b'\n' | b'\r'))?;
    match (bytes[at], bytes.get(at + 1)) {
        (b'\n', _) => Some(at + 1),
        (_, Some(b'\n')) => Some(at + 2),
        (_, Some(_)) => Some(at + 1),
        (_, None) => None,
    }
}

/// `line[shown..end]` with its cuts applied.
fn render(line: &str, cuts: &[Cut], shown: usize, end: usize, out: &mut String) {
    let mut at = shown;
    for cut in cuts {
        if cut.range.end <= shown {
            continue;
        }
        if cut.range.start >= end {
            break;
        }
        if cut.range.start > at {
            out.push_str(&line[at..cut.range.start]);
        }
        if cut.mask {
            out.push_str(REDACTED);
        }
        at = cut.range.end;
    }
    if at < end {
        out.push_str(&line[at..end]);
    }
}

impl StreamRedactor {
    /// Take new text. Returns what is safe to show now.
    #[must_use]
    pub fn push(&mut self, text: &str) -> String {
        let mut text = text;
        if self.swallow {
            text = text.trim_start_matches(|c: char| c.is_ascii() && is_opaque(c as u8));
            if text.is_empty() {
                return String::new();
            }
            self.swallow = false;
        }
        self.line.push_str(text);
        let buffer = std::mem::take(&mut self.line);
        let mut out = String::with_capacity(buffer.len());
        let mut start = 0;
        while let Some(length) = line_end(&buffer[start..]) {
            let line = &buffer[start..start + length];
            let cuts = self.scan.cuts(line);
            render(line, &cuts, self.shown, line.len(), &mut out);
            self.shown = 0;
            start += length;
        }
        self.line = buffer[start..].to_string();
        if self.line.len() - self.shown > RELEASE_AT {
            out.push_str(&self.pause());
        }
        out
    }

    /// No text came for a while: show the unfinished line as far as it is safe.
    #[must_use]
    pub fn pause(&mut self) -> String {
        if self.scan.in_key() {
            if self.line.len() <= RELEASE_AT {
                return String::new();
            }
            // `cuts` drops the line when it is part of the key and leaves the key state when it is not.
            let cuts = self.scan.cuts(&self.line);
            if self.scan.in_key() {
                self.line.clear();
                self.shown = 0;
                return String::new();
            }
            drop(cuts);
        }
        if self.line.ends_with('\r') {
            return self.complete();
        }
        let held = self.held_from();
        let mut out = String::new();
        let cuts = ToolText::default().cuts(&self.line[..held]);
        render(&self.line, &cuts, self.shown, held, &mut out);
        self.shown = held;
        if self.line.len() - self.shown > GIVE_UP_AT {
            out.push_str(REDACTED);
            self.line.clear();
            self.shown = 0;
            self.swallow = true;
            return out;
        }
        let mut drop_to = self.shown.saturating_sub(CONTEXT);
        while !self.line.is_char_boundary(drop_to) {
            drop_to += 1;
        }
        self.line.drain(..drop_to);
        self.shown -= drop_to;
        out
    }

    /// The output ended: return the rest.
    #[must_use]
    pub fn finish(&mut self) -> String {
        self.swallow = false;
        self.complete()
    }

    fn complete(&mut self) -> String {
        let line = std::mem::take(&mut self.line);
        let mut out = String::new();
        let cuts = self.scan.cuts(&line);
        render(&line, &cuts, self.shown, line.len(), &mut out);
        self.shown = 0;
        out
    }

    fn held_from(&self) -> usize {
        let mut held = self.line.rfind(KEY_HEADER).unwrap_or(self.line.len());
        if let Some(start) = partial_prefix_start(&self.line) {
            held = held.min(start);
        }
        for quote in ["", "\"", "'", "`"] {
            let probed = format!("{}{PROBE}{quote}", self.line);
            if let Some(cut) = ToolText::default()
                .cuts(&probed)
                .iter()
                .find(|cut| cut.range.end > held)
            {
                held = held.min(cut.range.start);
            }
        }
        held.max(self.shown)
    }
}
