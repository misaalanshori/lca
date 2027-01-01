//! Strict masking for text a model reads back (gh #718): credentials only, never code or paths.

use std::borrow::Cow;
use std::ops::Range;

use super::{is_sensitive_key, REDACTED};

/// The shortest value a name can make secret.
const MIN_VALUE: usize = 16;
/// How far a rule looks along one line, so a long line stays linear.
const MAX_LOOK: usize = 16 * 1024;
/// The longest name.
const MAX_NAME: usize = 64;

const STRONG_ENDINGS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "credential",
    "credentials",
    "accesskeyid",
    "apikey",
    "secretkey",
    "accesskey",
    "privatekey",
    "authkey",
    "signingkey",
    "encryptionkey",
    "masterkey",
    "accountkey",
    "licensekey",
];
const STRONG_NAMES: &[&str] = &[
    "authorization",
    "proxyauthorization",
    "cookie",
    "setcookie",
    "jwt",
];
const SESSION_IDS: &[&str] = &["session", "sid", "sessid", "sessionid"];
const SCHEMES: &[&str] = &["bearer", "basic", "token", "digest", "negotiate", "oauth"];
const VENDOR_WORDS: &[&str] = &["live", "test", "proj", "ant"];

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}
pub(super) fn is_opaque(byte: u8) -> bool {
    is_word(byte) || matches!(byte, b'.' | b'~' | b'+' | b'/' | b'=')
}
fn is_blank(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

/// The end of the stretch of `class` bytes that starts at `from`.
fn run(bytes: &[u8], from: usize, class: impl Fn(u8) -> bool) -> usize {
    bytes[from.min(bytes.len())..]
        .iter()
        .position(|byte| !class(*byte))
        .map_or(bytes.len(), |length| from + length)
}

fn normalized(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '_' && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn has_digit(value: &[u8]) -> bool {
    value.iter().take(MAX_LOOK).any(u8::is_ascii_digit)
}
fn is_mixed(value: &[u8]) -> bool {
    has_digit(value) && value.iter().take(MAX_LOOK).any(u8::is_ascii_alphabetic)
}

/// Whether a token or a name may start at `at`. `resume` is where the last mask ended.
fn boundary(line: &str, at: usize, resume: usize) -> bool {
    if at == resume {
        return true;
    }
    let Some(previous) = line[..at].chars().next_back() else {
        return true;
    };
    if !(previous.is_alphanumeric() || previous == '_' || previous == '-') {
        return true;
    }
    let bytes = line.as_bytes();
    if previous == '-' && at == 1 {
        return true; // a removed line in a diff
    }
    match previous {
        // A written escape: `\n`, `\r`, `\t`.
        'n' | 'r' | 't' => at >= 2 && bytes[at - 2] == b'\\',
        // The end of a terminal colour code: ESC [ 3 2 m.
        'm' => {
            let mut start = at - 1;
            while start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b';') {
                start -= 1;
            }
            start >= 2 && bytes[start - 1] == b'[' && bytes[start - 2] == 0x1b
        }
        _ => false,
    }
}

/// A known token that starts at `at`.
fn token(bytes: &[u8], at: usize) -> Option<Range<usize>> {
    let rest = &bytes[at..];
    let starts = |prefixes: &[&str]| {
        prefixes
            .iter()
            .find(|prefix| rest.starts_with(prefix.as_bytes()))
            .map(|prefix| at + prefix.len())
    };
    let check = |start: usize, end: usize, min: usize| {
        (end - start >= min && has_digit(&bytes[start..end])).then_some(at..end)
    };
    if let Some(start) = starts(&["sk-", "rk-", "pk-", "sk_"]) {
        let end = run(bytes, start, is_word);
        let tail = &bytes[start..end];
        let vendor = VENDOR_WORDS.iter().any(|word| {
            tail.starts_with(word.as_bytes()) && matches!(tail.get(word.len()), Some(b'-' | b'_'))
        });
        return (tail.len() >= 16 && (vendor || has_digit(tail))).then_some(at..end);
    }
    if let Some(start) = starts(&["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"]) {
        return check(
            start,
            run(bytes, start, |b| b.is_ascii_alphanumeric() || b == b'_'),
            16,
        );
    }
    if let Some(start) = starts(&["xoxb-", "xoxp-", "xoxa-", "xoxr-", "xoxs-"]) {
        return check(
            start,
            run(bytes, start, |b| b.is_ascii_alphanumeric() || b == b'-'),
            10,
        );
    }
    if let Some(start) = starts(&["AKIA", "ASIA", "AGPA", "AIDA"]) {
        let end = run(bytes, start, |b| {
            b.is_ascii_uppercase() || b.is_ascii_digit()
        });
        if bytes
            .get(end)
            .is_some_and(|b| b.is_ascii_lowercase() || *b == b'_')
        {
            return None;
        }
        return check(start, end, 12);
    }
    if let Some(start) = starts(&["AIza"]) {
        return check(start, run(bytes, start, is_word), 20);
    }
    if let Some(start) = starts(&["eyJ"]) {
        let end = run(bytes, start, |b| is_word(b) || b == b'.');
        let tail = &bytes[start..end];
        return (tail.len() >= 24 && tail.iter().take(MAX_LOOK).any(|b| *b == b'.'))
            .then_some(at..end);
    }
    if let Some(start) = starts(&["Bearer ", "bearer "]) {
        let end = run(bytes, start, is_opaque);
        let secret =
            has_digit(&bytes[start..end]) || (start < bytes.len() && token(bytes, start).is_some());
        return (end - start >= 16 && secret).then_some(start..end);
    }
    None
}

/// `?name=value`, `&name=value` or `#name=value`.
fn query(line: &str, at: usize) -> Option<Range<usize>> {
    let bytes = line.as_bytes();
    if !matches!(bytes[at], b'?' | b'&' | b'#') {
        return None;
    }
    let name_end = run(bytes, at + 1, is_word);
    let name = &line[at + 1..name_end];
    if name.is_empty()
        || name.len() > MAX_NAME
        || bytes.get(name_end) != Some(&b'=')
        || bytes.get(name_end + 1) == Some(&b'=')
        || !is_sensitive_key(name)
    {
        return None;
    }
    let start = name_end + 1;
    let end = run(bytes, start, |b| is_opaque(b) || b == b'%');
    let short =
        ["code", "accesstoken", "refreshtoken", "idtoken"].contains(&normalized(name).as_str());
    let min = if short { 12 } else { MIN_VALUE };
    (end - start >= min && is_mixed(&bytes[start..end])).then_some(start..end)
}

/// The inside of a quoted value whose opening quote is at `at`.
fn quoted(bytes: &[u8], at: usize) -> Option<Range<usize>> {
    let start = at + 1;
    let length = bytes[start..]
        .iter()
        .take(MAX_LOOK)
        .position(|b| *b == bytes[at])?;
    Some(start..start + length)
}

/// A value that starts like this is a reference or a placeholder: `${X}`, `{x}`, `<x>`, `%X%`.
fn is_reference(value: &str) -> bool {
    value.starts_with(['$', '{', '<', '%'])
}

/// What follows makes the value an expression in code.
fn is_expression(bytes: &[u8], end: usize) -> bool {
    matches!(bytes.get(end), Some(b'(' | b'[' | b'{' | b'!' | b'<'))
        || bytes[end..].starts_with(b"::")
}

/// `UPPER_CASE_NAME=value`.
fn env(line: &str, at: usize) -> Option<Range<usize>> {
    let bytes = line.as_bytes();
    if !bytes[at].is_ascii_uppercase() || (at > 0 && matches!(bytes[at - 1], b'$' | b'.')) {
        return None;
    }
    let name_end = run(bytes, at, |b| {
        b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'
    });
    let name = &line[at..name_end];
    if name.len() > MAX_NAME
        || bytes.get(name_end) != Some(&b'=')
        || bytes.get(name_end + 1) == Some(&b'=')
        || !is_sensitive_key(name)
        || SESSION_IDS.contains(&normalized(name).as_str())
    {
        return None;
    }
    let start = name_end + 1;
    if matches!(bytes.get(start), Some(b'"' | b'\'')) {
        let value = quoted(bytes, start)?;
        let text = &line[value.clone()];
        return (text.chars().count() >= MIN_VALUE && !is_reference(text)).then_some(value);
    }
    let end = run(bytes, start, is_opaque);
    (end - start >= MIN_VALUE && !is_expression(bytes, end)).then_some(start..end)
}

/// `a_name` or `a.b.c` with fewer than three changes between letters and digits.
fn is_path_like(value: &str) -> bool {
    if value.len() > MAX_LOOK || value.contains(['-', '~', '+', '/', '=']) {
        return false;
    }
    if value
        .split('.')
        .any(|part| part.is_empty() || part.as_bytes()[0].is_ascii_digit())
    {
        return false;
    }
    let kinds: Vec<bool> = value
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|b| b.is_ascii_digit())
        .collect();
    kinds.windows(2).filter(|pair| pair[0] != pair[1]).count() < 3
}

