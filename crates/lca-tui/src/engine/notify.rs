//! Desktop completion notifications over the terminal's own OSC channels
//! (gh #369): zero dependencies, no child process, and readable over SSH.
//!
//! Selection follows pi's `notify.ts` examples: OSC 99 under Kitty, OSC 9
//! under iTerm2, and OSC 777 otherwise. Under tmux the sequence is wrapped in
//! tmux's DCS passthrough envelope with every ESC doubled, so the outer
//! multiplexer forwards it instead of swallowing it.
//!
//! The caller owns the privacy law (`docs/terminal-setup.md`): these bytes
//! carry only the caller's title and body, and LCA passes only a fixed outcome
//! line and the short session id there - never prompt, output, or file text.

/// Format one completion notification for the terminal described by `env`.
///
/// `env` is injected rather than read from the process so tests can pin every
/// protocol without mutating the environment (the house rule for
/// `program_status_mode` and the hyperlink ladder). Control characters in
/// `title`/`body` become spaces so a value can never break out of its OSC.
#[must_use]
pub fn format_notification(
    env: impl Fn(&str) -> Option<String>,
    title: &str,
    body: &str,
) -> String {
    let clean = |text: &str| -> String {
        text.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    };
    let title = clean(title);
    let body = clean(body);
    let sequence = if env("KITTY_WINDOW_ID").is_some() {
        // Kitty OSC 99: the title is the first part, the body the second.
        format!("\x1b]99;i=1:d=0;{title}\x1b\\\x1b]99;i=1:p=body;{body}\x1b\\")
    } else if env("TERM_PROGRAM").as_deref() == Some("iTerm.app") {
        // iTerm2 OSC 9: one string, `title: body`.
        format!("\x1b]9;{title}: {body}\x07")
    } else {
        // OSC 777 (Ghostty, WezTerm, rxvt-unicode): `notify;title;body`.
        format!("\x1b]777;notify;{title};{body}\x07")
    };
    if env("TMUX").is_some_and(|value| !value.is_empty()) {
        tmux_passthrough(&sequence)
    } else {
        sequence
    }
}

/// Wrap a sequence in tmux's DCS passthrough envelope (`ESC Ptmux; ... ESC \`),
/// doubling every ESC inside so tmux unwraps it back to the original bytes.
#[must_use]
pub fn tmux_passthrough(sequence: &str) -> String {
    format!("\x1bPtmux;{}\x1b\\", sequence.replace('\x1b', "\x1b\x1b"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    // Verifies: gh #369 - the terminal-specific OSC selection, raw bytes.
    #[test]
    fn a_completion_notification_picks_osc_by_terminal() {
        assert_eq!(
            format_notification(env_of(&[]), "lca", "turn finished — session abc"),
            "\x1b]777;notify;lca;turn finished — session abc\x07",
            "unknown terminals get OSC 777"
        );
        assert_eq!(
            format_notification(env_of(&[("KITTY_WINDOW_ID", "1")]), "lca", "turn finished"),
            concat!(
                "\x1b]99;i=1:d=0;lca\x1b\\",
                "\x1b]99;i=1:p=body;turn finished\x1b\\"
            ),
            "Kitty gets the two-part OSC 99"
        );
        assert_eq!(
            format_notification(
                env_of(&[("TERM_PROGRAM", "iTerm.app")]),
                "lca",
                "turn finished"
            ),
            "\x1b]9;lca: turn finished\x07",
            "iTerm2 gets OSC 9"
        );
    }

    // Verifies: gh #369 - tmux receives the DCS passthrough envelope with
    // every ESC doubled, so the multiplexer forwards the inner OSC instead
    // of swallowing it.
    #[test]
    fn a_notification_under_tmux_is_dcs_wrapped_with_doubled_escapes() {
        let inner = "\x1b]777;notify;lca;done\x07";
        let wrapped = format_notification(
            env_of(&[("TMUX", "/tmp/tmux-1000/default,1,0")]),
            "lca",
            "done",
        );
        assert_eq!(
            wrapped,
            format!("\x1bPtmux;{}\x1b\\", "\x1b\x1b]777;notify;lca;done\x07"),
            "the outer OSC has doubled ESC bytes inside the DCS wrapper"
        );
        assert_eq!(
            tmux_passthrough(inner),
            "\x1bPtmux;\x1b\x1b]777;notify;lca;done\x07\x1b\\"
        );
        // Kitty inside tmux wraps both OSC 99 parts under one envelope.
        let kitty = format_notification(
            env_of(&[
                ("KITTY_WINDOW_ID", "1"),
                ("TMUX", "/tmp/tmux-1000/default,1,0"),
            ]),
            "lca",
            "done",
        );
        assert!(kitty.starts_with("\x1bPtmux;\x1b\x1b]99;i=1:d=0;lca\x1b\x1b\\"));
        assert!(kitty.ends_with("\x1b\\"));
    }
}
