//! The `/resume` query grammar (R2), ported from pi's
//! `session-selector-search.ts`.
//!
//! The grammar, verbatim:
//! - `re:<pattern>` (or `re:/<pattern>/`) is a case-insensitive regex;
//! - `"quoted phrase"` is an exact case-insensitive substring;
//! - bare whitespace-separated terms are an AND of case-insensitive
//!   substrings;
//! - an empty query matches everything, newest first (the caller's order).
//!
//! An invalid regex does not match anything and does not abort the search
//! (pi surfaces the error; we keep the row count honest instead). An unclosed
//! quote falls back to plain whitespace tokenization, so a half-typed `"foo`
//! still searches rather than matching nothing.
//!
//! # What a row is matched against, and where it says so (gh #395 slice 5)
//!
//! Each field is tested **separately** - title, id, labels, project, and the
//! session's conversation - so a term never matches across a field boundary (pi's
//! rule) and a keystroke never builds a joined haystack string. The conversation
//! comes from the lazy index: [`Query::evidence`] takes it when it is known.
//!
//! A row that matched in the conversation and **nowhere else** reports
//! [`Evidence::Text`] with a one-line snippet around the hit, because a row that
//! appears for a reason the reader cannot see is what makes full-text search feel
//! random. A row that matched a metadata field reports [`Evidence::Metadata`] and
//! keeps its title: the term is visible in the title (or the row was findable
//! before this slice at all).
//!
//! [`Query`] is parsed **once per rebuild**: the old per-row `session_matches`
//! recompiled a `re:` pattern for every session on every keystroke.
//!
//! Split out of `resume.rs` at gate 11 (gh #395 slice 4), and the module
//! identity is unchanged: `crate::resume::filter_sessions` is the same path it
//! always was.

use regex::Regex;

use super::SessionEntry;

/// The conversation text an index pass read, in the two forms the search needs
/// (gh #395 slice 5).
///
/// `lower` is the text folded once at intake - matching is case-insensitive and a
/// keystroke must not lowercase a megabyte per row - and `original` is the same
/// text as the log wrote it, for the snippet the row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowText<'a> {
    /// The conversation, lowercased.
    pub lower: &'a str,
    /// The conversation as the log holds it.
    pub original: &'a str,
}

/// Where a matching row's evidence lives (gh #395 slice 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evidence {
    /// A metadata field matched: the row keeps its title.
    Metadata,
    /// Only the conversation matched: this is the line the row shows instead of
    /// its title, with the hit in context.
    Text(String),
}

/// One parsed query term.
#[derive(Debug, Clone)]
enum Term {
    /// `re:<pattern>`; `None` when the pattern did not compile.
    Regex(Option<Regex>),
    /// A case-insensitive substring (quoted phrase or bare word).
    Substring(String),
}

/// Split a query into terms, honoring quoted phrases and the `re:` prefix.
///
/// An unclosed quote falls back to plain whitespace tokenization (pi's
/// graceful fallback), so a half-typed `"foo` still searches for `"foo`
/// rather than matching nothing.
fn parse_query(query: &str) -> Vec<Term> {
    let mut terms = Vec::new();
    let mut buffer = String::new();
    let mut quoted = false;
    for c in query.chars() {
        match c {
            '"' if !quoted => {
                quoted = true;
            }
            '"' if quoted => {
                quoted = false;
                if !buffer.is_empty() {
                    terms.push(Term::Substring(buffer.to_lowercase()));
                    buffer.clear();
                }
            }
            c if c.is_whitespace() && !quoted => {
                if !buffer.is_empty() {
                    terms.push(term_for(&buffer));
                    buffer.clear();
                }
            }
            c => buffer.push(c),
        }
    }
    if !buffer.is_empty() {
        // An unclosed quote is not special: treat the remainder as one term.
        terms.push(term_for(&buffer));
    }
    terms
}

fn term_for(token: &str) -> Term {
    let Some(pattern) = token.strip_prefix("re:") else {
        return Term::Substring(token.to_lowercase());
    };
    // `re:/foo/` and `re:foo` are both accepted; the slashes are optional.
    let pattern = pattern
        .strip_prefix('/')
        .and_then(|rest| rest.strip_suffix('/'))
        .unwrap_or(pattern);
    Term::Regex(Regex::new(&format!("(?i){pattern}")).ok())
}

/// How many bytes of context a snippet shows before the hit (gh #395 slice 5).
///
/// Small, because the row's own budget truncates the snippet's tail: the hit must
/// land inside the cells a narrow row gives the label, not past them.
const SNIPPET_BEFORE: usize = 24;
/// How many bytes of context a snippet keeps after the hit. Generous, because the
/// row decides how much of it survives - a collection that fits is cheaper than a
/// second pass once the width is known.
const SNIPPET_AFTER: usize = 96;

