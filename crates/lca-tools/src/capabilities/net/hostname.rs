//! Name-only address checks for a transport that cannot see addresses
//! (gh #686): a browser hides the resolved address of a name, so the web build
//! decides from the spelling of the host alone and never calls the system
//! resolver.

use std::net::IpAddr;

use lca_permissions::{is_local_address, normalize_ip};

/// How many local suffixes a host may sit under without a lookup.
const LOCAL_SUFFIXES: &[&str] = &["localhost", "local", "internal", "lan", "home.arpa"];

/// Decide from `host`'s spelling alone: `Ok` carries the public IP literal when
/// the host is one (nothing else is checked or pinned), and `Err` is the
/// refusal sentence.
pub(super) fn check(host: &str) -> Result<Vec<IpAddr>, String> {
    // One trailing dot is the same DNS name; remove it before the checks.
    let host = host.strip_suffix('.').unwrap_or(host);
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        let ip = normalize_ip(ip);
        if is_local_address(ip) {
            return Err(format!("rebinding: {host} is a local address"));
        }
        return Ok(vec![ip]);
    }
    let last = host.rsplit('.').next().unwrap_or(host);
    if is_numeric_label(last) {
        return Err(format!(
            "rebinding: {host} is a number, which a browser reads as an address"
        ));
    }
    if !host.contains('.') || under_local_suffix(host) {
        return Err(format!("rebinding: {host} names a local host"));
    }
    if !host
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
    {
        return Err(format!("{host} has a character a host name cannot have"));
    }
    Ok(Vec::new())
}

fn is_numeric_label(label: &str) -> bool {
    if !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_digit()) {
        return true;
    }
    let Some(hex) = label.strip_prefix("0x") else {
        return false;
    };
    !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn under_local_suffix(host: &str) -> bool {
    LOCAL_SUFFIXES
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}
