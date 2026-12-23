//! The `/extensions` hub journey: open, filter, navigate, consent,
//! approve, deny, close. Uses the `chat_tests` fixtures like the other
//! overlay journeys.

use super::{chat, options};
use crate::chat_hub::ExtensionHub;
use crate::chat_hub::{HubData, InstallConsent};
use std::sync::Arc;

fn hub_chat() -> (
    crate::chat::Chat,
    Arc<std::sync::Mutex<Vec<InstallConsent>>>,
) {
    let mut opts = options();
    let confirmed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let confirm_host = confirmed.clone();
    opts.hooks.fetch_extensions = Some(Arc::new(move || {
        let rows = crate::chat_hub::fixture_rows();
        let installed = rows
            .iter()
            .filter(|row| row.installed)
            .cloned()
            .collect::<Vec<_>>();
        let available = rows
            .into_iter()
            .filter(|row| !row.installed)
            .collect::<Vec<_>>();
        HubData {
            installed,
            available,
            notice: None,
        }
    }));
    opts.hooks.confirm_install = Some(Arc::new(move |consent| {
        confirm_host
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(consent);
    }));
    opts.hooks.poll_install = Some(Arc::new(|| None));
    let mut chat = chat();
    chat.world.options.hooks = opts.hooks;
    (chat, confirmed)
}

// Verifies: #227 - opening `/extensions` shows installed rows grouped
// ahead of catalog rows with provenance badges on each.
#[test]
fn hub_opens_with_sections_and_provenance() {
    let (mut chat, _) = hub_chat();
    chat.dispatch_extensions();
    assert!(chat.world.overlays.has::<ExtensionHub>(), "the hub opens");
    let hub = chat.world.overlays.get_mut::<ExtensionHub>().expect("hub");
    hub.drain_hub();
    assert!(!hub.loading, "rows settle the loader");
    assert_eq!(hub.matches.len(), 3);
    let first = hub.selected_row().expect("selection");
    assert!(first.installed, "installed rows lead");
}

// Verifies: #227 - typing filters to matching rows; Enter on an
// available row opens consent naming publisher, origin, artifact,
// and capabilities; approving fires the host install.
#[test]
fn hub_filter_enter_consent_and_approve() {
    let (mut chat, confirmed) = hub_chat();
    chat.dispatch_extensions();
    chat.world
        .overlays
        .get_mut::<ExtensionHub>()
        .expect("hub")
        .drain_hub();
    // Filter to the custom row.
    for c in "acme".chars() {
        chat.handle_extension_hub_key(&c.to_string(), None);
    }
    {
        let hub = chat.world.overlays.get::<ExtensionHub>().expect("hub");
        assert_eq!(hub.matches.len(), 1);
        assert_eq!(
            hub.selected_row().map(|row| row.name.as_str()),
            Some("acme-deploy")
        );
    }
    // Enter opens consent with the row's provenance and capabilities.
    chat.handle_extension_hub_key("", Some("enter"));
    let consent = chat
        .world
        .overlays
        .get::<InstallConsent>()
        .cloned()
        .expect("consent opens");
    assert_eq!(consent.name, "acme-deploy");
    assert!(consent.publisher.contains("[third-party]"));
    assert_eq!(consent.artifact_ref, "ghcr.io/acme/deploy:1.2.0");
    assert_eq!(consent.capabilities, vec!["process"]);
    // Approve fires the host install with the same data.
    chat.handle_install_consent_key("", Some("enter"));
    assert!(
        !chat.world.overlays.has::<InstallConsent>(),
        "consent settles"
    );
    let confirmed = confirmed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(confirmed.len(), 1);
    assert_eq!(confirmed[0], consent);
    assert!(
        chat.last_notice()
            .as_deref()
            .unwrap_or("")
            .contains("acme-deploy"),
        "progress shows: {:?}",
        chat.last_notice()
    );
}