/// One line of conversation around a hit: `<context> · <hit> · <context>`, on one
/// row, with `…` where the log continues (gh #395 slice 5).
///
/// `at` and `len` are byte offsets into the **lowercased** text; the window is cut
/// from `original` at the same byte offset. `to_lowercase` can change a string's
/// length for a few non-ASCII characters, so a snippet for such a hit can sit a
/// character or two off - it is context, and the alternative (a second search over
/// the original text per row per keystroke) costs more than it tells.
fn snippet_around(original: &str, at: usize, len: usize) -> String {
    let mut at = at.min(original.len());
    while at > 0 && !original.is_char_boundary(at) {
        at -= 1;
    }
    // Stay inside the message the hit is in: the index joins messages with a single
    // newline, so a window that ignored it would run the previous message's tail into
    // this one and read as one sentence by two speakers.
    let message_start = original[..at].rfind('\n').map_or(0, |newline| newline + 1);
    let mut after = at.saturating_add(len).min(original.len());
    while after > 0 && !original.is_char_boundary(after) {
        after -= 1;
    }
    let message_end = original[after..]
        .find('\n')
        .map_or(original.len(), |newline| after + newline);
    let mut start = at.saturating_sub(SNIPPET_BEFORE).max(message_start);
    while start > 0 && !original.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = after.saturating_add(SNIPPET_AFTER).min(message_end);
    while end < original.len() && !original.is_char_boundary(end) {
        end += 1;
    }
    if end > message_end {
        end = message_end;
    }
    let mut out = String::new();
    if start > message_start {
        out.push('…');
    }
    // A message is a paragraph, not a line: collapse its whitespace so the snippet
    // is one row's worth of reading.
    let mut spaced = false;
    for c in original[start..end].chars() {
        if c.is_whitespace() {
            spaced = true;
        } else {
            if spaced && !out.is_empty() {
                out.push(' ');
            }
            spaced = false;
            out.push(c);
        }
    }
    if end < message_end {
        out.push('…');
    }
    out.trim().to_string()
}

/// A parsed query, ready to test many rows (gh #395 slice 5).
#[derive(Debug, Clone)]
pub struct Query {
    terms: Vec<Term>,
}

impl Query {
    /// Parse a query once for a whole rebuild: every term, and every regex compile,
    /// happens here.
    pub fn parse(query: &str) -> Query {
        Query {
            terms: parse_query(query),
        }
    }

    /// Whether `entry` matches, and where (gh #395 slice 5): `text` is the
    /// conversation when the index has it.
    pub fn evidence(&self, entry: &SessionEntry, text: Option<RowText<'_>>) -> Option<Evidence> {
        if self.terms.is_empty() {
            return Some(Evidence::Metadata);
        }
        // Folded once per row, not once per term: a title, an id, a label list and
        // a project are small, but a rebuild asks them about every term.
        let title = entry.title.to_lowercase();
        let id = entry.id.to_lowercase();
        let labels = entry.labels.join(" ").to_lowercase();
        let project = entry.project.as_deref().unwrap_or("").to_lowercase();
        let mut on_metadata = true;
        let mut first_hit: Option<(usize, usize)> = None;
        for term in &self.terms {
            let in_metadata = match term {
                Term::Substring(needle) => {
                    title.contains(needle.as_str())
                        || id.contains(needle.as_str())
                        || labels.contains(needle.as_str())
                        || project.contains(needle.as_str())
                }
                Term::Regex(Some(regex)) => {
                    regex.is_match(&title)
                        || regex.is_match(&id)
                        || regex.is_match(&labels)
                        || regex.is_match(&project)
                }
                Term::Regex(None) => false,
            };
            if in_metadata {
                continue;
            }
            let text = text?;
            let hit = match term {
                Term::Substring(needle) => text
                    .lower
                    .find(needle.as_str())
                    .map(|at| (at, needle.len())),
                Term::Regex(Some(regex)) => regex.find(text.lower).map(|m| (m.start(), m.len())),
                Term::Regex(None) => return None,
            };
            let (at, len) = hit?;
            on_metadata = false;
            first_hit.get_or_insert((at, len));
        }
        if on_metadata {
            return Some(Evidence::Metadata);
        }
        // Only the conversation explains this row: show the first hit in context.
        first_hit.map(|(at, len)| {
            let original = text.map(|text| text.original).unwrap_or_default();
            Evidence::Text(snippet_around(original, at, len))
        })
    }
}

/// Whether one session matches the query **on its metadata** (all terms must
/// match). The conversation is not consulted: a caller that has an index parses a
/// `Query` (crate-internal) and asks it for the evidence instead.
pub fn session_matches(entry: &SessionEntry, query: &str) -> bool {
    Query::parse(query).evidence(entry, None).is_some()
}

