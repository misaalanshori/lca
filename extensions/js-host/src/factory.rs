//! Pure helpers for the dynamic `.js` extension loader (gh #192 P3, ADR-0060
//! decision 5): file naming and namespacing, the factory module transform, and
//! event-name validation. Kept free of QuickJS and host imports so the native
//! build and unit tests can exercise the rules.

/// Where project-supplied `.js` extension files live, relative to the workspace.
pub const PROJECT_SCRIPTS_DIR: &str = ".lca/extensions/js-host";
/// The fs scope global `.js` extension files live under (the extension's own
/// `private` scope, `<data>/private/js-host/`).
pub const PRIVATE_SCOPE: &str = "private";
/// Project files are read through the workspace scope.
pub const WORKSPACE_SCOPE: &str = "workspace";
/// The one file suffix the loader accepts.
pub const SCRIPT_EXTENSION: &str = ".js";
/// Most `.js` files loaded in one scan (project + private together).
pub const MAX_SCRIPTS: usize = 64;
/// The prefix every dynamically registered tool name carries.
pub const TOOL_PREFIX: &str = "js.";
/// The `/js` command world leaf name.
pub const COMMAND_NAME: &str = "js";

/// One discovered script file after reading and source transformation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFile {
    /// The script's namespace key (its file name without `.js`).
    pub stem: String,
    /// Whether this came from the project (`workspace`) or global (`private`).
    pub scope: &'static str,
    /// The transformed async function body that returns the factory.
    pub source: String,
}

/// A validated script file name's stem. Only `[A-Za-z0-9][A-Za-z0-9_-]*` is a
/// legal stem, so the namespace segment can never contain a dot, slash, or
/// whitespace and a script cannot forge another script's namespace.
///
/// # Errors
///
/// Returns a user-facing refusal naming the file when the name is not `<stem>.js`.
pub fn script_stem(file_name: &str) -> Result<String, String> {
    let Some(stem) = file_name.strip_suffix(SCRIPT_EXTENSION) else {
        return Err(format!(
            "`{file_name}` is not a `.js` extension file; only `*.js` files load"
        ));
    };
    if !valid_segment(stem) {
        return Err(format!(
            "`{file_name}`: the script file name must be `<stem>.js` where the stem is letters, digits, `_` or `-` (got `{stem}`)"
        ));
    }
    Ok(stem.to_string())
}

/// Whether one namespace segment is legal: letters, digits, `_`, `-`, starting
/// with a letter or digit, at most 64 characters.
#[must_use]
pub fn valid_segment(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    name.len() <= 64 && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// The effective, namespaced tool name a script's declaration takes:
/// `js.<stem>.<declared>`.
///
/// # Errors
///
/// Returns a named refusal when either the declared name is not a valid tool
/// segment.
pub fn tool_full_name(stem: &str, declared: &str) -> Result<String, String> {
    if !valid_segment(declared) {
        return Err(format!(
            "tool name `{declared}` is invalid; use letters, digits, `_` or `-` (the host exposes it as `js.{stem}.<name>`)"
        ));
    }
    Ok(format!("{TOOL_PREFIX}{stem}.{declared}"))
}

/// The key a command is registered under inside one script's namespace:
/// `<stem>.<command>`.
///
/// # Errors
///
/// Returns a named refusal when the command name is not a valid segment.
pub fn command_key(stem: &str, name: &str) -> Result<String, String> {
    if !valid_segment(name) {
        return Err(format!(
            "command name `{name}` is invalid; use letters, digits, `_` or `-` (invoke it as `/js {stem}.<command>`)"
        ));
    }
    Ok(format!("{stem}.{name}"))
}

/// Canonical hook event name for a factory `lca.on(event, handler)` call,
/// accepting the pi-style alias alongside the LCA hook point. Returns `None`
/// for an event this host does not support.
#[must_use]
pub fn canonical_event(event: &str) -> Option<&'static str> {
    match event {
        "pre-tool-use" | "tool_call" => Some("pre-tool-use"),
        "post-tool-use" | "tool_result" => Some("post-tool-use"),
        "pre-turn" | "turn_start" => Some("pre-turn"),
        "post-turn-end" | "turn_end" => Some("post-turn-end"),
        "attention-required" => Some("attention-required"),
        "session-close" | "session_shutdown" => Some("session-close"),
        _ => None,
    }
}

