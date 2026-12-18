//! The separator row: pi's spinner-in-the-border
//! (`pi-tui-re/src_re/agent-components/chrome.md` §`status-indicator`,
//! `components/status-indicator.ts` + `components/custom-editor.ts`).
//!
//! One terminal row divides the transcript from the composer. Idle it is
//! plain border dashes; while work runs it carries the status inline -
//! `── ⠴ Working ─────…` - with the spinner frame cycling on the
//! interface's tick. Every state is exactly one row and fills the width,
//! and every state says its condition in words, so color is never the
//! only signal (NFR-28).
//!
//! A transient working caption (`set_caption`, gh #409 §4.4) is an override of
//! the `Working` label with an owner: it never suppresses a more specific
//! state's words, and the turn's end ([`Separator::idle`]) drops it, so the
//! next turn's status is the ordinary one.
//!
//! Spinner frames are configurable (gh #388): the default is pi's ten braille
//! frames, one frame is a static glyph, and an empty list runs no animation
//! timer while every state still names itself in the border text.

use std::time::{Duration, Instant};

use lca_tui::engine::effect::EffectGate;
use lca_tui::engine::text::{truncate_to_width, visible_width};

use crate::chat_effect::WorkingEffect;
use crate::status::{CaptionOwner, WorkingCaption};
use crate::theme::{Role, StyleFn, Theme};

/// pi's braille spinner frames and cadence (`pi-tui` `loader.ts`).
/// Shared with the model picker's loading line (gh #232).
pub(crate) const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// The shipped comma-separated frame list (`ui.spinner_frames`'s default).
pub(crate) const DEFAULT_SPINNER_FRAMES: &str = "⠋,⠙,⠹,⠸,⠼,⠴,⠦,⠧,⠇,⠏";
/// The spinner's frame interval: the one animation pulse bound
/// (`lca_tui::engine::effect::PULSE_INTERVAL`, 125 ms, at most 8 changes a
/// second, gh #407 §4.2). It is far slower than the 16 ms frame floor so a
/// live indicator cannot strobe or queue frames behind a slow terminal.
pub(crate) const FRAME_MS: Duration = lca_tui::engine::effect::PULSE_INTERVAL;

/// Parse a configured frame list: comma-separated, trimmed entries, empty
/// entries dropped. An empty string is the empty list (no spinner glyph and no
/// animation timer); one entry is a static glyph (also no timer).
pub(crate) fn parse_spinner_frames(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|frame| !frame.is_empty())
        .map(str::to_string)
        .collect()
}

/// What the separator is saying right now (pi's `StatusIndicatorKind` plus
/// `IdleStatus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeparatorState {
    /// The rest state: plain border dashes.
    Idle,
    /// A turn is running: the whole row in `separator_border` - spinner,
    /// label and dashes in one color, pi's *rendered* working row.
    Working,
    /// A provider call is waiting out a backoff: warning spinner + the HTTP
    /// reason, attempt and live per-second countdown (pi's
    /// `RetryStatusIndicator` + `CountdownTimer`).
    Retrying {
        /// The attempt about to run (1-based).
        attempt: u32,
        /// The configured limit.
        max: u32,
        /// When the backoff ends.
        deadline: Instant,
        /// The short HTTP/error reason shown before the attempt.
        reason: String,
    },
    /// A compaction is running (gh #388 gap 2): it reads `Compacting` in the
    /// same row a turn reads `Working`, with the reason on screen.
    ///
    /// It used to be handled *outside* the separator, which is why a
    /// compacting interface had no status row of its own - the dock's status
    /// row said nothing while the session was being summarized, and the only
    /// evidence was the transcript's own notice once it finished.
    Compacting {
        /// Why the compaction started.
        reason: CompactionReason,
    },
    /// A branch summary is running (gh #601): the user pressed `s` in the
    /// `/tree` navigator, which spends one provider call on the path they are
    /// leaving. The state word leads, so a narrow row drops the rest rather than
    /// the state - the same priority [`SeparatorState::Compacting`] uses.
    BranchSummary,
}

