//! The hand-rolled fuzzy matcher (pi's `fuzzy.ts`), shared by command names,
//! file paths and the `/model` search.
//!
//! One query may be several whitespace-separated tokens; every token must
//! match (AND), and scores add. Slash splitting applies when the candidate is
//! a display path (it contains `/`), so a query like `src/m` still cannot match
//! a raw Windows backslash path before `toDisplayPath` has normalised it.
//! A query whose letters and digits are transposed (`codex52` for
//! `gpt-5.2-codex`) is retried in the swapped shape with a +5 penalty.

/// A scored fuzzy match (pi's `fuzzyMatch`): lower scores rank first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FuzzyMatch {
    /// Whether every query token appears in order.
    pub matches: bool,
    /// Lower ranks first (pi's `totalScore`).
    pub score: f64,
}

/// Score `text` against `query` (pi's `fuzzyMatch`, extended with multi-token
/// AND matching).
pub fn fuzzy_match_scored(query: &str, text: &str) -> FuzzyMatch {
    let query_lower = query.to_lowercase();
    let text_lower = text.to_lowercase();
    let split_slash = text_lower.contains('/');
    let tokens: Vec<&str> = query_lower
        .split(|c: char| c.is_whitespace() || (split_slash && c == '/'))
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() {
        return FuzzyMatch {
            matches: true,
            score: 0.0,
        };
    }
    if tokens.len() == 1 {
        return fuzzy_match_single(tokens[0], &text_lower);
    }
    let mut total = 0.0;
    for token in tokens {
        let matched = fuzzy_match_single(token, &text_lower);
        if !matched.matches {
            return FuzzyMatch {
                matches: false,
                score: 0.0,
            };
        }
        total += matched.score;
    }
    FuzzyMatch {
        matches: true,
        score: total,
    }
}

/// Score one token against `text` (already lowercased), with pi's
/// alpha/digit swap retry.
fn fuzzy_match_single(query_lower: &str, text_lower: &str) -> FuzzyMatch {
    let primary = match_query(query_lower, text_lower);
    let Some(swapped) = swap_alpha_digits(query_lower) else {
        return primary;
    };
    let retry = match_query(&swapped, text_lower);
    if !retry.matches {
        return primary;
    }
    let swapped_score = retry.score + 5.0;
    if primary.matches && primary.score <= swapped_score {
        primary
    } else {
        FuzzyMatch {
            matches: true,
            score: swapped_score,
        }
    }
}

fn match_query(query: &str, text: &str) -> FuzzyMatch {
    let none = FuzzyMatch {
        matches: false,
        score: 0.0,
    };
    if query.is_empty() {
        return FuzzyMatch {
            matches: true,
            score: 0.0,
        };
    }
    let query_chars: Vec<char> = query.chars().collect();
    let text_chars: Vec<char> = text.chars().collect();
    if query_chars.len() > text_chars.len() {
        return none;
    }
    let mut score = 0.0;
    let mut last: i32 = -1;
    let mut consecutive = 0i32;
    let mut matched = 0usize;
    while matched < query_chars.len() {
        // pi's greedy `indexOf` from the previous match on.
        let from = (last + 1) as usize;
        let found = text_chars
            .iter()
            .skip(from)
            .position(|&c| c == query_chars[matched])
            .map(|offset| from + offset);
        let Some(index) = found else { break };
        let boundary = index == 0 || is_word_boundary(text_chars[index - 1]);
        if last == index as i32 - 1 {
            consecutive += 1;
            score -= f64::from(consecutive) * 5.0;
        } else {
            consecutive = 0;
            if last >= 0 {
                score += f64::from(index as i32 - last - 1) * 2.0;
            }
        }
        if boundary {
            score -= 10.0;
        }
        score += index as f64 * 0.1;
        last = index as i32;
        matched += 1;
    }
    if matched < query_chars.len() {
        return none;
    }
    if query == text {
        score -= 100.0;
    }
    FuzzyMatch {
        matches: true,
        score,
    }
}

/// pi's word-boundary set: whitespace plus `-_.`/`:`.
fn is_word_boundary(before: char) -> bool {
    before.is_whitespace() || matches!(before, '-' | '_' | '.' | '/' | ':')
}

/// pi's swapped letter/digit shape (`abc123` <-> `123abc`): one run
/// of letters and one run of digits, in either order.
fn swap_alpha_digits(query: &str) -> Option<String> {
    if query.is_empty()
        || !query
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return None;
    }
    // ASCII-only from here, so byte indexing is safe.
    let bytes = query.as_bytes();
    let first_letter = bytes[0].is_ascii_lowercase();
    let split = bytes
        .iter()
        .position(|&b| b.is_ascii_lowercase() != first_letter)?;
    let (head, tail) = (&query[..split], &query[split..]);
    if tail.bytes().any(|b| b.is_ascii_lowercase() == first_letter) {
        return None;
    }
    Some(format!("{tail}{head}"))
}