/// Whether a `/` here starts a regular-expression literal rather than a
/// division (gh #192): nothing before it, one of the expression-starting
/// punctuation bytes, or one of the keywords that expect an expression.
fn regex_can_start(out: &str) -> bool {
    let trimmed = out.trim_end();
    let Some(last) = trimmed.chars().last() else {
        return true;
    };
    if matches!(
        last,
        '(' | ','
            | '='
            | ':'
            | '['
            | '!'
            | '&'
            | '|'
            | '?'
            | '{'
            | '}'
            | ';'
            | '+'
            | '-'
            | '*'
            | '%'
            | '~'
            | '^'
            | '<'
            | '>'
    ) {
        return true;
    }
    let word_start = trimmed
        .char_indices()
        .rev()
        .take_while(|(_, ch)| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '$')
        .last()
        .map_or(trimmed.len(), |(index, _)| index);
    matches!(
        &trimmed[word_start..],
        "return" | "typeof" | "case" | "in" | "of" | "void" | "delete"
    )
}

/// Transform one `.js` extension file into the body of an async function that
/// returns its factory (`export default ...` becomes `return ...`).
///
/// Rejects module syntax by name: `import` statements, non-default `export`,
/// and `require(...)` are refused because scripts are single files with no
/// module loader (ADR-0060 decision 5).
///
/// # Errors
///
/// Returns a refusal naming the unsupported syntax or a missing default export.
pub fn transform_module_source(source: &str) -> Result<String, String> {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + 16);
    let mut i = 0usize;
    let mut seen_export = false;
    let copy_char = |out: &mut String, bytes: &[u8], i: &mut usize| {
        let ch = source[*i..].chars().next().unwrap_or(' ');
        out.push(ch);
        *i += ch.len_utf8();
        let _ = bytes;
    };
    while i < bytes.len() {
        let rest = &source[i..];
        if rest.starts_with("//") {
            let end = rest.find('\n').map_or(bytes.len(), |at| i + at);
            out.push_str(&source[i..end]);
            i = end;
            continue;
        }
        if rest.starts_with("/*") {
            let end = rest.find("*/").map_or(bytes.len(), |at| i + at + 2);
            out.push_str(&source[i..end]);
            i = end;
            continue;
        }
        let ch = rest.chars().next().unwrap_or(' ');
        if ch == '/' && regex_can_start(&out) {
            out.push('/');
            i += 1;
            let mut in_class = false;
            while i < bytes.len() {
                let cur = source[i..].chars().next().unwrap_or(' ');
                out.push(cur);
                i += cur.len_utf8();
                if cur == '\\' && i < bytes.len() {
                    copy_char(&mut out, bytes, &mut i);
                    continue;
                }
                if cur == '[' {
                    in_class = true;
                } else if cur == ']' {
                    in_class = false;
                } else if cur == '/' && !in_class {
                    break;
                }
            }
            continue;
        }
        if ch == '"' || ch == '\'' || ch == '`' {
            out.push(ch);
            i += 1;
            while i < bytes.len() {
                let cur = source[i..].chars().next().unwrap_or(' ');
                out.push(cur);
                i += cur.len_utf8();
                if cur == '\\' && i < bytes.len() {
                    copy_char(&mut out, bytes, &mut i);
                    continue;
                }
                if cur == ch {
                    break;
                }
            }
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' || ch == '$' {
            let start = i;
            let mut end = i;
            for c in rest.chars() {
                if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
                    end += c.len_utf8();
                } else {
                    break;
                }
            }
            let ident = &source[start..end];
            match ident {
                "import" => {
                    return Err(
                        "`import` is not supported: a JS extension file is one self-contained script with no module loader"
                            .to_string(),
                    );
                }
                "require" => {
                    return Err(
                        "`require` is not available: a JS extension file is one self-contained script with no module loader"
                            .to_string(),
                    );
                }
                "export" => {
                    if seen_export {
                        return Err(
                            "a JS extension file may call `export default` only once".to_string()
                        );
                    }
                    let mut j = end;
                    while j < bytes.len() && source[j..].starts_with(char::is_whitespace) {
                        j += source[j..].chars().next().map_or(1, char::len_utf8);
                    }
                    let after = &source[j..];
                    let default_end = after.strip_prefix("default").and_then(|tail| {
                        let boundary = tail
                            .chars()
                            .next()
                            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'));
                        boundary.then_some(j + "default".len())
                    });
                    let Some(default_end) = default_end else {
                        return Err(
                            "only `export default` is supported; named exports are not available in a JS extension file"
                                .to_string(),
                        );
                    };
                    let span_len = default_end - start;
                    out.push_str("return");
                    for _ in "return".len()..span_len {
                        out.push(' ');
                    }
                    i = default_end;
                    seen_export = true;
                }
                _ => {
                    out.push_str(ident);
                    i = end;
                }
            }
            continue;
        }
        copy_char(&mut out, bytes, &mut i);
    }
    if !seen_export {
        return Err("a JS extension file must `export default function (lca) { ... }`".to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_names_are_validated_and_namespaced() {
        assert_eq!(script_stem("hello.js").expect("stem"), "hello");
        assert!(script_stem("a.b.js").is_err());
        assert!(script_stem("hello.ts").is_err());
        assert!(script_stem("../evil.js").is_err());
        assert_eq!(
            tool_full_name("hello", "ping").expect("name"),
            "js.hello.ping"
        );
        assert!(tool_full_name("hello", "bad name").is_err());
        assert_eq!(command_key("hello", "greet").expect("key"), "hello.greet");
    }

    #[test]
    fn module_transform_turns_default_export_into_return_and_refuses_imports() {
        let transformed = transform_module_source(
            "export default function (lca) {\n  lca.registerTool({});\n}\n",
        )
        .expect("transform");
        assert!(
            transformed.starts_with("return         function (lca)"),
            "{transformed:?}"
        );
        assert!(transform_module_source("const x = 1;").is_err());
        let import =
            transform_module_source("import fs from 'node:fs';\nexport default function (lca) {}")
                .expect_err("import refused");
        assert!(import.contains("module loader"), "{import}");
        let require =
            transform_module_source("const x = require('fs');\nexport default function (lca) {}")
                .expect_err("require refused");
        assert!(require.contains("require"), "{require}");
        let named =
            transform_module_source("export const x = 1;").expect_err("named export refused");
        assert!(named.contains("export default"), "{named}");
        // Keywords inside strings and comments are data, not module syntax.
        let text = transform_module_source(
            "// import and require in a comment\nexport default function (lca) { const s = \"import require export\"; }\n",
        )
        .expect("strings/comments ignored");
        assert!(text.contains("\"import require export\""), "{text}");
    }

    // Verifies: gh #192 - a regular expression literal containing a quote or a
    // slash inside a character class is not mistaken for a string or comment.
    #[test]
    fn a_regex_literal_with_a_quote_survives_the_module_transform() {
        let source = "const clean = (s) => s.replace(/'/g, \"\");\nconst path = /[a/b]/g;\nexport default function (lca) {}\n";
        let transformed = transform_module_source(source).expect("regex transform");
        assert!(transformed.contains("s.replace(/'/g"), "{transformed}");
        assert!(transformed.contains("/[a/b]/g"), "{transformed}");
        let div = "const ratio = a / b;\nexport default function (lca) {}\n";
        assert!(
            transform_module_source(div)
                .expect("division transform")
                .contains("a / b"),
            "division is not taken as a regex"
        );
    }

    #[test]
    fn event_aliases_map_to_the_lca_hook_points() {
        assert_eq!(canonical_event("tool_call"), Some("pre-tool-use"));
        assert_eq!(canonical_event("pre-tool-use"), Some("pre-tool-use"));
        assert_eq!(canonical_event("nope"), None);
    }
}
