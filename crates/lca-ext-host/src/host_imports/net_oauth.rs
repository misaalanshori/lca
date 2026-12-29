//! The **network and identity** domains: `net` (one body instantiated per
//! world, gh #302), `oauth`, `credentials`, and the `log` the provider world
//! imports (FR-PERM-6/7, ADR-0012).

use lca_protocol::CapabilityError;

use crate::HostState;

use lca_ext_abi::host::provider::lca::host as provider_host;

fn net_error(err: CapabilityError) -> provider_host::net::Error {
    use provider_host::net::Error as E;
    match err {
        CapabilityError::Permission(detail) => E::Permission(detail),
        CapabilityError::NotGranted(detail) => E::NotGranted(detail),
        CapabilityError::NotFound(detail) => E::Invalid(detail),
        CapabilityError::Io(detail) => E::Io(detail),
        CapabilityError::Invalid(detail) => E::Invalid(detail),
        CapabilityError::Timeout(detail) => E::Io(format!("timed out: {detail}")),
    }
}

/// The tool world's `net` error type carries the same variants as the
/// provider world's (both come from `wit/deps/lca-host`), so one mapping
/// is derived from the other rather than restated - a variant added to the
/// WIT then breaks exactly one match, not two.
fn net_error_tool(err: CapabilityError) -> tool_host_net::Error {
    use tool_host_net::Error as E;
    match net_error(err) {
        provider_host_net::Error::Permission(detail) => E::Permission(detail),
        provider_host_net::Error::NotGranted(detail) => E::NotGranted(detail),
        provider_host_net::Error::Dns(detail) => E::Dns(detail),
        provider_host_net::Error::Tls(detail) => E::Tls(detail),
        provider_host_net::Error::Io(detail) => E::Io(detail),
        provider_host_net::Error::Invalid(detail) => E::Invalid(detail),
    }
}

/// The `command` world's net error type is the same WIT shape as the tool
/// world's, generated per world; map through the shared error rather than
/// restating the match a third time.
fn net_error_command(err: CapabilityError) -> lca_ext_abi::host::command::lca::host::net::Error {
    use lca_ext_abi::host::command::lca::host::net::Error as E;
    match net_error_tool(err) {
        tool_host_net::Error::Permission(detail) => E::Permission(detail),
        tool_host_net::Error::NotGranted(detail) => E::NotGranted(detail),
        tool_host_net::Error::Dns(detail) => E::Dns(detail),
        tool_host_net::Error::Tls(detail) => E::Tls(detail),
        tool_host_net::Error::Io(detail) => E::Io(detail),
        tool_host_net::Error::Invalid(detail) => E::Invalid(detail),
    }
}

fn oauth_error(err: CapabilityError) -> provider_host::oauth::Error {
    use provider_host::oauth::Error as E;
    match err {
        CapabilityError::Permission(detail) => E::Permission(detail),
        CapabilityError::NotGranted(detail) => E::NotGranted(detail),
        CapabilityError::NotFound(_) => E::Invalid("not found".to_string()),
        CapabilityError::Io(detail) => E::Io(detail),
        CapabilityError::Invalid(detail) => E::Invalid(detail),
        CapabilityError::Timeout(detail) => E::Timeout(detail),
    }
}

fn credentials_error(err: CapabilityError) -> provider_host::credentials::Error {
    use provider_host::credentials::Error as E;
    match err {
        CapabilityError::Permission(detail) => E::Permission(detail),
        CapabilityError::NotGranted(detail) => E::NotGranted(detail),
        CapabilityError::NotFound(_) | CapabilityError::Timeout(_) => {
            E::Io("unavailable".to_string())
        }
        CapabilityError::Io(detail) => E::Io(detail),
        CapabilityError::Invalid(detail) => E::Invalid(detail),
    }
}

impl provider_host::log::Host for HostState {
    fn trace(&mut self, message: String) {
        self.record_log(message);
    }
    fn debug(&mut self, message: String) {
        self.record_log(message);
    }
    fn info(&mut self, message: String) {
        self.record_log(message);
    }
    fn warn(&mut self, message: String) {
        self.record_log(message);
    }
    fn error(&mut self, message: String) {
        self.record_log(message);
    }
}