// Verifies: #227 - denying (or Escaping) consent returns to the hub
// with nothing fired and nothing written.
#[test]
fn hub_deny_returns_without_firing() {
    let (mut chat, confirmed) = hub_chat();
    chat.dispatch_extensions();
    chat.world
        .overlays
        .get_mut::<ExtensionHub>()
        .expect("hub")
        .drain_hub();
    // Down to the first available row, then Enter opens consent.
    chat.handle_extension_hub_key("", Some("down"));
    chat.handle_extension_hub_key("", Some("enter"));
    assert!(chat.world.overlays.has::<InstallConsent>());
    chat.handle_install_consent_key("", Some("escape"));
    assert!(
        !chat.world.overlays.has::<InstallConsent>(),
        "consent dismisses"
    );
    assert!(
        chat.world.overlays.has::<ExtensionHub>(),
        "the hub stays open"
    );
    assert!(
        confirmed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty(),
        "no install fires on deny"
    );
    // Esc closes the hub itself.
    chat.handle_extension_hub_key("", Some("escape"));
    assert!(!chat.world.overlays.has::<ExtensionHub>(), "esc closes");
}

// Verifies: #227 - Enter on an installed row reports instead of
// installing: installs only flow for available rows.
#[test]
fn hub_enter_on_installed_reports() {
    let (mut chat, confirmed) = hub_chat();
    chat.dispatch_extensions();
    chat.world
        .overlays
        .get_mut::<ExtensionHub>()
        .expect("hub")
        .drain_hub();
    chat.handle_extension_hub_key("", Some("enter"));
    assert!(
        !chat.world.overlays.has::<InstallConsent>(),
        "no consent for installed"
    );
    assert!(
        confirmed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty()
    );
    assert!(
        chat.last_notice()
            .as_deref()
            .unwrap_or("")
            .contains("already installed"),
        "the notice says so: {:?}",
        chat.toasts
    );
}

// Verifies: gh #256 - one source, one label. An official row's
// consent publisher never names third-party/custom, and a custom
// row's never claims official — the live drive showed both
// contradictions at once (`Official (misaalanshori/lca) (Custom /
// Third-Party)`).
#[test]
fn provenance_labels_never_contradict() {
    for row in crate::chat_hub::fixture_rows() {
        let consent = crate::chat_hub::hub_install_consent(&row);
        if row.official {
            assert!(
                consent.publisher.contains("[official]"),
                "official row names its provenance: {}",
                consent.publisher
            );
            assert!(
                !consent.publisher.contains("Third-Party") && !consent.publisher.contains("Custom"),
                "official row contradicts itself: {}",
                consent.publisher
            );
        } else {
            assert!(
                !consent.publisher.contains("Official"),
                "custom row claims official: {}",
                consent.publisher
            );
        }
    }
}

// ===========================================================================
// Gh #329: the filter field takes raw bytes as text
// ===========================================================================
//
// The defect: the hub's fallthrough arm was
//
//     if let Some(text) = data.chars().find(|c| !c.is_control()) { query.push(text) }
//
// which reads `data` - the **raw input payload** - and keeps its first printable
// character. An ANSI sequence starts with ESC (a control char, skipped), and its
// second byte is `[` (printable), so `Left` (`\x1b[D`) typed `[`.
//
// Every other text field in `lca-ui` already routes through
// `chat_commands::{printable, paste_text}`, which *parse* the key instead of
// scanning bytes - that is why the picker search boxes are immune. The hub was the
// one field that re-derived text from raw bytes, so it is the one that broke.
//
// The rows below pin the shape, not the instance: an arrow key leaves the query
// alone, a **typed** `[` still enters (so the fix cannot be a blacklist of `[`),
// and a bracketed paste fills the query instead of typing its markers.

/// The escape sequences a terminal sends for the keys the issue names, exactly as
/// they arrive at this seam.
const NAVIGATION_SEQUENCES: &[(&str, &str)] = &[
    ("Left", "\x1b[D"),
    ("Right", "\x1b[C"),
    ("Up", "\x1b[A"),
    ("Down", "\x1b[B"),
    ("Home", "\x1b[H"),
    ("End", "\x1b[F"),
    ("PageUp", "\x1b[5~"),
    ("PageDown", "\x1b[6~"),
    ("Delete", "\x1b[3~"),
    ("Insert", "\x1b[2~"),
];

/// A hub with its catalog drained, so only the query is under test.
fn open_hub() -> crate::chat::Chat {
    let (mut chat, _confirmed) = hub_chat();
    chat.dispatch_extensions();
    chat.world
        .overlays
        .get_mut::<ExtensionHub>()
        .expect("hub")
        .drain_hub();
    chat
}

fn query_of(chat: &crate::chat::Chat) -> String {
    chat.world
        .overlays
        .get::<ExtensionHub>()
        .expect("hub stays open")
        .query
        .clone()
}

