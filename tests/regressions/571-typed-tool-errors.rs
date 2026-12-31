//! Gh #571 second half: library functions in `lca-tools` return typed error
//! enums, not text, and the six named errors keep their exact message text.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("read {}: {err}", dir.display()))
        .map(|entry| entry.expect("entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// Every `pub fn`/`pub async fn` at the start of a line whose return type is
/// `Result<…, String>` in `source`, as `(line, name)`.
fn public_string_result_functions(source: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut found = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim_start();
        let declaration = trimmed
            .strip_prefix("pub fn ")
            .or_else(|| trimmed.strip_prefix("pub async fn "));
        let Some(rest) = declaration else {
            index += 1;
            continue;
        };
        let start_line = index + 1;
        let name = rest
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .next()
            .unwrap_or("")
            .to_string();
        let mut signature = trimmed.to_string();
        while !signature.contains('{') && !signature.contains(';') && index + 1 < lines.len() {
            index += 1;
            signature.push(' ');
            signature.push_str(lines[index].trim());
        }
        let Some(arrow) = signature.find("->") else {
            index += 1;
            continue;
        };
        let ret = &signature[arrow + 2..];
        let ret = ret.split(['{', ';']).next().unwrap_or(ret);
        let ret = ret.split(" where ").next().unwrap_or(ret);
        let compact: String = ret.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.starts_with("Result<") && compact.ends_with(",String>") {
            found.push((start_line, name));
        }
        index += 1;
    }
    found
}

// Verifies: gh #571 - no public function (or async function) in `lca-tools`
// returns `Result<_, String>`; reasons are typed enums a caller can match on.
#[test]
fn no_public_function_in_lca_tools_returns_a_string_error() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(&root.join("crates/lca-tools/src"), &mut files);
    let mut offenders = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(&path).expect("read source");
        for (line, name) in public_string_result_functions(&source) {
            offenders.push(format!("{}:{line}: {name}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "public functions returning Result<_, String> in lca-tools:\n{}",
        offenders.join("\n")
    );
}

// Verifies: gh #571 - the six named thiserror enums display exactly the text
// the functions returned before the conversion.
#[test]
fn the_six_named_error_types_keep_todays_text() {
    use lca_tools::shell::ShellResolveError;
    use lca_tools::skills::ResourceSelectionError;
    use lca_tools::{
        ClipboardImageError, DialogGateError, GlobPatternError, LOOP_THREAD_DENIAL, OpenUrlError,
    };

    assert_eq!(
        ShellResolveError::ExplicitPathNotFile("/nope".into()).to_string(),
        "shell.path does not name a file: /nope. Check the path, or unset it to let the ladder choose."
    );
    assert_eq!(
        ShellResolveError::BashNotFound.to_string(),
        "shell.tool = bash, but no bash was found at /bin/bash or on PATH."
    );
    assert_eq!(
        ShellResolveError::PwshNotFound.to_string(),
        "shell.tool = pwsh, but no pwsh was found on PATH. Install PowerShell, or set shell.tool = auto."
    );
    assert_eq!(
        ShellResolveError::WindowsShellOnUnix("cmd".into()).to_string(),
        "shell.tool = cmd is a Windows shell; on this platform use auto, bash, or pwsh."
    );
    assert_eq!(
        ShellResolveError::UnknownTool("fish".into()).to_string(),
        "unknown shell.tool value: fish. Use auto, bash, pwsh, powershell, or cmd."
    );
    assert_eq!(
        ShellResolveError::NotFound {
            tool: "auto".into(),
            searched: "  /bin/sh\n".into(),
            wsl_note: String::new(),
        }
        .to_string(),
        "no auto shell found. Searched:\n  /bin/sh\n\nInstall Git for Windows, PowerShell, or set shell.path to an interpreter."
    );
    assert_eq!(
        OpenUrlError::NoOs.to_string(),
        "this build cannot open a browser; copy the link instead"
    );
    assert_eq!(
        OpenUrlError::NoLauncher.to_string(),
        "no web browser found to open link"
    );
    assert_eq!(
        GlobPatternError::InvalidGlob("bad".into()).to_string(),
        "bad"
    );
    assert_eq!(
        ClipboardImageError::NoSize.to_string(),
        "the clipboard image has no size"
    );
    assert_eq!(
        ClipboardImageError::RowsDoNotFill(4, 2, 1).to_string(),
        "the clipboard rows (4 bytes) do not fill 2x1 RGBA"
    );
    assert_eq!(
        ClipboardImageError::NotRgba.to_string(),
        "the clipboard bytes are not RGBA rows"
    );
    assert_eq!(
        ClipboardImageError::Encode("boom".into()).to_string(),
        "cannot encode the clipboard image: boom"
    );
    assert_eq!(
        ResourceSelectionError::Empty.to_string(),
        "empty resource rule"
    );
    assert_eq!(
        ResourceSelectionError::EmptyNamed("+".into()).to_string(),
        "empty resource rule `+`"
    );
    assert_eq!(
        ResourceSelectionError::MissingSigil("x".into()).to_string(),
        "resource rule `x` needs a `+`, `-`, or `!` prefix"
    );
    assert_eq!(
        ResourceSelectionError::BadGlob {
            rule: "![bad".into(),
            glob: GlobPatternError::InvalidGlob("bad glob".into()),
        }
        .to_string(),
        "bad glob `![bad`: bad glob"
    );
    assert_eq!(DialogGateError::LoopThread.to_string(), LOOP_THREAD_DENIAL);
}

// Verifies: gh #571 - the gate's caller can tell the refusal apart by variant,
// not by searching its text.
#[test]
fn the_dialog_gate_refusal_is_a_typed_variant() {
    let refused = lca_tools::without_dialogs(lca_tools::dialog_gate);
    assert_eq!(refused, Err(lca_tools::DialogGateError::LoopThread));
}