impl lca_ext_abi::host::provider::lca::ext::types::Host for HostState {}

use lca_ext_abi::host::command::lca::host::net as command_host_net;
use lca_ext_abi::host::tool::lca::host::net as tool_host_net;
use provider_host::net as provider_host_net;

/// The `net` import's host half, spelled once and instantiated per world
/// that imports it (gh #302 added the tool world to the provider world).
///
/// One body, not two copies: the consent rule, the debug events and the
/// error mapping must not be able to drift between worlds, and the only
/// per-world difference is the generated error type.
macro_rules! net_host_for {
    ($world:ident, $map:path) => {
        impl $world::Host for HostState {
            fn request(
                &mut self,
                method: String,
                url: String,
                headers: Vec<(String, String)>,
                body: Option<Vec<u8>>,
            ) -> Result<u32, $world::Error> {
                self.net_request_host(&method, &url, &headers, body.as_deref(), None)
                    .map_err($map)
            }

            /// Gh #407 §4.4: the same request, with the caller's consent
            /// budget. The **host** starts the clock when the call arrives - a
            /// duration is the honest value to cross a boundary with, and it
            /// makes `0` mean "already gone" rather than "no deadline".
            fn request_with_timeout(
                &mut self,
                method: String,
                url: String,
                headers: Vec<(String, String)>,
                body: Option<Vec<u8>>,
                timeout_ms: u64,
            ) -> Result<u32, $world::Error> {
                self.net_request_host(
                    &method,
                    &url,
                    &headers,
                    body.as_deref(),
                    Some(consent_deadline(timeout_ms)),
                )
                .map_err($map)
            }

            fn response_status(&mut self, handle: u32) -> Result<u16, $world::Error> {
                // Gh #258: handle plus status (bodies stay behind their own read).
                let status = self.cap.net_response_status(handle).map_err($map);
                if let Ok(code) = status {
                    lca_debug::wasm::event(
                        "import.net.status",
                        &format!("handle={handle} status={code}"),
                    );
                }
                status
            }

            fn response_headers(
                &mut self,
                handle: u32,
            ) -> Result<Vec<(String, String)>, $world::Error> {
                self.cap.net_response_headers(handle).map_err($map)
            }

            fn read_body(
                &mut self,
                handle: u32,
                max: u64,
            ) -> Result<Option<Vec<u8>>, $world::Error> {
                self.cap.net_read_body(handle, max as usize).map_err($map)
            }

            fn close_response(&mut self, handle: u32) -> Result<(), $world::Error> {
                self.cap.net_close_response(handle).map_err($map)
            }
        }
    };
}

net_host_for!(provider_host_net, net_error);
net_host_for!(tool_host_net, net_error_tool);
net_host_for!(command_host_net, net_error_command);

/// The instant a guest's `timeout-ms` asks under (gh #407 §4.4).
///
/// Named rather than inlined because the **unit** is the contract: a guest says
/// milliseconds, pi's `{signal, timeout}` shape says milliseconds, and a host
/// that read them as seconds would leave a question up to sixty times longer
/// than its asker - which is the defect this function exists to remove, with a
/// different constant.
fn consent_deadline(timeout_ms: u64) -> std::time::Instant {
    std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms)
}

