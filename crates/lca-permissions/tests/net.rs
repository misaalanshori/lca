//! `net` and `net-local` pattern validation (capability catalog,
//! ADR-0011): the rules a manifest must satisfy at install time and the
//! canonical local ranges the runtime checks against.

use lca_permissions::{
    LocalPattern, NetPattern, PatternError, is_local_address, normalize_ip, parse_local_pattern,
    parse_net_pattern,
};

// Verifies: FR-PERM-15 (a bare wildcard covering every host under `net`
// is rejected; so is a wildcard with a port pin).
#[test]
fn bare_wildcards_and_wildcard_ports_are_rejected() {
    assert!(matches!(
        parse_net_pattern("*"),
        Err(PatternError::BareWildcard)
    ));
    assert!(matches!(
        parse_net_pattern("*.example.com:8443"),
        Err(PatternError::WildcardWithPort)
    ));
}

#[test]
fn net_patterns_parse_and_match_with_port_rules() {
    let exact: NetPattern = parse_net_pattern("api.example.com").expect("exact");
    assert!(
        exact.matches("api.example.com", 443),
        "portless grants443 only"
    );
    assert!(!exact.matches("api.example.com", 8443));
    assert!(
        exact.matches("API.EXAMPLE.COM", 443),
        "matching is case-insensitive"
    );
    assert!(!exact.matches("other.example.com", 443), "exact is exact");

    let pinned: NetPattern = parse_net_pattern("build.example.com:8443").expect("pinned");
    assert!(pinned.matches("build.example.com", 8443));
    assert!(
        !pinned.matches("build.example.com", 443),
        "a pin replaces the default"
    );

    let wildcard: NetPattern = parse_net_pattern("*.example-cdn.com").expect("wildcard");
    assert!(wildcard.matches("assets.example-cdn.com", 443));
    // One or more labels in that position: a.b matches, the apex does not.
    assert!(wildcard.matches("a.b.example-cdn.com", 443));
    assert!(!wildcard.matches("example-cdn.com", 443));
    assert!(!wildcard.matches("evil-example-cdn.com", 443));
}

// Verifies: FR-PERM-14 (a net-local address outside the canonical local
// ranges is rejected at manifest validation; net-local cannot smuggle
// general internet access).
#[test]
fn local_patterns_refuse_non_local_ranges() {
    assert!(parse_local_pattern("192.168.0.0/16").is_ok());
    assert!(
        parse_local_pattern("100.64.0.0/10").is_ok(),
        "the tailnet case"
    );
    assert!(parse_local_pattern("127.0.0.1").is_ok());
    assert!(parse_local_pattern("localhost").is_ok());
    assert!(parse_local_pattern("*.local").is_ok());
    assert!(parse_local_pattern("fc00::/7").is_ok());

    for outside in ["8.8.8.0/24", "8.8.8.8", "0.0.0.0/0", "2001:4860::/32"] {
        assert!(
            matches!(
                parse_local_pattern(outside),
                Err(PatternError::OutOfRange { .. })
            ),
            "{outside} is not a local range"
        );
    }
    assert!(matches!(
        parse_local_pattern("example.com"),
        Err(PatternError::Invalid { .. })
    ));
}

#[test]
fn local_patterns_match_by_address_or_name() {
    let range: LocalPattern = parse_local_pattern("192.168.0.0/16").expect("cidr");
    assert!(range.matches_ip("192.168.4.7".parse().expect("ip")));
    assert!(!range.matches_ip("192.169.0.1".parse().expect("ip")));

    let localhost: LocalPattern = parse_local_pattern("localhost").expect("localhost");
    assert!(localhost.matches_name("localhost"));
    assert!(localhost.matches_ip("127.0.0.1".parse().expect("ip")));
    assert!(!localhost.matches_name("example.com"));
    // gh #415: `localhost` is the loopback range, not every address. A body
    // replaced by `true` would make the name grant the whole internet.
    assert!(!localhost.matches_ip("8.8.8.8".parse().expect("ip")));
    assert!(!localhost.matches_ip("192.168.1.1".parse().expect("ip")));

    let mdns: LocalPattern = parse_local_pattern("*.local").expect("mdns");
    assert!(mdns.matches_name("printer.local"));
    assert!(!mdns.matches_name("printer.example.com"));
}