/// Why a compaction started (gh #388 gap 2).
///
/// The reason is shown, not merely carried: a threshold compaction fires
/// without the user asking, so "why is my session being rewritten" needs an
/// answer on screen. One short word keeps the row from ever wrapping, and the
/// state word wins over the reason when the width forces a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionReason {
    /// The user ran `/compact`.
    Manual,
    /// The context crossed its threshold.
    Threshold,
    /// A provider reported an overflow, so the range was cut to recover.
    Overflow,
}

impl CompactionReason {
    /// The short word the separator shows.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            CompactionReason::Manual => "manual",
            CompactionReason::Threshold => "threshold",
            CompactionReason::Overflow => "overflow",
        }
    }
}

/// The separator row and its animation clock.
#[derive(Debug)]
pub struct Separator {
    /// The current state.
    state: SeparatorState,
    /// The gated spinner effect (gh #407 §4.2): its pulse frame is the
    /// spinner index, and its cleanup is the surface's cleanup.
    effect: WorkingEffect,
    /// The configured spinner frames (gh #388): empty draws no glyph and
    /// runs no timer; one entry is static and also runs no timer.
    frames: Vec<String>,
    /// The live interrupt-key text shown after the state words, when bound
    /// (`display_keys("app.interrupt")`).
    interrupt_key: String,
    /// The visible retry countdown (seconds) at the last tick, so a silenced
    /// spinner still repaints once a second while a retry counts down.
    last_retry_secs: Option<u64>,
    /// A transient override of the `Working` label, with its owner (gh #409 §4.4).
    caption: Option<WorkingCaption>,
}

impl Default for Separator {
    fn default() -> Self {
        Separator {
            state: SeparatorState::Idle,
            effect: WorkingEffect::new(),
            frames: FRAMES.iter().map(|frame| (*frame).to_string()).collect(),
            interrupt_key: String::new(),
            last_retry_secs: None,
            caption: None,
        }
    }
}

impl Separator {
    /// A separator at rest.
    pub fn new() -> Self {
        Self::default()
    }

    /// The state on display.
    pub fn state(&self) -> &SeparatorState {
        &self.state
    }

    /// Install (or replace) the working-caption override (gh #409 §4.4).
    /// `None` clears it. The label is applied at render time only on the
    /// `Working` row, so a specific state keeps its own words.
    pub fn set_caption(&mut self, caption: Option<WorkingCaption>) {
        self.caption = caption;
    }

    /// Remove the override immediately: the next render derives the ordinary
    /// label from the current state and theme (gh #409 §4.4).
    pub fn clear_caption(&mut self) {
        self.caption = None;
    }

    /// Drop the override only when `owner` owns it, so a fleet boundary cannot
    /// clear a turn-owned caption (gh #409 §4.4).
    pub fn clear_caption_for(&mut self, owner: CaptionOwner) {
        if self
            .caption
            .as_ref()
            .is_some_and(|caption| caption.owner == owner)
        {
            self.caption = None;
        }
    }

    /// The override currently held (gh #409 §4.4).
    #[must_use]
    pub fn caption(&self) -> Option<&WorkingCaption> {
        self.caption.as_ref()
    }

    /// Install the configured spinner frames (gh #388). An empty list hides
    /// the glyph and runs no timer; one frame is static and also runs no
    /// timer; two or more animate on the existing gated pulse.
    pub fn set_frames(&mut self, frames: Vec<String>) {
        if self.frames == frames {
            return;
        }
        self.frames = frames;
        if self.animates() {
            if self.state != SeparatorState::Idle {
                self.arm_effect();
            }
        } else {
            self.effect.finish();
            self.effect.reset();
        }
    }

    /// Whether the frame list has more than one entry (the only case that
    /// animates and mounts a timer).
    fn animates(&self) -> bool {
        matches!(self.frames.as_slice(), [_, _, ..])
    }

    /// The frames currently configured.
    #[must_use]
    pub fn frames(&self) -> &[String] {
        &self.frames
    }

    /// Set the live key text shown after a status (`escape`, or a user
    /// rebinding). Empty means the status prints no key hint.
    pub fn set_interrupt_key(&mut self, key: &str) {
        self.interrupt_key = key.trim().to_string();
    }

