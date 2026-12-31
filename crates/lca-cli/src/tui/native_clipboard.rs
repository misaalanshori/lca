//! The desktop clipboard behind one module (gh #406, gh #687): every
//! `arboard` call lives here, and on a target with no operating system each
//! reader answers `None` and the writer answers `false` - the no-display case
//! the callers already handle.

use std::path::PathBuf;

/// How long a clipboard read or write may take before the caller gives up.
///
/// `arboard::Clipboard::new()` and a read/write can block on X11: the selection
/// owner is arbitrary code in another process, and `INCR` transfers are a
/// conversation with it. This ran inline on the key/render thread, so a hung
/// owner froze the whole interface with no way out.
#[cfg(any(unix, windows))]
const CLIPBOARD_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// One clipboard image, the fields the paste path needs.
pub(super) struct ClipboardImage {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// Encoded/raw image bytes arboard returned.
    pub bytes: Vec<u8>,
}

/// Run `work` on a helper thread against a fresh clipboard with a bound.
///
/// A timeout leaves the helper thread behind: the clipboard API has no
/// cancellation, and blocking the key thread on an arbitrary other process is
/// the failure this exists to prevent. One detached thread per stuck call is
/// the accepted cost; the bound is short for that reason.
#[cfg(any(unix, windows))]
fn with_clipboard_timeout<T, F>(work: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce(&mut arboard::Clipboard) -> Option<T> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = arboard::Clipboard::new()
            .ok()
            .and_then(|mut cb| work(&mut cb));
        let _ = tx.send(result);
    });
    rx.recv_timeout(CLIPBOARD_TIMEOUT).ok().flatten()
}

/// Read clipboard text; `None` means no display, an empty clipboard, or no
/// answer in time.
#[cfg(any(unix, windows))]
pub(super) fn read_text() -> Option<String> {
    with_clipboard_timeout(|cb| cb.get_text().ok()).filter(|text| !text.is_empty())
}

/// Read clipboard text; no operating system means nothing to paste.
#[cfg(not(any(unix, windows)))]
pub(super) fn read_text() -> Option<String> {
    None
}

/// Read clipboard image bytes; `None` means no image, no display, or a timeout.
#[cfg(any(unix, windows))]
pub(super) fn read_image() -> Option<ClipboardImage> {
    with_clipboard_timeout(|cb| cb.get_image().ok()).map(|image| ClipboardImage {
        width: image.width,
        height: image.height,
        bytes: image.bytes.into_owned(),
    })
}

/// Read clipboard image bytes; no operating system means no image.
#[cfg(not(any(unix, windows)))]
pub(super) fn read_image() -> Option<ClipboardImage> {
    None
}

/// Read the clipboard's copied file paths; `None` when it holds no list or no
/// display answered.
#[cfg(any(unix, windows))]
pub(super) fn read_files() -> Option<Vec<PathBuf>> {
    with_clipboard_timeout(|cb| cb.get().file_list().ok())
}

/// Read the clipboard's copied file paths; no operating system means no list.
#[cfg(not(any(unix, windows)))]
pub(super) fn read_files() -> Option<Vec<PathBuf>> {
    None
}

/// Write text to the system clipboard through the in-process backend, returning
/// `true` only when the write succeeded (R6). A `false` lets the interface fall
/// back to OSC 52 and report it unverified.
///
/// Gh #406: this used to spawn `pbcopy`/`clip`/`wl-copy`/`xclip`/`xsel` per copy,
/// while `arboard` - already a direct dependency, already doing the image read
/// in `attach.rs` - sat linked and unused. One backend now serves every tier.
#[cfg(any(unix, windows))]
pub(super) fn write_text(text: &str) -> bool {
    let text = text.to_string();
    // A fresh handle per write: `arboard`'s is not `Sync`, and a long-lived one
    // would pin the X11 selection for the whole session, turning a later copy
    // in another program into a fight.
    with_clipboard_timeout(move |cb| Some(cb.set_text(text).is_ok())).unwrap_or(false)
}

/// Write text to the system clipboard; no operating system means false.
#[cfg(not(any(unix, windows)))]
pub(super) fn write_text(_text: &str) -> bool {
    false
}
