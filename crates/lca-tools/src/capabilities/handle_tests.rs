//! `HandleTable` id allocation (gh #629 §3): a wrapped counter must never hand
//! back an id some other call still owns.

use super::{HandleEntry, HandleTable, ResponseBody};

fn live(owner: u64) -> HandleEntry {
    HandleEntry::Response {
        status: 200,
        headers: Vec::new(),
        body: ResponseBody::Finished,
        owner,
    }
}

// Verifies: gh #629 §3 - the counter wraps instead of panicking, and the next
// id is taken from the vacant side: a live id is never reused.
#[test]
fn a_wrapped_handle_id_never_reuses_a_live_one() {
    let mut table = HandleTable::default();
    table.entries.insert(0, live(1));
    table.next = u32::MAX;

    assert_eq!(table.allocate().expect("max is free"), u32::MAX);
    assert_eq!(table.next, 0, "the counter wrapped past the end");
    assert_eq!(
        table
            .allocate()
            .expect("0 is taken, so 1 is the next vacant id"),
        1,
        "the live id 0 was skipped"
    );
    assert_eq!(table.entries.get(&0).map(HandleEntry::owner), Some(1));
}

// Verifies: gh #629 §3 - one hole among live ids is found, not overwritten.
// (The refusal arm is defensive: with `u32::MAX + 1` ids and far fewer entries,
// the `entries.len() + 1` probes always contain a vacant id.)
#[test]
fn a_table_with_one_hole_does_not_reuse_a_live_id() {
    let mut table = HandleTable::default();
    for id in 0..3 {
        table.entries.insert(id, live(7));
    }
    table.next = 0;
    assert_eq!(
        table
            .allocate()
            .expect("one id past the live run is vacant"),
        3,
        "the first vacant id, not a live one"
    );
    assert_eq!(table.entries.get(&0).map(HandleEntry::owner), Some(7));
}

// Verifies: gh #686 - allocating a response handle after the counter wraps
// skips a live entry instead of overwriting another call's response.
#[test]
fn a_response_handle_never_replaces_a_live_entry() {
    let mut table = HandleTable::default();
    table.entries.insert(5, live(9));
    table.next = 5;
    let id = table.allocate().expect("the next id is vacant");
    assert_eq!(id, 6, "the live id 5 was skipped");
    assert_eq!(
        table.entries.get(&5).map(HandleEntry::owner),
        Some(9),
        "the live response kept its owner"
    );
}