/// `name = value`, `"name": "value"`, `Name: value`.
fn label(line: &str, at: usize) -> Option<Range<usize>> {
    let bytes = line.as_bytes();
    let name_end = run(bytes, at, is_word);
    let name = &line[at..name_end];
    if name.is_empty() || name.len() > MAX_NAME {
        return None;
    }
    let key = normalized(name);
    if !STRONG_NAMES.contains(&key.as_str()) && !STRONG_ENDINGS.iter().any(|end| key.ends_with(end))
    {
        return None;
    }
    let mut at = name_end;
    if matches!(bytes.get(at), Some(b'"' | b'\'')) {
        at += 1;
    }
    at = run(bytes, at, is_blank);
    let rest = &bytes[at..];
    if rest.starts_with(b":=") || rest.starts_with(b"=>") {
        at += 2;
    } else if matches!(rest.first(), Some(b'=' | b':'))
        && !matches!(rest.get(1), Some(b'=' | b':' | b'~'))
    {
        at += 1;
    } else {
        return None;
    }
    at = run(bytes, at, is_blank);
    let quote = match bytes.get(at) {
        None => return None,
        Some(b'"' | b'\'' | b'`') => Some(quoted(bytes, at)?),
        Some(_) => None,
    };
    let mut start = quote.as_ref().map_or(at, |value| value.start);
    if key == "authorization" || key == "proxyauthorization" {
        let word = run(bytes, start, |b| b.is_ascii_alphabetic());
        let scheme = line[start..word].to_ascii_lowercase();
        if SCHEMES.contains(&scheme.as_str()) && bytes.get(word) == Some(&b' ') {
            start = run(bytes, word, |b| b == b' ');
        }
    }
    if let Some(quote) = quote {
        if start > quote.end {
            return None;
        }
        let value = &line[start..quote.end];
        let secret = value.chars().count() >= MIN_VALUE
            && !is_reference(value)
            && !value.chars().any(char::is_whitespace)
            && is_mixed(value.as_bytes());
        return secret.then_some(start..quote.end);
    }
    let end = run(bytes, start, is_opaque);
    let value = &line[start..end];
    (value.len() >= MIN_VALUE
        && is_mixed(value.as_bytes())
        && !is_expression(bytes, end)
        && !is_path_like(value))
    .then_some(start..end)
}

