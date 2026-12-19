//! Rows for the trigger decorator chain (gh #408).
//!
//! Every row is a promise from the brief's test policy. The abort rows drive a
//! controllable fake rather than a clock, because "a stale row never lands" must be
//! deterministic on any machine.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::widgets::autocomplete::{AutocompleteItem, AutocompleteProvider, Suggestions};

/// How long a row waits for the fake's own "a query started" notification.
///
/// **An event, not a schedule** (gh #603). The rows used to spin
/// `while asked_bodies().is_empty() { yield_now() }` - a wait on the *scheduler*,
/// which on CI `43701559681` (macOS, head `5c7ef3c6`) had not scheduled the query
/// thread before the row called `answer`, so the answer panicked, the panic
/// poisoned the handle mutex, and the second thread's `expect("lock")` panicked
/// on the poison. A `recv_timeout` on a notification the fake sends *from*
/// `start` waits for the event itself, and a timeout is a **named harness
/// failure** rather than a poisoned mutex.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// A query whose answers the test releases by hand, so ordering is exact.
struct Manual {
    /// Every handle handed out, in start order.
    started: Mutex<Vec<Sender<QueryResult>>>,
    /// How many bodies this query was asked for, in order.
    asked: Mutex<Vec<String>>,
    /// One `()` per started query - the event the rows wait on instead of a spin.
    notify: Sender<()>,
    /// The receiving half of [`Self::notify`], read by [`Self::wait_until_started`].
    notified: Mutex<mpsc::Receiver<()>>,
}

impl Manual {
    fn new() -> Arc<Self> {
        let (notify, notified) = mpsc::channel();
        Arc::new(Self {
            started: Mutex::new(Vec::new()),
            asked: Mutex::new(Vec::new()),
            notify,
            notified: Mutex::new(notified),
        })
    }

    /// Every lock in the fake tolerates a poisoned neighbour: a row that panicked
    /// while holding one must not turn the *next* row's read into a `PoisonError`
    /// (gh #603's cascading second panic).
    fn lock<T>(cell: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        cell.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Wait for **one more** query to have started, as an event.
    ///
    /// One call per query, in start order, because the notifications are a **stream**
    /// rather than a level: a row that asked for "two more" after consuming the first
    /// waits for a third that never comes (measured while writing this row - the first
    /// version took a `count` and the superseded row deadlocked for its full timeout).
    ///
    /// `Err` is a named harness failure: the query thread was never scheduled within
    /// [`START_TIMEOUT`]. It says so instead of letting the caller's `answer` panic
    /// into a poisoned mutex, which is what CI `43701559681` showed (gh #603).
    fn wait_until_started(&self) -> Result<(), String> {
        self.wait_until_started_within(START_TIMEOUT)
    }

    /// [`Self::wait_until_started`] with the budget named by the caller, so the
    /// timeout path itself is reachable in a unit row instead of costing ten seconds.
    fn wait_until_started_within(&self, budget: Duration) -> Result<(), String> {
        Self::lock(&self.notified)
            .recv_timeout(budget)
            .map_err(|_| {
                format!(
                    "the query never started within {budget:?}; this is the harness, not the cache (gh #603)"
                )
            })
    }

    /// Answer query `index` with rows.
    ///
    /// Returns `Err` rather than panicking when no such query has started: a panic
    /// here is the class gh #603 removed, and the message names the fake, not the
    /// cache.
    fn answer(&self, index: usize, rows: Vec<AutocompleteItem>) -> Result<(), String> {
        let tx = Self::lock(&self.started).get(index).cloned();
        let Some(tx) = tx else {
            return Err(format!(
                "query {index} had not started ({} did); this is the harness, not the cache                  (gh #603) - wait for `wait_until_started` first",
                self.asked_bodies().len()
            ));
        };
        let _ = tx.send(QueryResult::Rows(rows));
        Ok(())
    }

    /// The bodies this query was asked for, in order.
    fn asked_bodies(&self) -> Vec<String> {
        Self::lock(&self.asked).clone()
    }
}

impl TriggerQuery for Manual {
    fn start(&self, token: &str, _signal: AbortSignal) -> QueryHandle {
        let (tx, rx) = mpsc::channel();
        Self::lock(&self.asked).push(token.to_string());
        Self::lock(&self.started).push(tx);
        // After the handle is recorded: a row released by this signal must find it.
        let _ = self.notify.send(());
        QueryHandle { rx }
    }
}

/// A query that answers immediately.
struct Instant(Vec<AutocompleteItem>);

impl TriggerQuery for Instant {
    fn start(&self, _token: &str, _signal: AbortSignal) -> QueryHandle {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(QueryResult::Rows(self.0.clone()));
        QueryHandle { rx }
    }
}

/// A query that fails.
struct Failing(&'static str);

impl TriggerQuery for Failing {
    fn start(&self, _token: &str, _signal: AbortSignal) -> QueryHandle {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(QueryResult::Failed(self.0.to_string()));
        QueryHandle { rx }
    }
}

/// A query that never answers **and keeps its channel open**, so the caller's wait
/// really runs out (gh #609).
///
/// The double this replaces dropped its sender on the way out, which the chain sees as
/// `Disconnected` and answers at once - so the row that says "a timeout is an error
/// row" was never timing out: measured, it returned in **112 µs** against its own
/// 20 ms budget. Holding the sender for a while makes the wait spend the budget, which
/// is the behaviour the row is named for. (The disconnected arm keeps the same copy -
/// "the query took too long" - which is its own small question, noted in gh #609's
/// report rather than changed here.)
struct SilentHeld;

impl TriggerQuery for SilentHeld {
    fn start(&self, _token: &str, _signal: AbortSignal) -> QueryHandle {
        let (tx, rx) = mpsc::channel();
        // The sender lives past the budget, then goes away with the thread. It is
        // moved into the thread, so its lifetime does not depend on when the thread
        // is scheduled - only on the sleep.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(tx);
        });
        QueryHandle { rx }
    }
}