// Verifies: gh #329 - **a navigation key leaves the filter empty.** Six of the
// named keys, table-driven: each one used to append `[`, and a few presses made
// `[[[`, which matches nothing. Asserted on the exact query string, not on
// "contains no `[`" - a filter that had silently gained a space would pass that.
#[test]
fn a_navigation_key_does_not_type_into_the_filter() {
    let mut chat = open_hub();
    for (name, sequence) in NAVIGATION_SEQUENCES {
        chat.handle_extension_hub_key(
            sequence,
            lca_tui::engine::keys::parse_key(sequence).as_deref(),
        );
        assert_eq!(
            query_of(&chat),
            "",
            "{name} ({sequence:?}) must not touch the filter"
        );
    }
    // The issue's own symptom: several presses left `[[[`, matching nothing.
    assert!(
        chat.world
            .overlays
            .get::<ExtensionHub>()
            .expect("hub")
            .matches
            .len()
            > 1,
        "and the catalog is not empty-filtered into nothing"
    );
}

// Verifies: gh #329 - **a typed `[` still enters the query.** This is the row that
// proves the fix is not a blacklist: a user filtering for `[draft]` types `[`, and
// a fix that special-cases the character would break exactly that user.
#[test]
fn a_typed_bracket_still_enters_the_filter() {
    let mut chat = open_hub();
    for c in ['[', 'd', 'r', 'a', 'f', 't', ']'] {
        chat.handle_extension_hub_key(&c.to_string(), None);
    }
    assert_eq!(
        query_of(&chat),
        "[draft]",
        "a genuinely typed bracket is text, not an escape fragment"
    );
}

// Verifies: gh #329 - **a whole bracketed paste fills the query with its payload.**
// `ESC[200~draft ESC[201~` arriving in one read used to type `[` (then digits from
// the `200~`), which is the case the issue calls out explicitly.
#[test]
fn a_whole_bracketed_paste_fills_the_filter() {
    let mut chat = open_hub();
    let pasted = "\x1b[200~draft\x1b[201~";
    chat.handle_extension_hub_key(pasted, None);
    assert_eq!(
        query_of(&chat),
        "draft",
        "the payload lands; the markers do not"
    );
}

// Verifies: gh #329 - **a fragmented paste never leaves a marker fragment behind.**
// The opener, the payload and the closer can arrive as three separate reads. Whatever
// the terminal does, the field must never contain `[`, `200~`, or a duplicated
// payload - the failure mode a byte-scanning arm produces.
#[test]
fn a_fragmented_bracketed_paste_leaves_no_marker_fragment() {
    let mut chat = open_hub();
    for fragment in ["\x1b[200~", "draft", "\x1b[201~"] {
        chat.handle_extension_hub_key(fragment, None);
    }
    let query = query_of(&chat);
    assert!(
        !query.contains('[') && !query.contains("200~"),
        "no marker fragment reaches the filter: {query:?}"
    );
    assert!(
        query == "draft" || query.is_empty() || query == "\x1b[200~draft\x1b[201~",
        "the payload lands once, or not at all - never doubled or partially parsed: {query:?}"
    );
}

// Verifies: gh #329 - **the arm beside the fallthrough still works.** Backspace
// deletes and Enter opens the selected row; a fix that swallowed every unparsed key
// must not cost the keys the hub actually owns.
#[test]
fn backspace_and_enter_still_work_after_the_fix() {
    let mut chat = open_hub();
    for c in "acme".chars() {
        chat.handle_extension_hub_key(&c.to_string(), None);
    }
    assert_eq!(query_of(&chat), "acme");
    chat.handle_extension_hub_key("\x7f", Some("backspace"));
    assert_eq!(query_of(&chat), "acm", "backspace deletes one character");

    // Enter still opens consent for the selected row.
    for c in "e".chars() {
        chat.handle_extension_hub_key(&c.to_string(), None);
    }
    chat.handle_extension_hub_key("", Some("enter"));
    assert!(
        chat.world.overlays.has::<InstallConsent>(),
        "Enter opens consent for the filtered row"
    );
}

