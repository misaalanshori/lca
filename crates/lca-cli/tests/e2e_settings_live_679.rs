//! Gh #679 on a real terminal: every `/settings` display tunable updates the
//! live config cell and takes effect on the next tick/frame, while the row and
//! the persisted file agree.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
const HEADER: &str = "key = value [source]";

#[cfg(unix)]
fn sse_markdown(text: &str) -> String {
    let chunk = serde_json::json!({"choices":[{"delta":{"content": text}}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

#[cfg(unix)]
fn row_line(pane: &str, label: &str) -> String {
    pane.lines()
        .find(|line| line.contains(&format!("> {label} = ")))
        .unwrap_or_else(|| panic!("no selected row `> {label} =` in pane:\n{pane}"))
        .to_string()
}

/// `(display value, source)` of the selected row for `label`.
#[cfg(unix)]
fn row_parts(pane: &str, label: &str) -> (String, String) {
    let line = row_line(pane, label);
    let after = line
        .split_once(&format!("> {label} = "))
        .expect("row marker")
        .1;
    let (value, rest) = after
        .split_once(" [")
        .unwrap_or_else(|| panic!("row has no source: {line}"));
    let source = rest.split(']').next().unwrap_or("").to_string();
    (value.trim().to_string(), source)
}

#[cfg(unix)]
fn open_setting(session: &Tmux, query: &str, label: &str) -> String {
    session.send(&["/settings", "Enter"]);
    session.wait_for(HEADER, std::time::Duration::from_secs(20));
    session.send_literal(query);
    session.wait_for(&format!("> {label} = "), std::time::Duration::from_secs(20))
}

#[cfg(unix)]
fn close_setting(session: &Tmux) {
    // One ESC clears the search query; a second closes the picker. Separate
    // sends with a paint between so they cannot coalesce into an ESC chord.
    session.send(&["Escape"]);
    session.wait_for_gone("search: ", std::time::Duration::from_secs(15));
    session.send(&["Escape"]);
    session.wait_for_gone(HEADER, std::time::Duration::from_secs(15));
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
}

#[cfg(unix)]
fn config_leaf(path: &std::path::Path, key: &str) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let value: toml::Value = match text.parse() {
        Ok(value) => value,
        Err(err) => panic!("config TOML parse after {key}: {err}\n{text}"),
    };
    let mut current = &value;
    for part in key.split('.') {
        current = current
            .get(part)
            .unwrap_or_else(|| panic!("config lacks {key} ({part}):\n{text}"));
    }
    match current {
        toml::Value::String(value) => value.clone(),
        toml::Value::Integer(value) => value.to_string(),
        toml::Value::Boolean(value) => value.to_string(),
        other => panic!("unexpected TOML leaf for {key}: {other:?}"),
    }
}

#[cfg(unix)]
fn wait_row_user_file(session: &Tmux, label: &str, expected_display: &str) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let pane = session.capture();
        if let Some(line) = pane
            .lines()
            .find(|line| line.contains(&format!("> {label} = ")) && line.contains(" ["))
        {
            let (value, source) = row_parts(&pane, label);
            if value == expected_display && source.contains("user file") {
                return pane;
            }
            let _ = line;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "row `{label}` never showed `{expected_display}` [user file]:\n{pane}"
        );
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}

#[cfg(unix)]
fn display_to_raw(display: &str) -> String {
    match display {
        "on" => "true".to_string(),
        "off" => "false".to_string(),
        other => other.to_string(),
    }
}

/// Cycle one `/settings` row with Enter, then close the picker and return the
/// value display the row now shows.
#[cfg(unix)]
fn cycle_setting(
    session: &Tmux,
    config: &std::path::Path,
    query: &str,
    label: &str,
    key: &str,
) -> String {
    let pane = open_setting(session, query, label);
    let (before, _) = row_parts(&pane, label);
    session.send(&["Enter"]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let (after, source) = loop {
        let pane = session.capture();
        if let Some(line) = pane
            .lines()
            .find(|line| line.contains(&format!("> {label} = ")))
        {
            let (value, source) = row_parts(&pane, label);
            if source.contains("user file") && value != before {
                break (value, source);
            }
            let _ = line;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "cycling `{label}` did not change the row to a user-file value:\n{pane}"
        );
        std::thread::sleep(std::time::Duration::from_millis(120));
    };
    let _ = source;
    let expected_raw = display_to_raw(&after);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let leaf = config_leaf(config, key);
        if leaf == expected_raw {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{key} file has `{leaf}`, row shows `{after}` (expected `{expected_raw}`)"
        );
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    close_setting(session);
    after
}

/// Edit one free-text `/settings` row: replace the current buffer and commit.
#[cfg(unix)]
fn edit_setting(
    session: &Tmux,
    config: &std::path::Path,
    query: &str,
    label: &str,
    key: &str,
    new_value: &str,
) {
    let pane = open_setting(session, query, label);
    let (before, _) = row_parts(&pane, label);
    session.send(&["Enter"]);
    session.wait_until_painted(std::time::Duration::from_secs(10));
    let count = before.chars().count();
    if count > 0 {
        let keys = vec!["BSpace"; count];
        session.send(&keys);
        session.wait_until_painted(std::time::Duration::from_secs(10));
    }
    session.send_literal(new_value);
    session.wait_until_painted(std::time::Duration::from_secs(10));
    session.send(&["Enter"]);
    wait_row_user_file(session, label, new_value);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if config_leaf(config, key) == new_value {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{key} file has `{}`, expected `{new_value}`",
            config_leaf(config, key)
        );
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    close_setting(session);
}

#[cfg(unix)]
fn popup_row_count(pane: &str) -> usize {
    pane.lines()
        .filter(|line| line.starts_with("▸ /") || line.starts_with("  /"))
        .count()
}

#[cfg(unix)]
fn start_raw_capture(session: &Tmux, path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
    let cmd = format!("cat >> '{}'", path.display());
    let out = Tmux::tmux(&["pipe-pane", "-t", &session.name, &cmd]);
    assert!(
        out.status.success(),
        "tmux pipe-pane: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(unix)]
fn stop_raw_capture(session: &Tmux) {
    let out = Tmux::tmux(&["pipe-pane", "-t", &session.name]);
    assert!(
        out.status.success(),
        "tmux pipe-pane close: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// Verifies: gh #679 - all display tunables applied through `/settings` reach
// the live config cell without `/reload`; the picker row, persisted file and
// live terminal behaviour agree for each key.
#[cfg(unix)]
#[test]
fn every_display_tunable_takes_effect_live_without_a_reload() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_markdown(
            "SETTINGS-MARKDOWN\n\n```rust\nlet x = 1;\n```\n\n```mermaid\nflowchart TD\n  A[One] --> B[Two]\n```\n",
        )),
        Reply::SseAfter(2500, sse_text("slow done")),
    ]));
    let sandbox = sandbox("settings-live-679");
    sandbox.approve_loopback_net(serde_json::json!({}));
    let config = sandbox.state_dir().join("config.toml");
    // Start mermaid off so the live toggle moves to a visible render mode, and
    // output_pad at 0 so the forward cycle moves to 1 instead of the numeric
    // `default` stop.
    std::fs::write(&config, "markdown.mermaid = \"off\"\nui.output_pad = 0\n")
        .expect("seed config");

    let session = Tmux::new("gh679-live");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    // Seed a transcript with a code block and a mermaid block for visual checks.
    session.send(&["show markdown", "Enter"]);
    session.wait_for("SETTINGS-MARKDOWN", std::time::Duration::from_secs(30));
    session.wait_settled_for("SETTINGS-MARKDOWN", std::time::Duration::from_secs(20));
    let initial = session.capture();
    assert!(
        initial.contains("LCA can explain"),
        "the full startup header is visible before quiet startup:\n{initial}"
    );
    let code_before = initial
        .lines()
        .find(|line| line.contains("let x = 1;"))
        .expect("code block line on screen")
        .to_string();
    assert!(
        code_before.contains('│'),
        "the default full code border has side pipes: {code_before:?}"
    );
    let markdown_before = initial
        .lines()
        .find(|line| line.contains("SETTINGS-MARKDOWN"))
        .expect("assistant marker line")
        .to_string();
    let margin_before = markdown_before.chars().take_while(|c| *c == ' ').count();

    // Baseline composer padding: record the column `padcheck` lands on.
    session.paste_text("padcheck");
    let padded = session.wait_for("padcheck", std::time::Duration::from_secs(15));
    let pad_before = padded
        .lines()
        .find(|line| line.contains("padcheck"))
        .map(|line| line.chars().take_while(|c| *c != 'p').count())
        .expect("composer row with padcheck");
    session.send(&["C-u"]);

    // Baseline autocomplete popup rows at the default max visible.
    session.paste_text("/s");
    let popup_before_pane = session.wait_for("/settings", std::time::Duration::from_secs(20));
    let popup_before = popup_row_count(&popup_before_pane);
    assert!(
        popup_before >= 4,
        "the /s popup has several rows: {popup_before}"
    );
    session.send(&["C-u"]);

    // 1. Output margin 0 -> 1 re-renders the existing assistant row with a
    // leading margin on the next tick.
    cycle_setting(
        &session,
        &config,
        "Output margin",
        "Output margin",
        "ui.output_pad",
    );
    let pane = session.capture();
    let markdown_after = pane
        .lines()
        .find(|line| line.contains("SETTINGS-MARKDOWN"))
        .expect("assistant marker line")
        .to_string();
    let margin_after = markdown_after.chars().take_while(|c| *c == ' ').count();
    assert_eq!(
        margin_after,
        margin_before + 1,
        "output_pad=1 added the assistant row margin live:\nbefore={markdown_before:?}\nafter={markdown_after:?}"
    );

    // 2. Code border full -> horizontal removes the side pipes live.
    cycle_setting(
        &session,
        &config,
        "Code border",
        "Code border",
        "markdown.codeblock_border",
    );
    let pane = session.capture();
    let code_after = pane
        .lines()
        .find(|line| line.contains("let x = 1;"))
        .expect("code block line after border cycle")
        .to_string();
    assert!(
        !code_after.contains('│'),
        "horizontal code border dropped the side pipes live: {code_after:?}"
    );

    // 3. Mermaid off -> final repaints the diagram live.
    let mermaid_before = session.capture();
    cycle_setting(&session, &config, "Mermaid", "Mermaid", "markdown.mermaid");
    let mermaid_after = session.capture();
    assert_ne!(
        mermaid_before, mermaid_after,
        "mermaid mode change repainted the transcript live"
    );

    // 4. Quiet startup hides the startup header on the next tick.
    cycle_setting(
        &session,
        &config,
        "Quiet startup",
        "Quiet startup",
        "ui.quiet_startup",
    );
    let pane = session.capture();
    assert!(
        !pane.contains("LCA can explain"),
        "quiet startup hid the startup header live:\n{pane}"
    );

    // 5. Editor padding 0 -> 1 shifts the typed draft one column right.
    edit_setting(
        &session,
        &config,
        "Editor padding",
        "Editor padding",
        "ui.editor_padding_x",
        "1",
    );
    session.paste_text("padcheck");
    let padded_after = session.wait_for("padcheck", std::time::Duration::from_secs(15));
    let pad_after = padded_after
        .lines()
        .find(|line| line.contains("padcheck"))
        .map(|line| line.chars().take_while(|c| *c != 'p').count())
        .expect("composer row with padcheck");
    assert_eq!(
        pad_after,
        pad_before + 1,
        "editor_padding_x=1 shifted the composer padding live"
    );
    session.send(&["C-u"]);

    // 6. Completion rows 5 -> 3 shrinks the live popup window.
    edit_setting(
        &session,
        &config,
        "Completion rows",
        "Completion rows",
        "ui.autocomplete_max_visible",
        "3",
    );
    session.paste_text("/s");
    let popup_after_pane = session.wait_for("/settings", std::time::Duration::from_secs(20));
    let popup_after = popup_row_count(&popup_after_pane);
    assert!(
        popup_after < popup_before && popup_after <= 4,
        "autocomplete_max_visible=3 limited the live popup (was {popup_before}, now {popup_after}):\n{popup_after_pane}"
    );
    session.send(&["C-u"]);

    // 7. Spinner frames -> a single visible glyph, used live by separator and title.
    edit_setting(
        &session,
        &config,
        "Spinner frames",
        "Spinner frames",
        "ui.spinner_frames",
        "X",
    );

    // 8-12. Boolean display/terminal toggles.
    cycle_setting(
        &session,
        &config,
        "Show images",
        "Show images",
        "terminal.show_images",
    );
    cycle_setting(
        &session,
        &config,
        "Progress bar",
        "Progress bar",
        "terminal.show_progress",
    );
    cycle_setting(
        &session,
        &config,
        "Title spinner",
        "Title spinner",
        "terminal.title_spinner",
    );
    cycle_setting(
        &session,
        &config,
        "Notify when done",
        "Notify when done",
        "terminal.notify_on_complete",
    );
    cycle_setting(
        &session,
        &config,
        "Show hardware cursor",
        "Show hardware cursor",
        "ui.show_hardware_cursor",
    );
    cycle_setting(
        &session,
        &config,
        "Clear on shrink",
        "Clear on shrink",
        "terminal.clear_on_shrink",
    );

    // The live effects of the ambient/terminal settings on a real turn.
    let raw = sandbox.root.join("gh679-raw.log");
    start_raw_capture(&session, &raw);
    session.send(&["slow turn", "Enter"]);
    session.wait_for("X", std::time::Duration::from_secs(20));
    session.wait_for("slow done", std::time::Duration::from_secs(30));
    session.wait_settled_for("slow done", std::time::Duration::from_secs(20));
    stop_raw_capture(&session);
    let raw = std::fs::read(&raw)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    assert!(
        raw.contains("X lca — ") && raw.contains("working…"),
        "title_spinner + spinner_frames produced the working title live:\n{raw:?}"
    );
    assert!(
        raw.contains("notify;lca;Turn finished"),
        "notify_on_complete emitted the completion notification live:\n{raw:?}"
    );
    assert!(
        !raw.contains("\x1b]9;4;3"),
        "show_progress=false silenced OSC 9;4 progress live:\n{raw:?}"
    );
    assert!(
        raw.contains("\x1b[?25h"),
        "show_hardware_cursor=true asked the terminal to show its cursor live"
    );
    let cursor_flag = Tmux::tmux(&[
        "display-message",
        "-p",
        "-t",
        &session.name,
        "#{cursor_flag}",
    ]);
    assert_eq!(
        String::from_utf8_lossy(&cursor_flag.stdout).trim(),
        "1",
        "tmux reports the hardware cursor visible"
    );
}