// Verifies: FR-PERM-13's range set and FR-PERM-17 (IPv4-mapped IPv6 is
// normalized before any range check).
#[test]
fn the_canonical_local_ranges_cover_exactly_the_local_space() {
    for local in [
        "127.0.0.1",
        "0.0.0.0",
        "::",
        "64:ff9b::7f00:1",
        "64:ff9b::a9fe:a9fe",
        "2002:7f00:1::",
        "10.1.2.3",
        "172.16.9.9",
        "192.168.1.1",
        "169.254.0.1",
        "100.64.0.1",
        "::1",
        "fe80::1",
        "fd12:3456::1",
    ] {
        assert!(
            is_local_address(local.parse().expect("ip")),
            "{local} must be local"
        );
    }
    for public in [
        "8.8.8.8",
        "1.1.1.1",
        "172.15.0.1",
        "172.32.0.1",
        "100.63.0.1",
        // gh #415: one octet of a range is not the range. `192.0.2.1` (TEST-NET)
        // and `198.51.100.7` are public; only the exact `192.168`/`169.254` pairs
        // are local. The `&&`→`||` mutants made a first octet enough.
        "192.0.2.1",
        "198.51.100.7",
        "169.1.1.1",
        // ...and a *second* octet of `254` is not `169.254` either.
        "8.8.8.254",
        // IPv6: `fe00::/8` and anything with `0x80` in the second byte are not
        // the `fe80::/10` link-local block.
        "fe00::1",
        "2000:80::1",
        "::2",
        "2606::1",
        "2606:4700::1111",
        "64:ff9b::101:101",
    ] {
        assert!(
            !is_local_address(public.parse().expect("ip")),
            "{public} must NOT be local"
        );
    }

    // FR-PERM-17: a mapped address is unwrapped before checking, so
    // ::ffff:10.0.0.1 reads as local and ::ffff:8.8.8.8 does not.
    let mapped_local: std::net::IpAddr = "::ffff:10.0.0.1".parse().expect("ip");
    assert!(is_local_address(normalize_ip(mapped_local)));
    let mapped_public: std::net::IpAddr = "::ffff:8.8.8.8".parse().expect("ip");
    assert!(!is_local_address(normalize_ip(mapped_public)));
    assert_eq!(
        normalize_ip(mapped_local),
        "10.0.0.1".parse::<std::net::IpAddr>().expect("ip")
    );
    // Gh #777: NAT64 and 6to4 unwrap to the IPv4 address they carry.
    for (wrapped, plain) in [
        ("64:ff9b::7f00:1", "127.0.0.1"),
        ("64:ff9b::a9fe:a9fe", "169.254.169.254"),
        ("64:ff9b::101:101", "1.1.1.1"),
        ("2002:7f00:1::", "127.0.0.1"),
        ("2002:0101:0101::", "1.1.1.1"),
    ] {
        assert_eq!(
            normalize_ip(wrapped.parse().expect("ip")),
            plain.parse::<std::net::IpAddr>().expect("ip"),
            "{wrapped}"
        );
    }
}

// Verifies: gh #415 - a `NetPattern` prints as the user wrote it, because that
// is what a refusal and a grants list show. The `Display` body was replaceable by
// `Ok(Default::default())`: an empty string in every message.
#[test]
fn a_net_pattern_prints_as_it_was_written() {
    assert_eq!(
        format!("{}", parse_net_pattern("api.example.com").expect("exact")),
        "api.example.com"
    );
    assert_eq!(
        format!(
            "{}",
            parse_net_pattern("build.example.com:8443").expect("pinned")
        ),
        "build.example.com:8443"
    );
    assert_eq!(
        format!(
            "{}",
            parse_net_pattern("*.example-cdn.com").expect("wildcard")
        ),
        "*.example-cdn.com",
        "the wildcard keeps its `*.` in the printed form"
    );
    // Parsing normalizes case and a trailing dot; the print is the canonical
    // spelling, not the input text.
    assert_eq!(
        format!(
            "{}",
            parse_net_pattern("API.example.com.").expect("normalized")
        ),
        "api.example.com"
    );
}

// Verifies: gh #415 - a wildcard at the *edge*: the suffix itself is not a
// match, because the pattern promises at least one label before it. The
// `>`→`>=` mutant on the length comparison made the apex match.
#[test]
fn a_wildcard_pattern_does_not_match_its_own_suffix() {
    let wildcard: NetPattern = parse_net_pattern("*.example-cdn.com").expect("wildcard");
    assert!(!wildcard.matches_host("example-cdn.com"));
    assert!(
        !wildcard.matches_host(".example-cdn.com"),
        "the stored suffix with its dot and nothing before it is not a host"
    );
    assert!(!wildcard.matches_host("sub.example-cdn.com.example-cdn.com.x"));
    assert!(wildcard.matches_host("a.example-cdn.com"));
}

// Verifies: gh #415 - a CIDR whose *network* address is local but whose *last*
// address is not (or the reverse) is out of range: both ends decide. The
// `&&`→`||` mutant admitted `0.0.0.0/1` because its broadcast (127.255.255.255)
// is loopback.
#[test]
fn a_local_range_needs_both_ends_local() {
    assert!(matches!(
        parse_local_pattern("0.0.0.0/1"),
        Err(PatternError::OutOfRange { .. })
    ));
    assert!(matches!(
        parse_local_pattern("10.0.0.0/7"),
        Err(PatternError::OutOfRange { .. })
    ));
    assert!(matches!(
        parse_local_pattern("0.0.0.0/7"),
        Err(PatternError::OutOfRange { .. })
    ));
    assert!(parse_local_pattern("0.0.0.0/8").is_ok());
    assert!(parse_local_pattern("::/128").is_ok());
    assert!(matches!(
        parse_local_pattern("2002::/16"),
        Err(PatternError::OutOfRange { .. })
    ));
    // A /128 v6 prefix is one address: the host-bit mask is the identity, and
    // the arithmetic that computes it must not divide the prefix length.
    assert!(
        parse_local_pattern("::1/128").is_ok(),
        "a single loopback address is a local range"
    );
    assert!(parse_local_pattern("fe80::/10").is_ok());
}

// Verifies: gh #415 - the two ends of the IPv6 host-bit mask. A `/0` block has
// every bit as host bits (and the mask arithmetic there used to shift by 128,
// which panicked: a manifest or a store line could abort the process), while a
// `/128` has none - the address *is* the last one, which is what lets a
// single-host grant be spelled.
#[test]
fn the_ipv6_mask_handles_both_ends_of_the_prefix_range() {
    assert!(
        matches!(
            parse_local_pattern("::/0"),
            Err(PatternError::OutOfRange { .. })
        ),
        "the whole v6 space is not a local range, and it is a refusal - not a panic"
    );
    assert!(
        parse_local_pattern("::1/128").is_ok(),
        "a single loopback address is inside the loopback range"
    );
    assert!(parse_local_pattern("fe80::1/128").is_ok());
    assert!(matches!(
        parse_local_pattern("2001:db8::/32"),
        Err(PatternError::OutOfRange { .. })
    ));
}