// Verifies: gh #329's sweep - **the hub is the only field with this shape.** Every
// other inline text field in `lca-ui` routes through `printable`/`paste_text`, which
// parse the key rather than scanning bytes. Asserted on the source, because the
// property is "no other file re-derives text from raw bytes" and a behavioural row
// can only see the fields it was written for.
#[test]
fn no_other_filter_field_scans_raw_bytes_for_text() {
    let ui = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut offenders = Vec::new();
    let Ok(entries) = std::fs::read_dir(ui.join("src")) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        let Ok(source) = std::fs::read_to_string(&path) else {
            continue;
        };
        // Test modules are cut, and comments are stripped: this row would otherwise
        // match its own doc comment and its own matcher. What is asserted is real
        // code, which is the only thing that can type into a field.
        let production = source.split("#[cfg(test)]").next().unwrap_or(&source);
        for (index, line) in production.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if code.contains("data.chars()") {
                offenders.push(format!(
                    "{}:{}: {}",
                    path.file_name().unwrap_or_default().to_string_lossy(),
                    index + 1,
                    code.trim()
                ));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "a text field must take already-parsed text (`printable`/`paste_text`), \
         not scan raw input bytes (gh #329):\n{}",
        offenders.join("\n")
    );
}

// Verifies: gh #615 - a finished install's *outcome* reaches the user in a form
// they can read and come back to. The toast truncated a failure's advice at the
// card edge and faded three seconds later, and neither outcome closed the
// "installing ..." line it answered; the outcome is a transcript line now, with
// a toast kept for the success flash.
#[test]
fn an_install_outcome_lands_in_the_transcript() {
    use std::sync::Mutex;
    let notice = Arc::new(Mutex::new(None::<String>));
    let mut opts = options();
    let cell = notice.clone();
    opts.hooks.poll_install = Some(Arc::new(move || {
        cell.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }));
    let mut chat = chat();
    chat.world.options.hooks = opts.hooks;

    let failure = "no artifact for anthropic at ABI line 0.7 yet - the extension registry \
                   publishes this line with the next release; `lca ext install \
                   anthropic:unstable` has the unstable channel's build";
    *notice.lock().expect("notice") = Some(failure.to_string());
    assert!(chat.poll_install(), "the poll reports work landed");
    // The transcript wraps, so compare on a whitespace-normalised capture: the
    // rows carry the sentence with a line break where the viewport broke it,
    // and the assertions name fragments rather than the unbroken string the
    // toast used to truncate.
    let said = crate::chat::tests_support::strip(&chat.viewport(100, 40, 0)).join(" ");
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    for fragment in [
        "no artifact for anthropic at ABI line 0.7 yet",
        "publishes this line with the next release",
        "anthropic:unstable",
    ] {
        assert!(
            said.contains(fragment),
            "the transcript carries `{fragment}`:\n{said}"
        );
    }

    // A success closes the "installing ..." line the same way, and flashes too.
    *notice.lock().expect("notice") = Some("installed word-count 1.0.0 (abc123)".to_string());
    assert!(chat.poll_install(), "the poll reports the outcome");
    let said = crate::chat::tests_support::strip(&chat.viewport(100, 40, 0)).join(" ");
    assert!(
        said.contains("installed word-count 1.0.0 (abc123)"),
        "the digest is readable after the toast is gone:\n{said}"
    );
    assert!(
        chat.toasts
            .iter()
            .any(|toast| toast.text.contains("installed word-count")),
        "the success still flashes"
    );
    assert!(!chat.poll_install(), "an empty slot reports nothing");
}

// Verifies: a degraded catalog fetch reaches the user. `fetch_all` has always
// built "extension catalogs are unreachable (...) - showing installed only",
// and `apply_rows` dropped it, so a transient fetch failure painted an empty
// hub with no explanation (observed 2026-11-24).
#[test]
fn an_unreachable_catalog_says_so_in_the_transcript() {
    let notice = "extension catalogs are unreachable (Official (misaalanshori/lca)) - showing installed only";
    let (tx, rx) = std::sync::mpsc::channel();
    let mut hub = crate::chat_hub::ExtensionHub::loading(Vec::new());
    hub.refresh = Some(rx);
    tx.send(HubData {
        installed: Vec::new(),
        available: Vec::new(),
        notice: Some(notice.to_string()),
    })
    .expect("send");
    assert!(hub.poll_hub(), "the landed fetch repaints");
    assert_eq!(
        hub.take_notice().as_deref(),
        Some(notice),
        "the notice is handed to the loop once"
    );
    assert!(hub.take_notice().is_none(), "and only once");
}

// ---------------------------------------------------------------------------
// gh #404 slice 3: the consent race matrix and the gate on every path.
// ---------------------------------------------------------------------------

