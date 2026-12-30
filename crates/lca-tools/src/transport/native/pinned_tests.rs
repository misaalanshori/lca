//! Split from `capabilities.rs` (cycle 7, P3).

use super::{GaiResolver, Name, PIN_TTL, PinnedAddress, PinnedResolver, Service};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

// Verifies: FR-PERM-13's pinning - a checked host resolves to exactly the
// addresses that were checked, so hyper cannot re-resolve to a local
// address between the rebinding check and the connect.
#[tokio::test]
async fn a_pinned_host_resolves_to_the_checked_address() {
    let mut pins: HashMap<String, PinnedAddress> = HashMap::new();
    pins.insert(
        "example.com".to_string(),
        PinnedAddress::fresh(vec![SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)),
            0,
        )]),
    );
    let mut resolver = PinnedResolver {
        inner: GaiResolver::new(),
        pins: Arc::new(Mutex::new(pins)),
    };
    let addrs: Vec<SocketAddr> = resolver
        .call("Example.COM".parse::<Name>().expect("name"))
        .await
        .expect("resolves")
        .collect();
    assert_eq!(addrs.len(), 1);
    assert_eq!(addrs[0].ip().to_string(), "203.0.113.7");
}

/// The address every row pins, far from localhost so a fall-through to the
/// system resolver is visible.
fn pinned_addr() -> Vec<SocketAddr> {
    vec![SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)),
        0,
    )]
}

fn resolver_with(host: &str, pin: PinnedAddress) -> PinnedResolver {
    let mut pins = HashMap::new();
    pins.insert(host.to_string(), pin);
    PinnedResolver {
        inner: GaiResolver::new(),
        pins: Arc::new(Mutex::new(pins)),
    }
}

// Verifies: gh #629 §3 - an expired pin is refused by the resolver, and a fresh
// capability check (which re-resolves and re-checks the host) replaces it. The
// resolver never re-resolves on its own: that lookup would carry no grant check,
// which is exactly the TOCTOU the pin exists to close.
#[tokio::test]
async fn a_pinned_address_is_re_resolved_after_its_ttl() {
    let mut expired = PinnedAddress::fresh(pinned_addr());
    expired.at = std::time::Instant::now() - PIN_TTL - std::time::Duration::from_secs(1);
    let resolver = resolver_with("stale.example", expired);
    let mut resolver = resolver;
    let err = resolver
        .call("stale.example".parse::<Name>().expect("name"))
        .await
        .expect_err("an expired pin is refused, not silently re-resolved");
    assert!(
        err.to_string().contains("expired") && err.to_string().contains("retry"),
        "the failure names the expiry and the recovery: {err}"
    );

    // The capability's next request re-resolves and re-checks the host, then
    // pins the result; that fresh pin is what the resolver serves.
    let new = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9)), 0);
    resolver
        .pins
        .lock()
        .expect("pins")
        .insert("stale.example".to_string(), PinnedAddress::fresh(vec![new]));
    let addrs: Vec<SocketAddr> = resolver
        .call("stale.example".parse::<Name>().expect("name"))
        .await
        .expect("a fresh pin answers")
        .collect();
    assert_eq!(addrs, vec![new]);
}

// Verifies: gh #629 §3 - a pin-protected host does not silently move. While the
// pin is fresh the resolver returns the checked address even for a name the
// system resolver would answer differently (`localhost`); once stale it refuses
// rather than falling through to that answer.
#[tokio::test]
async fn a_pin_protected_host_does_not_silently_move() {
    let mut resolver = resolver_with("localhost", PinnedAddress::fresh(pinned_addr()));
    let addrs: Vec<SocketAddr> = resolver
        .call("localhost".parse::<Name>().expect("name"))
        .await
        .expect("the fresh pin answers")
        .collect();
    assert_eq!(
        addrs,
        pinned_addr(),
        "the checked address, not the system resolver's 127.0.0.1"
    );

    resolver
        .pins
        .lock()
        .expect("pins")
        .get_mut("localhost")
        .expect("pin")
        .at = std::time::Instant::now() - PIN_TTL - std::time::Duration::from_secs(1);
    let err = resolver
        .call("localhost".parse::<Name>().expect("name"))
        .await
        .expect_err("a stale pin is not re-resolved");
    assert!(err.to_string().contains("expired"), "{err}");
}