/// A query that records the signal it was given, so abort can be observed.
struct SignalProbe {
    /// The signal of the last query.
    last: Mutex<Option<AbortSignal>>,
}

impl TriggerQuery for SignalProbe {
    fn start(&self, _token: &str, signal: AbortSignal) -> QueryHandle {
        *self.last.lock().expect("lock") = Some(signal);
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(QueryResult::Rows(Vec::new()));
        QueryHandle { rx }
    }
}

/// The inner provider records every delegation so "asked second" is observable.
struct RecordingInner {
    /// Delegated texts, in order.
    seen: Mutex<Vec<String>>,
}

impl RecordingInner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
        })
    }
}

impl AutocompleteProvider for RecordingInner {
    fn get_suggestions(&self, text: &str, _force: bool) -> Option<Suggestions> {
        self.seen.lock().expect("lock").push(text.to_string());
        Some(Suggestions {
            items: vec![AutocompleteItem {
                value: "from-inner".into(),
                label: "from-inner".into(),
                description: None,
                origin: Origin::Builtin,
                dim: false,
            }],
            prefix: text.to_string(),
            file_completion: false,
        })
    }
}

fn row(value: &str) -> AutocompleteItem {
    AutocompleteItem {
        value: value.into(),
        label: value.into(),
        description: None,
        origin: Origin::Builtin,
        dim: false,
    }
}

/// A chain with one `#` trigger wired to `query`, over a recording inner.
fn chain_with(query: Arc<dyn TriggerQuery>) -> (TriggerChain, Arc<RecordingInner>) {
    let inner = RecordingInner::new();
    let mut chain = TriggerChain::new(inner.clone(), Duration::from_secs(2));
    chain
        .register("#", "github-issues", query)
        .expect("`#` is a legal trigger");
    (chain, inner)
}

#[test]
fn a_registered_trigger_character_opens_the_popup_with_the_providers_rows() {
    let (chain, _) = chain_with(Arc::new(Instant(vec![row("#12"), row("#34")])));
    let suggestions = chain.get_suggestions("fix #1", false).expect("offers");
    assert_eq!(suggestions.items.len(), 2);
    assert_eq!(suggestions.items[0].value, "#12");
    assert_eq!(
        suggestions.prefix, "#1",
        "the accepted value replaces the token, not the line"
    );
}

#[test]
fn an_unregistered_trigger_character_does_not_open_the_popup() {
    let (chain, inner) = chain_with(Arc::new(Instant(vec![row("#12")])));
    // `?` belongs to nobody, so the inner provider decides.
    let _ = chain.get_suggestions("what ?x", false);
    assert_eq!(
        inner.seen.lock().expect("lock").as_slice(),
        ["what ?x"],
        "an unregistered character delegates instead of triggering"
    );
}

