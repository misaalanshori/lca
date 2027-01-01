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

fn words(command: &str, reading: Reading) -> Vec<Vec<String>> {
    lex(command, reading)
        .map(|commands| commands.into_iter().map(|simple| simple.words).collect())
        .unwrap_or_default()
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

#[test]
fn separators_inside_quotes_do_not_split() {
    assert_eq!(
        words(r#"echo 'a ; b | c' "d e""#, Reading::Posix),
        vec![vec![
            "echo".to_string(),
            "a ; b | c".to_string(),
            "d e".to_string()
        ]]
    );
}

#[test]
fn segments_split_on_shell_separators() {
    assert_eq!(
        words("a && b | c ; d", Reading::Posix),
        vec![
            vec!["a".to_string()],
            vec!["b".to_string()],
            vec!["c".to_string()],
            vec!["d".to_string()],
        ]
    );
    assert!(words("   ", Reading::Posix).is_empty());
}

// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------

// Verifies: gh #415 - `shell/tokens.rs` `delete match arm '\\' in segments`.
#[test]
fn an_escaped_separator_does_not_split_a_segment() {
    assert_eq!(
        words(r"echo a\;b", Reading::Posix),
        vec![vec!["echo".to_string(), "a;b".to_string()]]
    );
    assert_eq!(
        words(r"echo a\|b", Reading::Posix),
        vec![vec!["echo".to_string(), "a|b".to_string()]]
    );
    assert_eq!(
        words(r"echo a\&b", Reading::Posix),
        vec![vec!["echo".to_string(), "a&b".to_string()]]
    );
    assert_eq!(
        words("echo a;b", Reading::Posix),
        vec![
            vec!["echo".to_string(), "a".to_string()],
            vec!["b".to_string()]
        ]
    );
    assert_eq!(
        words("echo a|b", Reading::Posix),
        vec![
            vec!["echo".to_string(), "a".to_string()],
            vec!["b".to_string()]
        ]
    );
}

// Verifies: gh #415 - `shell/tokens.rs` `delete match arm '\'' in segments` and
#[test]
fn a_separator_inside_quotes_does_not_split_a_segment() {
    let expected = |first: &str, second: &str| {
        vec![
            vec!["echo".to_string(), first.to_string()],
            vec![second.to_string()],
        ]
    };
    assert_eq!(
        words("echo 'a;b' 'x'", Reading::Posix),
        vec![vec!["echo".to_string(), "a;b".to_string(), "x".to_string()]]
    );
    assert_eq!(
        words(r#"echo "a|b" x"#, Reading::Posix),
        vec![vec!["echo".to_string(), "a|b".to_string(), "x".to_string()]]
    );
    assert_eq!(words("echo 'a'; b", Reading::Posix), expected("a", "b"));
    assert_eq!(words(r#"echo "a"; b"#, Reading::Posix), expected("a", "b"));
}

// Verifies: gh #415 - `shell/tokens.rs` `== with !=` in the `Quote::Single` and
// Verifies: gh #630 - **a backslash escapes only where the shell says so.**
#[test]
fn a_backslash_is_literal_where_an_escape_is_not() {
    assert_eq!(
        words(r"tools\build.js", Reading::Cmd),
        vec![vec![r"tools\build.js".to_string()]]
    );
    assert_eq!(
        words(r"tools\build.js", Reading::Posix),
        vec![vec!["toolsbuild.js".to_string()]]
    );
    assert_eq!(
        words(r"a\ b", Reading::Cmd),
        vec![vec![r"a\".to_string(), "b".to_string()]],
        "no escaping, so no grouping"
    );
    assert_eq!(
        words(r"echo a\&b", Reading::Cmd),
        vec![
            vec!["echo".to_string(), r"a\".to_string()],
            vec!["b".to_string()]
        ]
    );
    assert_eq!(
        words(r"echo a\&b", Reading::Posix),
        vec![vec!["echo".to_string(), "a&b".to_string()]]
    );
    assert_eq!(
        words(r"dir C:\", Reading::Cmd),
        vec![vec!["dir".to_string(), r"C:\".to_string()]]
    );
}

// Verifies: gh #415 - the POSIX lexical rules the split carried over: quotes
#[test]
fn quotes_close_and_backslashes_escape_inside_tokens() {
    assert_eq!(
        words("'a b' c", Reading::Posix),
        vec![vec!["a b".to_string(), "c".to_string()]]
    );
    assert_eq!(
        words(r#""a b" c"#, Reading::Posix),
        vec![vec!["a b".to_string(), "c".to_string()]]
    );
    assert_eq!(
        words(r#""a\"b""#, Reading::Posix),
        vec![vec![r#"a"b"#.to_string()]]
    );
    assert_eq!(
        words(r"a\ b", Reading::Posix),
        vec![vec!["a b".to_string()]]
    );
}

// Verifies: gh #415 - `shell/paths.rs` `looks_like_path -> bool with true`,
#[test]
fn only_a_path_shape_is_treated_as_a_path() {
    let posix = |token: &str| looks_like_path_on(token, false);
    for token in [".", "..", "a..b", "src/main.rs", "~user/x", "~/x"] {
        assert!(posix(token), "path-shaped: {token}");
    }
    for token in ["hi", "-rf", "a=b", "v1.2.3"] {
        assert!(!posix(token), "not a path: {token}");
    }
    assert!(posix("https://example.com"));
}

// Verifies: gh #415 - `shell/paths.rs` `|| with &&` in the `cfg!(windows)`
#[test]
fn the_windows_path_shape_is_recognised_only_where_windows_is() {
    for token in [r"crates\main.rs", "c:relative", r"c:\x"] {
        assert!(looks_like_path_on(token, true), "windows path: {token}");
    }
    for token in [r"crates\main.rs", "c:relative", r"c:\x"] {
        assert!(!looks_like_path_on(token, false), "not unix path: {token}");
    }
    for token in ["src/main.rs", "~x", ".."] {
        assert!(looks_like_path_on(token, true), "still a path: {token}");
        assert!(looks_like_path_on(token, false), "still a path: {token}");
    }
}

// Verifies: gh #415 - `shell/mod.rs` `|| with &&` on the substitution clauses.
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
#[test]
fn cd_to_the_previous_directory_reviews() {
    assert!(!ok("cd -"));
    assert!(!ok("cd - && ls"));
    assert!(ok("cd src && ls"));
    assert!(!ok("cd -not-a-dir"));
}

// Verifies: gh #415 - `shell/mod.rs` `|| with &&` on `pushd`/`popd`. A name
#[test]
fn pushd_and_popd_review() {
    for command in ["pushd /tmp", "pushd ..", "popd", "pushd src"] {
        assert!(!ok(command), "should review: {command}");
    }
}

// Verifies: gh #415 - `shell/mod.rs` `== with !=` on the `rm` name check. The
#[test]
fn rm_with_no_preserve_root_reviews() {
    assert!(!ok("rm -rf --no-preserve-root ./target"));
    assert!(!ok("rm --no-preserve-root -rf ."));
    assert!(ok("rm -rf ./target/debug"));
}

// Verifies: gh #415 - `shell/mod.rs` `== with !=`/`!= with ==` and the `|| with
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
    for command in [
        "cat > out.txt",
        "cat >> out.txt",
        "cat < in.txt",
        "cargo build 2> out.txt",
        "cargo test 2>&1",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
    assert!(!ok("cat a >out /etc/passwd"));
    assert!(!ok("cat a >out b /etc/passwd"));
    assert!(ok("cat a >out b.txt"));
    assert!(!ok("cat a b > out /etc/passwd"));
    assert!(!ok("cat a b >> out /etc/passwd"));
    assert!(!ok("cat a b < in /etc/passwd"));
    assert!(!ok("cat a b c > out /etc/passwd"));
    assert!(!ok("cat a b c >> out /etc/passwd"));
    assert!(!ok("cat a b c < in /etc/passwd"));
}

// Verifies: gh #415 - `shell/mod.rs` `< with <=` on `git_subcommand`'s loop
#[test]
fn a_dangling_git_flag_argument_reviews_instead_of_panicking() {
    for command in ["git -C", "git -C .", "git --git-dir", "git --work-tree=x"] {
        assert!(!ok(command), "should review: {command}");
    }
}

// Verifies: gh #415 - `shell/mod.rs` `+ with -`/`+ with *` in the `--` arm of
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
    for command in ["npm ls", "npm run build", "cargo build"] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #415 - the `eval_flag_matches` mutants: a long flag is never the
#[test]
fn the_glued_eval_flag_is_only_its_own_flag() {
    assert!(eval_flag_matches("-cprint(1)", "-c"));
    assert!(eval_flag_matches("-Cprint(1)", "-c"));
    assert!(eval_flag_matches("-c", "-c"));
    assert!(!eval_flag_matches("--cmd=x", "-c"));
    assert!(!eval_flag_matches("-xprint(1)", "-c"));
    assert!(!eval_flag_matches("cprint(1)", "-c"));
    assert!(!eval_flag_matches("-c", "--cmd"));
    assert!(ok("python3 -x scripts/run.py"));
    assert!(!ok("python3 -cprint(1)"));
}

// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------

// Verifies: gh #415 - an **addressed** `s` command is still an `s` command:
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
    for command in ["sed '1,5s/a/b/' f.txt", "sed '2s/x/y/g' f.txt"] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #415 - an `e` **command** may carry a numeric or `$` address
#[test]
fn an_addressed_e_command_reviews() {
    for command in [
        "sed '2e id' f.txt",
        "sed '$e id' f.txt",
        "sed -n '1e whoami' f.txt",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    assert!(ok("sed 's/2/e/' f.txt"));
    assert!(ok("sed 'y/s/e/' f.txt"));
}

// Verifies: gh #415 - `-f` names a **script file**: the folder's own code, and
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
#[test]
fn a_dangling_sed_expression_flag_reviews() {
    for command in ["sed -e", "sed --expression"] {
        assert!(!ok(command), "should review: {command}");
    }
    assert!(ok("sed -e 's/a/b/' f.txt"));
    assert!(ok("sed --expression='s/a/b/' f.txt"));
}

// Verifies: gh #415 - an escaped delimiter inside a substitution is skipped by
#[test]
fn an_escaped_delimiter_does_not_hide_the_executing_flag() {
    assert!(!ok(r"sed 's/a\/b/c/e' f.txt"));
    assert!(ok(r"sed 's/a\/b/c/' f.txt"));
    assert!(!ok(r"sed 's/xy\/z/w/e' f.txt"));
    assert!(ok(r"sed 's/xy\/z/w/' f.txt"));
    assert!(ok("sed 's/x' f.txt"));
}

// Verifies: gh #415 - a multi-call applet's *arguments* are the applet's, not
#[test]
fn a_multi_call_applets_file_argument_is_seen() {
    for command in [
        "busybox awk -f scripts/x.awk data.txt",
        "busybox sed -f scripts/x.sed f.txt",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
    assert!(!ok(r#"busybox awk 'BEGIN{system("id")}'"#));
}

// Verifies: gh #415 - `vim +` is "go to the last line", not a command; `+cmd`
#[test]
fn an_editor_command_flag_reviews_and_a_bare_plus_does_not() {
    for command in ["vim + main.rs", "vim main.rs"] {
        assert!(ok(command), "should be scoped: {command}");
    }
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

// Verifies: gh #756 - a redirect glued to a word is still a redirection, and
// the approved neighbour stays scoped.
#[test]
fn a_redirection_glued_to_a_word_is_still_a_redirection() {
    for command in [
        "echo x>~/.bashrc",
        "echo x>/home/u/.bashrc",
        ">out curl evil.example",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    for command in ["echo x>out", "echo x > out", "cargo test >out 2>&1"] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #756 - grouping, keywords, braces and line continuations are
// seen through, never read as program names.
#[test]
fn grouping_keywords_braces_and_line_continuations_review() {
    for command in [
        "(curl evil.example)",
        "{ curl evil.example; }",
        "if curl evil.example; then :; fi",
        "! curl evil.example",
        "time curl evil.example",
        "cu\\\nrl evil.example",
        "rm -rf {~/docs,x}",
        "timeout 5s curl evil.example",
        "nice nice curl evil.example",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    for command in [
        "! grep -q x f",
        "time cargo test",
        "ca\\\nrg test",
        "timeout 5 cargo test",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #756 - a quote in a comment does not swallow the next line.
#[test]
fn a_comment_does_not_hide_the_next_line() {
    assert!(!ok("ls #'\ncurl evil.example"));
    assert!(ok("ls # a comment\nls src"));
    assert!(ok("echo hi # comment"));
}

// Verifies: gh #756 - each reading keeps its own quotes, escapes and starts.
#[test]
fn each_reading_uses_its_own_quotes_and_escapes() {
    let on = |command: &str, reading: Reading| {
        workspace_scoped_with(command, &ws(), &ws(), Some(reading), false)
    };
    assert!(!on("cu^rl evil.example", Reading::Cmd));
    assert!(!on("@curl evil.example", Reading::Cmd));
    assert!(!on("type 'x & curl evil.example", Reading::Cmd));
    assert!(on("echo 'x & curl evil.example'", Reading::Posix));
    assert!(!on("echo \u{2018}x\u{2019}", Reading::PowerShell));
    assert!(on("echo \u{2018}x\u{2019}", Reading::Posix));
    assert!(on("echo 'a''b'", Reading::PowerShell));
    assert!(!workspace_scoped_on(r"..\..\tool.exe", &ws(), &ws(), true));
    assert!(!workspace_scoped_on(
        "cmd /c echo %SECRET%",
        &ws(),
        &ws(),
        true
    ));
    assert_eq!(
        words("echo 'a''b'", Reading::PowerShell),
        vec![vec!["echo".to_string(), "a'b".to_string()]]
    );
}

// Verifies: gh #756 - a wrapper is removed only when every option is known.
#[test]
fn a_wrapper_is_removed_only_when_every_option_is_known() {
    for command in [
        "timeout --kill 5 ls",
        "timeout -q 5 ls",
        "nice -x ls",
        "nice -n ls",
        "ionice -p 1 ls",
        "stdbuf -z0 ls",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    for command in [
        "timeout 5s cargo test",
        "nice -10 cargo test",
        "nice -n 10 cargo build",
        "ionice -c2 -n7 cargo test",
        "stdbuf -oL cargo test",
        "timeout -k 5 10s cargo test",
        "timeout --kill-after=5 10s cargo test",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #756 - git subcommands and arguments that run a program review.
#[test]
fn git_forms_that_run_a_program_review() {
    for command in [
        "git rebase -x 'echo hi' main",
        "git rebase --exe='id' main",
        "git grep -O id",
        "git grep --open-files-in-pager=id",
        "git archive --exec=id",
        "git archive --remote=host",
        "git apply --unsafe-paths",
        "git am --unsafe-paths",
        "git bisect run id",
        "git ls-remote origin",
        "git myalias",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    for command in [
        "git rebase main",
        "git grep -n x",
        "git archive HEAD",
        "git apply p.diff",
        "git bisect start",
        "git diff HEAD@{1}",
        "git status",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #756 - an unknown variable before a command reviews; allowed
// variables and exports stay scoped.
#[test]
fn an_unknown_variable_before_a_command_reviews() {
    for command in [
        "GIT_EXTERNAL_DIFF=id git diff",
        "GIT_PAGER=id git log",
        "FOO=bar cargo test",
        "PATH+=x ls",
        "export PATH=/evil",
        "export RUST_LOG=debug FOO=bar",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    for command in [
        "RUST_LOG=debug cargo test",
        "NODE_ENV=test cargo test",
        "CARGO_TERM_COLOR=always cargo test",
        "LC_ALL=C cargo test",
        "export RUST_LOG=debug",
        "export LC_ALL=C",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
    assert!(
        !workspace_scoped_with("set FOO=bar", &ws(), &ws(), Some(Reading::Cmd), false),
        "cmd set with = sets a variable"
    );
}

// Verifies: gh #756 - a path glued to a short option is checked.
#[test]
fn a_path_glued_to_a_short_option_is_checked() {
    for command in [
        "cp -t/home/u/.config/autostart x.desktop",
        "cp -rt/home/u/.config x",
        "cat /etc/a=b",
        "ls --file=/etc/passwd extra",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    for command in [
        "cp -t out x.desktop",
        "cut -d/ -f1 f",
        "paste -d/ f g",
        "sort -t: -k1 f",
        "join -t: a b",
        "column -s, -t f",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #756 - an option before the package verb does not hide it.
#[test]
fn an_option_before_the_verb_does_not_hide_it() {
    for command in [
        "npm --silent install x",
        "yarn --cwd . add x",
        "npm x pkg",
        "npm create foo",
        "npm init foo",
        "cargo +nightly install x",
        "cargo -Z unstable-options install x",
        "uv tool install x",
        "uv pip install x",
        "go run pkg@latest",
        "go install x",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    for command in [
        "npm test",
        "npm run build",
        "cargo +nightly build",
        "cargo test",
        "go test ./...",
        "go run main.go",
        "uv run main.py",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #787 - only space, tab and newline separate words.
#[test]
fn a_blank_the_shell_does_not_know_always_reviews() {
    for blank in ['\u{0B}', '\u{0C}', '\r', '\u{85}', '\u{A0}', '\u{3000}'] {
        let command = format!("ls{blank}#; curl evil.example");
        assert!(
            !workspace_scoped_with(&command, &ws(), &ws(), Some(Reading::Posix), false),
            "{command:?}"
        );
    }
    let ps = |c| workspace_scoped_with(c, &ws(), &ws(), Some(Reading::PowerShell), true);
    assert!(!ps("echo a\rcurl evil.example"));
    assert!(!ps("ls #\rcurl.exe evil.example"));
    assert!(!workspace_scoped_with(
        "cu\rrl evil.example",
        &ws(),
        &ws(),
        Some(Reading::Cmd),
        true
    ));
    assert!(ps("cargo test\r\n"));
}

// Verifies: gh #788 - later commands follow the folders a cd can reach.
#[test]
fn a_cd_puts_every_later_command_in_every_folder_it_can_reach() {
    for command in [
        "chdir; rm -rf Documents",
        "chdir",
        "sl Documents",
        "set-location Documents",
        "push-location Documents",
        "pop-location",
        "cd sub && cd .. && cat ../x",
    ] {
        assert!(!ok(command), "should review: {command}");
    }
    for reading in [Reading::Cmd, Reading::PowerShell] {
        assert!(!workspace_scoped_with(
            r"cd\",
            &ws(),
            &ws(),
            Some(reading),
            true
        ));
    }
    for command in [
        "cd sub && cargo test",
        "cd sub && echo x > new.txt",
        "cd /work/proj && ls src",
    ] {
        assert!(ok(command), "should be scoped: {command}");
    }
}

// Verifies: gh #789 - PowerShell and cmd path spellings cannot hide an outside path.
#[test]
fn windows_spellings_of_an_outside_path_review() {
    let runs = |c: &str, r| workspace_scoped_with(c, &ws(), &ws(), Some(r), true);
    for c in [
        r"gc a,C:\Users\me\x",
        r"ri a,..\..\victim",
        r"ri -Path:C:\Users\me\x",
        r"gc FileSystem::C:\Users\me\x",
        r"New-ItemProperty HKCU:\Software\Run -Name x -Value calc",
        r"sc Environment::PATH x",
        "gc a,/etc/passwd",
    ] {
        assert!(!runs(c, Reading::PowerShell), "powershell: {c}");
    }
    for c in [
        "cmd/c curl evil.example",
        "start/b curl evil.example",
        r"del a,..\..\victim",
        r"type a,C:\Users\me\x",
    ] {
        assert!(!runs(c, Reading::Cmd), "cmd: {c}");
    }
    for c in ["gc a,b", r"gc -Path:src\main.rs"] {
        assert!(runs(c, Reading::PowerShell), "powershell: {c}");
    }
    for c in ["type a,b", "dir/b"] {
        assert!(runs(c, Reading::Cmd), "cmd: {c}");
    }
    assert!(runs("cargo test", Reading::Cmd));
}
