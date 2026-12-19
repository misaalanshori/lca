//! The file half of the autocomplete provider: `@file` fuzzy walks, plain
//! path listing, scoped queries, the score ladder and `.gitignore` filtering.
//!
//! Split from `autocomplete.rs` for the 1,200-line file ceiling. The walk is
//! still breadth-first and bounded (gh #502): a wide sibling cannot starve a
//! nested match, each level is visited in sorted order, and the budgets bound
//! work rather than a match count.

use std::path::{Path, PathBuf};

use super::fuzzy::fuzzy_match_scored;
use super::ignore::IgnoreRules;
use super::token;
use super::{AutocompleteItem, Origin, Suggestions};

/// How many directory entries the `@` walk will look at, in total.
pub(super) const WALK_ENTRY_BUDGET: usize = 2_000;

/// How many directories the `@` walk will descend into.
pub(super) const WALK_DIR_BUDGET: usize = 256;

/// The most a single directory may contribute before the walk moves on.
pub(super) const WALK_PER_DIR_CAP: usize = 200;

/// What one walk has spent so far, threaded through the breadth-first queue.
struct WalkBudget {
    /// Entries looked at across every directory.
    entries: usize,
    /// Directories descended.
    dirs: usize,
}

/// A query scoped to an existing directory: `pkg/tui/ed` splits into base
/// `pkg/tui/` and leaf `ed`.
struct Scope {
    /// Absolute or workspace-relative directory the walk starts at.
    base_dir: PathBuf,
    /// Display prefix preserved on every row (`pkg/tui/`).
    display_base: String,
    /// The leaf query matched inside that directory.
    leaf: String,
}

/// The workspace's files that match `@` query `query` (which may still carry
/// its opening quote).
pub(super) fn fuzzy_files(query: &str, base: &Path) -> Suggestions {
    let (raw_query, is_quoted) = parse_query_quote(query);
    let display_query = token::to_display_path(raw_query);
    let scope = resolve_scoped_query(&display_query, base);
    let (walk_root, leaf_query, display_base, in_workspace) = match &scope {
        Some(scope) => (
            scope.base_dir.clone(),
            scope.leaf.as_str(),
            scope.display_base.clone(),
            !scope.display_base.starts_with('/') && !scope.display_base.starts_with('~'),
        ),
        None => (
            base.to_path_buf(),
            display_query.as_str(),
            String::new(),
            true,
        ),
    };
    let mut items: Vec<(f64, usize, String, AutocompleteItem)> = Vec::new();
    collect_files(
        &walk_root,
        leaf_query,
        base,
        &display_base,
        in_workspace,
        is_quoted,
        &mut items,
    );
    items.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.cmp(&b.1))
            .then(a.2.len().cmp(&b.2.len()))
            .then(a.2.cmp(&b.2))
    });
    let items: Vec<AutocompleteItem> = items.into_iter().take(20).map(|(_, _, _, i)| i).collect();
    Suggestions {
        items,
        prefix: format!("@{query}"),
        file_completion: true,
    }
}

/// Strip the opening quote a quoted prefix carried (`@"My Doc` arrives as
/// `"My Doc` from [`token::attachment_query`]).
fn parse_query_quote(query: &str) -> (&str, bool) {
    match query.strip_prefix('"') {
        Some(rest) => (rest, true),
        None => (query, false),
    }
}

/// pi's `resolveScopedFuzzyQuery`: split at the last `/` and scope only when
/// the directory actually exists.
fn resolve_scoped_query(display_query: &str, base: &Path) -> Option<Scope> {
    let slash = display_query.rfind('/')?;
    let display_base = display_query[..=slash].to_string();
    let leaf = display_query[slash + 1..].to_string();
    let base_dir = if let Some(rest) = display_base.strip_prefix("~/") {
        PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest)
    } else if display_base.starts_with('/') {
        PathBuf::from(&display_base)
    } else {
        base.join(&display_base)
    };
    if !base_dir.is_dir() {
        return None;
    }
    Some(Scope {
        base_dir,
        display_base,
        leaf,
    })
}