#[test]
fn rapid_typing_never_shows_stale_rows_for_an_aborted_query() {
    // The bug this seam exists to avoid: a stale row overwriting newer text. Both
    // queries are answered by this thread in a deliberate order, so the assertion
    // is "the *first* query answered last, and its row does not appear".
    let manual = Manual::new();
    let inner = RecordingInner::new();
    let mut built = TriggerChain::new(inner, Duration::from_secs(5));
    built
        .register("#", "github-issues", manual.clone())
        .expect("legal");
    let chain = Arc::new(built);

    // Keystroke 1: `#1`. Its query starts and stays in flight.
    let first = {
        let chain = Arc::clone(&chain);
        std::thread::spawn(move || chain.get_suggestions("fix #1", false))
    };
    manual.wait_until_started().expect("the first query starts");

    // Keystroke 2 supersedes it, and *its* query is answered first.
    let second = {
        let chain = Arc::clone(&chain);
        std::thread::spawn(move || chain.get_suggestions("fix #12", false))
    };
    manual
        .wait_until_started()
        .expect("the second query starts");
    manual
        .answer(1, vec![row("#12")])
        .expect("the second query's handle is there once it has started");
    let second = second.join().expect("second finished").expect("answered");

    // Only now does the first query answer - about text the user no longer has.
    manual
        .answer(0, vec![row("STALE")])
        .expect("the first query's handle is still there");
    let first = first.join().expect("first finished");

    assert_eq!(
        second.items[0].value, "#12",
        "the newer query's row is what the popup shows"
    );
    assert!(
        first.is_none(),
        "the superseded query's answer is discarded, not returned: {first:?}"
    );
    assert_eq!(
        manual.asked_bodies(),
        vec!["1".to_string(), "12".to_string()],
        "both queries were asked, in keystroke order"
    );
}

#[test]
fn an_aborted_older_failure_never_replaces_a_newer_answer() {
    // A failure or timeout from a superseded query is just as stale as rows
    // are: the generation check runs before the failure row is built, so the
    // older query cannot overwrite the newer query's popup.
    let manual = Manual::new();
    let inner = RecordingInner::new();
    let mut built = TriggerChain::new(inner, Duration::from_secs(5));
    built
        .register("#", "issues", manual.clone())
        .expect("legal");
    let chain = Arc::new(built);

    let first = {
        let chain = Arc::clone(&chain);
        std::thread::spawn(move || chain.get_suggestions("fix #1", false))
    };
    manual.wait_until_started().expect("first query starts");
    let second = {
        let chain = Arc::clone(&chain);
        std::thread::spawn(move || chain.get_suggestions("fix #12", false))
    };
    manual.wait_until_started().expect("second query starts");
    manual
        .answer(1, vec![row("#12")])
        .expect("second query answered");
    let second = second.join().expect("joined").expect("offers");
    assert_eq!(second.items[0].value, "#12");

    // The superseded first query now fails with a reason; its caller must be
    // told nothing rather than shown the stale failure as the current popup.
    let started = Manual::lock(&manual.started);
    let tx = started.first().cloned().expect("first handle exists");
    let _ = tx.send(QueryResult::Failed("the old query failed".to_string()));
    drop(started);
    let first = first.join().expect("joined");
    assert!(
        first.is_none(),
        "a superseded failure is discarded: {first:?}"
    );
}