impl HostState {
    /// The one body `net.request` and `net.request-with-timeout` both run
    /// (gh #407 §4.4): the consent rule, the two debug events and their order
    /// are stated once, so the timed and untimed paths cannot drift apart. The
    /// only difference is the deadline the ask carries - `None` is exactly the
    /// behaviour `request` has always had.
    ///
    /// # Why the guest cannot pass a deadline
    ///
    /// A WASM guest's `Instant` is its own; nothing sensible crosses the
    /// boundary as an absolute time. So the guest passes a **budget** and the
    /// host starts its clock here, which is also what pi's
    /// `{signal, timeout}` dialog shape means.
    fn net_request_host(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        deadline: Option<std::time::Instant>,
    ) -> Result<u32, lca_protocol::CapabilityError> {
        // Gh #258: method plus redacted URL (never headers or body).
        lca_debug::wasm::event(
            "import.net.request",
            &format!("{} {}", method, lca_debug::redact::redact_url(url)),
        );
        let started = std::time::Instant::now();
        let refs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        // Gh #302: a request from the single-tool world is a tool call the model
        // (or the user) deliberately made, so an ungranted host asks for the ad
        // hoc grant - the same rule webfetch's native path has used since the
        // consent half landed. Every other world keeps the plain deny: a
        // provider's discovery or login probe must never pop a modal nobody
        // triggered. The deny stays the enforcement backstop either way.
        let outcome = if self.tool_world_call {
            // `asking_until(None, ..)` is `asking(..)`: one call, so the timed
            // path is the untimed path plus a deadline rather than a second
            // implementation of the consent rule.
            self.cap
                .net_request_asking_until(deadline, method, url, &refs, body)
        } else {
            self.cap.net_request(method, url, &refs, body)
        };
        let ok = outcome.is_ok();
        lca_debug::wasm::event(
            "import.net.done",
            &format!("ms={} ok={ok}", started.elapsed().as_millis()),
        );
        let handle = outcome?;
        self.cap.assign_handle(handle, self.call_owner());
        Ok(handle)
    }
}

impl provider_host::oauth::Host for HostState {
    fn begin(
        &mut self,
        redirect_path: String,
        state: String,
    ) -> Result<(String, u32), provider_host::oauth::Error> {
        self.cap
            .oauth_begin(&redirect_path, &state)
            .map_err(oauth_error)
    }

    fn open(&mut self, url: String) -> Result<(), provider_host::oauth::Error> {
        self.cap.oauth_open(&url).map_err(oauth_error)
    }

    fn await_callback(
        &mut self,
        handle: u32,
    ) -> Result<Vec<(String, String)>, provider_host::oauth::Error> {
        self.cap.oauth_await(handle).map_err(oauth_error)
    }

    fn end_flow(&mut self, handle: u32) -> Result<(), provider_host::oauth::Error> {
        self.cap.oauth_end(handle).map_err(oauth_error)
    }
}

impl provider_host::credentials::Host for HostState {
    fn get(&mut self, key: String) -> Option<String> {
        // Denial reads as absence (capability catalog): checking for an
        // existing login needs no denial/absence distinction.
        let value = self.cap.credentials_get(&key).unwrap_or(None);
        // Gh #258: the key name plus a prefix (never the secret).
        lca_debug::wasm::event(
            "import.credentials.get",
            &lca_debug::redact::redact_credential(&key, value.as_deref()),
        );
        value
    }

    fn set(&mut self, key: String, value: String) -> Result<(), provider_host::credentials::Error> {
        // Gh #258: the key name only (never the value).
        lca_debug::wasm::event("import.credentials.set", &format!("key={key}"));
        self.cap
            .credentials_set(&key, &value)
            .map_err(credentials_error)
    }

    fn delete(&mut self, key: String) -> Result<(), provider_host::credentials::Error> {
        lca_debug::wasm::event("import.credentials.delete", &format!("key={key}"));
        self.cap.credentials_delete(&key).map_err(credentials_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #407 §4.4 - the budget a guest passes is **milliseconds**,
    // counted from the host's own clock. A host that read it as seconds (or as
    // an absolute timestamp) would leave a consent question up far past the
    // caller's deadline, which is the orphan this seam exists to close.
    #[test]
    fn the_guest_budget_is_milliseconds_from_now() {
        let before = std::time::Instant::now();
        let one_and_a_half = consent_deadline(1_500);
        assert!(
            one_and_a_half >= before + std::time::Duration::from_millis(1_400)
                && one_and_a_half <= before + std::time::Duration::from_millis(1_600),
            "1500 is one and a half seconds, not one and a half of something else"
        );

        // Zero is "already gone": the deadline is not in the future, which is
        // what makes the untimed `request` the only way to wait indefinitely.
        assert!(
            consent_deadline(0) <= std::time::Instant::now(),
            "a zero budget has already passed"
        );
    }
}