    /// The ` (key to verb)` hint, empty when the action is unbound.
    fn key_hint(&self, verb: &str) -> String {
        if self.interrupt_key.is_empty() {
            String::new()
        } else {
            format!(" ({} to {verb})", self.interrupt_key)
        }
    }

    /// The current spinner glyph (empty when frames are empty).
    fn current_frame(&self) -> String {
        if self.frames.is_empty() {
            String::new()
        } else {
            self.frames[self.effect.frame() as usize % self.frames.len()].clone()
        }
    }

    /// Arm the spinner's gated effect the first time a live state is entered.
    /// One static frame and an empty list mount no timer at all.
    fn arm_effect(&mut self) {
        if self.animates() && !self.effect.is_running() {
            self.effect.start(Instant::now());
        }
    }

    /// Say the turn started.
    pub fn working(&mut self) {
        self.state = SeparatorState::Working;
        self.last_retry_secs = None;
        self.arm_effect();
    }

    /// Say a retry was scheduled for `delay_ms` from now, naming the HTTP or
    /// transport reason in the border row (gh #388).
    pub fn retrying(&mut self, attempt: u32, max: u32, delay_ms: u64, error: &str) {
        self.state = SeparatorState::Retrying {
            attempt,
            max,
            deadline: Instant::now() + Duration::from_millis(delay_ms),
            reason: retry_reason(error),
        };
        self.last_retry_secs = Some(delay_ms.div_ceil(1000));
        self.arm_effect();
    }

    /// Say a compaction started, and why (gh #388 gap 2).
    pub fn compacting(&mut self, reason: CompactionReason) {
        self.state = SeparatorState::Compacting { reason };
        self.last_retry_secs = None;
        self.arm_effect();
    }

    /// Say a branch summary started (gh #601). Its own state rather than
    /// `Working`, because the row has to say *what* the model call is for: a
    /// user who pressed `s` and then sees only `Working` cannot tell a summary
    /// from an ordinary turn.
    pub fn branch_summarizing(&mut self) {
        self.state = SeparatorState::BranchSummary;
        self.last_retry_secs = None;
        self.arm_effect();
    }

    /// Say the turn ended (or nothing is running): the rest state. pi
    /// clears its indicator the same way - the transcript's own error line
    /// and the footer's status carry a stop that was not clean. A working
    /// caption auto-restores here (gh #409 §4.4), so it cannot leak into the
    /// next turn.
    pub fn idle(&mut self) {
        self.state = SeparatorState::Idle;
        self.last_retry_secs = None;
        self.caption = None;
        self.effect.finish();
        self.effect.reset();
    }

    /// Advance the animation. Returns `true` when the frame moved, so the
    /// loop knows to repaint (at most one state per `FRAME_MS`, only while an
    /// indicator is up - idle never wakes the renderer).
    pub fn tick(&mut self) -> bool {
        self.tick_at(Instant::now(), EffectGate::open())
    }

    /// [`Self::tick`] with the loop's clock and the surface gate: a hidden or
    /// overlaid separator does not advance, and a stalled loop drops missed
    /// frames instead of catching up (gh #407 §4.2).
    ///
    /// A retry countdown is a per-second state change even when the spinner
    /// is static or silent, so it still asks for a repaint on the second it
    /// changes.
    pub fn tick_at(&mut self, now: Instant, gate: EffectGate) -> bool {
        if self.state == SeparatorState::Idle {
            return false;
        }
        let retry_changed = if gate.is_open()
            && let SeparatorState::Retrying { deadline, .. } = &self.state
        {
            let secs = deadline
                .saturating_duration_since(now)
                .as_millis()
                .div_ceil(1000) as u64;
            if self.last_retry_secs != Some(secs) {
                self.last_retry_secs = Some(secs);
                true
            } else {
                false
            }
        } else {
            false
        };
        let spun = if self.animates() {
            self.effect.tick(now, gate)
        } else {
            false
        };
        spun || retry_changed
    }

    /// The number of spinner state changes this surface has made (the
    /// effect-cleanup assertions read this, not a boolean).
    #[must_use]
    pub fn effect_ticks(&self) -> u64 {
        self.effect.ticks()
    }

