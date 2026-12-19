//! Gh #380 gap 1: `@file` completes wherever a *word* starts, not only at
//! column 0.
//!
//! Split from `autocomplete.rs`'s own `tests` module for the workspace's
//! 1,200-line ceiling (gate 11); that module keeps the slash-command and
//! path rows, and this one holds the attachment-token rows.
//!
//! The rule these pin is **asymmetric on purpose** (see
//! [`super::token`]): `@` is a reference marker and belongs wherever a word
//! starts, while `/` stays line-start-only so a mid-sentence `/` in
//! `https://…` or `src/index.ts` never pops a command menu.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{AutocompleteProvider, CombinedAutocompleteProvider, Origin};

/// A scratch tree with one file, so a `@` query has something to match.
struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("lca-ac-380-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).expect("mkdir");
        std::fs::write(root.join("src/main.rs"), "x").expect("write");
        std::fs::write(root.join("README.md"), "x").expect("write");
        Self { root }
    }

    fn provider(&self) -> CombinedAutocompleteProvider {
        CombinedAutocompleteProvider::new(Vec::new(), &self.root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The `.value` of every suggested row: what accepting the row inserts.
///
/// Paths are normalised to `/` because the walk builds them with the native
/// separator - the same `to_display_path` convention the existing rows in
/// `autocomplete.rs` use, and what makes these pass on Windows.
fn values(suggestions: Option<super::Suggestions>) -> Vec<String> {
    normalise(
        suggestions
            .map(|s| s.items.into_iter().map(|i| i.value).collect())
            .unwrap_or_default(),
    )
}

/// The `.description` of every suggested row, which for a file row is the
/// path relative to the base directory.
fn descriptions(suggestions: Option<super::Suggestions>) -> Vec<String> {
    normalise(
        suggestions
            .map(|s| {
                s.items
                    .iter()
                    .filter_map(|i| i.description.clone())
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// pi's `toDisplayPath`: the walk joins with the OS separator, so a row that
/// should read `src/main.rs` reads `src\main.rs` on Windows.
fn normalise(paths: Vec<String>) -> Vec<String> {
    paths
        .into_iter()
        .map(|path| path.replace('\\', "/"))
        .collect()
}

// The issue's own case. `@` at the start of a *word* starts an attachment;
// before the fix `strip_prefix('@')` only matched at column 0.
#[test]
fn a_mid_sentence_at_sign_proposes_files() {
    let fixture = Fixture::new("mid");
    let got = descriptions(fixture.provider().get_suggestions("Check @src/m", false));
    assert!(
        got.iter().any(|d| d == "src/main.rs"),
        "a mid-sentence `@` completes: {got:?}"
    );
}

// An *unclosed* prose wrapper is stripped, so `(@src/m` completes as
// `src/m` rather than looking for a directory called `(@src`.
#[test]
fn an_unclosed_wrapper_before_the_at_sign_is_stripped() {
    let fixture = Fixture::new("wrapper-open");
    for line in ["(@src/m", "see [@src/m", "`@src/m", "<@src/m", "{@src/m"] {
        let got = descriptions(fixture.provider().get_suggestions(line, false));
        assert!(
            got.iter().any(|d| d == "src/main.rs"),
            "the unclosed wrapper before `@` is stripped ({line}): {got:?}"
        );
    }
}

// A *closed* wrapper is part of a route-shaped path, not prose. Stripping
// here would break Next.js-style `(marketing)`/`[slug]` routes.
#[test]
fn a_closed_wrapper_is_part_of_the_path_and_is_kept() {
    let root = std::env::temp_dir().join(format!("lca-ac-380-route-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("app/(marketing)")).expect("mkdir");
    std::fs::create_dir_all(root.join("app/[slug]")).expect("mkdir");
    std::fs::write(root.join("app/(marketing)/page.tsx"), "x").expect("write");
    std::fs::write(root.join("app/[slug]/page.tsx"), "x").expect("write");
    let provider = CombinedAutocompleteProvider::new(Vec::new(), &root);

    // The query carries the closing bracket, so it is a route, not prose.
    // These go through the plain *path* branch (no `@`), whose rows carry the
    // path in `value` and no description, so assert on the values.
    for (line, dir) in [
        ("app/(marketing)/pa", "app/(marketing)"),
        ("app/[slug]/pa", "app/[slug]"),
    ] {
        let values = values(provider.get_suggestions(line, false));
        assert!(
            values.iter().any(|v| v == &format!("{dir}/page.tsx")),
            "the closed wrapper stays part of the path ({line}): {values:?}"
        );
    }
    // And the same through an `@`, which is how a user actually types it.
    let got = descriptions(provider.get_suggestions("@app/(marketing)/pa", false));
    assert!(
        got.iter().any(|d| d == "app/(marketing)/page.tsx"),
        "a route under an `@` keeps its brackets: {got:?}"
    );
    let values = values(provider.get_suggestions("@app/(marketing)/pa", false));
    assert!(
        values.iter().any(|v| v == "@app/(marketing)/page.tsx"),
        "and the inserted value keeps them too: {values:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// CJK prose has no ASCII space before the `@`, so a whitespace-only
// tokenizer misses the most common way a CJK user types it.
#[test]
fn a_cjk_sentence_completes_the_attachment() {
    let fixture = Fixture::new("cjk");
    for line in [
        "请查看，@src/m", // fullwidth comma - the issue's own case
        "请查看。@src/m", // fullwidth full stop
        "请查看：@src/m", // fullwidth colon
        "请查看、@src/m", // ideographic comma
        "请查看「@src/m", // CJK bracket
        "　@src/m",       // ideographic space
    ] {
        let got = descriptions(fixture.provider().get_suggestions(line, false));
        assert!(
            got.iter().any(|d| d == "src/main.rs"),
            "CJK prose before the `@` ({line}): {got:?}"
        );
    }
}

// CJK *letters* are letters, not separators: `查看@src` is one word ending
// in an `@`, which is an email/handle shape, not an attachment.
#[test]
fn a_cjk_letter_before_the_at_sign_is_not_a_word_start() {
    let fixture = Fixture::new("cjk-letter");
    for line in [
        "查看@src/m",
        "あ@src/m",
        "カ@src/m",
        "한@src/m",
        "ㄅ@src/m",
        "々@src/m",
    ] {
        assert!(
            fixture.provider().get_suggestions(line, false).is_none(),
            "a CJK letter is part of the word, so `@` is not a word start: {line}"
        );
    }
}

// **The row that matters most**: `@` and `/` are asymmetric, and this is
// what goes red if someone generalises the tokenizer to "after any
// delimiter" for both. A mid-sentence `/` must never pop a command menu.
#[test]
fn a_mid_sentence_slash_does_not_pop_a_command_menu() {
    let fixture = Fixture::new("slash-asymmetry");
    let provider = CombinedAutocompleteProvider::new(
        vec![super::SlashCommand {
            origin: Origin::Builtin,
            name: "model".to_string(),
            description: Some("Pick a model".to_string()),
            argument_hint: None,
            argument_completions: None,
        }],
        &fixture.root,
    );
    // `https://…` and `src/index.ts` are the two shapes the rule exists for.
    for line in ["See https://example.com/pa", "open src/mod", "see ./mod"] {
        let suggestions = provider.get_suggestions(line, false);
        let is_command_menu = suggestions
            .as_ref()
            .is_some_and(|s| s.items.iter().any(|i| i.label.starts_with('/')));
        assert!(
            !is_command_menu,
            "a mid-sentence `/` must not open the command menu ({line}): {suggestions:?}"
        );
    }
    // And a column-0 `/` still does, so the row is not passing by accident.
    let at_start = provider.get_suggestions("/mod", false);
    assert!(
        at_start.is_some_and(|s| s.items.iter().any(|i| i.label == "/model")),
        "a line-start `/` still completes commands"
    );
}

// An email or a handle is not an attachment: the character before the `@`
// is part of the same word.
#[test]
fn an_email_address_does_not_start_an_attachment() {
    let fixture = Fixture::new("email");
    for line in ["a@b.com", "user@src", "me@src/m", "x@README"] {
        assert!(
            fixture.provider().get_suggestions(line, false).is_none(),
            "`{line}` is an address, not an attachment"
        );
    }
}

// Accepting a mid-sentence completion must be text surgery on the token
// alone: the prose before it survives, the `@` is not duplicated, and the
// path lands once.
#[test]
fn accepting_a_mid_sentence_completion_keeps_the_prose_and_inserts_once() {
    let fixture = Fixture::new("accept");
    let mut editor = crate::widgets::editor::Editor::new();
    editor.set_autocomplete(Arc::new(fixture.provider()));
    editor.set_text("Check @src/m");
    editor.refresh_suggestions(false);
    editor.accept_suggestion();
    assert_eq!(
        editor.text().replace('\\', "/"),
        "Check @src/main.rs ",
        "the prose is kept and the path is inserted once"
    );

    // Same through CJK prose.
    let mut editor = crate::widgets::editor::Editor::new();
    editor.set_autocomplete(Arc::new(fixture.provider()));
    editor.set_text("请查看，@src/m");
    editor.refresh_suggestions(false);
    editor.accept_suggestion();
    assert_eq!(
        editor.text().replace('\\', "/"),
        "请查看，@src/main.rs ",
        "CJK prose is kept and the path is inserted once"
    );

    // Same inside an unclosed wrapper: the wrapper is prose and stays.
    let mut editor = crate::widgets::editor::Editor::new();
    editor.set_autocomplete(Arc::new(fixture.provider()));
    editor.set_text("(@src/m");
    editor.refresh_suggestions(false);
    editor.accept_suggestion();
    assert_eq!(
        editor.text().replace('\\', "/"),
        "(@src/main.rs ",
        "the unclosed wrapper stays in the line and is not re-inserted"
    );
}

// The no-regression row: a column-0 `@` behaves exactly as before.
#[test]
fn a_column_zero_at_sign_still_works_the_same() {
    let fixture = Fixture::new("col0");
    let suggestions = fixture.provider().get_suggestions("@src/m", false);
    let suggestions = suggestions.expect("a column-0 `@` completes");
    assert_eq!(
        suggestions.prefix, "@src/m",
        "the prefix is the whole token, so accept replaces exactly it"
    );
    let got = descriptions(Some(suggestions));
    assert!(got.iter().any(|d| d == "src/main.rs"), "{got:?}");

    // Bare `@` still lists the tree.
    let bare = fixture
        .provider()
        .get_suggestions("@", false)
        .expect("bare @");
    assert!(!bare.items.is_empty(), "bare `@` lists entries");
}

// The delimiter set lives in one place and says so: every character in it
// starts a token, and the set is not whitespace-only.
#[test]
fn the_delimiter_set_is_named_in_one_place() {
    use super::token;
    // Start of line: a word starts at 0.
    assert!(token::is_word_start(""));
    // ASCII whitespace.
    for prefix in [" ", "\t", "\n", "Check ", "a  "] {
        assert!(
            token::is_word_start(prefix),
            "ASCII whitespace starts a word: {prefix:?}"
        );
    }
    // CJK punctuation (the ideographic comma/full stop/colon and friends).
    for prefix in [
        "，", "。", "：", "；", "！", "？", "（", "）", "「", "」", "《", "…", "—", "\u{3000}",
    ] {
        assert!(
            token::is_word_start(prefix),
            "CJK punctuation starts a word: {prefix:?}"
        );
    }
    // A letter is not a delimiter, in either script. This is the half that
    // keeps `查看@src` and `a@b.com` from opening a file menu.
    for prefix in ["a", "Z", "0", "查", "あ", "한", "々", "Ａ"] {
        assert!(
            !token::is_word_start(prefix),
            "a letter is part of the word: {prefix:?}"
        );
    }
    // Path characters are not delimiters either - `src/index.ts` is one
    // token, which is why a `/` inside it cannot start a command.
    for prefix in ["/", ".", "-", "_", ":"] {
        assert!(
            !token::is_word_start(prefix),
            "a path character is part of the word: {prefix:?}"
        );
    }
}

// Guards the `Path` import above from being an unused-warning build break
// on a platform where the fixture path type differs.
#[test]
fn the_fixture_base_path_is_a_path() {
    let fixture = Fixture::new("path");
    let base: &Path = &fixture.root;
    assert!(base.is_dir());
}

/// A scratch workspace containing `files` (paths relative to the root).
fn tree(tag: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = std::env::temp_dir().join(format!("lca-ac-380-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for (path, body) in files {
        let full = root.join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(full, body).expect("write");
    }
    root
}

fn clean(paths: Vec<String>) -> Vec<String> {
    paths
        .into_iter()
        .map(|path| path.replace('\\', "/"))
        .collect()
}

fn item_paths(suggestions: Option<super::Suggestions>) -> Vec<String> {
    clean(
        suggestions
            .map(|s| s.items.into_iter().filter_map(|i| i.description).collect())
            .unwrap_or_default(),
    )
}

#[test]
fn at_file_triggers_after_whitespace_and_cjk_punctuation_but_not_inside_an_email() {
    let fixture = Fixture::new("trigger-matrix");
    let provider = fixture.provider();
    for line in [
        "Check @src/ma",
        "(@src/ma",
        "`@src/ma",
        "请查看，@src/ma",
        "请查看。@src/ma",
        "  @src/ma",
    ] {
        let got = descriptions(provider.get_suggestions(line, false));
        assert!(
            got.iter().any(|d| d == "src/main.rs"),
            "`{line}` completes the attachment: {got:?}"
        );
    }
    for line in ["me@x.com", "user@host", "a@b.com", "查看@src/ma"] {
        assert!(
            provider.get_suggestions(line, false).is_none(),
            "`{line}` is inside a word and must not open the file popup"
        );
    }
}

#[test]
fn text_after_an_unclosed_wrapper_completes_and_closed_brackets_stay_in_the_path() {
    let root = tree(
        "wrappers",
        &[
            ("src/main.rs", "x"),
            ("app/(marketing)/page.tsx", "x"),
            ("app/[slug]/page.tsx", "x"),
            ("(marketing)/page.tsx", "x"),
            ("[slug]/page.tsx", "x"),
            ("pkg/tui/editor.rs", "x"),
        ],
    );
    let provider = CombinedAutocompleteProvider::new(Vec::new(), &root);
    let unwrapped = descriptions(provider.get_suggestions("(@src/ma", false));
    assert!(
        unwrapped.iter().any(|d| d == "src/main.rs"),
        "an unclosed `(` before `@` is prose: {unwrapped:?}"
    );
    let backticked = values(provider.get_suggestions("`pkg/tu", false));
    assert!(
        backticked.iter().any(|v| v == "pkg/tui/"),
        "an unclosed backtick before a path is prose: {backticked:?}"
    );
    for (line, expected) in [
        ("(marketing)/pa", "(marketing)/page.tsx"),
        ("[slug]/pa", "[slug]/page.tsx"),
        ("app/(marketing)/pa", "app/(marketing)/page.tsx"),
        ("app/[slug]/pa", "app/[slug]/page.tsx"),
        ("@(marketing)/pa", "@(marketing)/page.tsx"),
        ("@[slug]/pa", "@[slug]/page.tsx"),
        ("@app/(marketing)/pa", "@app/(marketing)/page.tsx"),
        ("@app/[slug]/pa", "@app/[slug]/page.tsx"),
    ] {
        let got = values(provider.get_suggestions(line, false));
        assert!(
            got.iter().any(|v| v == expected),
            "a closed bracket is part of the route path ({line}): {got:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn quoted_space_paths_autoquote_and_a_directory_accept_parks_inside_the_quote_without_doubling() {
    let root = tree(
        "quoted",
        &[
            ("My Docs/sub file.txt", "x"),
            ("src/my component/part.rs", "x"),
        ],
    );
    let provider = CombinedAutocompleteProvider::new(Vec::new(), &root);

    let at = provider
        .get_suggestions("Check @\"My Doc", false)
        .expect("quoted @ completes across spaces");
    assert_eq!(at.prefix, "@\"My Doc", "the prefix includes the quote");
    let at_dir = at
        .items
        .iter()
        .find(|item| item.label == "My Docs/")
        .expect("the directory is offered");
    assert_eq!(
        at_dir.value, "@\"My Docs/\"",
        "a space-bearing value is quoted"
    );

    let plain = provider
        .get_suggestions("\"src/my comp", false)
        .expect("a plain quoted path completes across spaces");
    let plain_dir = plain
        .items
        .iter()
        .find(|item| item.label == "my component/")
        .expect("the directory is offered");
    assert_eq!(
        plain_dir.value, "\"src/my component/\"",
        "the quoted prefix is preserved and the value is quoted"
    );

    let auto = provider
        .get_suggestions("@src/my", false)
        .expect("an unquoted query finds the space-bearing directory");
    let auto_dir = auto
        .items
        .iter()
        .find(|item| item.label == "my component/")
        .expect("the directory is offered");
    assert_eq!(
        auto_dir.value, "@\"src/my component/\"",
        "an unquoted query auto-quotes a value that needs it"
    );

    let mut editor = crate::widgets::editor::Editor::new();
    editor.set_autocomplete(Arc::new(CombinedAutocompleteProvider::new(
        Vec::new(),
        &root,
    )));
    editor.set_text("Check @\"My Doc");
    editor.refresh_suggestions(false);
    editor.accept_suggestion();
    assert_eq!(
        editor.text(),
        "Check @\"My Docs/\"",
        "a directory accept carries no trailing space and parks inside the closing quote"
    );
    assert!(
        editor.suggestions().is_some(),
        "the drill inside `My Docs/` keeps the popup open"
    );
    editor.accept_suggestion();
    assert_eq!(
        editor.text(),
        "Check @\"My Docs/sub file.txt\" ",
        "a file inside the quoted directory dedups the existing quote, appends one space"
    );
    assert!(
        editor.suggestions().is_none(),
        "a file accept closes the popup"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn at_dir_query_scopes_to_the_directory_with_depth_length_alpha_tiebreaks() {
    let root = tree(
        "scoped",
        &[
            ("pkg/tui/ed", "x"),
            ("pkg/tui/editor.rs", "x"),
            ("pkg/tui/myed.rs", "x"),
            ("pkg/tui/sub/ed", "x"),
            ("other/ed", "x"),
            ("other/pkg/tui/ed", "x"),
            ("pkg/tui/aa.rs", "x"),
            ("pkg/tui/ab.rs", "x"),
            ("pkg/tui/abc.rs", "x"),
            ("pkg/tui/sub/aa.rs", "x"),
            ("pkg/tui/foo.rs", "x"),
            ("pkg/tui/tui.rs", "x"),
        ],
    );
    let provider = CombinedAutocompleteProvider::new(Vec::new(), &root);
    let paths = item_paths(provider.get_suggestions("@pkg/tui/ed", false));
    assert!(
        !paths.iter().any(|p| p.starts_with("other/")),
        "the query is scoped to pkg/tui: {paths:?}"
    );
    let pos = |needle: &str| {
        paths
            .iter()
            .position(|p| p == needle)
            .unwrap_or_else(|| panic!("{needle} missing from {paths:?}"))
    };
    assert!(
        pos("pkg/tui/ed") < pos("pkg/tui/editor.rs")
            && pos("pkg/tui/editor.rs") < pos("pkg/tui/myed.rs"),
        "exact filename beats prefix beats filename substring: {paths:?}"
    );
    assert!(
        pos("pkg/tui/ed") < pos("pkg/tui/sub/ed"),
        "equal score: shallow beats deep: {paths:?}"
    );

    let shallow = item_paths(provider.get_suggestions("@pkg/tui/a", false));
    let order: Vec<&str> = [
        "pkg/tui/aa.rs",
        "pkg/tui/ab.rs",
        "pkg/tui/abc.rs",
        "pkg/tui/sub/aa.rs",
    ]
    .into_iter()
    .filter(|needle| shallow.iter().any(|p| p == needle))
    .collect();
    assert_eq!(
        order,
        vec![
            "pkg/tui/aa.rs",
            "pkg/tui/ab.rs",
            "pkg/tui/abc.rs",
            "pkg/tui/sub/aa.rs"
        ],
        "length breaks equal-depth ties, then alphabetical, then depth: {shallow:?}"
    );

    let ladder = item_paths(provider.get_suggestions("@tui", false));
    assert!(
        ladder.iter().position(|p| p == "pkg/tui/tui.rs").unwrap()
            < ladder.iter().position(|p| p == "pkg/tui/foo.rs").unwrap(),
        "filename substring outranks path substring: {ladder:?}"
    );
    assert!(
        provider
            .get_suggestions("@missing/ed", false)
            .is_none_or(|s| s.items.is_empty()),
        "a non-directory scope prefix matches nothing rather than scoping"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn multi_token_and_alphanumeric_swap_queries_match() {
    use super::fuzzy_match_scored;

    assert!(
        fuzzy_match_scored("anth sonnet", "anthropic/claude-sonnet").matches,
        "whitespace tokens are ANDed"
    );
    assert!(
        !fuzzy_match_scored("anth banana", "anthropic/claude-sonnet").matches,
        "every token must match"
    );
    assert!(
        fuzzy_match_scored("codex52", "gpt-5.2-codex").matches,
        "a digest/letter swap matches"
    );
    let swapped = fuzzy_match_scored("codex52", "gpt-5.2-codex");
    let direct = fuzzy_match_scored("52codex", "gpt-5.2-codex");
    assert!(
        swapped.score > direct.score,
        "the swapped retry carries the penalty: {swapped:?} vs {direct:?}"
    );

    let root = tree(
        "multi",
        &[
            ("anthropic/claude-sonnet.rs", "x"),
            ("openai/gpt-4o.txt", "x"),
        ],
    );
    let provider = CombinedAutocompleteProvider::new(Vec::new(), &root);
    let multi = descriptions(provider.get_suggestions("@\"anth sonnet", false));
    assert!(
        multi.iter().any(|d| d == "anthropic/claude-sonnet.rs"),
        "a quoted multi-token file query matches: {multi:?}"
    );
    let swapped_paths = descriptions(provider.get_suggestions("@4ogpt", false));
    assert!(
        swapped_paths.iter().any(|d| d == "openai/gpt-4o.txt"),
        "an alphanumeric-swapped file query matches: {swapped_paths:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn gitignored_directories_are_excluded_with_the_hardcoded_triple_as_fallback() {
    let root = tree(
        "gitignore",
        &[
            (".gitignore", "dist/\n.venv/\n"),
            ("src/keep.rs", "x"),
            ("dist/hidden.rs", "x"),
            (".venv/hidden.rs", "x"),
            ("target/hidden.rs", "x"),
            ("node_modules/hidden.rs", "x"),
            (".git/hidden.rs", "x"),
        ],
    );
    let provider = CombinedAutocompleteProvider::new(Vec::new(), &root);
    let paths = item_paths(provider.get_suggestions("@", false));
    assert!(paths.iter().any(|p| p == "src/keep.rs"), "{paths:?}");
    for hidden in [
        "dist/hidden.rs",
        ".venv/hidden.rs",
        "target/hidden.rs",
        "node_modules/hidden.rs",
        ".git/hidden.rs",
    ] {
        assert!(
            !paths.iter().any(|p| p == hidden),
            "`{hidden}` is excluded: {paths:?}"
        );
    }

    let fallback = tree(
        "gitignore-fallback",
        &[
            ("src/keep.rs", "x"),
            ("target/hidden.rs", "x"),
            ("node_modules/hidden.rs", "x"),
            (".git/hidden.rs", "x"),
        ],
    );
    let provider = CombinedAutocompleteProvider::new(Vec::new(), &fallback);
    let paths = item_paths(provider.get_suggestions("@", false));
    assert!(paths.iter().any(|p| p == "src/keep.rs"), "{paths:?}");
    assert!(
        paths.iter().all(|p| !p.starts_with("target/")
            && !p.starts_with("node_modules/")
            && !p.starts_with(".git/")),
        "the hardcoded triple is the fallback: {paths:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&fallback);
}

#[test]
fn tab_on_a_directory_drills_with_the_popup_open_and_file_accept_closes_with_a_space() {
    let root = tree("drill", &[("src/sub/file.rs", "x")]);
    let mut editor = crate::widgets::editor::Editor::new();
    editor.set_autocomplete(Arc::new(CombinedAutocompleteProvider::new(
        Vec::new(),
        &root,
    )));
    editor.set_text("@src/");
    editor.refresh_suggestions(false);
    assert!(editor.suggestions().is_some(), "the directory list opened");
    editor.handle_key("\t");
    assert_eq!(
        editor.text(),
        "@src/sub/",
        "Tab accepts the directory with no space"
    );
    assert!(
        editor.suggestions().is_some(),
        "the popup stays open inside the accepted directory"
    );
    editor.handle_key("\t");
    assert_eq!(
        editor.text(),
        "@src/sub/file.rs ",
        "a file accept closes with a trailing space"
    );
    assert!(
        editor.suggestions().is_none(),
        "the popup closed on the file"
    );

    // Enter on the file does the same rather than submitting.
    let mut with_enter = crate::widgets::editor::Editor::new();
    with_enter.set_autocomplete(Arc::new(CombinedAutocompleteProvider::new(
        Vec::new(),
        &root,
    )));
    with_enter.set_text("@src/sub/fi");
    with_enter.refresh_suggestions(false);
    let event = with_enter.handle_key("\r");
    assert!(
        matches!(event, crate::widgets::editor::EditorEvent::Changed),
        "Enter on a file completes and does not submit: {event:?}"
    );
    assert_eq!(with_enter.text(), "@src/sub/file.rs ");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn enter_on_a_slash_command_submits() {
    let commands = vec![super::SlashCommand {
        origin: Origin::Builtin,
        name: "model".to_string(),
        description: None,
        argument_hint: None,
        argument_completions: None,
    }];
    let mut editor = crate::widgets::editor::Editor::new();
    editor.set_autocomplete(Arc::new(CombinedAutocompleteProvider::new(
        commands,
        std::env::temp_dir(),
    )));
    editor.set_text("/mo");
    editor.refresh_suggestions(false);
    let event = editor.handle_key("\r");
    assert!(
        matches!(event, crate::widgets::editor::EditorEvent::Submitted(ref text) if text.trim() == "/model"),
        "Enter completes the slash command and submits: {event:?}"
    );
}
