//! Raw terminal input → key identity, ported from pi's
//! `packages/tui/src/keys.ts` (`pi-tui-re/src_re/tui-engine/keys.md`).
//!
//! Three input dialects (Kitty CSI-u, xterm modifyOtherKeys, legacy
//! sequences) normalize into one string `KeyId` vocabulary. pi parses raw
//! bytes; so do we, rather than leaning on `crossterm`'s less complete
//! parser (the brief is explicit about this).
//!
//! Attribution: the dialect tables and the baseLayoutKey policy are pi's
//! (MIT); the raw parse ancestry is sst/opentui's `parse.keypress.ts` (MIT).

mod kitty;
mod legacy;
pub use kitty::EventType;
use kitty::*;
use legacy::*;

use std::sync::atomic::{AtomicBool, Ordering};

/// The Kitty keyboard protocol state a key match should assume (gh #323).
///
/// **The flag describes one terminal**, so it belongs to that terminal's
/// [`KeybindingsManager`] rather than to the process. It used to be a single
/// `AtomicBool` static, which had two consequences that looked unrelated and were
/// the same bug: two terminals in one process could not disagree (whichever
/// negotiated last won, and `\x1b\r` would mean `shift+enter` in a pane that had
/// never enabled Kitty), and every test that set it raced every other test that
/// set it, so the suite's result depended on scheduling.
///
/// The ambient value here is the **fallback for a match made without an attached
/// terminal** - that is, `matches_key` called directly, which is what the unit rows
/// do. A [`KeybindingsManager`] that has been given a terminal's cell (via
/// `KeybindingsManager::set_kitty_state`) uses that instead, so two managers in one
/// process disagree correctly and concurrently.
///
/// **Deliberately not a `thread_local`.** A thread-local would make the *test* race
/// go away while leaving two terminals in one process broken, because both would
/// read their own thread's copy rather than their own terminal's. The row
/// `two_managers_disagree_about_kitty_simultaneously` is the assertion a
/// thread-local fails, and it is why this is a per-instance cell.
static KITTY_PROTOCOL_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Set the ambient (no-terminal) Kitty keyboard protocol state.
///
/// Test-support and single-terminal callers only; a terminal that wants its own
/// answer hands its cell to `KeybindingsManager::set_kitty_state` instead.
pub fn set_kitty_protocol_active(active: bool) {
    KITTY_PROTOCOL_ACTIVE.store(active, Ordering::SeqCst);
}

/// Query the ambient (no-terminal) Kitty keyboard protocol state.
pub fn is_kitty_protocol_active() -> bool {
    KITTY_PROTOCOL_ACTIVE.load(Ordering::SeqCst)
}

// =============================================================================
// Modifier bits (pi's MODIFIERS + LOCK_MASK)
// =============================================================================

const MOD_SHIFT: u32 = 1;
const MOD_ALT: u32 = 2;
const MOD_CTRL: u32 = 4;
const MOD_SUPER: u32 = 8;
const LOCK_MASK: u32 = 64 + 128; // Caps Lock + Num Lock

const CP_ESCAPE: i64 = 27;
const CP_TAB: i64 = 9;
const CP_ENTER: i64 = 13;
const CP_SPACE: i64 = 32;
const CP_BACKSPACE: i64 = 127;
const CP_KP_ENTER: i64 = 57414;

const ARROW_UP: i64 = -1;
const ARROW_DOWN: i64 = -2;
const ARROW_RIGHT: i64 = -3;
const ARROW_LEFT: i64 = -4;

const FN_DELETE: i64 = -10;
const FN_INSERT: i64 = -11;
const FN_PAGE_UP: i64 = -12;
const FN_PAGE_DOWN: i64 = -13;
const FN_HOME: i64 = -14;
const FN_END: i64 = -15;

/// Kitty keypad codepoints → ASCII/functional equivalents.
fn normalize_kitty_functional_codepoint(cp: i64) -> i64 {
    match cp {
        57399 => 48,
        57400 => 49,
        57401 => 50,
        57402 => 51,
        57403 => 52,
        57404 => 53,
        57405 => 54,
        57406 => 55,
        57407 => 56,
        57408 => 57,
        57409 => 46,
        57410 => 47,
        57411 => 42,
        57412 => 45,
        57413 => 43,
        57415 => 61,
        57416 => 44,
        57417 => ARROW_LEFT,
        57418 => ARROW_RIGHT,
        57419 => ARROW_UP,
        57420 => ARROW_DOWN,
        57421 => FN_PAGE_UP,
        57422 => FN_PAGE_DOWN,
        57423 => FN_HOME,
        57424 => FN_END,
        57425 => FN_INSERT,
        57426 => FN_DELETE,
        other => other,
    }
}

fn normalize_shifted_letter_identity_codepoint(cp: i64, modifier: u32) -> i64 {
    let effective = modifier & !LOCK_MASK;
    if (effective & MOD_SHIFT) != 0 && (65..=90).contains(&cp) {
        return cp + 32;
    }
    cp
}

/// The 30 symbol keys pi treats specially in matching and name formatting.
const SYMBOL_KEYS: &str = "`-=[]\\;',./!@#$%^&*()_+|~{}:<>?";

/// The **shifted** forms a logical candidate may be built from (gh #377).
///
/// pi's `SHIFTED_SYMBOL_KEYS` (`keys.ts:292`), transcribed: `~!@#$%^&*()_+|{}:<>?`.
/// Only these characters become a logical candidate, and the bound is the point -
/// see [`logical_shifted_symbol`].
const SHIFTED_SYMBOL_KEYS: &str = "~!@#$%^&*()_+|{}:<>?";