#[test]
fn trigger_collisions_resolve_longest_prefix_first_and_never_steal_slash_or_at() {
    // Two legal prefixes, `#` and `##`: the longer one owns `##12`, and `#1`
    // still reaches the short one. Registered short-first so the assertion is
    // about the longest-prefix rule, not registration order.
    let inner = RecordingInner::new();
    let mut chain = TriggerChain::new(inner.clone(), Duration::from_secs(2));
    chain
        .register("#", "short", Arc::new(Instant(vec![row("short")])))
        .expect("legal");
    chain
        .register("##", "long", Arc::new(Instant(vec![row("long")])))
        .expect("`##` is a legal namespaced prefix");
    assert_eq!(chain.prefixes(), vec!["#".to_string(), "##".to_string()]);
    let long = chain.get_suggestions("##12", false).expect("offers");
    assert_eq!(long.items[0].value, "long");
    assert_eq!(long.prefix, "##12", "the whole token is replaced");
    let short = chain.get_suggestions("#12", false).expect("offers");
    assert_eq!(short.items[0].value, "short");

    // And the same when the longer prefix is registered first: length, not
    // registration order, decides.
    let inner_two = RecordingInner::new();
    let mut reversed = TriggerChain::new(inner_two, Duration::from_secs(2));
    reversed
        .register("##", "long", Arc::new(Instant(vec![row("long")])))
        .expect("legal");
    reversed
        .register("#", "short", Arc::new(Instant(vec![row("short")])))
        .expect("legal");
    let long = reversed.get_suggestions("##12", false).expect("offers");
    assert_eq!(long.items[0].value, "long");

    // `/`, `@`, whitespace and empty are refused by name and registered by
    // nobody; `/` at line start and `@` still reach the inner provider untouched.
    for (prefix, expected) in [
        ("/", TriggerRefusal::Slash),
        ("/cmd", TriggerRefusal::Slash),
        ("@", TriggerRefusal::At),
        ("@gh:", TriggerRefusal::At),
        ("", TriggerRefusal::Empty),
        ("a b", TriggerRefusal::Whitespace),
    ] {
        assert_eq!(
            chain.register(prefix, "hijack", Arc::new(Instant(vec![row("x")]))),
            Err(expected),
            "`{prefix}` must be refused"
        );
    }
    assert_eq!(chain.prefixes(), vec!["#".to_string(), "##".to_string()]);
    assert!(
        inner.seen.lock().expect("lock").is_empty(),
        "trigger-owned tokens never reach the inner provider"
    );
    let _ = chain.get_suggestions("/model", false);
    let _ = chain.get_suggestions("see @src", false);
    assert_eq!(
        inner.seen.lock().expect("lock").as_slice(),
        ["/model", "see @src"],
        "`/` and `@` still reach the inner provider"
    );
}

#[test]
fn a_namespaced_word_trigger_matches_its_whole_prefix() {
    // A word-shaped prefix (`issue:`) is legal and owns only tokens that start
    // with all of it; the body after the colon is what the query receives.
    let manual = Manual::new();
    let inner = RecordingInner::new();
    let mut chain = TriggerChain::new(inner, Duration::from_secs(2));
    chain
        .register("issue:", "tracker", manual.clone())
        .expect("a namespaced word is a legal prefix");
    let chain = Arc::new(chain);
    let asking = {
        let chain = Arc::clone(&chain);
        std::thread::spawn(move || chain.get_suggestions("issue:12", false))
    };
    manual.wait_until_started().expect("the query starts");
    assert_eq!(manual.asked_bodies(), vec!["12".to_string()]);
    manual.answer(0, vec![row("#12")]).expect("answer");
    let suggestions = asking.join().expect("joined").expect("offers");
    assert_eq!(suggestions.prefix, "issue:12");
    assert_eq!(suggestions.items[0].value, "#12");
}

#[test]
fn a_duplicate_prefix_replaces_rather_than_stacks() {
    let inner = RecordingInner::new();
    let mut chain = TriggerChain::new(inner, Duration::from_secs(2));
    chain
        .register("#", "first", Arc::new(Instant(vec![row("first")])))
        .expect("legal");
    chain
        .register("#", "second", Arc::new(Instant(vec![row("second")])))
        .expect("legal");
    assert_eq!(
        chain.prefixes(),
        vec!["#".to_string()],
        "one provider per prefix"
    );
    let suggestions = chain.get_suggestions("#", false).expect("offers");
    assert_eq!(suggestions.items[0].value, "second");
}

#[test]
fn a_slash_trigger_is_refused_at_registration() {
    let inner = RecordingInner::new();
    let mut chain = TriggerChain::new(inner, Duration::from_secs(1));
    assert_eq!(
        chain.register("/", "x", Arc::new(Instant(vec![]))),
        Err(TriggerRefusal::Slash),
        "`/` owns command completion"
    );
    assert!(chain.prefixes().is_empty());
}

#[test]
fn a_whitespace_trigger_is_refused_at_registration() {
    let inner = RecordingInner::new();
    let mut chain = TriggerChain::new(inner, Duration::from_secs(1));
    for prefix in [" ", "\t", "a b", "issue: "] {
        assert_eq!(
            chain.register(prefix, "x", Arc::new(Instant(vec![]))),
            Err(TriggerRefusal::Whitespace),
            "{prefix:?} cannot contain whitespace"
        );
    }
    assert!(chain.prefixes().is_empty());
}

