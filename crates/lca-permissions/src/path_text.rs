//! One spelling for a path in a rule and in an action (gh #762).
//!
//! An action carries the path `std::fs::canonicalize` returns. A person writes
//! the path they see. On Windows these differ in the `\\?\` prefix, the
//! separator and the case, on macOS in the case.

use std::borrow::Cow;
use std::path::Path;

use crate::scope::canonicalize_deepest;

/// `path` as text, without the prefix Windows puts in front of a resolved path.
pub(crate) fn plain(path: &Path) -> String {
    strip_verbatim(&path.display().to_string()).into_owned()
}

/// `\\?\C:\x` is `C:\x`, and `\\?\UNC\server\share` is `\\server\share`.
fn strip_verbatim(text: &str) -> Cow<'_, str> {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return Cow::Owned(format!(r"\\{rest}"));
    }
    Cow::Borrowed(text.strip_prefix(r"\\?\").unwrap_or(text))
}

/// The form in which a path rule and a path are compared.
pub(crate) fn comparable(text: &str) -> Cow<'_, str> {
    comparable_on(text, cfg!(windows), cfg!(target_os = "macos"))
}

/// [`comparable`] for a named platform, so every rule is tested everywhere.
fn comparable_on(text: &str, windows: bool, macos: bool) -> Cow<'_, str> {
    if windows {
        let text = text.replace('/', "\\");
        return Cow::Owned(strip_verbatim(&text).to_lowercase());
    }
    if macos {
        return Cow::Owned(text.to_lowercase());
    }
    Cow::Borrowed(text)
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
}
