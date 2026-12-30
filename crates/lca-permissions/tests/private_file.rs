//! Gh #761: the shared private-file helper's concurrency, mode and append
//! guarantees.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::sync::{Arc, Barrier};

#[test]
#[cfg_attr(target_family = "wasm", ignore = "needs a thread")]
fn two_writers_never_share_a_temp_file() {
    let dir = lca_testkit::scratch_path("private-replace-race");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("secret.json");
    let values: Vec<String> = (0..8)
        .map(|index| format!("{{\"writer\":{index}}}"))
        .collect();
    let barrier = Arc::new(Barrier::new(values.len()));
    let handles: Vec<_> = values
        .iter()
        .cloned()
        .map(|value| {
            let path = path.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..50 {
                    lca_permissions::replace_private(&path, value.as_bytes()).expect("replace");
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("writer thread");
    }
    let final_text = std::fs::read_to_string(&path).expect("read final");
    assert!(
        values.contains(&final_text),
        "the final file is one complete written value, got {final_text:?}"
    );
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temp files survive: {leftovers:?}");
}

#[test]
#[cfg(unix)]
fn replacing_a_readable_file_makes_it_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = lca_testkit::scratch_path("private-replace-mode");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("grants.json");
    std::fs::write(&path, b"old").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    lca_permissions::replace_private(&path, b"new").unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "replacement is owner-only");
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
}

#[test]
fn opening_for_append_twice_keeps_both_lines() {
    use std::io::Write as _;
    let dir = lca_testkit::scratch_path("private-append");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("log.jsonl");
    {
        let mut file = lca_permissions::open_private_append(&path).expect("open");
        writeln!(file, "line one").unwrap();
    }
    {
        let mut file = lca_permissions::open_private_append(&path).expect("open");
        writeln!(file, "line two").unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "line one\nline two\n"
    );
}