    /// Render the row: border dashes across the full width with the
    /// status set into them, left-aligned after `── ` (pi's
    /// `renderInBorder` + `CustomEditor::renderTopBorder`).
    ///
    /// `border` is the dash style: pi colors its editor border with the
    /// thinking level (`interactive-mode.ts` `editor.borderColor =
    /// getThinkingBorderColor(level)`), falling back to `thinkingOff` -
    /// which is `borderMuted`'s own darkGray - when no level is set.
    /// [`Chat`](crate::Chat) resolves it and passes it in.
    pub fn render(&self, width: u16, theme: &Theme, border: &StyleFn) -> String {
        self.render_at(Instant::now(), width, theme, border)
    }

    /// [`Self::render`] at an explicit clock, so the retry countdown's
    /// per-second text is assertable without sleeping.
    fn render_at(&self, now: Instant, width: u16, theme: &Theme, border: &StyleFn) -> String {
        self.render_inner(now, width as usize, theme, border, None)
    }

    /// The editor frame's top cap (gh #249): pi's rounded-corner
    /// frame. `╭` + the separator's inner row narrowed by the two
    /// corners + `╮`: idle caps plain dashes, working and retrying
    /// embed the spinner row exactly as [`Self::render`] paints it.
    /// Always exactly one row; narrow terminals fall back to plain
    /// dashes rather than overflowing.
    pub fn render_top(&self, width: u16, theme: &Theme, border: &StyleFn) -> String {
        self.render_top_with(width, theme, border, 0)
    }

    /// The top cap, told how many editor rows are hidden above the view
    /// (gh #388 gap 1).
    ///
    /// `hidden` is the overflow count the badge reports; the caller owns it,
    /// because only the caller knows the frame height the editor was capped
    /// to. Zero is the historic shape, byte for byte.
    pub fn render_top_with(
        &self,
        width: u16,
        theme: &Theme,
        border: &StyleFn,
        hidden: usize,
    ) -> String {
        self.render_top_with_at(Instant::now(), width, theme, border, hidden)
    }

    fn render_top_with_at(
        &self,
        now: Instant,
        width: u16,
        theme: &Theme,
        border: &StyleFn,
        hidden: usize,
    ) -> String {
        let width = width as usize;
        if width <= 2 {
            return border(&"─".repeat(width));
        }
        format!(
            "{}{}{}",
            border("╭"),
            self.render_inner(
                now,
                width.saturating_sub(2),
                theme,
                border,
                (hidden > 0).then_some(hidden)
            ),
            border("╮")
        )
    }

    /// The editor frame's bottom cap (gh #249): plain rounded dashes,
    /// width-exact; no status ever lives here.
    pub fn render_bottom(&self, width: u16, border: &StyleFn) -> String {
        self.render_bottom_with(width, border, 0)
    }

    /// The bottom cap, told how many editor rows are hidden below the view
    /// (gh #388 gap 1): `↓ N more`, centered, degrading exactly like the top
    /// cap. Zero is the historic plain-dash shape.
    ///
    /// The count rides the *bottom* rule rather than the top one because the
    /// two directions are different facts: rows above are behind you, rows
    /// below are still to be typed past. pi puts them on the respective caps
    /// (`editor.ts` `renderTopBorder`/`renderBottomBorder`), and stacking both
    /// on one rule would make one of them a lie about the viewport.
    pub fn render_bottom_with(&self, width: u16, border: &StyleFn, hidden: usize) -> String {
        let width = width as usize;
        if width <= 2 {
            return border(&"─".repeat(width));
        }
        let inner = width.saturating_sub(2);
        let body = if hidden == 0 {
            border(&"─".repeat(inner))
        } else {
            let badge = format!(" ↓ {hidden} more ");
            let badge_width = visible_width(&badge);
            if badge_width + 2 <= inner {
                let start = inner.saturating_sub(badge_width) / 2;
                border(&format!(
                    "{}{}{}",
                    "─".repeat(start),
                    badge,
                    "─".repeat(inner.saturating_sub(start + badge_width))
                ))
            } else {
                border(&truncate_to_width(&badge, inner, "", false))
            }
        };
        format!("{}{}{}", border("╰"), body, border("╯"))
    }

