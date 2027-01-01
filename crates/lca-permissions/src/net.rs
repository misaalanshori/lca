//! `net` and `net-local` pattern validation and the canonical local
//! ranges (capability catalog, ADR-0011). The catalog is normative for
//! the list; this module is its single implementation.

use std::net::IpAddr;
use std::str::FromStr;

use ipnet::IpNet;

/// Why a manifest pattern was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    /// A bare `*` covers every host; a consent screen cannot evaluate it
    /// (FR-PERM-15).
    #[error("a bare `*` is rejected: the consent screen must name something evaluable")]
    BareWildcard,
    /// A wildcard already grants broadly; a port pin on top of it is
    /// rejected at manifest validation (capability catalog).
    #[error("a wildcard pattern may not pin a port")]
    WildcardWithPort,
    /// A `net-local` range outside the canonical local blocks (FR-PERM-14).
    #[error("`{value}` is outside the local ranges: {value} cannot be a net-local grant")]
    OutOfRange {
        /// The offending pattern text.
        value: String,
    },
    /// Unparseable pattern text.
    #[error("invalid pattern `{value}`: {reason}")]
    Invalid {
        /// The offending pattern text.
        value: String,
        /// Why it failed.
        reason: String,
    },
}

/// One `net` host pattern: exact hostname or `*.` wildcard, optionally
/// pinning a non-default port (portless grants HTTPS/443 only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetPattern {
    host: String,
    port: Option<u16>,
    wildcard: bool,
}

impl std::fmt::Display for NetPattern {
    /// The pattern as the user would write it: `host`, `host:port`, or
    /// `*.example.com[:port]`. Not the inverse of `parse_net_pattern` for
    /// every accepted spelling (case and a trailing dot normalize away), but
    /// exactly what a refusal or a grant list should print.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let host = if self.wildcard {
            format!("*{}", self.host)
        } else {
            self.host.clone()
        };
        match self.port {
            Some(port) => write!(formatter, "{host}:{port}"),
            None => write!(formatter, "{host}"),
        }
    }
}

impl NetPattern {
    /// Does this pattern cover the hostname, before port rules? A match
    /// here puts the request under `net`'s rules even when the port then
    /// fails them (FR-PERM-5 needs the distinction).
    pub fn matches_host(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase().trim_end_matches('.').to_string();
        if self.wildcard {
            let suffix = &self.host; // stored with the leading dot: ".example.com"
            host.ends_with(suffix) && host.len() > suffix.len()
        } else {
            host == self.host
        }
    }

    /// Does this pattern grant `host:port`? Case-insensitive, trailing
    /// dot tolerated.
    pub fn matches(&self, host: &str, port: u16) -> bool {
        if !self.matches_host(host) {
            return false;
        }
        match self.port {
            Some(pinned) => port == pinned,
            None => port == 443,
        }
    }
}

/// Parse a `net` manifest entry.
pub fn parse_net_pattern(value: &str) -> Result<NetPattern, PatternError> {
    let invalid = |reason: &str| PatternError::Invalid {
        value: value.to_string(),
        reason: reason.to_string(),
    };
    if value == "*" {
        return Err(PatternError::BareWildcard);
    }
    let (host_part, port) = match value.rsplit_once(':') {
        Some((host, port)) => {
            if host.contains('*') {
                return Err(PatternError::WildcardWithPort);
            }
            let port: u16 = port.parse().map_err(|_| invalid("port is not a number"))?;
            (host, Some(port))
        }
        None => (value, None),
    };
    let wildcard = host_part.starts_with("*.");
    // Case and a trailing dot normalize away (a DNS name is the same name with
    // or without it); `matches_host` trims the *host* the same way, so a pattern
    // spelled with a dot would otherwise be one that can never match.
    let host = host_part
        .trim_start_matches('*')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    // Every `*` was trimmed above, so an all-star host arrives here empty; a
    // literal `*` was refused as `BareWildcard` before the split.
    if host.is_empty() {
        return Err(invalid("not a hostname"));
    }
    // Bare single labels are refused except `localhost`, the one real
    // name without a dot; everything else that short is fs vocabulary
    // (`workspace`) or nonsense, and `net-local` owns local names anyway.
    if !host.contains('.') && !host.contains(':') && !host.eq_ignore_ascii_case("localhost") {
        return Err(invalid("not a hostname"));
    }

    Ok(NetPattern {
        host: host.to_string(),
        port,
        wildcard,
    })
}

/// One `net-local` entry: a CIDR/literal inside the canonical ranges,
/// `localhost`, or an mDNS `.local` name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalPattern {
    /// A CIDR range (or single address) within the local blocks.
    Cidr(IpNet),
    /// The `localhost` name (or loopback addresses).
    Localhost,
    /// An mDNS-style `.local` hostname.
    Mdns,
}

impl LocalPattern {
    /// Match a resolved IP address.
    pub fn matches_ip(&self, ip: IpAddr) -> bool {
        match self {
            LocalPattern::Cidr(net) => net.contains(&normalize_ip(ip)),
            LocalPattern::Localhost => is_loopback(ip),
            LocalPattern::Mdns => false,
        }
    }