/// Every prefix Rule 2 recognises, for holding a trailing partial prefix.
const TOKEN_PREFIXES: &[&str] = &[
    "sk-",
    "rk-",
    "pk-",
    "sk_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
    "AKIA",
    "ASIA",
    "AGPA",
    "AIDA",
    "AIza",
    "eyJ",
    "Bearer ",
    "bearer ",
];

/// The start of a trailing word run that may still become a token prefix.
pub(super) fn partial_prefix_start(line: &str) -> Option<usize> {
    let mut start = 0usize;
    for (at, ch) in line.char_indices().rev() {
        if !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') {
            start = at + ch.len_utf8();
            break;
        }
    }
    let tail = &line[start..];
    (!tail.is_empty() && TOKEN_PREFIXES.iter().any(|prefix| prefix.starts_with(tail)))
        .then_some(start)
}

const BEGIN: &str = "-----BEGIN ";
const END: &str = "-----END ";
const DASHES: &str = "-----";

/// A private-key header at `at`: where the cut ends, and whether the key goes on in the next lines.
fn key_header(line: &str, at: usize) -> Option<(usize, bool)> {
    let rest = line[at..].strip_prefix(BEGIN)?;
    let close = rest.bytes().take(MAX_NAME).collect::<Vec<u8>>();
    let close = close
        .windows(5)
        .position(|five| five == DASHES.as_bytes())?;
    if !rest[..close].contains("PRIVATE KEY") {
        return None;
    }
    let after = at + BEGIN.len() + close + DASHES.len();
    let tail = &line[after..];
    if tail.trim().is_empty() {
        return Some((after, true));
    }
    if !tail.starts_with("\\n") && !tail.starts_with("\\r\\n") {
        return None; // the words of a header in code, not a key
    }
    // One line, breaks written as `\n`: to the END marker, else to the closing quote or the line's end.
    let marker = tail.find(END).and_then(|end| {
        let from = end + END.len();
        tail[from..]
            .find(DASHES)
            .map(|close| from + close + DASHES.len())
    });
    let length = marker
        .or_else(|| tail.find(['"', '\'']))
        .unwrap_or_else(|| tail.trim_end_matches(['\r', '\n']).len());
    Some((after + length, false))
}