fn is_known_symbol(cp: i64) -> bool {
    char::from_u32(cp as u32).is_some_and(|c| c.is_ascii() && SYMBOL_KEYS.contains(c))
}

/// The logical candidate for a shifted symbol (gh #377): `(codepoint, modifier)` with
/// the **implicit Shift consumed** and every other modifier preserved, or `None` when
/// there is no such candidate.
///
/// This is pi's `getLogicalShiftedSymbolCandidate` (`keys.ts:372`), and it is the
/// **one** place the shifted-symbol rule lives: `matches_kitty` and
/// `matches_printable_modify_other_keys` both call it, so the two protocols cannot
/// grow two opinions about a shifted symbol - the seam this repo has closed four times
/// in two days.
///
/// **Why the vocabulary is bounded.** Kitty reports `Ctrl+Shift+/` as codepoint `'/'`
/// plus a separate shifted key `'?'`. Comparing the codepoint misses; comparing the
/// shifted key matches. But a candidate built from *any* shifted character would make
/// `shift+a` match a binding on `A` through this path while the physical path also
/// matched, and the two could disagree about modifiers. Letters have their own
/// identity rule ([`normalize_shifted_letter_identity_codepoint`]); only symbols take
/// this route, and only the shifted forms a keyboard can actually produce.
///
/// `codepoint` is the already-functional-normalized shifted key; `modifier` is the
/// event's modifier with lock bits already masked off.
fn logical_shifted_symbol(codepoint: i64, modifier: u32) -> Option<(i64, u32)> {
    if (modifier & MOD_SHIFT) == 0 {
        return None;
    }
    let ch = char::from_u32(codepoint as u32)?;
    if !SHIFTED_SYMBOL_KEYS.contains(ch) {
        return None;
    }
    Some((codepoint, modifier & !MOD_SHIFT))
}

// =============================================================================
// Environment heuristics (transcribed from keys.ts)
// =============================================================================

fn env_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

fn is_windows_terminal_session() -> bool {
    env_set("WT_SESSION")
        && !env_set("SSH_CONNECTION")
        && !env_set("SSH_CLIENT")
        && !env_set("SSH_TTY")
}

/// Whether this terminal cannot report the Shift modifier on Enter, so a bare `\r`
/// is ambiguous between `Enter` and `Shift+Enter` (gh #367).
///
/// The information is gone before LCA sees the bytes: on Apple's Terminal.app,
/// `Shift+Enter` emits a bare `\r`, byte-identical to `Enter`. No byte pattern
/// distinguishes them, which is why the answer is a **policy** rather than a parse.
///
/// The signal is pi's `isAppleTerminalSession` rule — `platform == darwin &&
/// TERM_PROGRAM == Apple_Terminal`, exactly as [`crate::engine::terminal`] already
/// answers it for half-block art (gh #399). Both halves of the pair matter: a Linux
/// box claiming the name is not the terminal pi measured, and a Mac without the
/// variable is not either.
///
/// **Windows is deliberately not in this list.** A console latches `SHIFT_PRESSED`
/// from the `KEY_EVENT` record itself (`engine::sys::shift_was_held_on_enter`), so it
/// can answer the question `\r` cannot — `Enter` keeps submitting there, and
/// `Shift+Enter` is recognised. Named without an intra-doc link because `sys` is a
/// private module, so a link to an item in it is a `private_intra_doc_links` error
/// under `-D warnings`. Assuming Windows were blind broke a pre-existing row
/// (`a_plain_enter_still_submits`) the first time I tried it, which is the
/// no-regression half of this issue made concrete.
///
/// Over SSH the question is not asked: the local keyboard is not the remote client's.
pub fn enter_is_ambiguous() -> bool {
    enter_is_ambiguous_with(is_local_session(), |key| std::env::var(key).ok())
}

/// The rule over injected pieces, so every direction is testable on one machine.
///
/// `LCA_SHIFT_ENTER=1|0` forces the answer, in `LCA_HALF_BLOCKS`'s shape: it is the
/// documented escape hatch for a user on an affected terminal who wants `Enter` to
/// submit, and how a receipt demonstrates the fallback on a machine that is not a Mac.
pub fn enter_is_ambiguous_with(local: bool, env: impl Fn(&str) -> Option<String>) -> bool {
    enter_is_ambiguous_on(cfg!(target_os = "macos"), local, env)
}

/// The rule with the platform injected, so a Linux test can exercise a Mac.
pub fn enter_is_ambiguous_on(
    on_macos: bool,
    local: bool,
    env: impl Fn(&str) -> Option<String>,
) -> bool {
    if !local {
        return false;
    }
    match env("LCA_SHIFT_ENTER").as_deref() {
        Some("0") => return false,
        Some("1") => return true,
        _ => {}
    }
    on_macos && env("TERM_PROGRAM").as_deref() == Some("Apple_Terminal")
}

/// Whether this session is local, so the local keyboard's modifier state would be
/// meaningful (gh #367). Over SSH the client's keyboard is what matters and this
/// process cannot see it.
///
/// `pub(crate)` since gh #375 gap 1: the wheel's accelerate guard asks the same
/// question, and a second SSH reader in `alt_screen` would be two answers to one fact.
pub(crate) fn is_local_session() -> bool {
    is_local_session_with(|key| std::env::var_os(key).map(|v| v.to_string_lossy().into_owned()))
}

/// [`is_local_session`] with the environment injected, so the "an empty variable is
/// not SSH" rule is testable without mutating the process's env.
fn is_local_session_with(env: impl Fn(&str) -> Option<String>) -> bool {
    let set = |key: &str| env(key).is_some_and(|value| !value.is_empty());
    !set("SSH_CONNECTION") && !set("SSH_CLIENT") && !set("SSH_TTY")
}