    /// Match a hostname (no DNS here: names resolve at request time and
    /// the result is checked as an address too).
    pub fn matches_name(&self, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        match self {
            LocalPattern::Localhost => name == "localhost",
            LocalPattern::Mdns => name.ends_with(".local"),
            LocalPattern::Cidr(_) => false,
        }
    }
}

/// Parse a `net-local` manifest entry, refusing anything outside the
/// canonical local ranges (FR-PERM-14).
pub fn parse_local_pattern(value: &str) -> Result<LocalPattern, PatternError> {
    let invalid = |reason: &str| PatternError::Invalid {
        value: value.to_string(),
        reason: reason.to_string(),
    };
    if value == "localhost" {
        return Ok(LocalPattern::Localhost);
    }
    if value == "*.local" {
        return Ok(LocalPattern::Mdns);
    }
    // A bare address is the single-host network: `IpNet` implements
    // `From<IpAddr>` as `/32` for v4 and `/128` for v6, so there is no fallible
    // prefix constructor here to `expect` on (gh #558).
    let net = match IpAddr::from_str(value) {
        Ok(addr) => IpNet::from(addr),
        Err(_) => IpNet::from_str(value).map_err(|err| invalid(&err.to_string()))?,
    };

    if inside_one_local_block(&net) {
        return Ok(LocalPattern::Cidr(net));
    }
    Err(PatternError::OutOfRange {
        value: value.to_string(),
    })
}

/// Whether `net` lies completely inside one canonical local block (gh #777).
fn inside_one_local_block(net: &IpNet) -> bool {
    match net {
        IpNet::V4(v4) => {
            let prefix = u32::from(v4.prefix_len());
            let network = u32::from(v4.network());
            const BLOCKS: [(u32, u32); 7] = [
                (0x0000_0000, 8),
                (0x0a00_0000, 8),
                (0x6440_0000, 10),
                (0x7f00_0000, 8),
                (0xa9fe_0000, 16),
                (0xac10_0000, 12),
                (0xc0a8_0000, 16),
            ];
            BLOCKS
                .iter()
                .any(|(base, block)| prefix >= *block && (network >> (32 - *block)) == (*base >> (32 - *block)))
        }
        IpNet::V6(v6) => {
            let prefix = u32::from(v6.prefix_len());
            let network = u128::from(v6.network());
            // IPv4-mapped ranges map to their IPv4 block (FR-PERM-17).
            if prefix >= 96 && network >> 32 == 0xffff {
                let v4 = ipnet::Ipv4Net::new(
                    std::net::Ipv4Addr::from((network & 0xffff_ffff) as u32),
                    (prefix - 96) as u8,
                );
                if let Ok(v4) = v4 {
                    return inside_one_local_block(&IpNet::V4(v4));
                }
            }
            let fc00 = 0xfc00_u128 << 112;
            let fe80 = 0xfe80_u128 << 112;
            let blocks: [(u128, u32); 4] = [(0, 128), (1, 128), (fc00, 7), (fe80, 10)];
            blocks
                .iter()
                .any(|(base, block)| prefix >= *block && (network >> (128 - *block)) == (*base >> (128 - *block)))
        }
    }
}

/// Unwrap an IPv4-mapped IPv6 address before any range check
/// (FR-PERM-17).
pub fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return IpAddr::V4(v4);
            }
            let bytes = v6.octets();
            // NAT64 64:ff9b::/96 carries the IPv4 address in the last 32 bits.
            if bytes[..12] == [0x00, 0x64, 0xff, 0x9b, 0, 0, 0, 0, 0, 0, 0, 0] {
                return IpAddr::V4(std::net::Ipv4Addr::new(
                    bytes[12], bytes[13], bytes[14], bytes[15],
                ));
            }
            // 6to4 2002::/16 carries the IPv4 address in bits 16..47.
            if bytes[0] == 0x20 && bytes[1] == 0x02 {
                return IpAddr::V4(std::net::Ipv4Addr::new(
                    bytes[2], bytes[3], bytes[4], bytes[5],
                ));
            }
            ip
        }
        _ => ip,
    }
}

fn is_loopback(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        IpAddr::V4(v4) => v4.octets()[0] == 127,
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

/// The canonical local ranges, the one normative list for `net-local`
/// grants and `net`'s rebinding check (capability catalog):
/// IPv4 loopback `127.0.0.0/8`, private `10/8` `172.16/12` `192.168/16`,
/// link-local `169.254/16`, carrier-grade NAT `100.64/10`; IPv6 loopback
/// `::1`, link-local `fe80::/10`, unique-local `fc00::/7`.
/// IPv4-mapped IPv6 addresses are normalized first (FR-PERM-17).
pub fn is_local_address(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 0
                || o[0] == 127
                || o[0] == 10
                || (o[0] == 172 && (16..=31).contains(&o[1]))
                || (o[0] == 192 && o[1] == 168)
                || (o[0] == 169 && o[1] == 254)
                || (o[0] == 100 && (64..=127).contains(&o[1]))
        }
        IpAddr::V6(v6) => {
            let b = v6.octets();
            v6.is_loopback()
                || v6.is_unspecified()
                || (b[0] & 0xfe) == 0xfc // fc00::/7 unique local
                || (b[0] == 0xfe && (b[1] & 0xc0) == 0x80) // fe80::/10 link-local
        }
    }
}
