//! Comment-preserving TOML file edits (gh #744): one setting changes one key,
//! never another key of the same file, and a failed edit leaves the file
//! untouched.

use std::io;
use std::path::Path;
use std::sync::Mutex;

use toml_edit::{Decor, DocumentMut, InlineTable, Item, Key, Table, TableLike, Value};

/// Serializes edits inside this process; two processes race through step 8.
static SAVE: Mutex<()> = Mutex::new(());

/// Whose file it is. A user file ends up readable by its owner only; a project
/// file keeps its permissions.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileOwner {
    User,
    Project,
}

fn prefixed(path: &Path, kind: io::ErrorKind, detail: impl std::fmt::Display) -> io::Error {
    io::Error::new(kind, format!("{}: {detail}", path.display()))
}

/// Change one TOML file in place. On an error the file is untouched, and the
/// text starts with its path.
pub(crate) fn edit_toml(
    path: &Path,
    owner: FileOwner,
    change: impl Fn(&mut DocumentMut) -> Result<(), String>,
) -> io::Result<()> {
    let _serial = SAVE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    for _attempt in 0..5 {
        let target = match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => std::fs::canonicalize(path)
                .map_err(|err| {
                    prefixed(path, err.kind(), "a link to a file that does not exist")
                })?,
            Ok(_) | Err(_) => path.to_path_buf(),
        };
        let (bytes, text, existed) = match std::fs::read(&target) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes.clone()).map_err(|_| {
                    prefixed(
                        path,
                        io::ErrorKind::InvalidData,
                        "not UTF-8 text. Save it as UTF-8 and try again",
                    )
                })?;
                (bytes, text, true)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => (Vec::new(), String::new(), false),
            Err(err) => return Err(prefixed(path, err.kind(), err)),
        };
        let original_permissions = if existed {
            let metadata =
                std::fs::metadata(&target).map_err(|err| prefixed(path, err.kind(), err))?;
            if metadata.permissions().readonly() {
                return Err(prefixed(path, io::ErrorKind::PermissionDenied, "read-only"));
            }
            Some(metadata.permissions())
        } else {
            None
        };
        let mut doc = text
            .parse::<DocumentMut>()
            .map_err(|err: toml_edit::TomlError| {
                let line = err
                    .span()
                    .map(|span| text[..span.start.min(text.len())].matches('\n').count() + 1)
                    .unwrap_or(1);
                let message = err.message().lines().next().unwrap_or_default();
                prefixed(
                    path,
                    io::ErrorKind::InvalidData,
                    format!("not valid TOML, line {line}: {message}"),
                )
            })?;
        change(&mut doc).map_err(|message| prefixed(path, io::ErrorKind::InvalidInput, message))?;
        let mut out = doc.to_string();
        if text.as_bytes().windows(2).any(|pair| pair == b"\r\n") {
            out = out.replace('\n', "\r\n");
        }
        if out == text {
            return Ok(());
        }
        let changed = match std::fs::read(&target) {
            Ok(latest) => latest != bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => !bytes.is_empty(),
            Err(err) => return Err(prefixed(path, err.kind(), err)),
        };
        if changed {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|err| prefixed(path, err.kind(), err))?;
        }
        lca_permissions::replace_private(&target, out.as_bytes())
            .map_err(|err| prefixed(path, err.kind(), err))?;
        #[cfg(unix)]
        if owner == FileOwner::Project
            && let Some(permissions) = original_permissions
        {
            std::fs::set_permissions(&target, permissions)
                .map_err(|err| prefixed(path, err.kind(), err))?;
        }
        #[cfg(not(unix))]
        let _ = (owner, original_permissions);
        return Ok(());
    }
    Err(prefixed(
        path,
        io::ErrorKind::Other,
        "another program keeps changing this file",
    ))
}

pub(crate) fn set_path(
    root: &mut dyn TableLike,
    path: &[&str],
    value: Value,
) -> Result<(), String> {
    let Some((leaf, sections)) = path.split_last() else {
        return Ok(());
    };
    let mut table = root;
    let mut inline = false;
    for (depth, name) in sections.iter().enumerate() {
        if !table.contains_key(name) {
            let new = if inline {
                Item::Value(Value::InlineTable(InlineTable::new()))
            } else {
                let mut section = Table::new();
                section.set_implicit(true); // no empty `[a]` line above `[a.b]`
                Item::Table(section)
            };
            table.insert(name, new);
        }
        let blocked = || {
            format!(
                "\"{}\" holds one value, so \"{}\" cannot be saved below it",
                path[..=depth].join("."),
                path.join(".")
            )
        };
        let item = table.get_mut(name).ok_or_else(blocked)?;
        inline = item.is_inline_table();
        table = item.as_table_like_mut().ok_or_else(blocked)?;
    }
    let mut value = value;
    match table.get_mut(leaf) {
        Some(item) if item.is_table_like() || !item.is_value() => {
            return Err(format!(
                "\"{}\" is a section with its own keys, so it cannot hold one value",
                path.join(".")
            ));
        }
        Some(item) => {
            // Assign, do not `insert`: `insert` on an existing key clears the comment above it.
            if let Some(old) = item.as_value() {
                *value.decor_mut() = old.decor().clone();
            }
            *item = Item::Value(value);
        }
        None => {
            table.insert(leaf, Item::Value(value));
            if inline {
                table.fmt(); // `{ a = 1, b = 2 }`; TOML 1.0 has no comments in there
            }
        }
    }
    Ok(())
}