/// The part of a line after `read`'s number, `hash_edit`'s hash, `grep -n`'s position or a diff's `-`.
fn after_gutter(line: &str) -> &str {
    let text = gutter(line);
    text.strip_prefix('-').unwrap_or(text)
}

fn gutter(line: &str) -> &str {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some((gutter, rest)) = line.rsplit_once('\t') {
        if gutter
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b' ' | b'\t'))
        {
            return rest.trim();
        }
    }
    let text = line.trim_end();
    let start = text
        .char_indices()
        .rev()
        .find(|(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')))
        .map_or(0, |(index, c)| index + c.len_utf8());
    let prefix = text[..start].trim();
    if prefix.bytes().any(|b| b.is_ascii_digit()) && prefix.ends_with([':', '-']) {
        return &text[start..];
    }
    line.trim()
}

fn is_key_body(line: &str) -> bool {
    let text = after_gutter(line);
    ["Proc-Type:", "DEK-Info:", "Version:", "Comment:"]
        .iter()
        .any(|head| text.starts_with(head))
        || text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

/// One stretch to take out of a line.
pub(super) struct Cut {
    pub(super) range: Range<usize>,
    /// The secret inside it; empty for a key's BEGIN and END lines.
    pub(super) value: Range<usize>,
    /// Whether a mask stands in its place. The lines of a key after the first have none.
    pub(super) mask: bool,
}

/// Masks credentials in tool text, one line at a time (gh #718).
#[derive(Debug, Clone, Default)]
pub struct ToolText {
    in_key: bool,
    hidden: usize,
}

impl ToolText {
    /// One line, with its `\n` when it has one.
    #[must_use]
    #[inline(never)]
    pub fn line<'a>(&mut self, line: &'a str) -> Cow<'a, str> {
        let cuts = self.cuts(line);
        if cuts.is_empty() {
            return Cow::Borrowed(line);
        }
        let mut out = String::with_capacity(line.len());
        let mut at = 0;
        for cut in cuts {
            out.push_str(&line[at..cut.range.start]);
            if cut.mask {
                out.push_str(REDACTED);
                self.hidden += 1;
            }
            at = cut.range.end;
        }
        out.push_str(&line[at..]);
        Cow::Owned(out)
    }

    /// Values hidden so far; a private-key block counts as one.
    #[must_use]
    pub fn hidden(&self) -> usize {
        self.hidden
    }

    pub(super) fn in_key(&self) -> bool {
        self.in_key
    }
    pub(super) fn cuts(&mut self, line: &str) -> Vec<Cut> {
        let bytes = line.as_bytes();
        let mut cuts = Vec::new();
        let mut at = 0;
        if self.in_key {
            if let Some(marker) = line.find(END) {
                self.in_key = false;
                let from = marker + END.len();
                at = line[from..]
                    .find(DASHES)
                    .map_or(line.len(), |close| from + close + DASHES.len());
                if line[at..].trim().is_empty() {
                    at = line.len();
                }
                cuts.push(Cut {
                    range: 0..at,
                    value: 0..0,
                    mask: false,
                });
            } else if is_key_body(line) {
                let text = after_gutter(line);
                let start = text.as_ptr() as usize - line.as_ptr() as usize;
                cuts.push(Cut {
                    range: 0..line.len(),
                    value: start..start + text.len(),
                    mask: false,
                });
                return cuts;
            } else {
                self.in_key = false;
            }
        }
        let mut resume = at;
        while at < bytes.len() {
            if !bytes[at].is_ascii() {
                at += 1;
                continue;
            }
            if bytes[at] == b'-' {
                if let Some((end, open)) = key_header(line, at) {
                    let value = if open { 0..0 } else { at..end };
                    cuts.push(Cut {
                        range: at..end,
                        value,
                        mask: true,
                    });
                    if open {
                        self.in_key = true;
                        return cuts;
                    }
                    at = end;
                    resume = end;
                    continue;
                }
            }
            let mut found = query(line, at);
            if found.is_none() && is_word(bytes[at]) && boundary(line, at, resume) {
                found = token(bytes, at)
                    .or_else(|| env(line, at))
                    .or_else(|| label(line, at));
            }
            match found {
                Some(value) => {
                    at = value.end;
                    resume = value.end;
                    cuts.push(Cut {
                        range: value.clone(),
                        value,
                        mask: true,
                    });
                }
                None => at += 1,
            }
        }
        cuts
    }
}