    fn render_inner(
        &self,
        now: Instant,
        width: usize,
        theme: &Theme,
        border: &StyleFn,
        hidden: Option<usize>,
    ) -> String {
        if width == 0 {
            return String::new();
        }
        // The working row is one color end to end - spinner, label and
        // dashes alike - which is how pi actually paints it when the
        // indicator is embedded (`interactive-mode.ts:2251` passes the
        // editor's border color as the indicator's own color function, so
        // a live pi row measures `38;5;109` from the first dash to the
        // last). The register's "accent spinner + muted text" described
        // `WorkingStatusIndicator`'s *unembedded* defaults; the owner has
        // ruled for pi's rendered look. Retry keeps its two roles: pi
        // gives that state a warning spinner and a muted countdown.
        let (spinner, label_style, label) = match &self.state {
            // Gh #388 gap 1: an idle row with hidden editor rows still owes
            // the count. Plain dashes would be a lie - the prompt is longer
            // than what is drawn - and the count is the only place that fact
            // appears. With nothing hidden the idle row is byte-for-byte what
            // it always was, which is what "idle is unchanged" protects: the
            // HUD pills and any other restyle stay out of scope.
            SeparatorState::Idle => {
                return match hidden {
                    Some(hidden) => Self::badge_only_row(width, hidden, border),
                    None => border(&"─".repeat(width)),
                };
            }
            SeparatorState::Working => {
                let label = self
                    .caption
                    .as_ref()
                    .map_or_else(|| "Working".to_string(), |caption| caption.text.clone());
                (border.clone(), border.clone(), label)
            }
            // Gh #388 gap 2: a compaction is work, so it takes the working
            // row (pi paints a running indicator the same way) and names its
            // reason. The state word leads, so a narrow row drops the reason
            // rather than the state - the same priority the label truncation
            // already implements below.
            SeparatorState::Compacting { reason } => (
                border.clone(),
                border.clone(),
                format!("Compacting ({}){}", reason.word(), self.key_hint("cancel")),
            ),
            // Gh #601: the same working row (it is a model round-trip) and the
            // state word first, so a narrow row keeps `Summarizing` and drops the
            // rest - the truncation priority `status_text` already implements.
            SeparatorState::BranchSummary => (
                border.clone(),
                border.clone(),
                format!("Summarizing branch{}", self.key_hint("cancel")),
            ),
            SeparatorState::Retrying {
                attempt,
                max,
                deadline,
                reason,
            } => {
                let left = deadline.saturating_duration_since(now);
                // pi's countdown renders `Math.ceil(delayMs / 1000)` and
                // ticks down once a second.
                let secs = left.as_millis().div_ceil(1000);
                (
                    theme.role(Role::Warning),
                    theme.role(Role::Muted),
                    format!(
                        "Retrying ({attempt}/{max}) in {secs}s... {reason}{}",
                        self.key_hint("cancel")
                    ),
                )
            }
        };
        let frame = self.current_frame();
        let frame = frame.as_str();
        // Gh #388 gap 1: the status and the overflow badge share one row, so
        // the fit is decided here rather than by whichever side finishes
        // last. pi's three tiers (`custom-editor.ts` `renderTopBorder`) in
        // order - and the order is the point: the count is information the
        // user cannot get anywhere else on this row, so when something must
        // go it is the words, not the count.
        if let Some(hidden) = hidden {
            return self.render_with_badge(
                width,
                frame,
                &spinner,
                &label_style,
                &label,
                hidden,
                border,
            );
        }
        let status = self.status_text(width, frame, &spinner, &label_style, &label);
        let status_width = visible_width(&status);
        let fill = width.saturating_sub(3 + 1).saturating_sub(status_width);
        format!(
            "{}{}{}",
            border("── "),
            status,
            border(&format!(" {}", "─".repeat(fill)))
        )
    }