/// Whether a mouse-wheel event should run this build's own velocity curve (gh #375
/// gap 1).
///
/// **The fact, as a pure function.** pi's rule (`wheel-scroll.ts`'s
/// `terminalAcceleratesWheel`): a **local macOS** terminal already receives wheel and
/// trackpad deltas the OS accelerated and emits one event per line, so `"auto"` must
/// be one line there - applying our curve on top double-accelerates. Everywhere else
/// (any other platform, and any SSH session, where the client's platform is unknown)
/// the terminal sends one event per notch and the curve is what makes a fast spin
/// scroll.
///
/// `on_macos` and `local` are **parameters**, not reads, for the reason
/// [`enter_is_ambiguous_with`] takes them: this box is Linux and the branch that
/// matters runs on a Mac, so the row has to be able to drive both. `LCA_WHEEL_ACCEL=1|0`
/// forces the answer, in `LCA_SHIFT_ENTER`'s shape - it is how a receipt demonstrates
/// either behaviour on a machine that is not a Mac.
pub fn wheel_accelerates(on_macos: bool, local: bool) -> bool {
    wheel_accelerates_with(on_macos, local, |key| std::env::var(key).ok())
}

/// [`wheel_accelerates`] for this process: the rule plus the ambient facts.
///
/// The **host** calls this once when it builds a screen (`lca_ui`'s
/// `apply_screen_tuning`); the engine's own `AltScreenRenderer::new()` deliberately
/// does not, so a library fixture or an embedder that never mentions a platform gets
/// the curve and a row stays deterministic on every machine.
pub fn wheel_accelerates_here() -> bool {
    wheel_accelerates(cfg!(target_os = "macos"), is_local_session())
}

/// [`wheel_accelerates`] with the environment injected.
pub fn wheel_accelerates_with(
    on_macos: bool,
    local: bool,
    env: impl Fn(&str) -> Option<String>,
) -> bool {
    match env("LCA_WHEEL_ACCEL").as_deref() {
        Some("1") => return true,
        Some("0") => return false,
        _ => {}
    }
    !(on_macos && local)
}

fn matches_raw_backspace(data: &str, expected_modifier: u32) -> bool {
    if data == "\x7f" {
        return expected_modifier == 0;
    }
    if data != "\x08" {
        return false;
    }
    if is_windows_terminal_session() {
        expected_modifier == MOD_CTRL
    } else {
        expected_modifier == 0
    }
}

// =============================================================================
// rawCtrlChar
// =============================================================================

fn raw_ctrl_char(key: &str) -> Option<char> {
    let ch = key.to_lowercase().chars().next()?;
    let code = ch as u32;
    if (97..=122).contains(&code) || matches!(ch, '[' | '\\' | ']' | '_') {
        return char::from_u32(code & 0x1f);
    }
    if ch == '-' {
        return char::from_u32(31);
    }
    None
}

fn matches_printable_modify_other_keys(
    data: &str,
    expected_keycode: i64,
    expected_modifier: u32,
) -> bool {
    if expected_modifier == 0 {
        return false;
    }
    let Some((code, modifier)) = parse_modify_other_keys(data) else {
        return false;
    };
    let actual = modifier & !LOCK_MASK;
    let expected = expected_modifier & !LOCK_MASK;
    // Physical match: the codepoint and modifier the event reports.
    if actual == expected
        && normalize_shifted_letter_identity_codepoint(code, modifier)
            == normalize_shifted_letter_identity_codepoint(expected_keycode, expected_modifier)
    {
        return true;
    }
    // Logical match (gh #377): a shifted symbol names the symbol it produces, so the
    // implicit Shift is consumed and everything else must still match. Same function
    // kitty uses, so one decision serves both protocols.
    matches_logical_shifted_symbol(code, expected_keycode, actual, expected)
}

/// Whether `code`/`actual` is the logical candidate for `expected_keycode`/`expected`.
///
/// The shared tail of both protocols' logical rule (gh #377): consume the implicit
/// Shift, preserve every other modifier, require the shifted *symbol* to equal what the
/// binding names.
fn matches_logical_shifted_symbol(
    code: i64,
    expected_keycode: i64,
    actual_modifier: u32,
    expected_modifier: u32,
) -> bool {
    let Some((candidate, candidate_modifier)) =
        logical_shifted_symbol(normalize_kitty_functional_codepoint(code), actual_modifier)
    else {
        return false;
    };
    candidate_modifier == expected_modifier
        && candidate == normalize_kitty_functional_codepoint(expected_keycode)
}

// =============================================================================
// parseKeyId + matchesKey
// =============================================================================

struct ParsedKeyId {
    key: String,
    modifier: u32,
}

fn parse_key_id(key_id: &str) -> ParsedKeyId {
    let lower = key_id.to_lowercase();
    let parts: Vec<&str> = lower.split('+').collect();
    let key = parts.last().copied().unwrap_or("").to_string();
    let mut modifier = 0;
    if parts.contains(&"shift") {
        modifier |= MOD_SHIFT;
    }
    if parts.contains(&"alt") {
        modifier |= MOD_ALT;
    }
    if parts.contains(&"ctrl") {
        modifier |= MOD_CTRL;
    }
    if parts.contains(&"super") {
        modifier |= MOD_SUPER;
    }
    ParsedKeyId { key, modifier }
}