/// Open the hub over the fixture rows and settle the loader.
fn settled_hub() -> (
    crate::chat::Chat,
    Arc<std::sync::Mutex<Vec<InstallConsent>>>,
) {
    let (mut chat, confirmed) = hub_chat();
    chat.dispatch_extensions();
    chat.world
        .overlays
        .get_mut::<ExtensionHub>()
        .expect("hub")
        .drain_hub();
    (chat, confirmed)
}

/// Ask for the catalog row whose name matches `name` with Enter on the hub.
fn request_install(chat: &mut crate::chat::Chat, name: &str) {
    {
        let hub = chat.world.overlays.get_mut::<ExtensionHub>().expect("hub");
        hub.query = name.to_string();
        hub.refilter();
        assert_eq!(
            hub.selected_row().map(|row| row.name.as_str()),
            Some(name),
            "the filter lands on {name}"
        );
    }
    chat.handle_extension_hub_key("", Some("enter"));
}

// Verifies: gh #404 slice 3 - **the race, by effect.** A second install request
// arriving while a consent prompt is open must not replace it or open a second
// one: the prompt the reader is answering stays the one that was asked first,
// whether the second request names the same row or a different one, and nothing
// installs until that prompt is answered.
#[test]
fn a_second_install_request_while_consent_is_open_does_not_replace_the_prompt() {
    let (mut chat, confirmed) = settled_hub();
    request_install(&mut chat, "acme-deploy");
    let first = chat
        .world
        .overlays
        .get::<InstallConsent>()
        .cloned()
        .expect("the first request opens a prompt");
    assert_eq!(first.name, "acme-deploy");

    // (a) Two requests, different ids: the second row's request is refused and
    // the first prompt is untouched.
    let rows = crate::chat_hub::fixture_rows();
    let other = rows
        .iter()
        .find(|row| !row.installed && row.name != "acme-deploy")
        .map(|row| row.name.clone())
        .expect("a second catalog row");
    request_install(&mut chat, &other);
    let after = chat
        .world
        .overlays
        .get::<InstallConsent>()
        .cloned()
        .expect("the prompt is still open");
    assert_eq!(after, first, "the open prompt was not replaced");
    assert!(
        chat.last_notice()
            .as_deref()
            .unwrap_or("")
            .contains("acme-deploy"),
        "the refusal says which prompt is waiting: {:?}",
        chat.last_notice()
    );

    // (b) Two requests, the same id: refused the same way, still one prompt.
    request_install(&mut chat, "acme-deploy");
    assert_eq!(
        chat.world.overlays.get::<InstallConsent>().cloned(),
        Some(first.clone()),
        "a repeat request does not open a second prompt"
    );

    // Nothing has fired on any of the three requests.
    assert!(
        confirmed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty(),
        "no install fires while the prompt is unanswered"
    );

    // The prompt that is open answers for what it asked: approving installs the
    // first snapshot, once.
    chat.handle_install_consent_key("", Some("enter"));
    let confirmed = confirmed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(confirmed.len(), 1, "one approval, one install");
    assert_eq!(confirmed[0], first);
}

// Verifies: gh #404 slice 3 - **a request whose metadata changes under the
// prompt.** The consent is a snapshot of the row taken at Enter: a hub refresh
// landing while the prompt is open replaces the hub's rows, never the prompt, so
// the reader keeps looking at - and approves - exactly the artifact the prompt
// named. (The host re-verifies the pulled manifest against that snapshot before
// writing: `verify_against_row`'s "catalog entry is stale" refusal.)
#[test]
fn a_refresh_under_the_prompt_cannot_change_what_the_reader_approves() {
    let (mut chat, confirmed) = settled_hub();
    request_install(&mut chat, "acme-deploy");
    let asked = chat
        .world
        .overlays
        .get::<InstallConsent>()
        .cloned()
        .expect("the prompt is open");

    // A background refresh lands with the row's version and artifact moved.
    let mut moved = crate::chat_hub::fixture_rows();
    for row in &mut moved {
        if row.name == "acme-deploy" {
            row.version = "9.9.9".to_string();
            row.oci_ref = "ghcr.io/acme/deploy:9.9.9".to_string();
        }
    }
    let installed = moved.iter().filter(|row| row.installed).cloned().collect();
    let available = moved.into_iter().filter(|row| !row.installed).collect();
    {
        let hub = chat.world.overlays.get_mut::<ExtensionHub>().expect("hub");
        hub.apply_rows(HubData {
            installed,
            available,
            notice: None,
        });
    }
    assert_eq!(
        chat.world.overlays.get::<InstallConsent>(),
        Some(&asked),
        "the prompt still names the snapshot it was opened with"
    );
    chat.handle_install_consent_key("y", None);
    let confirmed = confirmed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(confirmed.len(), 1);
    assert_eq!(
        confirmed[0].artifact_ref, "ghcr.io/acme/deploy:1.2.0",
        "the install takes the consented ref, not the refreshed row's"
    );
}

