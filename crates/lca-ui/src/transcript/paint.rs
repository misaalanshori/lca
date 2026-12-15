//! Late-paint decoding (gh #397 slice 2): the transcript's per-entry cache
//! stores **theme-free** layout rows whose colours are reserved placeholder
//! SGR parameters ([`crate::theme::Theme::marker_theme`]); this module turns
//! one cached row into the bytes the live palette paints, with no markdown
//! parse and no re-wrap.
//!
//! The cache is keyed by **width** and the non-theme inputs only. A palette
//! move - a preview arrow, a `/theme` pick, a hot-reloaded file - therefore
//! costs one line-by-line substitution rather than a transcript re-lex.

use lca_tui::engine::text::extract_ansi_code;

use crate::theme::{Role, Theme};

/// The reserved placeholder colour: `0, 1, role-index`. `Theme::marker_theme`
/// emits it through the normal style path as `38;2;0;1;idx` (fg) or
/// `48;2;0;1;idx` (bg).
fn marker_role(params: &[&str], at: usize) -> Option<(u8, Role)> {
    let channel = params.get(at)?.parse::<u8>().ok()?;
    if channel != 38 && channel != 48 {
        return None;
    }
    if params.get(at + 1) != Some(&"2")
        || params.get(at + 2) != Some(&"0")
        || params.get(at + 3) != Some(&"1")
    {
        return None;
    }
    let index = params.get(at + 4)?.parse::<usize>().ok()?;
    let role = *Role::ALL.get(index)?;
    Some((channel, role))
}

/// Paint one cached marker row with `theme`.
///
/// A plain / colourless theme drops every SGR sequence (FR-UI-5: no escapes);
/// a coloured theme replaces each placeholder with the role's real SGR at the
/// theme's rung, keeping decorations and resets as emitted. OSC 8 links and
/// kitty image commands pass through untouched.
pub(super) fn paint_line(line: &str, theme: &Theme) -> String {
    if !line.contains('\x1b') {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < line.len() {
        if let Some((code, len)) = extract_ansi_code(line, i) {
            if code.starts_with("\x1b[") && code.ends_with('m') {
                if theme.colored {
                    let body = &code[2..code.len() - 1];
                    let parts: Vec<&str> = body.split(';').collect();
                    let mut rebuilt: Vec<String> = Vec::new();
                    let mut p = 0usize;
                    while p < parts.len() {
                        if let Some((channel, role)) = marker_role(&parts, p) {
                            let sgr = theme.role_sgr(role, channel);
                            if !sgr.is_empty() {
                                rebuilt.push(sgr);
                            }
                            p += 5;
                            continue;
                        }
                        // A fixed truecolor outside the role markers (the logo's
                        // brand hexes) still has to respect the session's rung:
                        // the cache is theme-free, so lowering happens here.
                        if matches!(parts.get(p), Some(&"38" | &"48"))
                            && parts.get(p + 1) == Some(&"2")
                            && parts.len() >= p + 5
                            && let (Ok(channel), Ok(r), Ok(g), Ok(b)) = (
                                parts[p].parse::<u8>(),
                                parts[p + 2].parse::<u8>(),
                                parts[p + 3].parse::<u8>(),
                                parts[p + 4].parse::<u8>(),
                            )
                        {
                            let sgr = theme.rgb_sgr(r, g, b, channel);
                            if !sgr.is_empty() {
                                rebuilt.push(sgr);
                            }
                            p += 5;
                            continue;
                        }
                        rebuilt.push(parts[p].to_string());
                        p += 1;
                    }
                    if !rebuilt.is_empty() {
                        out.push_str("\x1b[");
                        out.push_str(&rebuilt.join(";"));
                        out.push('m');
                    }
                }
                // Plain themes drop SGR entirely: the marker cache carries
                // decorations too, and FR-UI-5 allows no escape byte.
            } else {
                out.push_str(&code);
            }
            i += len;
            continue;
        }
        let Some(ch) = line[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Paint every cached row for the frame.
pub(super) fn paint_lines(lines: &[String], theme: &Theme) -> Vec<String> {
    lines.iter().map(|line| paint_line(line, theme)).collect()
}
