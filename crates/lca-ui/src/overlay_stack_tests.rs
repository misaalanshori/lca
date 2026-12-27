//! Rows for the overlay stack (gh #636 slice 3): the storage that makes two
//! surfaces of one kind unrepresentable, and closing the top restore the one
//! below.
//!
//! The behaviour rows that used to prove "one modal at a time" by checking
//! fields now go through the stack; these are the three properties the 24
//! `Option` fields could not express.

use super::*;

/// A trust picker, the cheapest payload to construct.
fn trust(selected: usize) -> TrustPicker {
    TrustPicker { selected }
}

/// A secret prompt (a masked field), the second cheapest.
fn secret(label: &str) -> SecretPrompt {
    SecretPrompt {
        provider: "example".to_string(),
        label: label.to_string(),
        input: String::new(),
        masked: true,
    }
}

// Verifies: gh #636 slice 3 - **two surfaces of one kind cannot be open.**
// Pushing a second of the same kind replaces the first (the `= Some(..)`
// semantics every moved field had) and hands the displaced payload back, so a
// caller holding a responder can answer it instead of stranding it. The kind
// occupies one slot by construction: the map is keyed by kind.
//
// Mutation: a Vec-backed stack (or filing the second under a second slot)
// reddens the length assertion.
#[test]
fn two_surfaces_of_one_kind_cannot_be_open() {
    let mut stack = OverlayStack::new();
    assert!(stack.is_empty());

    assert!(
        stack.push(secret("first")).is_none(),
        "nothing displaced yet"
    );
    assert!(stack.has::<SecretPrompt>());

    let displaced = stack
        .push(secret("second"))
        .expect("the displaced payload comes back, not dropped");
    match displaced {
        Overlay::Secret(prompt) => assert_eq!(prompt.label, "first"),
        other => panic!("the displaced overlay is the secret, got {other:?}"),
    }
    assert_eq!(stack.len(), 1, "one kind, one slot");
    assert_eq!(
        stack
            .get::<SecretPrompt>()
            .map(|prompt| prompt.label.as_str()),
        Some("second"),
        "the later push is the one that answers"
    );
}

// Verifies: gh #636 slice 3 - **closing the top surface restores the one
// below.** The 24 fields could hold both, but nothing made "the one below" a
// question; a stack does. This is the semantic the modal-over-modal bugs came
// from: after the top closes, the surface that was underneath is the one that
// answers again.
#[test]
fn closing_the_top_surface_restores_the_one_below() {
    let mut stack = OverlayStack::new();
    stack.push(secret("under"));
    stack.push(trust(0));
    assert_eq!(
        stack.top_kind(),
        Some(OverlayKind::Secret),
        "secret is above trust in the table (gh #636 §1's order)"
    );

    // A higher kind: the permission prompt is the top by design.
    stack.push(PermissionModal {
        action: "run shell".to_string(),
        public_site: false,
        respond: None,
        remaining_auto_approve: None,
        countdown_seen: None,
        ask_deadline: None,
    });
    assert_eq!(stack.top_kind(), Some(OverlayKind::Permission));
    assert_eq!(stack.len(), 3, "three kinds, three slots");

    stack.take_kind(OverlayKind::Permission);
    assert_eq!(
        stack.top_kind(),
        Some(OverlayKind::Secret),
        "closing the top restores the surface below it"
    );
    stack.take_kind(OverlayKind::Secret);
    assert_eq!(stack.top_kind(), Some(OverlayKind::Trust));
    stack.take_kind(OverlayKind::Trust);
    assert!(stack.is_empty(), "and the stack empties one kind at a time");
}

// Verifies: gh #636 slice 3 - **the stack is ordered by the table, not by
// arrival.** Pushing the low kind last does not put it on top: `OverlayKind`
// derives `Ord` in the order `OVERLAYS` lists, so `top()` is the table's
// highest kind. That is the property that lets slice 1's table stay the one
// order authority: no consumer re-derives a comparison.
//
// Mutation: keying the map by a kind whose `Ord` disagrees with the table (or
// sorting by insertion) reddens the top assertion.
#[test]
fn the_stack_is_ordered_by_the_table_not_by_arrival() {
    let mut stack = OverlayStack::new();
    stack.push(trust(0)); // Trust is low in the table
    stack.push(secret("high")); // Secret is near the top
    stack.push(trust(1)); // pushed last, still low
    assert_eq!(
        stack.top_kind(),
        Some(OverlayKind::Secret),
        "the last push does not win; the table does"
    );
    let order: Vec<OverlayKind> = stack.kinds_top_down().collect();
    assert_eq!(
        order,
        vec![OverlayKind::Secret, OverlayKind::Trust],
        "top-down iteration is the table's order, reversed"
    );
    // `OverlayKind`'s derived `Ord` IS the table order.
    let mut by_ord: Vec<OverlayKind> = crate::overlays::OVERLAYS.to_vec();
    by_ord.sort();
    assert_eq!(
        by_ord,
        crate::overlays::OVERLAYS.to_vec(),
        "the table is already sorted by the enum's derived order"
    );
}

// Verifies: gh #407 slice 9 - `focus`/`unfocus` move the baton while every
// mounted surface stays on the stack; a target that names an unmounted surface
// or field is refused, and removing the focused surface drops the baton back to
// the next surface (or the composer).
#[test]
fn focus_and_unfocus_move_the_baton_without_unmounting_a_surface() {
    let mut stack = OverlayStack::new();
    assert_eq!(stack.focused(), FocusTarget::Composer);
    stack.push(trust(0));
    assert_eq!(stack.focused(), FocusTarget::Surface(OverlayKind::Trust));

    stack.push(secret("field"));
    assert_eq!(stack.focused(), FocusTarget::Surface(OverlayKind::Secret));
    assert!(stack.focus(FocusTarget::Surface(OverlayKind::Trust)));
    assert_eq!(stack.focused(), FocusTarget::Surface(OverlayKind::Trust));
    assert_eq!(stack.len(), 2, "both surfaces remain mounted");
    assert!(
        stack.unfocus(FocusTarget::Composer),
        "unfocus to the composer keeps the surfaces"
    );
    assert_eq!(stack.focused(), FocusTarget::Composer);
    assert_eq!(stack.len(), 2, "unfocus does not remove anything");

    // Focusing a kind that is not mounted, or a field whose surface is absent,
    // is refused and leaves the baton where it was.
    assert!(!stack.focus(OverlayKind::Dialog));
    assert!(!stack.unfocus(crate::chat_focus::Field::DialogWrite));
    assert_eq!(stack.focused(), FocusTarget::Composer);

    // Removing the surface under an explicit field target falls back to the
    // remaining surface rather than a dangling field.
    assert!(stack.focus(crate::chat_focus::Field::Secret));
    assert_eq!(
        stack.focused(),
        FocusTarget::Field(crate::chat_focus::Field::Secret)
    );
    stack.take::<SecretPrompt>();
    assert_eq!(stack.focused(), FocusTarget::Surface(OverlayKind::Trust));
}
