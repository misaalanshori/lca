//! Gh #770: warnings from functions the interface calls are returned to the
//! interface, never written straight to stdout or stderr.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn production(text: &str) -> &str {
    text.split("#[cfg(test)]").next().unwrap_or(text)
}

fn body_of(source: &str, name: &str) -> Option<String> {
    let needle = format!("fn {name}");
    let at = source.find(&needle)?;
    let open = source[at..].find('{')? + at;
    let mut depth = 0usize;
    for (offset, ch) in source[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(source[open..=open + offset].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

// Verifies: gh #770 - no print macro occurs in the install/registry functions
// the interface calls; their messages travel as returned strings.
#[test]
fn no_print_macro_occurs_in_install_functions_the_interface_calls() {
    let mut tui = String::new();
    for path in walk(&root().join("src/tui")) {
        tui.push_str(&std::fs::read_to_string(&path).expect("read tui source"));
        tui.push('\n');
    }
    assert!(
        tui.contains("crate::ext::prepare_installed"),
        "the interface calls prepare_installed"
    );
    assert!(
        tui.contains("crate::registry::assemble"),
        "the interface calls registry::assemble"
    );
    let mut offenders = Vec::new();
    for (file, name) in [
        ("src/ext/install.rs", "prepare_installed"),
        ("src/ext/install.rs", "load_installed"),
        ("src/registry.rs", "assemble"),
    ] {
        let text = std::fs::read_to_string(root().join(file)).expect("read source");
        let text = production(&text);
        let body = body_of(text, name).unwrap_or_else(|| panic!("{file} defines {name}"));
        for (number, line) in body.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            if trimmed.contains("println!(") || trimmed.contains("eprintln!(") {
                offenders.push(format!("{file}: {name}:{}: {trimmed}", number + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "functions the interface calls must return their warnings instead of printing them:\n{}",
        offenders.join("\n")
    );
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}