/// The indices of the entries that match, in the caller's order (newest
/// first when the caller lists newest first).
pub fn filter_sessions(entries: &[SessionEntry], query: &str) -> Vec<usize> {
    let query = Query::parse(query);
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| query.evidence(entry, None).is_some())
        .map(|(index, _)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(title: &str) -> SessionEntry {
        SessionEntry {
            id: "s1".into(),
            title: title.into(),
            messages: 1,
            age: "now".into(),
            labels: Vec::new(),
            modified_ms: 0,
            parent: None,
            project: None,
        }
    }

    // Gh #395 slice 5: the snippet keeps the hit in context, on one line, with the
    // window marked at both ends - and it never cuts a character in half.
    #[test]
    fn a_snippet_is_one_line_around_the_hit() {
        // One long message, the hit well inside it: the window marks both ends
        // because the message continues on both sides.
        let original = format!(
            "{}We should plan the migration of the session store {}{}",
            "filler ".repeat(10),
            "carefully ".repeat(10),
            "tail ".repeat(30)
        );
        let at = original.to_lowercase().find("migration").expect("the hit");
        let snippet = snippet_around(&original, at, "migration".len());
        assert!(
            snippet.contains("plan the migration of the session store"),
            "{snippet}"
        );
        assert!(!snippet.contains('\n'), "one row: {snippet}");
        assert!(
            snippet.starts_with('…'),
            "the message continues before it: {snippet}"
        );
        assert!(snippet.ends_with('…'), "and after it: {snippet}");
    }

    // Gh #395 slice 5: the snippet stays inside the **message** the hit is in, so a
    // window cannot run the previous message's tail into this one.
    #[test]
    fn a_snippet_does_not_run_into_the_neighbouring_message() {
        let original =
            "the previous question about the freeze\nthe migration plan waits\nnothing more";
        let at = original.find("migration").expect("the hit");
        let snippet = snippet_around(original, at, "migration".len());
        assert_eq!(
            snippet, "the migration plan waits",
            "the message, whole, with no neighbour's text"
        );
    }

    // Gh #395 slice 5: a hit at the very start/end of the text carries no marker on
    // that side, and a multi-byte character is never split by the window.
    #[test]
    fn a_snippet_at_the_edge_has_no_leading_marker() {
        let snippet = snippet_around("migration plan", 0, "migration".len());
        assert!(snippet.starts_with("migration"), "{snippet}");
        assert!(!snippet.starts_with('…'), "{snippet}");

        let wide = "日本語の会話がここにあります migration tail";
        let at = wide.find("migration").expect("the hit");
        let snippet = snippet_around(wide, at, "migration".len());
        assert!(snippet.contains("migration"), "{snippet}");
    }

    // Gh #395 slice 5: the conversation matches when no metadata field does, and
    // the evidence says the row must show that line; a metadata hit keeps the title.
    #[test]
    fn evidence_names_where_the_match_is() {
        let row = entry("Untitled session");
        let text = RowText {
            lower: "we discussed the migration plan at length",
            original: "We discussed the migration plan at length",
        };
        let query = Query::parse("migration");
        assert_eq!(
            query.evidence(&row, Some(text)),
            Some(Evidence::Text(
                // Short enough to fit whole: no marker on either side, and the
                // original case is kept (the match was found in the folded copy).
                "We discussed the migration plan at length".to_string()
            ))
        );
        assert_eq!(query.evidence(&row, None), None, "no index, no text hit");
        assert_eq!(
            Query::parse("untitled").evidence(&row, Some(text)),
            Some(Evidence::Metadata),
            "the title matched, so the row keeps it"
        );
    }

    // Gh #395 slice 5: each field is tested separately, so a term cannot match
    // across two of them (`title` + `id` + `labels` used to be joined by spaces).
    #[test]
    fn a_term_never_matches_across_fields() {
        let mut row = entry("parser");
        row.id = "fix".to_string();
        assert_eq!(
            Query::parse("\"parser fix\"").evidence(&row, None),
            None,
            "no field contains the phrase"
        );
        assert_eq!(
            Query::parse("parser fix").evidence(&row, None),
            Some(Evidence::Metadata),
            "two terms, one per field, is the AND the grammar promises"
        );
    }

    // Gh #395 slice 5: the project name is searchable in the wide scope (it is on
    // the row), which the joined haystack never carried.
    #[test]
    fn the_project_name_is_searchable() {
        let mut row = entry("Untitled session");
        row.project = Some("~/projects/lca".to_string());
        assert_eq!(
            Query::parse("lca").evidence(&row, None),
            Some(Evidence::Metadata)
        );
    }
}
