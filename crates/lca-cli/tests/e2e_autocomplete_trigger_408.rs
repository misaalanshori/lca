//! Gh #408 on a real terminal (tmux): the installed conformance guest's
//! `autocomplete-trigger` world owns `#` (replacing the built-in `#` issues
//! provider) and `issue:`, answers async rows inline in the one popup with its
//! origin tag, follows the commit/dismiss choreography, shows one dim
//! unavailable row for a guest refusal and an over-cap answer, and leaves `/`
//! and `@` completion untouched.
//!
//! The chain is the shipped one: installed WASM guest -> the CLI's registry
//! adapter -> `TriggerChain` -> `Editor` popup -> the real tmux pane.
//!
//! Verifies: gh #408 acceptance criteria 1–3, NFR-25.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

// Verifies: gh #408 - an extension-declared trigger opens the popup on a real
// pane with its origin tag, re-queries as the token changes, commits on Tab
// without a trailing space, and shows the guest's refusal / the host cap row
// and Escape dismissal. `/` and `@` keep their own completion.
#[cfg(unix)]
#[test]
fn an_extension_trigger_renders_inline_with_origin_tag_and_survives_real_typing() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("unused"))]));
    let sandbox = sandbox("tui-autocomplete-trigger-408");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component(
        "conformance",
        include_str!("../../../extensions/conformance/extension.toml"),
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm"),
    );
    let project = sandbox.root.join("project");
    std::fs::create_dir_all(project.join("src")).expect("mkdir src");
    std::fs::write(project.join("src/main.rs"), "fn main() {}\n").expect("write");

    let session = Tmux::new("autocomplete-trigger-408");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(60),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));

    // 1. `#` opens the guest's rows with its origin tag (the fixture's pool,
    //    not the built-in issues provider, which would be an unavailable row
    //    because `gh` is absent here).
    session.paste_text("#");
    let pane = session.wait_for("conformance one", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("conformance twelve") && pane.contains("[extension: conformance]"),
        "the extension's rows render inline with the origin tag:\n{pane}"
    );
    assert!(
        !pane.contains("install the GitHub CLI"),
        "the guest trigger replaced the built-in # provider:\n{pane}"
    );

    // 2. Typing the token narrows the rows from the same extension query.
    session.paste_text("1");
    let pane = session.wait_for("draft: #1", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("conformance twelve") && !pane.contains("conformance ninety-nine"),
        "the token reached the guest query:\n{pane}"
    );

    // 3. Tab commits the selected row (`#1`) with no trailing space and closes
    //    the popup; the composer keeps the inserted value.
    session.send(&["Tab"]);
    let pane = session.wait_until_painted(std::time::Duration::from_secs(10));
    assert!(
        !pane.contains("conformance one") && !pane.contains("conformance twelve"),
        "Tab closed the popup:\n{pane}"
    );
    assert!(
        pane.contains("#1"),
        "the accepted value is in the composer:\n{pane}"
    );
    session.send(&["C-u"]);

    // 4. A namespaced word trigger (`issue:`) matches its whole prefix.
    session.paste_text("issue:");
    let pane = session.wait_for("conformance open issue", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("issue:open") && pane.contains("[extension: conformance]"),
        "the word-shaped prefix owns its token:\n{pane}"
    );
    session.send(&["Escape"]);
    let pane = session.wait_until_painted(std::time::Duration::from_secs(10));
    assert!(
        !pane.contains("conformance open issue"),
        "Escape dismisses the popup:\n{pane}"
    );
    assert!(
        pane.contains("issue:"),
        "Escape did not edit the buffer:\n{pane}"
    );
    session.send(&["C-u"]);

    // 5. A guest refusal is one unavailable row naming the reason.
    session.paste_text("#fail");
    session.wait_for("draft: #fail", std::time::Duration::from_secs(30));
    let pane = session.wait_for("(unavailable)", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("refused this token"),
        "the guest's refusal reason is the row's description:\n{pane}"
    );
    session.send(&["C-u"]);

    // 6. An answer over the host cap is refused by name, never painted whole.
    session.paste_text("#oversize");
    session.wait_for("draft: #oversize", std::time::Duration::from_secs(30));
    let pane = session.wait_for("host cap is 20", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("(unavailable)") && pane.contains("21 rows"),
        "the over-cap row names the count and the cap:\n{pane}"
    );
    assert!(
        !pane.contains("#19"),
        "an oversized answer is not painted:\n{pane}"
    );
    session.send(&["C-u"]);

    // 7. `/` commands and `@` paths still work under the extension trigger.
    session.paste_text("/mo");
    let pane = session.wait_for("/model", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("/model"),
        "slash completion still opens:\n{pane}"
    );
    session.send(&["Escape"]);
    session.send(&["C-u"]);
    session.paste_text("Check @src/m");
    let pane = session.wait_for("main.rs", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("main.rs"),
        "attachment completion still opens:\n{pane}"
    );
    session.send(&["C-u"]);

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