    /// A border row carrying only the badge (gh #388 gap 1): the idle form of
    /// a scrolled editor, centered on plain dashes.
    fn badge_only_row(width: usize, hidden: usize, border: &StyleFn) -> String {
        let badge = format!(" ↑ {hidden} more ");
        let badge_width = visible_width(&badge);
        if badge_width + 2 > width {
            // Too narrow to center a badge: keep the row's one-row contract
            // and its dashes rather than painting a clipped count.
            return border(&"─".repeat(width));
        }
        let start = width.saturating_sub(badge_width) / 2;
        border(&format!(
            "{}{}{}",
            "─".repeat(start),
            badge,
            "─".repeat(width.saturating_sub(start + badge_width))
        ))
    }

    /// The status span alone (`⠋ Working`), shaped to what `width` allows.
    ///
    /// `width` is the whole row's width, so the `── ` head and the ` ` tail
    /// come off the budget here once instead of at every call site.
    fn status_text(
        &self,
        width: usize,
        frame: &str,
        spinner: &StyleFn,
        label_style: &StyleFn,
        label: &str,
    ) -> String {
        let head = 3usize;
        let tail = 1usize;
        let budget = width.saturating_sub(head + tail);
        let label = if visible_width(label) > budget.saturating_sub(2) {
            truncate_to_width(label, budget.saturating_sub(2), "…", false)
        } else {
            label.to_string()
        };
        let status = if frame.is_empty() {
            label_style(&label)
        } else {
            format!("{} {}", spinner(frame), label_style(&label))
        };
        // The row's invariant is "exactly one row at any width": cap the
        // status at the budget so the fill can never push past it.
        truncate_to_width(&status, budget, "", false)
    }

    /// The status with the `↑ N more` badge set into the dashes (gh #388
    /// gap 1), degrading in pi's order when they cannot both fit.
    ///
    /// Tiers, exactly as `custom-editor.ts` orders them:
    /// 1. full status + badge, with at least one dash between them;
    /// 2. spinner-only + badge - the badge survives because the count is
    ///    the only place that information appears;
    /// 3. spinner-only with its spaced head (`── ⠋ ──`), when the badge has
    ///    nowhere to go but the row is still comfortable;
    /// 4. spinner-only, flush, for a row too narrow even for the head.
    ///
    /// A live side-by-side with pi at 20 columns is what separated 3 from 4:
    /// pi draws `── ⠼ ────────────` there, not `────⠼─────────`, and the
    /// difference is pi's `width >= statusWidth + 5` floor.
    ///
    /// Every measurement is `visible_width`, never a byte length: a status
    /// carrying a wide glyph (`日本語`) must not make the fitter lie about
    /// what fits.
    #[allow(clippy::too_many_arguments)]
    fn render_with_badge(
        &self,
        width: usize,
        frame: &str,
        spinner: &StyleFn,
        label_style: &StyleFn,
        label: &str,
        hidden: usize,
        border: &StyleFn,
    ) -> String {
        let badge = format!(" ↑ {hidden} more ");
        let badge_width = visible_width(&badge);
        // The badge is centered, so it needs its own room plus a dash either
        // side; a row too narrow to hold it plus a gap is tier 3 directly.
        let badge_start = width.saturating_sub(badge_width) / 2;
        let fits_badge = badge_width + 2 <= width;

        // Tier 1: the words and the count, with one dash of breathing room.
        if fits_badge {
            let status = self.status_text(width, frame, spinner, label_style, label);
            let status_width = visible_width(&status);
            let left_width = 3 + status_width + 1;
            if badge_start >= left_width {
                return format!(
                    "{}{}{}",
                    border("── "),
                    status,
                    border(&format!(
                        " {}{}{}",
                        "─".repeat(badge_start - left_width),
                        badge,
                        "─".repeat(width.saturating_sub(badge_start + badge_width))
                    ))
                );
            }
        }

        // Tier 2: the spinner alone, so the count still lands. With motion
        // silenced (empty frames) the words replace the glyph so the state
        // stays readable.
        let only_spinner = if frame.is_empty() {
            let words = label_style(label);
            truncate_to_width(&words, width, "", false)
        } else {
            truncate_to_width(&spinner(frame), width, "", false)
        };
        let spinner_width = visible_width(&only_spinner);
        let spinner_left = 3 + spinner_width + 1;
        if fits_badge && badge_start >= spinner_left {
            let left_width = spinner_left;
            return format!(
                "{}{}{}",
                border("── "),
                only_spinner,
                border(&format!(
                    " {}{}{}",
                    "─".repeat(badge_start - left_width),
                    badge,
                    "─".repeat(width.saturating_sub(badge_start + badge_width))
                ))
            );
        }

        // Tier 3: the badge cannot be placed at all, but the spinner still
        // has its own headroom - pi's `width >= statusWidth + 5` floor, which
        // measured 20 columns as still comfortable on a live pane.
        if width >= spinner_width + 5 {
            return format!(
                "{}{}{}",
                border("── "),
                only_spinner,
                border(&format!(
                    " {}",
                    "─".repeat(width.saturating_sub(4 + spinner_width))
                ))
            );
        }

        // Tier 4: nothing fits but the glyph. Give up the head entirely and
        // pad dashes on both sides - the row's one-row contract is the last
        // thing any width may break.
        let prefix = 3.min(width.saturating_sub(spinner_width));
        format!(
            "{}{}{}",
            border(&"─".repeat(prefix)),
            only_spinner,
            border(&"─".repeat(width.saturating_sub(prefix + spinner_width)))
        )
    }
}

