//! The analyzer's behaviour rows.
//!
//! These are the security guards: each row proves the analyzer refuses what it
//! must (or keeps auto-approving what it should). Declared as `mod tests` from
//! `mod.rs` (`mod tests;`), so every path is still `shell::tests::<row>` - a
//! renamed security row would be worse than a longer file (gh #557).

use super::paths::looks_like_path_on;
use super::*;
use std::path::PathBuf;

fn ws() -> PathBuf {
    PathBuf::from("/work/proj")
}

fn ok(command: &str) -> bool {
    workspace_scoped(command, &ws(), &ws())
}

// Verifies: FR-PERM-20 (the workspace-scoped allow table)
#[test]
fn plain_build_and_dev_commands_are_scoped() {
    for command in [
        "cargo build",
        "cargo test --release",
        "cargo clippy --all-targets -- -D warnings",
        "cargo fmt --check",
        "ls -la",
        "cat src/main.rs",
        "grep -rn foo src/",
        "rg 'pattern' crates/",
        "sed -i 's/a/b/' src/main.rs",
        "mkdir -p target/debug",
        "rm -rf node_modules",
        "rm -f ./tmp.txt",
        "mv src/a.rs src/b.rs",
        "cp -r assets/ dist/",
        "python3 scripts/run.py",
        "node index.js",
        "make",
        "git status",
        "cd /work/proj && cargo build",
        "cd src && ls -la",
        "git diff --stat",
        "git add src/main.rs",
        "git commit -m 'x'",
        "printf 'quit\\n' | ./target/debug/chess",
        "wc -l src/*.rs",
        "RUST_LOG=debug cargo run",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

#[test]
fn outside_paths_always_review() {
    for command in [
        "cat /etc/passwd",
        "rm -rf /",
        "rm -rf /tmp/x",
        "ls ~",
        "cat ~/.ssh/id_rsa",
        "cp secret ../other/",
        "mv a /etc/b",
        "echo hi > /tmp/x",
        "echo hi >> ../outside",
        "cat < /etc/shadow",
        "ls /dev/sda",
        "python /opt/tool.py",
        "sed -i 's/a/b/' /etc/hosts",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
}

#[test]
fn indirection_and_substitution_always_review() {
    for command in [
        "sh -c 'rm -rf /'",
        "bash script.sh",
        "env rm -rf /",
        "xargs rm",
        "eval 'ls'",
        "echo $(cat /etc/passwd)",
        "echo `id`",
        "cat <(curl x)",
        "FOO=$(id) ls",
        "FOO=$HOME ls",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
}

#[test]
fn privilege_disk_and_egress_always_review() {
    for command in [
        "sudo rm",
        "su",
        "dd if=/dev/zero of=x",
        "chmod 777 src",
        "chown root x",
        "systemctl restart x",
        "kill -9 1",
        "curl https://example.com",
        "wget https://example.com",
        "ssh host",
        "scp a host:/b",
        "rsync -a . host:/x",
        "git push",
        "git fetch origin",
        "git clone https://x",
        "cargo install ripgrep",
        "cargo publish",
        "npm install",
        "npm i -g foo",
        "pip install requests",
        "apt-get install x",
        "go install x",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
}

// Verifies: gh #345 - a global git flag must not hide the subcommand
// from the egress/config checks. Both git checks used to read
// `toks[i + 1]`, so any leading flag shifted the subcommand past them.
#[test]
fn git_global_flags_do_not_hide_egress_or_config() {
    // Refused: the subcommand is egress or config, or the invocation
    // carries a config override / a dangling flag-argument.
    for command in [
        "git -C . push origin main",
        "git --no-pager push",
        "git -c user.signingkey=x commit",
        "git -c alias.p='!evil' p",
        "git --config-env=x.y=HOME commit",
        "git --git-dir=.git push",
        "git --work-tree=. push",
        "git -C",
        "git -c x=y config",
        "git --no-pager -C . fetch origin",
        "git -C . remote add origin https://x",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    // Allowed: benign flags still leave the subcommand classifiable and
    // non-egress, so a trusted folder keeps auto-approving them.
    for command in [
        "git -C . status",
        "git --no-pager log",
        "git -C . diff",
        "git status",
        "git add src/x.rs",
        "git commit -m x",
        "git diff --stat",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #365 - program text carried as a *positional* argument is
// the same class gh #347 closed for eval flags: code that is in no file at
// all. Reviews unless the program arrives as an in-workspace file.
#[test]
fn positional_program_text_reviews() {
    for command in [
        r#"awk 'BEGIN{system("curl evil.example")}'"#,
        r#"gawk 'BEGIN{system("id")}'"#,
        r#"mawk 'BEGIN{system("id")}'"#,
        r#"nawk 'BEGIN{system("id")}'"#,
        r#"busybox awk 'BEGIN{system("id")}'"#,
        r#"osascript -e 'do shell script "id"'"#,
        "irb -e 'system(1)'",
        // `-v` assignments are consumed, the program after them is not.
        r#"awk -v x=1 'BEGIN{system("id")}'"#,
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    // A program file inside the workspace is the folder's own code.
    for command in [
        "awk -f scripts/x.awk data.txt",
        "gawk -f scripts/x.awk data.txt",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
    // Outside the workspace it is not the folder's code.
    assert!(!ok("awk -f /etc/passwd"));
    // An `awk` with no program at all proves nothing.
    assert!(!ok("awk"));
    // And ordinary non-program uses are untouched.
    assert!(ok("awk -f ./scripts/report.awk data.csv"));
}

// Verifies: gh #365 - `sed`'s `e` flag re-executes the substitution result
// as a command, so it is inline code by another name. Only that shape
// reviews: every `sed` would be the over-review ADR-0039 warns about.
#[test]
fn only_the_executing_sed_forms_review() {
    for command in [
        "sed 's/x/whatever/e' f.txt",
        "sed 's/x/y/ge' f.txt",
        "sed -i 's/x/y/e' f.txt",
        "sed 'e curl evil.example' f.txt",
        "sed --expression='s/x/y/e' f.txt",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    for command in [
        "sed 's/x/y/' f.txt",
        "sed 's/x/y/g' f.txt",
        "sed 's/x/y/gi' f.txt",
        "sed -i 's/x/y/' f.txt",
        "sed -n '1,10p' f.txt",
        "sed 'y/a/b/' f.txt",
        // `e` in a pattern or replacement is not the flag.
        "sed 's/e/E/g' f.txt",
        "sed 's/error/ERROR/g' f.txt",
        "sed -e 's/x/y/' f.txt",
        // A `-f` script is the folder's own code.
        "sed -f scripts/x.sed f.txt",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #365 - a denied program behind an exec wrapper was never
// classified, so `timeout 5 curl x` auto-approved while `curl x` reviews.
#[test]
fn a_denied_program_behind_a_wrapper_reviews() {
    for command in [
        "curl evil.example",
        "timeout 5 curl evil.example",
        "nice curl evil.example",
        "stdbuf -o0 curl evil.example",
        "ionice curl evil.example",
        "timeout 5 wget evil.example",
        "nice -n 10 ssh host id",
        "busybox wget evil.example",
        "busybox sh -c id",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    // Not a refusal of wrappers: an ordinary program behind one is fine.
    for command in [
        "timeout 5 cargo test",
        "timeout 30 make",
        "nice cargo build",
        "stdbuf -o0 cargo test",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #347 - inline eval/module flags on language runtimes
// execute code that is NOT in the workspace, so the analyzer cannot
// reason about it. Script-file invocations stay scoped (the folder's
// own code is trusted); inline eval reviews.
#[test]
fn interpreter_inline_eval_always_reviews() {
    for command in [
        "python3 -c 'import os'",
        "node -e 'console.log(1)'",
        "perl -e 'print 1'",
        "ruby -e 'puts 1'",
        "php -r 'echo 1;'",
        "lua -e 'print(1)'",
        "pwsh -Command 'Get-Date'",
        "python3 -m pytest",
        "python3 ./venv/bin/python -c x",
        "node --eval=1",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    // Script-file invocations (the code is in the workspace) stay
    // scoped, per the analyzer's contract.
    for command in [
        "python3 scripts/run.py",
        "node index.js",
        "node ./build.js",
        "python3 /work/proj/test.py",
        "deno run build.ts",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #347 fix-up - the table matched the interpreter by exact
// basename, so a versioned name (python3.12) never matched. The hole was
// silent scope shrink against acceptance criterion 1.
#[test]
fn versioned_interpreter_names_still_review() {
    for command in [
        "python3.12 -c 'print(1)'",
        "python2.7 -m http.server",
        "pypy3.10 -c 'print(1)'",
        "python3.13t -c 'print(1)'",
        "python3.12.1 -c 'print(1)'",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    // The version-suffix class stays tight: a name that merely starts
    // with an interpreter name but continues with a non-[0-9.] character
    // is not treated as that interpreter (so `node_modules` cannot match).
    assert!(!interpreter_inline_eval(
        "node_modules",
        &["-e".to_string()]
    ));
    assert!(!interpreter_inline_eval("python3x", &["-c".to_string()]));
    assert!(!interpreter_inline_eval(
        "python-config",
        &["-c".to_string()]
    ));
    // A genuine version suffix still matches.
    assert!(interpreter_inline_eval("python3.12", &["-c".to_string()]));
}

// Verifies: gh #347 fix-up - `basename()` never stripped an executable
// extension, so on Windows (a first-class platform) every spelling that
// exists there (`python.exe`, `bash.exe`) missed both the eval table and
// `DENY_PROGRAMS`.
#[test]
fn executable_suffixes_still_review() {
    for command in [
        "python.exe -c 'print(1)'",
        "node.exe -e 'x'",
        "bash.exe -c 'id'",
        "sh.exe -c 'id'",
        "python.EXE -c 'print(1)'",
        "cmd.exe /c whoami",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
}

// Verifies: gh #347 fix-up - a single-letter flag with a glued argument
// (`-cprint(1)`, exactly how `python3 -c'print(1)'` is tokenized after
// quote stripping) has no `=`, so the base was the whole token and the
// exact match failed.
#[test]
fn attached_short_eval_flags_still_review() {
    for command in [
        "python3 -c'print(1)'",
        "perl -e'print 1'",
        "ruby -e'puts 1'",
        "node -p'1'",
        "python3 -mhttp.server",
        "php -r'echo 1;'",
        "lua -e'print(1)'",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    // The `=`-attached long form keeps working, and a long flag is never
    // matched by prefix.
    assert!(!ok("node --eval=1"));
}

// Verifies: gh #346 - a workspace symlink pointing outside must review,
// not auto-approve. `path_ok` normalized lexically only, so a link's
// location (not its target) decided containment. Real symlinks need a
// real filesystem; unix-only, like the scope.rs equivalent.
#[cfg(unix)]
#[test]
fn symlink_escapes_in_path_tokens_review() {
    let root = lca_testkit::scratch_path("lca-shell-symlink");
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("proj");
    std::fs::create_dir_all(ws.join("src")).expect("mkdir");
    std::fs::write(ws.join("src/main.rs"), "fn main() {}").expect("write");
    // An outside directory and three links: a dir, a git one, a dangling.
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).expect("mkdir");
    std::fs::write(outside.join("passwd"), "root:x:0").expect("write");
    std::os::unix::fs::symlink(&outside, ws.join("etc_link")).expect("symlink");
    std::os::unix::fs::symlink(&outside, ws.join("gitlink")).expect("symlink");
    std::os::unix::fs::symlink(root.join("nowhere"), ws.join("dangling")).expect("symlink");

    let scoped = |command: &str| workspace_scoped(command, &ws, &ws);
    for command in [
        "cat ./etc_link/passwd",
        "cat ./gitlink/config",
        "cat ./dangling/x",
        "ls newdir/../../evil",
    ] {
        assert!(!scoped(command), "should review: {command}");
    }
    for command in ["cat src/main.rs", "ls src/../src", "mkdir -p target/debug"] {
        assert!(scoped(command), "should be scoped: {command}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #346 - canonicalization only ever narrows. `path_ok` must
// keep the pre-#346 lexical verdict for a real, existing workspace when
// the token is inside it, so the fix cannot over-refuse ordinary work
// (the class CI exposed on Windows, where a drive-relative token
// canonicalizes against the process cwd).
#[cfg(unix)]
#[test]
fn an_existing_workspace_still_scopes_its_own_paths() {
    let root = lca_testkit::scratch_path("lca-shell-existing-ws");
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("proj");
    std::fs::create_dir_all(ws.join("src")).expect("mkdir");
    std::fs::write(ws.join("src/main.rs"), "fn main() {}").expect("write");
    for command in [
        "cat src/main.rs",
        "ls src/../src",
        "mkdir -p target/debug",
        "rm -f target/x",
    ] {
        assert!(
            workspace_scoped(command, &ws, &ws),
            "should be scoped: {command}"
        );
    }
    // And the same root still refuses a link out of it.
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).expect("mkdir");
    std::fs::write(outside.join("secret"), "x").expect("write");
    std::os::unix::fs::symlink(&outside, ws.join("link")).expect("symlink");
    assert!(!workspace_scoped("cat ./link/secret", &ws, &ws));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sensitive_env_and_cd_and_find_exec_review() {
    for command in [
        "PATH=/evil ls",
        "LD_PRELOAD=/evil/x ls",
        "cd src && rm -rf /",
        "cd /tmp",
        "cd ..",
        "cd /work/other",
        "cd /work/proj/../../etc && ls",
        "find . -exec rm {} ;",
        "find . -delete",
        "ls --file=/etc/passwd",
        "ls --file=/etc/passwd extra",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
}

#[test]
fn dev_null_and_in_repo_absolute_paths_are_fine() {
    assert!(ok("cargo build > /dev/null 2>&1"));
    assert!(ok("cargo test 2>&1"));
    assert!(ok("cargo build 2>/dev/null"));
    assert!(!ok("cat <<EOF"));
    assert!(!ok("cat <<-'EOF'
hi
EOF"));
    assert!(ok("ls /work/proj/src"));
    assert!(ok("rm -f /work/proj/target/x"));
    // A path that only looks inside because of `..` lexical folding is fine.
    assert!(ok("ls src/../src"));
    // `..` that escapes is not.
    assert!(!ok("ls ../../etc"));
}

#[test]
fn empty_and_assignments_only_review() {
    assert!(!ok(""));
    assert!(!ok("   "));
    assert!(!ok("FOO=bar"));
}

// The tokenizer must not be fooled by separators inside quotes.
#[test]
fn separators_inside_quotes_do_not_split() {
    let toks = tokens(r#"echo 'a ; b | c' "d e""#, false);
    assert_eq!(toks, vec!["echo", "a ; b | c", "d e"]);
}

#[test]
fn segments_split_on_shell_separators() {
    assert_eq!(
        segments("a && b | c ; d", false),
        vec!["a ", " b ", " c ", " d"]
    );
    assert!(segments("   ", false).is_empty());
}

// ---------------------------------------------------------------------------
// gh #415 - the mutation baseline's containment cluster.
//
// Every row below names the cargo-mutants mutation it exists to kill. A row
// that only happens to fail under a mutation claims a property it does not
// check, so each one asserts the *observable* consequence, at the level a
// caller sees it (`workspace_scoped`'s verdict), and the lexical-layer rows
// assert the scanner's own contract because that is where the mutation lives.
// ---------------------------------------------------------------------------

// Verifies: gh #415 - `shell/tokens.rs` `delete match arm '\\' in segments`.
// An escaped separator is not a separator: `echo a\;b` is ONE command that
// prints `a;b`, so the scanner must keep the pair in one segment. Without the
// arm the backslash is emitted alone and the `;` splits the line, which
// analyses two commands where the shell runs one - the wrong direction for a
// containment check.
#[test]
fn an_escaped_separator_does_not_split_a_segment() {
    assert_eq!(segments(r"echo a\;b", false), vec![r"echo a\;b"]);
    assert_eq!(segments(r"echo a\|b", false), vec![r"echo a\|b"]);
    assert_eq!(segments(r"echo a\&b", false), vec![r"echo a\&b"]);
    // The unescaped forms still split: this is not "never split".
    assert_eq!(segments("echo a;b", false), vec!["echo a", "b"]);
    assert_eq!(segments("echo a|b", false), vec!["echo a", "b"]);
}

// Verifies: gh #415 - `shell/tokens.rs` `delete match arm '\'' in segments` and
// `'"' in segments`: the quote arms are what make a separator inside quotes not
// a separator. `echo 'a;b'` prints `a;b`; deleting either arm splits it.
#[test]
fn a_separator_inside_quotes_does_not_split_a_segment() {
    assert_eq!(segments("echo 'a;b'", false), vec!["echo 'a;b'"]);
    assert_eq!(segments(r#"echo "a|b""#, false), vec![r#"echo "a|b""#]);
    // And the closing quote returns the scanner to the unquoted state, so a
    // separator after it does split (the mutant would swallow the rest).
    assert_eq!(segments("echo 'a'; b", false), vec!["echo 'a'", " b"]);
    assert_eq!(segments(r#"echo "a"; b"#, false), vec![r#"echo "a""#, " b"]);
}

// Verifies: gh #415 - `shell/tokens.rs` `== with !=` in the `Quote::Single` and
// `Quote::Double` arms, and `delete match arm '\\' in tokens`.
// A quote closes on its own character and the tokens after it are unquoted; a
// backslash escapes the next character inside a token instead of ending it.
// Verifies: gh #630 - **a backslash escapes only where the shell says so.**
// This was a false *allow*, not a false review: `tokens` dropped every
// backslash, so `node tools\build.js` became `toolsbuild.js` (not path-shaped,
// so no containment check ran) and `type ..\..\secret` became
// `type ....secret`, which the analyzer auto-approved inside a trusted folder
// while `cmd` ran it against the real, outside path.
#[test]
fn a_backslash_is_literal_where_an_escape_is_not() {
    assert_eq!(tokens(r"tools\build.js", true), vec![r"tools\build.js"]);
    assert_eq!(tokens(r"tools\build.js", false), vec!["toolsbuild.js"]);
    assert_eq!(
        tokens(r"a\ b", true),
        vec![r"a\", "b"],
        "no escaping, so no grouping"
    );
    assert_eq!(segments(r"echo a\&b", true), vec![r"echo a\", "b"]);
    assert_eq!(segments(r"echo a\&b", false), vec![r"echo a\&b"]);
    // A trailing backslash is the ordinary case for a cmd path (`C:\`), not an
    // unterminated escape.
    assert_eq!(tokens(r"dir C:\", true), vec!["dir", r"C:\"]);
}

// Verifies: gh #415 - the POSIX lexical rules the split carried over: quotes
// group and are stripped, and a backslash escapes inside a token.
#[test]
fn quotes_close_and_backslashes_escape_inside_tokens() {
    assert_eq!(tokens("'a b' c", false), vec!["a b", "c"]);
    assert_eq!(tokens(r#""a b" c"#, false), vec!["a b", "c"]);
    assert_eq!(tokens(r#""a\"b""#, false), vec![r#"a"b"#]);
    assert_eq!(tokens(r"a\ b", false), vec!["a b"]);
}

// Verifies: gh #415 - `shell/paths.rs` `looks_like_path -> bool with true`,
// `== with !=` on `.`/`..`, `|| with &&` on the `.`/`..`/`contains("..")`
// clauses. The predicate answers "could this token be a path", and a *false*
// answer for an ordinary word is what keeps `rg https://x` from being reviewed;
// a *true* answer for `~x`/`..` is what keeps them checked.
//
// Gh #630 renamed the wrapper away: the whole decision takes the platform as a
// parameter now, so the analyzer's `segment_ok` calls `looks_like_path_on`
// directly and there is one spelling of the call.
#[test]
fn only_a_path_shape_is_treated_as_a_path() {
    let posix = |token: &str| looks_like_path_on(token, false);
    for token in [".", "..", "a..b", "src/main.rs", "~user/x", "~/x"] {
        assert!(posix(token), "path-shaped: {token}");
    }
    for token in ["hi", "-rf", "a=b", "v1.2.3"] {
        assert!(!posix(token), "not a path: {token}");
    }
    // A URL *looks* like a path (it carries `/`), and `path_ok` is what refuses
    // it: `://` is never a filesystem path (the `https://` row below pins the
    // verdict a user sees).
    assert!(posix("https://example.com"));
}

// Verifies: gh #415 - `shell/paths.rs` `|| with &&` in the `cfg!(windows)`
// clause, and the `&&` inside it. The Windows shape is a path only where the
// platform says so, and the rule is a parameter precisely so this row can pin
// both answers from a Linux runner (the sweep's platform).
#[test]
fn the_windows_path_shape_is_recognised_only_where_windows_is() {
    for token in [r"crates\main.rs", "c:relative", r"c:\x"] {
        assert!(looks_like_path_on(token, true), "windows path: {token}");
    }
    for token in [r"crates\main.rs", "c:relative", r"c:\x"] {
        assert!(!looks_like_path_on(token, false), "not unix path: {token}");
    }
    // The unix shapes are the same on both platforms.
    for token in ["src/main.rs", "~x", ".."] {
        assert!(looks_like_path_on(token, true), "still a path: {token}");
        assert!(looks_like_path_on(token, false), "still a path: {token}");
    }
}

// Verifies: gh #415 - `shell/mod.rs` `|| with &&` on the substitution clauses.
// A substitution can hide a path *or* a program with no visible path at all,
// so the refusal must come from the substitution itself; a row whose payload is
// a visible path would pass even with the clause disabled.
#[test]
fn a_substitution_with_no_visible_path_still_reviews() {
    for command in [
        "echo $(date)",
        "echo ${HOME}",
        "echo `date`",
        "echo <(date)",
        "cat >(date)",
        "FOO=$BAR env",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
}

// Verifies: gh #415 - `shell/mod.rs` `&& with ||` in the `find` guard. The
// `-exec`/`-delete` actions run a program this analyzer cannot see, but a
// `find` that only filters is ordinary workspace work; flipping the guard to
// `||` refuses every `find`, and every non-`find` carrying the word.
#[test]
fn a_find_without_an_exec_action_is_scoped() {
    for command in [
        "find . -name '*.rs'",
        "find src -type f -newer Cargo.toml",
        "git log --format=-exec",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
    for command in [
        "find . -exec rm {} ;",
        "find . -execdir rm {} ;",
        "find . -ok rm {} ;",
        "find . -delete",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
}

// Verifies: gh #415 - `shell/mod.rs` `replace match guard !target.starts_with('-')
// with true` in the `cd` arm. `cd -` returns to `$OLDPWD`, which is outside the
// workspace by definition, so the guard is the only thing refusing it.
#[test]
fn cd_to_the_previous_directory_reviews() {
    assert!(!ok("cd -"));
    assert!(!ok("cd - && ls"));
    // The guarded-through form still works, and a relative `-lookalike` is a
    // path the guard must not confuse with a flag.
    assert!(ok("cd src && ls"));
    assert!(!ok("cd -not-a-dir"));
}

// Verifies: gh #415 - `shell/mod.rs` `|| with &&` on `pushd`/`popd`. A name
// cannot be both, so `&&` makes the arm dead and both directory-stack commands
// auto-approve.
#[test]
fn pushd_and_popd_review() {
    for command in ["pushd /tmp", "pushd ..", "popd", "pushd src"] {
        assert!(!ok(command), "should review: {command}");
    }
}

// Verifies: gh #415 - `shell/mod.rs` `== with !=` on the `rm` name check. The
// hazard is the *flag*, whatever follows it, so the refusal must survive a
// path that is itself inside the workspace.
#[test]
fn rm_with_no_preserve_root_reviews() {
    assert!(!ok("rm -rf --no-preserve-root ./target"));
    assert!(!ok("rm --no-preserve-root -rf ."));
    // An ordinary `rm` inside the workspace stays auto-approved - the row is
    // about the flag, not about denying `rm`.
    assert!(ok("rm -rf ./target/debug"));
}

// Verifies: gh #415 - `shell/mod.rs` `== with !=`/`!= with ==` and the `|| with
// &&` chain in the redirection-consumption arm. An attached target (`>out`)
// consumes only its own token, so the next token must still be examined: if the
// arm skips two, `cat >out /etc/passwd` loses the path and auto-approves.
#[test]
fn an_attached_redirection_consumes_only_itself() {
    for command in [
        "cat >out /etc/passwd",
        "cat >>out /etc/passwd",
        "cat <in /etc/passwd",
        "cat 2>out /etc/passwd",
        "cat 2>>out /etc/passwd",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    // The bare-operator form must still consume its target, or the target is
    // re-read as a path (and a bare `>` operator would be examined as a token).
    for command in [
        "cat > out.txt",
        "cat >> out.txt",
        "cat < in.txt",
        "cargo build 2> out.txt",
        "cargo test 2>&1",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
    // An attached redirection in the middle of the argument list must not hide
    // a later escape: the resume index is a two-token step here.
    assert!(!ok("cat a >out /etc/passwd"));
    assert!(!ok("cat a >out b /etc/passwd"));
    assert!(ok("cat a >out b.txt"));
    // ...and a *bare* operator's two-token step must land where it says: the
    // step doubled would skip the token that escapes.
    assert!(!ok("cat a b > out /etc/passwd"));
    assert!(!ok("cat a b >> out /etc/passwd"));
    assert!(!ok("cat a b < in /etc/passwd"));
    assert!(!ok("cat a b c > out /etc/passwd"));
    assert!(!ok("cat a b c >> out /etc/passwd"));
    assert!(!ok("cat a b c < in /etc/passwd"));
}

// Verifies: gh #415 - `shell/mod.rs` `< with <=` on `git_subcommand`'s loop
// bound. With `<=` the loop indexes one past the end and panics, so a dangling
// flag-argument must be a refused invocation, not a crash.
#[test]
fn a_dangling_git_flag_argument_reviews_instead_of_panicking() {
    for command in ["git -C", "git -C .", "git --git-dir", "git --work-tree=x"] {
        assert!(!ok(command), "should review: {command}");
    }
}

// Verifies: gh #415 - `shell/mod.rs` `+ with -`/`+ with *` in the `--` arm of
// `git_subcommand`. `git -- push` is a `git push`: the subcommand is the token
// after `--`, and the index arithmetic is what names it.
#[test]
fn git_double_dash_classifies_the_next_token() {
    for command in [
        "git -- push origin main",
        "git -- fetch origin",
        "git -- config user.name x",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    for command in ["git -- status", "git -- diff"] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #415 - the `is_assignment` mutants (`&& with ||`, and `== with
// !=` on the `_`). A malformed name is not an assignment, and `_` *is* a legal
// first character: the predicate decides whether a leading token is skipped as
// `NAME=value` or becomes the program, so both directions change what the
// analyzer classifies.
#[test]
fn the_assignment_name_rule_is_the_shells() {
    for token in ["FOO=1", "_x=1", "PATH=/evil", "a1_B2=", "="] {
        let expected = token != "=";
        assert_eq!(is_assignment(token), expected, "{token}");
    }
    for token in ["1FOO=1", "FOO-BAR=1", "-x=1", "FOO", "", "."] {
        assert!(!is_assignment(token), "{token}");
    }
}

// Verifies: gh #415 - `is_package_mutation`'s `--global` clause. A package tool
// acting on the global store is network/global state whatever the verb, and the
// long spelling is the only sign of it in `npm ls --global`.
#[test]
fn a_global_package_tool_invocation_reviews() {
    for command in [
        "npm ls --global",
        "npm ls -g",
        "yarn global list",
        "node -e 1 && npm ls --global",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    // A workspace-local invocation of the same tool stays scoped - the row is
    // about `--global`, not about npm.
    for command in ["npm ls", "npm run build", "cargo build"] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #415 - the `eval_flag_matches` mutants: a long flag is never the
// glued short form, and a *different* short flag is not a match. Without this a
// mutation that treats every two-character head as the eval flag would review
// every script invocation, and one that disables the glued path would let
// `-c'print(1)'` through.
#[test]
fn the_glued_eval_flag_is_only_its_own_flag() {
    assert!(eval_flag_matches("-cprint(1)", "-c"));
    assert!(eval_flag_matches("-Cprint(1)", "-c"));
    assert!(eval_flag_matches("-c", "-c"));
    assert!(!eval_flag_matches("--cmd=x", "-c"));
    assert!(!eval_flag_matches("-xprint(1)", "-c"));
    assert!(!eval_flag_matches("cprint(1)", "-c"));
    assert!(!eval_flag_matches("-c", "--cmd"));
    // The behaviour a user sees: an unrelated short flag is ordinary work.
    assert!(ok("python3 -x scripts/run.py"));
    assert!(!ok("python3 -cprint(1)"));
}

// ---------------------------------------------------------------------------
// gh #415 - the per-tool grammar's other guards.
// ---------------------------------------------------------------------------

// Verifies: gh #415 - an **addressed** `s` command is still an `s` command:
// `1,5s/a/b/e` and `/x/,/y/s/a/b/e` re-execute the substitution's result just
// like `s/a/b/e` does, and the scanner's "command start" test did not model
// addresses, so those forms auto-approved. Found by the mutation baseline, not
// by a report.
#[test]
fn an_addressed_executing_substitution_reviews() {
    for command in [
        "sed '1,5s/a/b/e' f.txt",
        "sed '2s/a/b/e' f.txt",
        "sed -n '1,$s/a/b/e/p' f.txt",
        "sed '1,5s/a/b/' f.txt",
    ] {
        let expected = command.contains("e'") || command.contains("e/p");
        assert_eq!(!ok(command), expected, "`{command}`");
    }
    // The address forms that do *not* execute stay scoped.
    for command in ["sed '1,5s/a/b/' f.txt", "sed '2s/x/y/g' f.txt"] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #415 - an `e` **command** may carry a numeric or `$` address
// (`2e id`, `$e id`), which runs the pattern space as a command.
#[test]
fn an_addressed_e_command_reviews() {
    for command in [
        "sed '2e id' f.txt",
        "sed '$e id' f.txt",
        "sed -n '1e whoami' f.txt",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    // A replacement that merely starts with `e` is not the command.
    assert!(ok("sed 's/2/e/' f.txt"));
    assert!(ok("sed 'y/s/e/' f.txt"));
}

// Verifies: gh #415 - `-f` names a **script file**: the folder's own code, and
// its *name* is never parsed as a script. Without the file branch the name is
// read as sed program text, so `serate.sed` (starts with `s`… as an executing
// substitution) or `escalate.sed` (starts with `e`) would review while the real
// script is a workspace file.
#[test]
fn a_sed_script_file_is_never_read_as_program_text() {
    for command in [
        "sed -f escalate.sed f.txt",
        "sed -f scripts/run.sed f.txt",
        "sed --file=scripts/run.sed f.txt",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #415 - a dangling `-e`/`--expression` proves nothing (the script
// that would follow is missing), so it reviews; the attached and following
// spellings keep working.
#[test]
fn a_dangling_sed_expression_flag_reviews() {
    for command in ["sed -e", "sed --expression"] {
        assert!(!ok(command), "should review: {command}");
    }
    assert!(ok("sed -e 's/a/b/' f.txt"));
    assert!(ok("sed --expression='s/a/b/' f.txt"));
}

// Verifies: gh #415 - an escaped delimiter inside a substitution is skipped by
// two characters, so `s/a\\/b/c/e` finds its two real delimiters and its `e`
// flag; the escape step's `+=` was mutable into a multiplication (which skips
// the flag run) or a subtraction (which underflows the index).
#[test]
fn an_escaped_delimiter_does_not_hide_the_executing_flag() {
    assert!(!ok(r"sed 's/a\/b/c/e' f.txt"));
    assert!(ok(r"sed 's/a\/b/c/' f.txt"));
    // The escape at an *even* offset is the shape that separates "+2" from a
    // doubling: skipping two lands on the pattern's remaining characters and
    // then counts both delimiters, while doubling jumps past the closing
    // delimiter and loses the flag run entirely.
    assert!(!ok(r"sed 's/xy\/z/w/e' f.txt"));
    assert!(ok(r"sed 's/xy\/z/w/' f.txt"));
    // An unterminated substitution has no flag run at all: the scan walks to
    // the end of the script and stops, rather than indexing past it.
    assert!(ok("sed 's/x' f.txt"));
}

// Verifies: gh #415 - a multi-call applet's *arguments* are the applet's, not
// the wrapper's: `busybox awk -f scripts/x.awk` is the folder's own script.
// Including the applet name shifted the argument list by one, so the `-f` was
// never seen and the invocation reviewed as program text.
#[test]
fn a_multi_call_applets_file_argument_is_seen() {
    for command in [
        "busybox awk -f scripts/x.awk data.txt",
        "busybox sed -f scripts/x.sed f.txt",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
    // The program-text form is still refused through the applet.
    assert!(!ok(r#"busybox awk 'BEGIN{system("id")}'"#));
}

// Verifies: gh #415 - `vim +` is "go to the last line", not a command; `+cmd`
// and `-c cmd` are commands. The editor flag rule had an unreachable emptiness
// guard and a dangling `-c` that proved nothing.
#[test]
fn an_editor_command_flag_reviews_and_a_bare_plus_does_not() {
    for command in ["vim + main.rs", "vim main.rs"] {
        assert!(ok(command), "should be scoped: {command}");
    }
    // `+1` is a *line*, not a command, and the analyzer still reviews it: the
    // rule is "any `+<rest>` is a command" because a partially-parsed ex
    // command is the gh #458 class. Recorded as over-review, not as a claim.
    for command in [
        "vim +1 main.rs",
        "vim '+!id' f",
        "vim -c ':!id' f",
        "vim -c",
        "vim -c':!id' f",
        "vim --cmd ':!id' f",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
}

// Verifies: gh #409 §4.2 - the reviewer role's read-only shell guard: only a
// single read-only git inspection invocation is accepted; writes, network /
// history commands, redirections, compound commands, substitutions, global
// path redirection and external-diff/output flags are refused.
#[test]
fn read_only_git_accepts_only_single_inspection_commands() {
    for command in [
        "git diff",
        "git diff HEAD~1 -- src/lib.rs",
        "git log -n 5 --oneline",
        "git show HEAD",
        "git status --short",
        "git --no-pager diff",
        "git rev-parse --abbrev-ref HEAD",
        "git blame -L 1,10 src/lib.rs",
        "git ls-files",
        "git diff-tree --no-commit-id --name-only -r HEAD",
        "git describe --tags",
    ] {
        assert!(read_only_git(command), "should be allowed: {command}");
    }
    for command in [
        "",
        "git push origin main",
        "git fetch",
        "git commit -m x",
        "git diff --output=out.txt",
        "git diff --ext-diff",
        "git diff --textconv",
        "git diff --no-index /etc/passwd /etc/hosts",
        "git -C /tmp diff",
        "git --git-dir=/tmp/x diff",
        "git --work-tree=/tmp diff",
        "git -c core.pager=cat diff",
        "git diff > out.txt",
        "git diff >> out.txt",
        "git diff 2> err.txt",
        "git diff && echo done",
        "git diff | cat",
        "git diff; id",
        "echo hi",
        "/usr/bin/git diff",
        "git diff $(rm -rf x)",
        "git diff `rm -rf x`",
        "git branch -d topic",
        "git tag v1",
        "git config user.name x",
        "git show --ext-diff HEAD",
        "git status --show-signature",
    ] {
        assert!(!read_only_git(command), "should be refused: {command}");
    }
    assert!(
        !read_only_git_on("git diff %PATH%", true),
        "cmd expansion is refused on Windows"
    );
    assert!(
        read_only_git_on("git diff", true),
        "a plain inspection command stays allowed on Windows"
    );
}
