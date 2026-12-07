//! Gh #633 slice 3: **one WASM provider adapter, not seven.**
//!
//! Every provider extension used to carry its own `wasm_mode.rs` (or, for `llama`,
//! `wasm_provider.rs`) - a near-copy of the same component guest: a `GuestCap` over
//! the host imports, a request conversion, a pull stream, an event mapping table, the
//! identity and model shells. The copies had drifted in ways a user could see:
//!
//! * `meta`'s `ChatDriver` copy dropped the `retry-after` the kit attaches to a
//!   throttled failure (one provider had the fix, four did not);
//! * seven of eight `GuestCap`s omitted `net_response_headers`, so a rate limit's
//!   `retry-after` never reached the kit in the WASM path at all;
//! * every guest hardcoded `retryable: false` on a mid-stream failure;
//! * every guest dropped `ChatMessage.extras`, so a WASM turn could not see
//!   ADR-0038's steering marker;
//! * `antigravity`'s frame handler never read `finishReason`, so a truncated answer
//!   ended as a clean one.
//!
//! They are one macro now (`lca_subscription::wasm_provider_guest!`) and each
//! provider file is a **declaration**: its driver type, its `open_stream` (the same
//! function the native delivery calls), and the identity functions it already had.
//!
//! This row is the class guard, in the shape slice 1's `no_provider_owns_an_sse_
//! framing_loop` established: it names the shapes that produced the copies, so a
//! provider added later cannot be born with its own.
//!
//! Verifies: gh #633 §1/§4, NFR-24 (a shipped defect's guard).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

/// The shapes a private guest is made of. Each is named with the reason it cannot
/// appear in a provider file any more.
const PRIVATE_SHAPES: &[(&str, &str)] = &[
    (
        "wit_bindgen::generate!",
        "the world binding belongs to the adapter; a provider that generates its own \
         has its own guest",
    ),
    (
        "struct GuestCap",
        "the capability view is the adapter's (and was the copy that lost \
         `net_response_headers`)",
    ),
    (
        "impl ProviderCap for",
        "a provider must not implement the capability view itself; that is the seven \
         copies' whole body",
    ),
    (
        "fn next(&self) -> Option<WasmEvent>",
        "the `completion-stream` resource is the adapter's",
    ),
    (
        "SseDecoder",
        "framing and decoding are the wire kit's (gh #633 slice 1)",
    ),
    (
        "SseParser",
        "framing is the protocol kit's (gh #633 slice 1)",
    ),
    (
        "ResponseGuard",
        "opening a response is the driver's, and the driver is the kit's",
    ),
    (
        "net_response_headers",
        "the capability delegations are the adapter's (gh #314)",
    ),
    (
        "with_401_retry",
        "the 401 rule is one function, called from the provider's own `open_stream` \
         (lib.rs), never from the guest",
    ),
    (
        "to_wit_event",
        "the event mapping table is the adapter's; a copy is the drift this slice \
         closes",
    ),
    (
        "P::TextDelta",
        "same: a protocol-to-WIT match in a provider file is a private mapping",
    ),
    (
        "sink.on_event",
        "a guest does not paint events; it returns them",
    ),
];

/// A provider guest file must be **short**: a declaration, not an implementation.
///
/// The longest declaration is ~45 lines (the closures are multi-line because their
/// parameter types are written out); a file that grows past this has started to
/// acquire logic, which is how the copies began.
const MAX_DECLARATION_LINES: usize = 70;

// Verifies: gh #633 §1 - no provider owns a private adapter. Every provider's guest
// is a declaration of the one macro, and none of the shapes that made the seventh
// copy appears in a provider file.
#[test]
fn every_provider_streams_through_one_adapter() {
    let modules = crate::provider_guest_modules();
    assert!(
        modules.len() >= 10,
        "the scan found {} provider guest modules; the walk is broken, not the tree",
        modules.len()
    );
    for (provider, path, text) in modules {
        let code = crate::code_lines(&text);
        let macro_name = crate::guest_macro_in(&code).unwrap_or_else(|| {
            panic!(
                "{provider}'s guest ({path}) does not invoke `wasm_provider_guest!`: it is a \
                 private adapter, which is the shape gh #633 exists to remove"
            )
        });
        assert_eq!(macro_name, "wasm_provider_guest!");
        assert!(
            code.contains("open: |cap: &'static dyn lca_protocol::ProviderCap"),
            "{provider}'s declaration must name its stream opener, so the guest and the \
             native path cross the same function: {path}"
        );
        assert!(
            code.contains("crate::open_stream(") || code.contains("crate::open_stream::"),
            "{provider}'s `open` must be the provider's own `open_stream` - the function \
             both delivery modes call - not a second path: {path}"
        );
        let mut offenders = Vec::new();
        for (shape, why) in PRIVATE_SHAPES {
            if code.contains(shape) {
                offenders.push(format!("`{shape}`: {why}"));
            }
        }
        assert!(
            offenders.is_empty(),
            "{provider}'s guest ({path}) still contains {} private shape(s):\n  {}",
            offenders.len(),
            offenders.join("\n  ")
        );
        let lines = code.lines().filter(|line| !line.trim().is_empty()).count();
        assert!(
            lines <= MAX_DECLARATION_LINES,
            "{provider}'s guest ({path}) is {lines} non-blank lines; a declaration is not \
             an implementation (ceiling {MAX_DECLARATION_LINES}). Move the logic into \
             `lib.rs` - where the native twin lives - and leave the declaration here"
        );
    }
}

// Verifies: gh #633 §1 - **the one adapter is one.** The mapping table, the request
// conversion and the capability view appear once in the tree, so a fix to any of
// them lands everywhere by construction. A second copy is the defect, not a style
// choice.
#[test]
fn the_adapter_exists_once() {
    let adapter = crate::module_text("crates/lca-subscription/src/provider_guest.rs");
    for (shape, what) in [
        ("fn to_wit_event", "the event mapping table"),
        ("fn to_wit_usage", "the usage conversion"),
        ("fn stream_completion", "the completion export"),
        ("struct GuestCap", "the capability view"),
    ] {
        assert_eq!(
            adapter.matches(shape).count(),
            1,
            "{what} must appear exactly once in the adapter: `{shape}`"
        );
    }
    // And no provider file carries its own copy of the shell's exports.
    for (provider, path, text) in crate::provider_guest_modules() {
        let code = crate::code_lines(&text);
        for shape in [
            "fn to_wit_event",
            "impl CompletionGuest",
            "impl IdentityGuest",
        ] {
            assert!(
                !code.contains(shape),
                "{provider}'s guest ({path}) implements `{shape}` itself; the shell owns it"
            );
        }
    }
}