/// Whether a key identifier names a key `matches_key` can ever match
/// (gh #66 follow-up): the named keys below plus one ASCII
/// letter/digit/symbol, each with any modifier combination. Anything
/// else (a `ctrl+xyz` typo, a bare modifier, an empty string) never
/// matches, so the loader reports it instead of installing silence.
pub fn is_valid_key_id(key_id: &str) -> bool {
    let ParsedKeyId { key, .. } = parse_key_id(key_id);
    match key.as_str() {
        "escape" | "esc" | "space" | "tab" | "enter" | "return" | "backspace" | "insert"
        | "delete" | "clear" | "home" | "end" | "pageup" | "pagedown" | "up" | "down" | "left"
        | "right" | "f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10"
        | "f11" | "f12" => true,
        _ => {
            key.chars().count() == 1
                && key.chars().next().is_some_and(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || SYMBOL_KEYS.contains(c)
                })
        }
    }
}

/// Match raw terminal input against a key identifier such as `ctrl+c`,
/// `shift+enter`, or `escape`.
///
/// Uses the **ambient** Kitty state, which is right for a caller with no terminal
/// attached (the unit rows, a one-off check). A `KeybindingsManager` passes its
/// terminal's own value through [`matches_key_with_kitty`] instead.
pub fn matches_key(data: &str, key_id: &str) -> bool {
    matches_key_with_kitty(data, key_id, None)
}

/// [`matches_key`] against an explicit Kitty state (gh #323 defect 2).
///
/// `kitty` is `None` for "no terminal said anything, use the ambient value". A
/// `Some` is a **terminal's own** answer, so two terminals can disagree inside one
/// process - which is the whole point, and what a process-global (or a
/// `thread_local`) cannot do.
pub fn matches_key_with_kitty(data: &str, key_id: &str, kitty: Option<bool>) -> bool {
    let kitty = kitty.unwrap_or_else(is_kitty_protocol_active);
    matches_key_inner(data, key_id, kitty)
}