#[test]
fn an_at_trigger_is_refused_at_registration() {
    let inner = RecordingInner::new();
    let mut chain = TriggerChain::new(inner, Duration::from_secs(1));
    for prefix in ["@", "@gh:", "@issue"] {
        assert_eq!(
            chain.register(prefix, "x", Arc::new(Instant(vec![]))),
            Err(TriggerRefusal::At),
            "{prefix:?} would steal attachment completion"
        );
    }
    assert!(chain.prefixes().is_empty());
}

#[test]
fn an_empty_trigger_is_refused_at_registration() {
    let inner = RecordingInner::new();
    let mut chain = TriggerChain::new(inner, Duration::from_secs(1));
    assert_eq!(
        chain.register("", "x", Arc::new(Instant(vec![]))),
        Err(TriggerRefusal::Empty)
    );
    assert!(chain.prefixes().is_empty());
}

#[test]
fn an_oversized_result_is_refused_as_one_named_dim_row() {
    // The host enforces the row cap: an answer over it is refused by name as a
    // single dim row, never silently truncated or painted whole.
    let huge: Vec<AutocompleteItem> = (0..=MAX_TRIGGER_ROWS)
        .map(|index| row(&format!("#{index}")))
        .collect();
    let (chain, _) = chain_with(Arc::new(Instant(huge)));
    let suggestions = chain
        .get_suggestions("#1", false)
        .expect("a refusal row, not none");
    assert_eq!(suggestions.items.len(), 1, "one row names the refusal");
    assert!(suggestions.items[0].dim);
    assert_eq!(suggestions.items[0].label, "(unavailable)");
    let reason = suggestions.items[0]
        .description
        .as_deref()
        .expect("the refusal says why");
    assert!(
        reason.contains("rows") && reason.contains(&MAX_TRIGGER_ROWS.to_string()),
        "the refusal names the count and the cap: {reason}"
    );
    assert_eq!(suggestions.items[0].value, "#1");

    // Exactly at the cap is legal, so the boundary is the over-cap case.
    let at_cap: Vec<AutocompleteItem> = (0..MAX_TRIGGER_ROWS)
        .map(|index| row(&format!("#{index}")))
        .collect();
    let (chain, _) = chain_with(Arc::new(Instant(at_cap)));
    let suggestions = chain.get_suggestions("#1", false).expect("offers");
    assert_eq!(suggestions.items.len(), MAX_TRIGGER_ROWS);
}

#[test]
fn rows_are_typed_with_an_origin_tag() {
    let (chain, _) = chain_with(Arc::new(Instant(vec![row("#12")])));
    let suggestions = chain.get_suggestions("#1", false).expect("offers");
    // Gh #386 gap 1b: the field is a typed `Origin`, not a pre-formatted
    // string - so the assertion is on the *kind*, and the renderer owns the
    // spelling (`origin.tag()`).
    assert_eq!(
        suggestions.items[0].origin,
        super::super::Origin::Extension("github-issues".to_string()),
        "the row says which extension it came from, as a typed field"
    );
    assert_eq!(
        suggestions.items[0].origin.tag().as_deref(),
        Some("extension: github-issues"),
        "and the renderer spells it"
    );
    assert!(
        !suggestions.items[0].dim,
        "a real row is not the unavailable row"
    );
}

#[test]
fn a_failing_trigger_query_shows_one_dim_unavailable_row() {
    let (chain, _) = chain_with(Arc::new(Failing("gh is not installed")));
    let suggestions = chain
        .get_suggestions("#1", false)
        .expect("one row, not none");
    assert_eq!(suggestions.items.len(), 1, "never a modal, never silent");
    assert_eq!(suggestions.items[0].label, "(unavailable)");
    assert!(suggestions.items[0].dim, "the row is dim, not a choice");
    assert_eq!(
        suggestions.items[0].description.as_deref(),
        Some("gh is not installed"),
        "the reason is the user's copy, not the subsystem's"
    );
    assert_eq!(
        suggestions.items[0].value, "#1",
        "accepting it re-inserts what the user typed, so Tab cannot delete text"
    );
}