/// The `@file` matcher: rank by score ladder, then depth → length → name.
fn collect_files(
    root: &Path,
    query: &str,
    workspace: &Path,
    display_base: &str,
    in_workspace: bool,
    is_quoted: bool,
    out: &mut Vec<(f64, usize, String, AutocompleteItem)>,
) {
    let mut budget = WalkBudget {
        entries: 0,
        dirs: 0,
    };
    let mut rules = IgnoreRules::default();
    if in_workspace {
        rules.extend_from_dir(workspace, "");
    }
    let mut queue: std::collections::VecDeque<(PathBuf, usize, String)> =
        std::collections::VecDeque::new();
    queue.push_back((root.to_path_buf(), 0, display_base.to_string()));
    while let Some((dir, depth, display_prefix)) = queue.pop_front() {
        if depth > 6 || budget.dirs >= WALK_DIR_BUDGET || budget.entries >= WALK_ENTRY_BUDGET {
            break;
        }
        budget.dirs += 1;
        if in_workspace && dir != workspace {
            rules.extend_from_dir(&dir, &display_prefix);
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<std::ffi::OsString> =
            entries.flatten().map(|entry| entry.file_name()).collect();
        // Deterministic order: no level's contents depend on read_dir order.
        names.sort();
        for (taken, name) in names.into_iter().enumerate() {
            if budget.entries >= WALK_ENTRY_BUDGET || taken >= WALK_PER_DIR_CAP {
                break;
            }
            budget.entries += 1;
            let name = name.to_string_lossy().to_string();
            // D10: the hardcoded triple stays the floor even with no .gitignore.
            if is_ignored_dir(&name) {
                continue;
            }
            let path = dir.join(&name);
            let is_dir = path.is_dir();
            let rel =
                token::to_display_path(&path.strip_prefix(root).unwrap_or(&path).to_string_lossy());
            let display_path = token::to_display_path(&format!("{display_prefix}{name}"));
            if in_workspace && rules.is_ignored(&display_path, &name, is_dir) {
                continue;
            }
            if let Some(score) = score_candidate(query, &rel, &name, is_dir) {
                let label = if is_dir {
                    format!("{name}/")
                } else {
                    name.clone()
                };
                let completion_path = if is_dir {
                    format!("{display_path}/")
                } else {
                    display_path.clone()
                };
                let value = build_completion_value(&completion_path, true, is_quoted);
                out.push((
                    score,
                    depth,
                    rel,
                    AutocompleteItem {
                        value,
                        label,
                        description: Some(display_path),
                        origin: Origin::Builtin,
                        dim: false,
                    },
                ));
            }
            if is_dir {
                queue.push_back((path, depth + 1, format!("{display_prefix}{name}/")));
            }
        }
    }
}

/// The score ladder (exact filename 100, prefix 80, filename substring 50,
/// path substring 30, +10 directory bonus) with a fuzzy fallback for
/// transposed/multi-token queries. Every token must match.
fn score_candidate(query: &str, rel: &str, name: &str, is_dir: bool) -> Option<f64> {
    if query.trim().is_empty() {
        return Some(1.0);
    }
    let path_lower = rel.to_lowercase();
    let name_lower = name.to_lowercase();
    let mut total = 0.0;
    for token in query
        .split(|c: char| c.is_whitespace() || c == '/')
        .filter(|token| !token.is_empty())
    {
        let token = token.to_lowercase();
        let mut score = if name_lower == token {
            100.0
        } else if name_lower.starts_with(&token) {
            80.0
        } else if name_lower.contains(&token) {
            50.0
        } else if path_lower.contains(&token) {
            30.0
        } else {
            let matched = fuzzy_match_scored(&token, &path_lower);
            if !matched.matches {
                return None;
            }
            // Below every ladder rung, still ordered by fuzzy quality.
            29.0 + ((-matched.score) / 1000.0).clamp(0.0, 0.9)
        };
        if is_dir && score >= 30.0 {
            score += 10.0;
        }
        total += score;
    }
    Some(total)
}

/// Build the literal text applied for a path, quoting values that contain a
/// separator (whitespace or CJK punctuation) or continue a quoted prefix.
fn build_completion_value(path: &str, is_at_prefix: bool, is_quoted_prefix: bool) -> String {
    let prefix = if is_at_prefix { "@" } else { "" };
    let needs_quotes = is_quoted_prefix || path.chars().any(token::is_delimiter);
    if needs_quotes {
        format!("{prefix}\"{path}\"")
    } else {
        format!("{prefix}{path}")
    }
}

/// Plain path completion: the entries of the directory part of `prefix`.
pub(super) fn file_items(base_path: &Path, prefix: &str) -> Vec<AutocompleteItem> {
    let (raw_prefix, is_quoted) = match prefix.strip_prefix('"') {
        Some(rest) => (rest, true),
        None => (prefix, false),
    };
    let (dir_part, base) = split_path(raw_prefix);
    let (expanded, display_prefix) = expand_dir(&dir_part);
    let dir = if Path::new(&expanded).is_absolute() {
        PathBuf::from(&expanded)
    } else {
        base_path.join(&expanded)
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut items: Vec<(bool, String, AutocompleteItem)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if is_ignored_dir(&name) {
            continue;
        }
        if !name.to_lowercase().starts_with(&base.to_lowercase()) {
            continue;
        }
        let is_dir = entry.path().is_dir();
        let mut display_path = format!("{display_prefix}{name}");
        if is_dir {
            display_path.push('/');
        }
        let value = build_completion_value(&display_path, false, is_quoted);
        items.push((
            is_dir,
            name.clone(),
            AutocompleteItem {
                value,
                label: if is_dir { format!("{name}/") } else { name },
                description: None,
                origin: Origin::Builtin,
                dim: false,
            },
        ));
    }
    items.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.to_lowercase().cmp(&b.1.to_lowercase()))
            .then(a.1.cmp(&b.1))
    });
    items.into_iter().map(|(_, _, item)| item).collect()
}

/// Directories the fuzzy file walk never descends into (D10 floor).
fn is_ignored_dir(name: &str) -> bool {
    matches!(name, ".git" | "target" | "node_modules")
}

/// Whether a token looks like a plain path rather than prose.
pub(super) fn looks_like_path(text: &str) -> bool {
    text.starts_with('/')
        || text.starts_with("./")
        || text.starts_with("../")
        || text.starts_with("~/")
        || text.contains('/')
        || text.starts_with('.')
}

/// Split a path prefix into its directory part (with trailing `/`) and leaf.
fn split_path(text: &str) -> (String, &str) {
    match text.rfind('/') {
        Some(idx) => (text[..=idx].to_string(), &text[idx + 1..]),
        None => (String::new(), text),
    }
}

/// Expand `~`/`~/` and return the display prefix to preserve.
fn expand_dir(dir: &str) -> (String, String) {
    if let Some(rest) = dir.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_default();
        (format!("{home}/{rest}"), "~/".to_string())
    } else if dir == "~" {
        let home = std::env::var("HOME").unwrap_or_default();
        (home, "~/".to_string())
    } else {
        (dir.to_string(), dir.to_string())
    }
}