fn matches_key_inner(data: &str, key_id: &str, kitty_protocol: bool) -> bool {
    let ParsedKeyId { key, modifier } = parse_key_id(key_id);
    match key.as_str() {
        "escape" | "esc" => {
            if modifier != 0 {
                return false;
            }
            data == "\x1b"
                || matches_kitty(data, CP_ESCAPE, 0)
                || matches_modify_other_keys(data, CP_ESCAPE, 0)
        }
        "space" => {
            if !kitty_protocol {
                if modifier == MOD_CTRL && data == "\x00" {
                    return true;
                }
                if modifier == MOD_ALT && data == "\x1b " {
                    return true;
                }
            }
            if modifier == 0 {
                return data == " "
                    || matches_kitty(data, CP_SPACE, 0)
                    || matches_modify_other_keys(data, CP_SPACE, 0);
            }
            matches_kitty(data, CP_SPACE, modifier)
                || matches_modify_other_keys(data, CP_SPACE, modifier)
        }
        "tab" => {
            if modifier == MOD_SHIFT {
                return data == "\x1b[Z"
                    || matches_kitty(data, CP_TAB, MOD_SHIFT)
                    || matches_modify_other_keys(data, CP_TAB, MOD_SHIFT);
            }
            if modifier == 0 {
                return data == "\t" || matches_kitty(data, CP_TAB, 0);
            }
            matches_kitty(data, CP_TAB, modifier)
                || matches_modify_other_keys(data, CP_TAB, modifier)
        }
        "enter" | "return" => {
            if modifier == MOD_SHIFT {
                if matches_kitty(data, CP_ENTER, MOD_SHIFT)
                    || matches_kitty(data, CP_KP_ENTER, MOD_SHIFT)
                {
                    return true;
                }
                if matches_modify_other_keys(data, CP_ENTER, MOD_SHIFT) {
                    return true;
                }
                if kitty_protocol {
                    return data == "\x1b\r" || data == "\n";
                }
                return false;
            }
            if modifier == MOD_ALT {
                if matches_kitty(data, CP_ENTER, MOD_ALT)
                    || matches_kitty(data, CP_KP_ENTER, MOD_ALT)
                {
                    return true;
                }
                if matches_modify_other_keys(data, CP_ENTER, MOD_ALT) {
                    return true;
                }
                if !kitty_protocol {
                    return data == "\x1b\r";
                }
                return false;
            }
            if modifier == 0 {
                return data == "\r"
                    || (!kitty_protocol && data == "\n")
                    || data == "\x1bOM"
                    || matches_kitty(data, CP_ENTER, 0)
                    || matches_kitty(data, CP_KP_ENTER, 0);
            }
            matches_kitty(data, CP_ENTER, modifier)
                || matches_kitty(data, CP_KP_ENTER, modifier)
                || matches_modify_other_keys(data, CP_ENTER, modifier)
        }
        "backspace" => {
            if modifier == MOD_ALT {
                if data == "\x1b\x7f" || data == "\x1b\x08" {
                    return true;
                }
                return matches_kitty(data, CP_BACKSPACE, MOD_ALT)
                    || matches_modify_other_keys(data, CP_BACKSPACE, MOD_ALT);
            }
            if modifier == MOD_CTRL {
                if matches_raw_backspace(data, MOD_CTRL) {
                    return true;
                }
                return matches_kitty(data, CP_BACKSPACE, MOD_CTRL)
                    || matches_modify_other_keys(data, CP_BACKSPACE, MOD_CTRL);
            }
            if modifier == 0 {
                return matches_raw_backspace(data, 0)
                    || matches_kitty(data, CP_BACKSPACE, 0)
                    || matches_modify_other_keys(data, CP_BACKSPACE, 0);
            }
            matches_kitty(data, CP_BACKSPACE, modifier)
                || matches_modify_other_keys(data, CP_BACKSPACE, modifier)
        }
        "insert" => {
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("insert"), data)
                    || matches_kitty(data, FN_INSERT, 0);
            }
            matches_legacy_modifier(data, "insert", modifier)
                || matches_kitty(data, FN_INSERT, modifier)
        }
        "delete" => {
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("delete"), data)
                    || matches_kitty(data, FN_DELETE, 0);
            }
            matches_legacy_modifier(data, "delete", modifier)
                || matches_kitty(data, FN_DELETE, modifier)
        }
        "clear" => {
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("clear"), data);
            }
            matches_legacy_modifier(data, "clear", modifier)
        }
        "home" => {
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("home"), data)
                    || matches_kitty(data, FN_HOME, 0);
            }
            matches_legacy_modifier(data, "home", modifier)
                || matches_kitty(data, FN_HOME, modifier)
        }
        "end" => {
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("end"), data)
                    || matches_kitty(data, FN_END, 0);
            }
            matches_legacy_modifier(data, "end", modifier) || matches_kitty(data, FN_END, modifier)
        }
        "pageup" => {
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("pageUp"), data)
                    || matches_kitty(data, FN_PAGE_UP, 0);
            }
            matches_legacy_modifier(data, "pageUp", modifier)
                || matches_kitty(data, FN_PAGE_UP, modifier)
        }
        "pagedown" => {
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("pageDown"), data)
                    || matches_kitty(data, FN_PAGE_DOWN, 0);
            }
            matches_legacy_modifier(data, "pageDown", modifier)
                || matches_kitty(data, FN_PAGE_DOWN, modifier)
        }
        "up" => {
            if modifier == MOD_ALT {
                return data == "\x1bp" || matches_kitty(data, ARROW_UP, MOD_ALT);
            }
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("up"), data)
                    || matches_kitty(data, ARROW_UP, 0);
            }
            matches_legacy_modifier(data, "up", modifier) || matches_kitty(data, ARROW_UP, modifier)
        }
        "down" => {
            if modifier == MOD_ALT {
                return data == "\x1bn" || matches_kitty(data, ARROW_DOWN, MOD_ALT);
            }
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("down"), data)
                    || matches_kitty(data, ARROW_DOWN, 0);
            }
            matches_legacy_modifier(data, "down", modifier)
                || matches_kitty(data, ARROW_DOWN, modifier)
        }
        "left" => {
            if modifier == MOD_ALT {
                return data == "\x1b[1;3D"
                    || (!kitty_protocol && data == "\x1bB")
                    || data == "\x1bb"
                    || matches_kitty(data, ARROW_LEFT, MOD_ALT);
            }
            if modifier == MOD_CTRL {
                return data == "\x1b[1;5D"
                    || matches_legacy_modifier(data, "left", MOD_CTRL)
                    || matches_kitty(data, ARROW_LEFT, MOD_CTRL);
            }
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("left"), data)
                    || matches_kitty(data, ARROW_LEFT, 0);
            }
            matches_legacy_modifier(data, "left", modifier)
                || matches_kitty(data, ARROW_LEFT, modifier)
        }
        "right" => {
            if modifier == MOD_ALT {
                return data == "\x1b[1;3C"
                    || (!kitty_protocol && data == "\x1bF")
                    || data == "\x1bf"
                    || matches_kitty(data, ARROW_RIGHT, MOD_ALT);
            }
            if modifier == MOD_CTRL {
                return data == "\x1b[1;5C"
                    || matches_legacy_modifier(data, "right", MOD_CTRL)
                    || matches_kitty(data, ARROW_RIGHT, MOD_CTRL);
            }
            if modifier == 0 {
                return matches_legacy(legacy_key_sequences("right"), data)
                    || matches_kitty(data, ARROW_RIGHT, 0);
            }
            matches_legacy_modifier(data, "right", modifier)
                || matches_kitty(data, ARROW_RIGHT, modifier)
        }
        k @ ("f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11"
        | "f12") => {
            if modifier != 0 {
                return false;
            }
            matches_legacy(legacy_key_sequences(k), data)
        }
        _ => {
            // Single letter/digit/symbol keys.
            if key.chars().count() != 1 {
                return false;
            }
            let Some(ch) = key.chars().next() else {
                return false;
            };
            let is_letter = ch.is_ascii_lowercase();
            let is_digit = ch.is_ascii_digit();
            let is_symbol = SYMBOL_KEYS.contains(ch);
            if !(is_letter || is_digit || is_symbol) {
                return false;
            }
            let codepoint = ch as i64;
            let raw_ctrl = raw_ctrl_char(&key);
            if modifier == MOD_CTRL + MOD_ALT
                && !kitty_protocol
                && let Some(rc) = raw_ctrl
                && data == format!("\x1b{rc}")
            {
                return true;
            }
            if modifier == MOD_ALT
                && !kitty_protocol
                && (is_letter || is_digit || is_symbol)
                && data == format!("\x1b{ch}")
            {
                return true;
            }
            if modifier == MOD_CTRL {
                if let Some(rc) = raw_ctrl
                    && data == rc.to_string()
                {
                    return true;
                }
                return matches_kitty(data, codepoint, MOD_CTRL)
                    || matches_printable_modify_other_keys(data, codepoint, MOD_CTRL);
            }
            if modifier == MOD_SHIFT + MOD_CTRL {
                return matches_kitty(data, codepoint, MOD_SHIFT + MOD_CTRL)
                    || matches_printable_modify_other_keys(data, codepoint, MOD_SHIFT + MOD_CTRL);
            }
            if modifier == MOD_SHIFT {
                if is_letter && data == ch.to_uppercase().to_string() {
                    return true;
                }
                return matches_kitty(data, codepoint, MOD_SHIFT)
                    || matches_printable_modify_other_keys(data, codepoint, MOD_SHIFT);
            }
            if modifier != 0 {
                return matches_kitty(data, codepoint, modifier)
                    || matches_printable_modify_other_keys(data, codepoint, modifier);
            }
            data == key || matches_kitty(data, codepoint, 0)
        }
    }
}