#[test]
fn a_slow_trigger_query_times_out_by_name() {
    // The chain's budget is what ends the wait; hitting it *is* the measurement.
    //
    // Gh #609: the upper half of this row used to be a stopwatch (`< 2 s`) on a
    // 20 ms budget, which is a claim about the machine - a loaded box can take a
    // second to schedule this thread and the product would still be right. What is
    // left is the half the machine cannot fake, stated as a **relation to the
    // product's own value**: the chain waits *at least* its budget before it reports
    // a timeout, so a chain that gives up instantly (and would report every slow
    // provider as timed out) fails here, while `SilentHeld` - a provider that keeps
    // its channel open and never answers - makes "a row came back at all" proof that
    // the budget, not the provider, ended the wait. The upper half is nextest's slow-timeout (60 s), which
    // is the harness's ceiling rather than a claim about this box.
    const BUDGET: Duration = Duration::from_millis(20);
    let inner = RecordingInner::new();
    let mut chain = TriggerChain::new(inner, BUDGET);
    chain
        .register("#", "slow", Arc::new(SilentHeld))
        .expect("legal");
    let started = std::time::Instant::now();
    let suggestions = chain
        .get_suggestions("#1", false)
        .expect("a row, not a hang");
    assert!(
        started.elapsed() >= BUDGET,
        "the budget is spent before the timeout row appears, not skipped: {:?} for a {BUDGET:?} budget",
        started.elapsed()
    );
    assert_eq!(suggestions.items.len(), 1);
    assert!(suggestions.items[0].dim);
    assert_eq!(suggestions.items[0].label, "(unavailable)");
    assert_eq!(
        suggestions.items[0].description.as_deref(),
        Some("the query took too long")
    );
}

#[test]
fn an_unchanged_token_is_answered_from_the_cache_with_no_second_query() {
    let manual = Manual::new();
    let (chain, _) = chain_with(manual.clone());
    // First call starts a query; answer it so the cache fills.
    let chain = Arc::new(chain);
    let c = chain.clone();
    let started = std::thread::spawn(move || c.get_suggestions("#1", false));
    manual
        .wait_until_started()
        .expect("the first query starts before its handle is answered");
    manual
        .answer(0, vec![row("#12")])
        .expect("and the handle is there once it has started");
    let first = started.join().expect("joined").expect("answered");
    assert_eq!(first.items[0].value, "#12");

    // Same token again: zero new queries, and the counters say so.
    let again = chain.get_suggestions("#1", false).expect("served");
    assert_eq!(again.items[0].value, "#12");
    let stats = chain.stats();
    assert_eq!(stats.queries, 1, "the second call started no query");
    assert_eq!(stats.cache_hits, 1, "and it was a cache hit");
    assert_eq!(
        manual.asked_bodies(),
        vec!["1".to_string()],
        "the query was asked once"
    );
}

// Verifies: gh #603 row 4 - **the failure mode CI `43701559681` showed is now a named
// message rather than a poisoned mutex.** That run's cascade was: the query thread had
// not started, so `answer`'s `expect("that query started")` panicked while holding the
// handle mutex, and the *second* thread's `expect("lock")` then panicked on the poison -
// two failures, the second one hiding the first. Three clauses pin the remedy:
//
// 1. waiting for the event times out as a **harness** statement, not a cache claim;
// 2. answering a query that never started returns `Err` naming what to do, and does
//    **not** panic;
// 3. the fake is still usable afterwards - the mutex was not poisoned, so the row that
//    follows the failure reads real state instead of a `PoisonError`.
#[test]
fn a_query_that_never_starts_is_named_rather_than_poisoning_the_mutex() {
    let manual = Manual::new();

    // 1. Nothing has started, and the wait says so in its own words.
    let timed_out = manual
        .wait_until_started_within(Duration::from_millis(50))
        .expect_err("no query was ever started, so the wait cannot be satisfied");
    assert!(
        timed_out.contains("this is the harness, not the cache"),
        "the timeout must name the harness as the cause: {timed_out}"
    );
    assert!(
        timed_out.contains("gh #603"),
        "and point at the row that removed the poison: {timed_out}"
    );

    // 2. Answering a query that never started is an `Err`, never a panic.
    let unanswered = manual
        .answer(0, vec![row("#12")])
        .expect_err("query 0 was never handed out");
    assert!(
        unanswered.contains("had not started"),
        "the message must say the query had not started: {unanswered}"
    );
    assert!(
        unanswered.contains("wait_until_started"),
        "and what to do about it: {unanswered}"
    );

    // 3. The fake survived both failures: its own state is readable (a poisoned
    //    mutex would panic here), and a query driven through the **real chain** can
    //    still start and be answered. This is the clause a `PoisonError` fails, and
    //    it is driven end to end rather than by poking the fake directly.
    assert!(
        manual.asked_bodies().is_empty(),
        "the fake's own state is readable after the failures, not poisoned"
    );
    let (chain, _) = chain_with(manual.clone());
    let chain = Arc::new(chain);
    let asked = {
        let chain = Arc::clone(&chain);
        std::thread::spawn(move || chain.get_suggestions("#1", false))
    };
    manual
        .wait_until_started()
        .expect("the chain starts a query");
    manual
        .answer(0, vec![row("#12")])
        .expect("and its handle is answerable once the query has started");
    let answered = asked.join().expect("the answering thread finished");
    assert_eq!(
        answered.expect("the chain offers rows").items[0].value,
        "#12",
        "the fake still works after a named failure - it is not poisoned"
    );
}

