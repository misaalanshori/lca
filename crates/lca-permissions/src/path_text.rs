//! One spelling for a path in a rule and in an action (gh #762).
//!
//! An action carries the path `std::fs::canonicalize` returns. A person writes
//! the path they see. On Windows these differ in the `\\?\` prefix, the
//! separator and the case, on macOS in the case.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::scope::canonicalize_deepest;

/// `path` as text, without the prefix Windows puts in front of a resolved path.
pub fn plain(path: &Path) -> String {
    strip_verbatim(&path.display().to_string()).into_owned()
}

/// `\\?\C:\x` is `C:\x`, and `\\?\UNC\server\share` is `\\server\share`.
fn strip_verbatim(text: &str) -> Cow<'_, str> {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return Cow::Owned(format!(r"\\{rest}"));
    }
    Cow::Borrowed(text.strip_prefix(r"\\?\").unwrap_or(text))
}

/// One path component as the platform's filesystem reads it (gh #760).
///
/// On Windows a component stops at the first `:` (an NTFS stream name) and
/// drops trailing dots and spaces, so `.lca::$INDEX_ALLOCATION`, `.lca.` and
/// `.lca ` all name `.lca`.
pub(crate) fn plain_component(part: &OsStr, windows: bool) -> Cow<'_, str> {
    let text = part.to_string_lossy();
    if !windows || text == "." || text == ".." {
        return text;
    }
    let before_colon = text.split(':').next().unwrap_or("");
    Cow::Owned(before_colon.trim_end_matches(['.', ' ']).to_string())
}

/// The form in which a path rule and a path are compared.
pub(crate) fn comparable(text: &str) -> Cow<'_, str> {
    comparable_on(text, cfg!(windows), cfg!(target_os = "macos"))
}

/// [`comparable`] for a named platform, so every rule is tested everywhere.
fn comparable_on(text: &str, windows: bool, macos: bool) -> Cow<'_, str> {
    if windows {
        let replaced = text.replace('/', "\\");
        let stripped = strip_verbatim(&replaced);
        let mut out = String::with_capacity(stripped.len());
        for (index, part) in stripped.split('\\').enumerate() {
            if index > 0 {
                out.push('\\');
            }
            let drive = index == 0
                && part.len() == 2
                && part.ends_with(':')
                && part.as_bytes()[0].is_ascii_alphabetic();
            if drive {
                out.push_str(&part.to_ascii_lowercase());
            } else {
                out.push_str(&plain_component(OsStr::new(part), true).to_ascii_lowercase());
            }
        }
        return Cow::Owned(out);
    }
    if macos {
        return Cow::Owned(text.to_lowercase());
    }
    Cow::Borrowed(text)
}

/// `path`'s components with Windows spelling applied; `windows` lets the rows
/// run on every platform.
pub(crate) fn components_on(path: &Path, windows: bool) -> Vec<String> {
    if !windows {
        return path
            .components()
            .map(|part| plain_component(part.as_os_str(), false).into_owned())
            .collect();
    }
    let text = path.to_string_lossy();
    let replaced = text.replace('\\', "/");
    let path: Cow<'_, Path> = if replaced == text {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(PathBuf::from(replaced))
    };
    path.components()
        .map(|part| plain_component(part.as_os_str(), true).into_owned())
        .collect()
}

/// Whether `c` separates folders in a rule on this platform.
pub(crate) fn is_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// An absolute pattern in the spelling an action carries: links in its fixed
/// part are followed and `..` is folded. The part from the first folder that
/// holds a `*` stays as typed.
pub(crate) fn anchor(pattern: &str) -> String {
    let Some(star) = pattern.find('*') else {
        return plain(&canonicalize_deepest(Path::new(pattern)));
    };
    let Some(cut) = pattern[..star].rfind(is_separator) else {
        return pattern.to_string();
    };
    let (folder, rest) = pattern.split_at(cut + 1);
    let folder = plain(&canonicalize_deepest(Path::new(folder)));
    let folder = folder.trim_end_matches(is_separator);
    format!("{folder}{}{}", std::path::MAIN_SEPARATOR, rest)
}

#[cfg(test)]
mod tests {
    use super::comparable_on;

    // Verifies: gh #762 - every Windows spelling of one file compares equal.
    #[test]
    fn windows_compares_one_spelling_per_file() {
        for text in [
            r"\\?\C:\Users\Me\Key.txt",
            r"C:\Users\Me\Key.txt",
            "C:/Users/Me/Key.txt",
            r"c:\users\me\KEY.TXT",
        ] {
            assert_eq!(
                comparable_on(text, true, false),
                r"c:\users\me\key.txt",
                "spelling {text:?}"
            );
        }
        assert_eq!(
            comparable_on(r"\\?\UNC\srv\share\a", true, false),
            r"\\srv\share\a"
        );
    }

    // Verifies: gh #762 - on Linux a path compares as its text; macOS folds case.
    #[test]
    fn linux_compares_the_text_as_it_is() {
        assert_eq!(comparable_on(r"/a\b/C", false, false), r"/a\b/C");
        assert_eq!(comparable_on("/A/b", false, true), "/a/b");
    }

    // Verifies: gh #760 - on Windows a component stops at a stream colon and
    // drops trailing dots and spaces; other platforms keep the text.
    #[test]
    fn windows_plain_component_removes_streams_and_trailing_dots() {
        use super::plain_component;
        use std::ffi::OsStr;
        for (input, expected) in [
            (".lca::$INDEX_ALLOCATION", ".lca"),
            (".env::$DATA", ".env"),
            (".lca.", ".lca"),
            (".lca ", ".lca"),
            ("config.toml", "config.toml"),
        ] {
            assert_eq!(
                plain_component(OsStr::new(input), true),
                expected,
                "{input}"
            );
            assert_eq!(plain_component(OsStr::new(input), false), input, "{input}");
        }
        assert_eq!(plain_component(OsStr::new(".."), true), "..");
    }

    // Verifies: gh #760 - comparable folds the same Windows spellings.
    #[test]
    fn windows_comparable_folds_streams_and_trailing_dots() {
        assert_eq!(
            comparable_on(r"C:\ws\.lca.\mcp.json", true, false),
            r"c:\ws\.lca\mcp.json"
        );
        assert_eq!(
            comparable_on(r"C:\ws\.env::$DATA", true, false),
            r"c:\ws\.env"
        );
        assert_eq!(
            comparable_on(r"C:\ws\.lca \x", true, false),
            r"c:\ws\.lca\x"
        );
    }
}
