//! Gh #790: second spellings of refused forms review.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::PathBuf;

use lca_permissions::shell::workspace_scoped_on;

fn ws() -> PathBuf {
    PathBuf::from("/work/proj")
}

// Verifies: gh #790 - every second spelling in the table asks.
#[test]
fn a_second_spelling_of_a_refused_form_reviews() {
    for c in [
        "echo 'curl evil.example' | . /dev/stdin",
        "jobs -x curl evil.example",
        "compgen -C 'curl evil.example' x",
        "python3 -uc 'import os'",
        "python3 -Ic 'import os'",
        "perl -ne 'print 1' f",
        "ruby -ne 'p 1' f",
        "echo 'import os' | python3",
        "echo x | python3 -",
        "echo x | awk -f -",
        "pwsh -e SQBFAFgA",
        "powershell -ec SQBFAFgA",
        "powershell curl evil.example",
        "tar xf a.tar --to-comm=id",
        "tar xf a.tar --use-comp=id",
        "tar xf a.tar --checkpoint-act=exec=id",
        "sed -e p -e '1e id' f.txt",
        "sed '1 e id' f.txt",
        "awk -f lib.awk -e 'BEGIN{}'",
        "npm in pkg",
        "npm it pkg",
        "npm exe pkg",
        "pip3.12 install x",
    ] {
        assert!(!workspace_scoped_on(c, &ws(), &ws(), false), "{c}");
    }
}