/// The lines of `text`, each with its ending. A line ends after `\n`, or after a `\r` that no `\n` follows.
pub(super) fn lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let bytes = rest.as_bytes();
        let end = match bytes.iter().position(|b| matches!(b, b'\n' | b'\r')) {
            None if rest.is_empty() => return None,
            None => rest.len(),
            Some(at) if bytes[at] == b'\r' && bytes.get(at + 1) == Some(&b'\n') => at + 2,
            Some(at) => at + 1,
        };
        let (line, tail) = rest.split_at(end);
        rest = tail;
        Some(line)
    })
}

/// Mask every credential in `text`. Returns the text and how many values it hides.
#[must_use]
#[inline(never)]
pub fn redact_tool_text(text: &str) -> (String, usize) {
    let mut scan = ToolText::default();
    let mut out = String::with_capacity(text.len());
    for line in lines(text) {
        out.push_str(&scan.line(line));
    }
    (out, scan.hidden)
}

/// The raw values [`redact_tool_text`] hides in `text`, in order.
#[must_use]
#[inline(never)]
pub fn hidden_in(text: &str) -> Vec<&str> {
    let mut scan = ToolText::default();
    lines(text)
        .flat_map(|line| {
            scan.cuts(line)
                .into_iter()
                .filter(|cut| !cut.value.is_empty())
                .map(move |cut| &line[cut.value])
                .collect::<Vec<_>>()
        })
        .collect()
}