// =============================================================================
// parseKey (display) + printable decoding
// =============================================================================

fn format_key_name_with_modifiers(key_name: &str, modifier: u32) -> Option<String> {
    let effective = modifier & !LOCK_MASK;
    let supported = MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_SUPER;
    if (effective & !supported) != 0 {
        return None;
    }
    let mut mods: Vec<&str> = Vec::new();
    if effective & MOD_SHIFT != 0 {
        mods.push("shift");
    }
    if effective & MOD_CTRL != 0 {
        mods.push("ctrl");
    }
    if effective & MOD_ALT != 0 {
        mods.push("alt");
    }
    if effective & MOD_SUPER != 0 {
        mods.push("super");
    }
    if mods.is_empty() {
        Some(key_name.to_string())
    } else {
        Some(format!("{}+{}", mods.join("+"), key_name))
    }
}

fn format_parsed_key(
    codepoint: i64,
    modifier: u32,
    base_layout_key: Option<u32>,
) -> Option<String> {
    let normalized = normalize_kitty_functional_codepoint(codepoint);
    let identity = normalize_shifted_letter_identity_codepoint(normalized, modifier);
    let is_latin = (97..=122).contains(&identity);
    let is_digit = (48..=57).contains(&identity);
    let is_symbol = is_known_symbol(identity);
    let effective = if is_latin || is_digit || is_symbol {
        identity
    } else {
        i64::from(base_layout_key.unwrap_or(identity as u32))
    };

    let key_name: String = match effective {
        CP_ESCAPE => "escape".into(),
        CP_TAB => "tab".into(),
        x if x == CP_ENTER || x == CP_KP_ENTER => "enter".into(),
        CP_SPACE => "space".into(),
        CP_BACKSPACE => "backspace".into(),
        x if x == FN_DELETE => "delete".into(),
        x if x == FN_INSERT => "insert".into(),
        x if x == FN_HOME => "home".into(),
        x if x == FN_END => "end".into(),
        x if x == FN_PAGE_UP => "pageUp".into(),
        x if x == FN_PAGE_DOWN => "pageDown".into(),
        x if x == ARROW_UP => "up".into(),
        x if x == ARROW_DOWN => "down".into(),
        x if x == ARROW_LEFT => "left".into(),
        x if x == ARROW_RIGHT => "right".into(),
        x if (48..=57).contains(&x) => char::from_u32(x as u32)?.to_string(),
        x if (97..=122).contains(&x) => char::from_u32(x as u32)?.to_string(),
        x if is_known_symbol(x) => char::from_u32(x as u32)?.to_string(),
        _ => return None,
    };
    format_key_name_with_modifiers(&key_name, modifier)
}

/// Parse raw input and return its key identifier, if recognized (display
/// and logging; the matcher is [`matches_key`]).
pub fn parse_key(data: &str) -> Option<String> {
    if let Some(kitty) = parse_kitty_sequence(data) {
        return format_parsed_key(kitty.codepoint, kitty.modifier, kitty.base_layout_key);
    }
    if let Some((codepoint, modifier)) = parse_modify_other_keys(data) {
        return format_parsed_key(codepoint, modifier, None);
    }
    if is_kitty_protocol_active() && (data == "\x1b\r" || data == "\n") {
        return Some("shift+enter".into());
    }
    if let Some(id) = legacy_sequence_key_id(data) {
        return Some(id.into());
    }
    Some(
        match data {
            "\x1b" => "escape",
            "\x1c" => "ctrl+\\",
            "\x1d" => "ctrl+]",
            "\x1f" => "ctrl+-",
            "\x1b\x1b" => "ctrl+alt+[",
            "\x1b\x1c" => "ctrl+alt+\\",
            "\x1b\x1d" => "ctrl+alt+]",
            "\x1b\x1f" => "ctrl+alt+-",
            "\t" => "tab",
            "\r" => "enter",
            "\x1bOM" => "enter",
            "\x00" => "ctrl+space",
            " " => "space",
            "\x7f" => "backspace",
            "\x08" => {
                return Some(if is_windows_terminal_session() {
                    "ctrl+backspace".into()
                } else {
                    "backspace".into()
                });
            }
            "\x1b[Z" => "shift+tab",
            "\x1b\x7f" | "\x1b\x08" => "alt+backspace",
            _ => {
                if !is_kitty_protocol_active() {
                    match data {
                        "\n" => return Some("enter".into()),
                        "\x1b\r" => return Some("alt+enter".into()),
                        "\x1b " => return Some("alt+space".into()),
                        "\x1bB" => return Some("alt+left".into()),
                        "\x1bF" => return Some("alt+right".into()),
                        _ => {}
                    }
                    let bytes = data.as_bytes();
                    if bytes.len() == 2 && bytes[0] == 0x1b {
                        let code = bytes[1] as u32;
                        if (1..=26).contains(&code) {
                            let c = char::from_u32(code + 96)?;
                            return Some(format!("ctrl+alt+{c}"));
                        }
                        let c = char::from_u32(code)?;
                        if c.is_ascii_lowercase() || c.is_ascii_digit() || SYMBOL_KEYS.contains(c) {
                            return Some(format!("alt+{c}"));
                        }
                    }
                }
                match data {
                    "\x1b[A" => "up",
                    "\x1b[B" => "down",
                    "\x1b[C" => "right",
                    "\x1b[D" => "left",
                    "\x1b[H" | "\x1bOH" => "home",
                    "\x1b[F" | "\x1bOF" => "end",
                    "\x1b[3~" => "delete",
                    "\x1b[5~" => "pageUp",
                    "\x1b[6~" => "pageDown",
                    _ => {
                        if data.chars().count() == 1 {
                            let code = data.chars().next()? as u32;
                            if (1..=26).contains(&code) {
                                let c = char::from_u32(code + 96)?;
                                return Some(format!("ctrl+{c}"));
                            }
                            if (32..=126).contains(&code) {
                                return Some(data.to_string());
                            }
                        }
                        return None;
                    }
                }
            }
        }
        .to_string(),
    )
}