// Verifies: gh #404 slice 3 - **the gate is on every path** in the interface: no
// `/extensions` verb installs by id, a bare dispatch only opens the hub, and the
// host's `confirm_install` is reachable from exactly one place - the consent
// answer, under `approved`. The second half is read from the source, so it
// cannot be satisfied by editing a list.
#[test]
fn an_install_by_id_still_passes_the_consent_gate() {
    let (mut chat, confirmed) = settled_hub();
    // A direct-ID verb: none exists. `/extensions install acme-deploy` opens the
    // hub, sets no consent and fires nothing.
    let _ = chat.dispatch_command("/extensions install acme-deploy");
    assert!(
        chat.world.overlays.has::<ExtensionHub>(),
        "the command still opens the hub"
    );
    assert!(
        !chat.world.overlays.has::<InstallConsent>(),
        "no consent is skipped or synthesised"
    );
    assert!(
        confirmed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty(),
        "nothing installed without a prompt"
    );
    // ... and the row still goes through it: Enter opens, approve fires once.
    // (The bare dispatch reopened the hub, so its rows land again first.)
    chat.world
        .overlays
        .get_mut::<ExtensionHub>()
        .expect("hub")
        .drain_hub();
    request_install(&mut chat, "acme-deploy");
    assert!(chat.world.overlays.has::<InstallConsent>(), "the gate");
    assert!(
        confirmed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty(),
        "opening the prompt is not consent"
    );
    chat.handle_install_consent_key("y", None);
    assert_eq!(
        confirmed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        1,
        "approval fires exactly the one install"
    );

    // Source shape: `confirm(consent)` appears once, inside
    // `answer_install_consent`, after `if !approved { return; }`; and
    // `InstallConsent {` is built only by `hub_install_consent`.
    let hub = include_str!("chat_hub.rs");
    assert_eq!(
        hub.matches("confirm(consent)").count(),
        1,
        "the host's confirm hook has one call site"
    );
    let gate = hub
        .find("fn answer_install_consent")
        .expect("the consent answer exists");
    let call = hub.find("confirm(consent)").expect("the call exists");
    assert!(call > gate, "the call sits inside the consent answer");
    let refusal = hub[gate..call]
        .find("if !approved")
        .expect("the answer refuses before it fires");
    assert!(
        refusal < call - gate,
        "a denial returns before the hook is reached"
    );
    assert_eq!(
        hub.lines()
            .filter(|line| line.trim_start().starts_with("InstallConsent {"))
            .count(),
        1,
        "one struct literal builds a consent, so no path can invent one"
    );
    assert_eq!(
        hub.matches("hub_install_consent(&row)").count(),
        1,
        "the one constructor has the one call site, in the hub's Enter arm"
    );
}

// Verifies: gh #664 / the TUI key-ladder contract - the hub consumes the keys
// it handles (typing filters, Enter opens consent) instead of letting them
// fall through to the composer, where the filter text would become a prompt.
#[test]
fn the_hub_consumes_its_keys_and_never_leaks_text_to_the_composer() {
    let (mut chat, _) = hub_chat();
    chat.dispatch_extensions();
    chat.world
        .overlays
        .get_mut::<ExtensionHub>()
        .expect("hub")
        .drain_hub();
    let action = chat.handle_key("a");
    assert_eq!(action, crate::state::Action::Continue);
    assert_eq!(chat.editor.text(), "", "the hub consumed the filter key");
    let hub = chat.world.overlays.get::<ExtensionHub>().expect("hub");
    assert_eq!(hub.query, "a", "and it filtered the hub");
    // Narrow to an available row so Enter opens consent, not "already installed".
    let action = chat.handle_key("c");
    assert_eq!(action, crate::state::Action::Continue);

    let action = chat.handle_key("\r");
    assert_eq!(action, crate::state::Action::Continue);
    assert!(
        chat.world.overlays.has::<InstallConsent>(),
        "Enter reached the hub row and opened consent"
    );
    assert_eq!(
        chat.editor.text(),
        "",
        "Enter did not fall through to submit the composer"
    );
}