/// Turn a retry error into one short reason phrase (gh #388): an HTTP status
/// becomes a readable label and code (with a clipped server detail when one is
/// present), and a non-HTTP failure falls back to a transport phrase.
pub(crate) fn retry_reason(error: &str) -> String {
    let one_line = error
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if let Some((code, detail)) = parse_http_status(&one_line) {
        let phrase = match code {
            408 => "Request timed out",
            429 => "Rate limited",
            502 => "Bad gateway",
            503 => "Service unavailable",
            504 => "Gateway timeout",
            529 => "Overloaded",
            400..=499 => "Request rejected",
            500..=599 => "Server error",
            _ => "HTTP error",
        };
        let detail = clip_detail(detail, 24);
        return if detail.is_empty() {
            format!("{phrase} ({code})")
        } else {
            format!("{phrase} ({code}): {detail}")
        };
    }
    let lower = one_line.to_ascii_lowercase();
    if lower.contains("rate limit") || lower.contains("too many requests") {
        return "Rate limited".to_string();
    }
    if lower.contains("overload") {
        return "Overloaded".to_string();
    }
    if lower.contains("timed out") || lower.contains("timeout") {
        return "Request timed out".to_string();
    }
    if one_line.is_empty() {
        "Request failed".to_string()
    } else {
        format!("Request failed: {}", clip_detail(&one_line, 32))
    }
}

/// `(status, detail)` from a `provider returned HTTP NNN: detail` message.
fn parse_http_status(text: &str) -> Option<(u16, &str)> {
    let (_, tail) = text.split_once("HTTP ")?;
    let code = tail.get(..3)?.parse::<u16>().ok()?;
    let detail = tail
        .get(3..)
        .unwrap_or("")
        .trim_start_matches(|c: char| c == ':' || c.is_whitespace());
    Some((code, detail))
}

/// Clip a one-line detail to `max` characters, marking the cut.
fn clip_detail(detail: &str, max: usize) -> String {
    if detail.chars().count() <= max {
        detail.to_string()
    } else {
        let mut out: String = detail.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// The separator's dash style: the thinking level's own role, which is
/// `thinkingOff` (the same darkGray as `borderMuted`) when no level is
/// set - pi's `editor.borderColor` rule.
pub fn separator_border(theme: &Theme, level: Option<&str>) -> StyleFn {
    let role = match level {
        None | Some("") | Some("off") => Role::ThinkingOff,
        Some("minimal") => Role::ThinkingMinimal,
        Some("low") => Role::ThinkingLow,
        Some("medium") => Role::ThinkingMedium,
        Some("high") => Role::ThinkingHigh,
        Some("xhigh") => Role::ThinkingXhigh,
        Some("max") => Role::ThinkingMax,
        Some(_) => Role::ThinkingOff,
    };
    theme.role(role)
}

#[cfg(test)]
#[path = "separator_tests.rs"]
mod tests;