#[test]
fn a_trigger_with_no_rows_delegates_down_the_chain() {
    // pi's example falls through when its trigger matches nothing, so a `#` with no
    // issue still completes paths instead of swallowing the keystroke.
    let (chain, inner) = chain_with(Arc::new(Instant(Vec::new())));
    let _ = chain.get_suggestions("#zzz", false);
    assert_eq!(
        inner.seen.lock().expect("lock").as_slice(),
        ["#zzz"],
        "an empty result delegates rather than closing the popup"
    );
}

#[test]
fn a_slash_at_line_start_keeps_command_priority() {
    let (chain, inner) = chain_with(Arc::new(Instant(vec![row("#12")])));
    let _ = chain.get_suggestions("/mod", false);
    assert_eq!(
        inner.seen.lock().expect("lock").as_slice(),
        ["/mod"],
        "`/` reaches the command provider untouched"
    );
}

#[test]
fn an_at_sign_keeps_attachment_priority() {
    // `@` is the built-in provider's, and pi's whitespace rule for attachments must
    // keep priority over any registered trigger (gh #408 rule 4).
    let (chain, inner) = chain_with(Arc::new(Instant(vec![row("#12")])));
    let _ = chain.get_suggestions("see @src", false);
    assert_eq!(
        inner.seen.lock().expect("lock").as_slice(),
        ["see @src"],
        "`@` is never claimed by a registered trigger"
    );
}

#[test]
fn a_token_is_everything_after_the_last_boundary() {
    assert_eq!(TriggerChain::trailing_token("fix #12"), "#12");
    assert_eq!(TriggerChain::trailing_token("#12"), "#12");
    // Prose wrappers, as pi allows: "(@src/foo" and "`@src/foo".
    assert_eq!(TriggerChain::trailing_token("see (#12"), "#12");
    assert_eq!(TriggerChain::trailing_token("see `#12"), "#12");
    assert_eq!(TriggerChain::trailing_token("nothing"), "nothing");
    assert_eq!(TriggerChain::trailing_token(""), "");
}

#[test]
fn a_query_is_told_when_it_has_been_superseded() {
    let probe = Arc::new(SignalProbe {
        last: Mutex::new(None),
    });
    let (chain, _) = chain_with(probe.clone());
    // One query: not aborted yet.
    let _ = chain.get_suggestions("#1", false);
    let first = probe.last.lock().expect("lock").clone().expect("a signal");
    assert!(!first.aborted(), "the current query is not aborted");
    // A different token supersedes it.
    let _ = chain.get_suggestions("#2", false);
    assert!(
        first.aborted(),
        "the older query now reports aborted, so it can stop early"
    );
}

#[test]
fn every_refusal_names_what_to_do() {
    // Error copy says what to do, not what the subsystem called the failure.
    assert!(TriggerRefusal::Slash.to_string().contains("pick another"));
    assert!(TriggerRefusal::At.to_string().contains("pick another"));
    assert!(
        TriggerRefusal::Whitespace
            .to_string()
            .contains("cannot appear in a trigger")
    );
    assert!(
        TriggerRefusal::Empty
            .to_string()
            .contains("pick a character or word")
    );
}