/// Whether the input looks like a Kitty key release (flag 2). Bracketed
/// paste is vetoed: a pasted bluetooth-MAC-shaped `:3F` must not read as a
/// release. There is no per-component `wants_key_release`: no component asks
/// for releases, so `dispatch` drops them all before input reaches a widget.
pub fn is_key_release(data: &str) -> bool {
    if data.contains("\x1b[200~") {
        return false;
    }
    [
        ":3u", ":3~", ":3A", ":3B", ":3C", ":3D", ":3E", ":3H", ":3F", ":3P", ":3Q", ":3S",
    ]
    .iter()
    .any(|p| data.contains(p))
}

/// Whether the input looks like a Kitty key repeat (flag 2).
pub fn is_key_repeat(data: &str) -> bool {
    if data.contains("\x1b[200~") {
        return false;
    }
    [":2u", ":2~", ":2A", ":2B", ":2C", ":2D", ":2H", ":2F"]
        .iter()
        .any(|p| data.contains(p))
}

fn decode_kitty_printable(data: &str) -> Option<String> {
    // Reuse the CSI-u parse but keep the shifted key.
    let bytes = data.as_bytes();
    if !bytes.starts_with(b"\x1b[") || bytes.last() != Some(&b'u') {
        return None;
    }
    let body = &bytes[2..bytes.len() - 1];
    let (codepoint, mut i) = digits(body, 0)?;
    let mut shifted: Option<u64> = None;
    if body.get(i) == Some(&b':') {
        i += 1;
        let start = i;
        while i < body.len() && body[i].is_ascii_digit() {
            i += 1;
        }
        if i > start {
            shifted = std::str::from_utf8(&body[start..i]).ok()?.parse().ok();
        }
        if body.get(i) == Some(&b':') {
            i += 1;
            if let Some((_, ni)) = digits(body, i) {
                i = ni;
            }
        }
    }
    let mut mod_value = 1u64;
    if body.get(i) == Some(&b';') {
        i += 1;
        let (m, ni) = digits(body, i)?;
        mod_value = m;
        i = ni;
        if body.get(i) == Some(&b':') {
            i += 1;
            if let Some((_, ni)) = digits(body, i) {
                i = ni;
            }
        }
    }
    if i != body.len() {
        return None;
    }
    let modifier = mod_value.saturating_sub(1) as u32;
    let allowed = MOD_SHIFT | LOCK_MASK;
    if (modifier & !allowed) != 0 || (modifier & (MOD_ALT | MOD_CTRL)) != 0 {
        return None;
    }
    let mut effective = codepoint;
    if (modifier & MOD_SHIFT) != 0
        && let Some(s) = shifted
    {
        effective = s;
    }
    let effective = normalize_kitty_functional_codepoint(effective as i64);
    if effective < 32 {
        return None;
    }
    char::from_u32(effective as u32).map(|c| c.to_string())
}

fn decode_modify_other_keys_printable(data: &str) -> Option<String> {
    let (codepoint, modifier) = parse_modify_other_keys(data)?;
    let modifier = modifier & !LOCK_MASK;
    if (modifier & !MOD_SHIFT) != 0 || codepoint < 32 {
        return None;
    }
    char::from_u32(codepoint as u32).map(|c| c.to_string())
}

