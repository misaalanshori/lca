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
//! (pi surfaces the error; we keep the row count honest instead).
//!
//! Split out of `resume.rs` at gate 11 (gh #395 slice 4), and the module
//! identity is unchanged: `crate::resume::filter_sessions` is the same path it
//! always was.

use regex::Regex;

use super::SessionEntry;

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

/// Whether one session matches the query (all terms must match).
pub fn session_matches(entry: &SessionEntry, query: &str) -> bool {
    let terms = parse_query(query);
    if terms.is_empty() {
        return true;
    }
    let haystack =
        format!("{} {} {}", entry.title, entry.id, entry.labels.join(" ")).to_lowercase();
    terms.iter().all(|term| match term {
        Term::Substring(needle) => haystack.contains(needle.as_str()),
        Term::Regex(Some(regex)) => regex.is_match(&haystack),
        Term::Regex(None) => false,
    })
}

/// The indices of the entries that match, in the caller's order (newest
/// first when the caller lists newest first).
pub fn filter_sessions(entries: &[SessionEntry], query: &str) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| session_matches(entry, query))
        .map(|(index, _)| index)
        .collect()
}