pub(crate) fn remove_path(table: &mut dyn TableLike, path: &[&str]) -> bool {
    match path {
        [] => false,
        [leaf] => {
            table
                .get(leaf)
                .is_some_and(|item| item.is_value() && !item.is_table_like())
                && table.remove(leaf).is_some()
        }
        [head, rest @ ..] => {
            let Some(child) = table.get_mut(head).and_then(Item::as_table_like_mut) else {
                return false;
            };
            let removed = remove_path(child, rest);
            let empty = removed && child.is_empty();
            if empty {
                table.remove(head);
            }
            removed
        }
    }
}

/// Give a value the name that a section holds: the section's children move to
/// quoted keys (gh #744).
pub(crate) fn replace_section(root: &mut Table, name: &str, value: Value) -> Result<(), String> {
    let Some(section) = root.get(name).and_then(Item::as_table_like) else {
        return Ok(());
    };
    let children: Vec<String> = section.iter().map(|(child, _)| child.to_string()).collect();
    for child in &children {
        let quoted = format!("{name}.{child}");
        if root.contains_key(&quoted) {
            return Err(format!(
                "\"{quoted}\" is set twice, in quotes and inside [{name}]. Remove one of them"
            ));
        }
    }
    let Some(mut section) = root.remove(name) else {
        return Ok(());
    };
    let text = |raw: Option<&toml_edit::RawString>| {
        raw.and_then(|raw| raw.as_str())
            .unwrap_or_default()
            .to_string()
    };
    // The comment above `[name]` and the one behind it. A dotted or inline section has none.
    let (above, behind) = match section.as_table().filter(|table| !table.is_dotted()) {
        Some(table) => (text(table.decor().prefix()), text(table.decor().suffix())),
        None => (String::new(), String::new()),
    };
    let mut value = value;
    *value.decor_mut() = Decor::new(" ", behind);
    let mut key = Key::new(name);
    *key.leaf_decor_mut() = Decor::new(above, " ");
    root.insert_formatted(&key, Item::Value(value));
    for child in children {
        let mut quoted = Key::new(format!("{name}.{child}"));
        let item = if let Some(table) = section.as_table_mut() {
            let Some((old, item)) = table.remove_entry(&child) else {
                continue;
            };
            *quoted.leaf_decor_mut() = old.leaf_decor().clone();
            item
        } else {
            let Some((_, mut item)) = section
                .as_inline_table_mut()
                .and_then(|table| table.remove_entry(&child))
            else {
                continue;
            };
            item.decor_mut().clear();
            Item::Value(item)
        };
        root.insert_formatted(&quoted, item);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let root = lca_testkit::scratch_path(&format!("lca-toml-file-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        root
    }

    // Verifies: gh #744 - comments above/behind keys and sections survive one
    // change.
    #[test]
    fn comments_in_all_four_positions_survive_a_change() {
        let root = scratch("comments");
        let path = root.join("config.toml");
        let seed = "# above key\nui.theme = \"dark\" # behind value\n# above header\n[shell] # behind header\n# above tool\ntool = \"bash\"\n# below\n";
        std::fs::write(&path, seed).expect("seed");
        edit_toml(&path, FileOwner::User, |doc| {
            set_path(doc.as_table_mut(), &["ui", "theme"], Value::from("light"))
        })
        .expect("edit");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("# above key"), "{text}");
        assert!(text.contains("# behind value"), "{text}");
        assert!(text.contains("# above header"), "{text}");
        assert!(text.contains("# behind header"), "{text}");
        assert!(text.contains("# above tool"), "{text}");
        assert!(text.contains("# below"), "{text}");
        assert!(text.contains("theme = \"light\""), "{text}");
        assert!(text.contains("tool = \"bash\""), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #744 - CRLF files keep CRLF line endings.
    #[test]
    fn windows_line_endings_survive() {
        let root = scratch("crlf");
        let path = root.join("config.toml");
        std::fs::write(
            &path,
            "ui.theme = \"dark\"\r\n[shell]\r\ntool = \"bash\"\r\n",
        )
        .expect("seed");
        edit_toml(&path, FileOwner::User, |doc| {
            set_path(doc.as_table_mut(), &["ui", "theme"], Value::from("light"))
        })
        .expect("edit");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("theme = \"light\"\r\n"), "{text:?}");
        assert!(!text.replace("\r\n", "").contains('\n'), "{text:?}");
        assert!(text.contains("tool = \"bash\"\r\n"), "{text:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #744 - a file changed while the edit runs is read again,
    // so both changes survive.
    #[test]
    fn a_file_that_changed_meanwhile_is_read_again() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = scratch("changed");
        let path = root.join("config.toml");
        std::fs::write(&path, "ui.theme = \"dark\"\n").expect("seed");
        let raced = AtomicBool::new(false);
        let target = path.clone();
        edit_toml(&path, FileOwner::User, move |doc| {
            if !raced.swap(true, Ordering::SeqCst) {
                let mut text = std::fs::read_to_string(&target).expect("read");
                text.push_str("shell.tool = \"bash\"\n");
                std::fs::write(&target, text).expect("concurrent write");
            }
            set_path(doc.as_table_mut(), &["ui", "theme"], Value::from("light"))
        })
        .expect("edit");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("theme = \"light\""), "{text}");
        assert!(
            text.contains("tool = \"bash\""),
            "the concurrent key survives: {text}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #744 - on Unix a project file keeps its permissions; a
    // user file is owner-only.
    #[cfg(unix)]
    #[test]
    fn a_project_file_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = scratch("perms");
        let path = root.join("config.toml");
        std::fs::write(&path, "ui.theme = \"dark\"\n").expect("seed");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).expect("chmod");
        edit_toml(&path, FileOwner::Project, |doc| {
            set_path(doc.as_table_mut(), &["ui", "theme"], Value::from("light"))
        })
        .expect("edit");
        let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o640, "project file keeps its mode");
        edit_toml(&path, FileOwner::User, |doc| {
            set_path(doc.as_table_mut(), &["ui", "theme"], Value::from("dark"))
        })
        .expect("edit user");
        let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "user file is owner-only");
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #744 - a linked config stays a link and updates its target.
    #[cfg(unix)]
    #[test]
    fn a_linked_config_stays_a_link_and_updates_its_target() {
        let root = scratch("link");
        let dotfiles = root.join("dotfiles");
        std::fs::create_dir_all(&dotfiles).expect("mkdir");
        let target = dotfiles.join("lca.toml");
        std::fs::write(&target, "ui.theme = \"dark\"\n").expect("seed");
        let link = root.join("config.toml");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        edit_toml(&link, FileOwner::User, |doc| {
            set_path(doc.as_table_mut(), &["ui", "theme"], Value::from("light"))
        })
        .expect("edit");
        assert!(
            std::fs::symlink_metadata(&link)
                .expect("meta")
                .file_type()
                .is_symlink(),
            "the link stays a link"
        );
        let text = std::fs::read_to_string(&target).expect("read target");
        assert!(text.contains("theme = \"light\""), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #744 - broken, non-UTF-8 and read-only files are left
    // untouched and the error starts with the path.
    #[test]
    fn bad_files_are_left_untouched_with_the_path_in_the_error() {
        let root = scratch("bad");
        let path = root.join("config.toml");
        for (label, bytes) in [
            ("latin1", b"# caf\xe9\nprovider = \"x\"\n".to_vec()),
            ("broken", b"[provider\nx = 1\n".to_vec()),
        ] {
            std::fs::write(&path, &bytes).expect("seed");
            let err = edit_toml(&path, FileOwner::User, |doc| {
                set_path(doc.as_table_mut(), &["ui", "theme"], Value::from("light"))
            })
            .expect_err(label);
            assert!(
                err.to_string().starts_with(&path.display().to_string()),
                "{label}: {err}"
            );
            assert_eq!(std::fs::read(&path).expect("read"), bytes, "{label}");
        }
        std::fs::write(&path, "ui.theme = \"dark\"\n").expect("seed");
        let mut permissions = std::fs::metadata(&path).expect("meta").permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).expect("readonly");
        let err = edit_toml(&path, FileOwner::User, |doc| {
            set_path(doc.as_table_mut(), &["ui", "theme"], Value::from("light"))
        })
        .expect_err("read-only");
        assert!(err.to_string().contains("read-only"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "ui.theme = \"dark\"\n"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
