//! The pinned-DNS resolver (gh #629 §3, FR-PERM-13, ADR-0025): returns the
//! addresses the rebinding check saw, never a fresh lookup.

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use hyper_util::client::legacy::connect::dns::{GaiResolver, Name};
use tower_service::Service;

/// A resolver that returns the address `Capabilities` already checked for a
/// hostname, so hyper cannot re-resolve to a different address between the
/// rebinding check and the connect (FR-PERM-13, ADR-0011). A name with no pin
/// falls through to the system resolver.
#[derive(Clone)]
pub(crate) struct PinnedResolver {
    pub(super) inner: GaiResolver,
    pub(super) pins: Arc<Mutex<HashMap<String, PinnedAddress>>>,
}

/// One host's checked addresses and when the check was made (gh #629 §3).
///
/// The addresses are what the capability's rebinding/range check saw; the
/// resolver returns exactly them for [`PIN_TTL`] so the connect cannot be
/// re-resolved behind that check. After the TTL the resolver **refuses** the
/// stale pin instead of resolving on its own: a fresh resolution has no grant
/// check attached to it, so silently connecting to whatever DNS now answers
/// would be the TOCTOU the pin exists to close. The next capability request
/// re-resolves and re-checks the host, then overwrites the pin - which is how a
/// provider that moved behind its CDN recovers without a restart.
#[derive(Clone)]
pub(crate) struct PinnedAddress {
    pub(super) addrs: Vec<SocketAddr>,
    pub(super) at: std::time::Instant,
}

impl PinnedAddress {
    pub(super) fn fresh(addrs: Vec<SocketAddr>) -> PinnedAddress {
        PinnedAddress {
            addrs,
            at: std::time::Instant::now(),
        }
    }
}

/// How long a checked address may be used without a fresh capability check
/// (gh #629 §3). Five minutes: longer than a provider's usual DNS TTL turnover
/// and shorter than a session, and a normal request re-pins long before it.
pub(super) const PIN_TTL: std::time::Duration = std::time::Duration::from_secs(300);

impl Service<Name> for PinnedResolver {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, name: Name) -> Self::Future {
        let host = name.as_str().to_ascii_lowercase();
        let pinned = self
            .pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&host)
            .cloned();
        if let Some(pin) = pinned {
            if pin.at.elapsed() <= PIN_TTL {
                return Box::pin(async move { Ok(pin.addrs.into_iter()) });
            }
            // Deliberately no fall-through to `inner`: this host was pinned
            // because its addresses were checked, and a resolver-level
            // re-resolution would bypass that check.
            let message = format!(
                "the checked address for `{host}` expired after {}s; the request was refused \
                 rather than re-resolved without its grant check - retry it",
                PIN_TTL.as_secs()
            );
            return Box::pin(async move { Err(std::io::Error::other(message)) });
        }
        let future = self.inner.call(name);
        Box::pin(async move {
            let addrs = future.await?;
            Ok(addrs.collect::<Vec<_>>().into_iter())
        })
    }
}

#[cfg(test)]
#[path = "pinned_tests.rs"]
mod pinned_tests;