/// Decode raw input into the printable text it should insert, if any.
pub fn decode_printable_key(data: &str) -> Option<String> {
    decode_kitty_printable(data).or_else(|| decode_modify_other_keys_printable(data))
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;

#[cfg(test)]
mod wheel_accel_tests {
    use super::wheel_accelerates_with;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    // Verifies: gh #375 gap 1 - **pi's rule, as a truth table over platform x
    // locality.** A *local macOS* session is the only combination whose terminal
    // already accelerates the wheel, so it is the only one where our curve must stay
    // out of the way. Every other combination keeps the curve (that is the gap-1
    // half that must not regress: a Linux box, and any SSH session at all, gets the
    // velocity behaviour gh #206 shipped).
    //
    // The four platform cases plus both locality halves are driven here, on Linux,
    // because the fact travels as parameters - a `cfg!` read would make the branch
    // that matters unrunnable on the box that has to test it.
    #[test]
    fn the_truth_table_is_local_macos_only() {
        for (on_macos, local, expected) in [
            (true, true, false),  // local Mac: the terminal accelerated it
            (true, false, true),  // Mac over SSH: the client's platform is unknown
            (false, true, true),  // Linux, Windows: one event per notch
            (false, false, true), // non-Mac over SSH
        ] {
            assert_eq!(
                wheel_accelerates_with(on_macos, local, env_of(&[])),
                expected,
                "on_macos={on_macos} local={local}"
            );
        }
    }

    // Verifies: gh #375 gap 1 - the escape hatch, in `LCA_SHIFT_ENTER`'s shape. A
    // user on a Mac whose terminal does *not* accelerate (or an SSH session whose
    // client does) can force either answer, and that is also how a receipt
    // demonstrates the local-Mac behaviour on a machine that is not a Mac.
    #[test]
    fn the_override_forces_either_answer() {
        assert!(
            wheel_accelerates_with(true, true, env_of(&[("LCA_WHEEL_ACCEL", "1")])),
            "forcing on beats the local-Mac rule"
        );
        assert!(
            !wheel_accelerates_with(false, true, env_of(&[("LCA_WHEEL_ACCEL", "0")])),
            "forcing off beats every platform"
        );
        // An unrecognised value is not an override: the rule still answers, which on
        // a local Mac is `false`.
        assert!(
            !wheel_accelerates_with(true, true, env_of(&[("LCA_WHEEL_ACCEL", "yes")])),
            "only `1`/`0` force the answer; anything else falls through to the rule"
        );
    }

    // Verifies: gh #375 gap 1 - **an empty variable is not SSH**, which is the same
    // fact `enter_is_ambiguous` rests on: `SSH_CONNECTION=` exported empty by a shell
    // must not make a local session look remote.
    #[test]
    fn an_empty_ssh_variable_is_not_ssh() {
        let empty = || env_of(&[("SSH_CONNECTION", ""), ("SSH_CLIENT", "")]);
        assert!(
            super::is_local_session_with(empty()),
            "an empty SSH_CONNECTION/SSH_CLIENT is still a local session"
        );
        let real = env_of(&[("SSH_CONNECTION", "10.0.0.1 22 10.0.0.2 51000")]);
        assert!(
            !super::is_local_session_with(real),
            "a real SSH_CONNECTION is remote"
        );
        // And the guard composes with it: a local Mac *is* handled by the rule.
        assert!(
            !wheel_accelerates_with(true, super::is_local_session_with(empty()), env_of(&[])),
            "the two halves agree: local Mac -> no curve"
        );
    }
}

#[cfg(test)]
mod enter_ambiguity_tests {
    use super::enter_is_ambiguous_on;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    // Verifies: gh #367 - the detection is a **named predicate**, and macOS's
    // Terminal.app is the terminal it names. pi's rule is the whole pair (platform +
    // TERM_PROGRAM), so a Linux box claiming the name is not it.
    #[test]
    fn apple_terminal_is_an_ambiguous_session() {
        assert!(
            enter_is_ambiguous_on(true, true, env_of(&[("TERM_PROGRAM", "Apple_Terminal")])),
            "macOS + Apple_Terminal strips Shift from Enter"
        );
        assert!(
            !enter_is_ambiguous_on(false, true, env_of(&[("TERM_PROGRAM", "Apple_Terminal")])),
            "the platform half of the pair matters"
        );
    }

    // Verifies: gh #367 - a Mac on any other terminal is **not** ambiguous, so its
    // `Enter` keeps submitting. The fix must not make Enter unreliable where the
    // terminal can tell us.
    #[test]
    fn another_terminal_on_a_mac_is_not_ambiguous() {
        assert!(!enter_is_ambiguous_on(
            true,
            true,
            env_of(&[("TERM_PROGRAM", "iTerm.app")])
        ));
        assert!(
            !enter_is_ambiguous_on(true, true, env_of(&[])),
            "unset is unknown"
        );
    }

    // Verifies: gh #367 - **Windows is not ambiguous**: the console latches
    // `SHIFT_PRESSED` from the key event itself, so `Enter` keeps submitting there.
    // Assuming otherwise broke a pre-existing row the first time, which is exactly the
    // regression this issue's second half is about.
    #[test]
    fn windows_keeps_its_submitting_enter() {
        assert!(
            !enter_is_ambiguous_on(false, true, env_of(&[])),
            "only Apple_Terminal needs the policy; Windows can answer for itself"
        );
    }

    // Verifies: gh #367 - **over SSH the local keyboard is not the user's**, so the
    // question is not asked at all.
    #[test]
    fn a_remote_session_is_never_ambiguous() {
        assert!(!enter_is_ambiguous_on(
            true,
            false,
            env_of(&[("TERM_PROGRAM", "Apple_Terminal")])
        ));
    }

    // Verifies: gh #367 - the **override works in both directions**, so a user on an
    // affected terminal can have `Enter` submit and a user elsewhere can opt into
    // newline. A platform heuristic that cannot be overridden is a bug for everyone
    // who does not fit it.
    #[test]
    fn the_override_forces_either_answer() {
        assert!(!enter_is_ambiguous_on(
            true,
            true,
            env_of(&[("TERM_PROGRAM", "Apple_Terminal"), ("LCA_SHIFT_ENTER", "0")])
        ));
        assert!(enter_is_ambiguous_on(
            true,
            true,
            env_of(&[("LCA_SHIFT_ENTER", "1")])
        ));
    }

    // Verifies: gh #367 - the override is read on **every** call rather than cached,
    // so a user who changes it and reloads does not need a new process.
    #[test]
    fn the_override_is_not_frozen_at_first_use() {
        assert!(!enter_is_ambiguous_on(
            true,
            true,
            env_of(&[("LCA_SHIFT_ENTER", "0")])
        ));
        assert!(enter_is_ambiguous_on(
            true,
            true,
            env_of(&[("LCA_SHIFT_ENTER", "1")])
        ));
    }
}
