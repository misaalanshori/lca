//! The proxy environment rules shared by every HTTP client (gh #145, gh #733):
//! parsing the proxy variables, the `NO_PROXY` bypass match, the credentials
//! sent as `Proxy-Authorization`, and the error for a value LCA cannot use.
//!
//! Credentials are decoded from URL userinfo (`p%40ss` means `p@ss`) and never
//! appear in `Debug`, errors, or `lca doctor`. An unsupported or unreadable
//! proxy value is an error, never a silent direct connection.

/// One proxy to dial: host, port, and optional decoded `user:pass` bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyEndpoint {
    /// The proxy's hostname or IP literal.
    pub host: String,
    /// The proxy's port (curl's 1080 when the variable names none).
    pub port: u16,
    /// Decoded `user:pass` bytes from the URL userinfo, when present.
    pub auth: Option<Vec<u8>>,
}

impl std::fmt::Debug for ProxyEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyEndpoint")
            .field("host", &self.host)
            .field("port", &self.port)
            .field(
                "auth",
                &if self.auth.is_some() {
                    "<set>"
                } else {
                    "<none>"
                },
            )
            .finish()
    }
}

/// A proxy variable that is set to something LCA cannot use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyError {
    /// The variable that supplied the value (`HTTP_PROXY`, `https_proxy`, ...).
    pub variable: String,
    problem: &'static str,
}

impl std::fmt::Display for ProxyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} names {}, which LCA cannot use. Nothing was sent. Set it to http://host:port, or list the target host in NO_PROXY.",
            self.variable, self.problem
        )
    }
}

impl std::error::Error for ProxyError {}

#[derive(Debug, Clone, Default)]
enum Route {
    #[default]
    Direct,
    Via {
        endpoint: ProxyEndpoint,
        variable: String,
    },
    Unusable(ProxyError),
}

/// The process proxy configuration: one route per scheme plus the bypass list.
#[derive(Clone, Default)]
pub struct Proxies {
    http: Route,
    https: Route,
    no_proxy: Vec<String>,
}

impl std::fmt::Debug for Proxies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Proxies")
            .field("http", &self.http)
            .field("https", &self.https)
            .field("no_proxy", &self.no_proxy)
            .finish()
    }
}

fn split_list(value: String) -> Vec<String> {
    value
        .split(',')
        .map(|entry| entry.trim().to_string())
        .filter(|entry| !entry.is_empty())
        .collect()
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            out.push(high * 16 + low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    out
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn scheme_problem(scheme: &str) -> &'static str {
    match scheme {
        "https" => "an https:// proxy",
        "socks5" | "socks5h" | "socks4" | "socks4a" => "a SOCKS proxy",
        _ => "an address with an unknown scheme",
    }
}

/// Split an address into host and port, with the issue's fixed problem texts.
fn host_and_port(address: &str) -> Result<(String, u16), &'static str> {
    if address.is_empty() {
        return Err("an address without a host name");
    }
    let (host, port_text) = if let Some(rest) = address.strip_prefix('[') {
        let Some(close) = rest.find(']') else {
            return Err("an address that cannot be read");
        };
        let end = close + 2;
        let after = &address[end..];
        let port = if after.is_empty() {
            None
        } else if let Some(port) = after.strip_prefix(':') {
            Some(port)
        } else {
            return Err("an address that cannot be read");
        };
        (&address[..end], port)
    } else if let Some((host, port)) = address.rsplit_once(':') {
        if host.contains(':') {
            return Err("an address that cannot be read");
        }
        (host, Some(port))
    } else {
        (address, None)
    };
    if host.is_empty() {
        return Err("an address without a host name");
    }
    let port = match port_text {
        None => 1080,
        Some(text) => match text.parse::<u32>() {
            Ok(port) if (1..=65535).contains(&port) => u16::try_from(port).unwrap_or(1080),
            _ => return Err("an address with an unusable port"),
        },
    };
    if format!("http://{address}").parse::<http::Uri>().is_err() {
        return Err("an address that cannot be read");
    }
    Ok((host.to_string(), port))
}

fn parse_route(variable: &str, raw: &str) -> Route {
    let value = raw.trim();
    if value.is_empty() {
        return Route::Direct;
    }
    let (scheme, rest) = match value.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => ("http".to_string(), value),
    };
    if scheme != "http" {
        return Route::Unusable(ProxyError {
            variable: variable.to_string(),
            problem: scheme_problem(&scheme),
        });
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let tail = &rest[authority_end..];
    if tail.contains('@') {
        return Route::Unusable(ProxyError {
            variable: variable.to_string(),
            problem: "a user name or password with a character that must be percent-encoded",
        });
    }
    let (userinfo, address) = match authority.rsplit_once('@') {
        Some((userinfo, address)) => (Some(userinfo), address),
        None => (None, authority),
    };
    let (host, port) = match host_and_port(address) {
        Ok(pair) => pair,
        Err(problem) => {
            return Route::Unusable(ProxyError {
                variable: variable.to_string(),
                problem,
            });
        }
    };
    let auth = userinfo
        .filter(|userinfo| !userinfo.is_empty())
        .map(|userinfo| {
            let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
            let mut bytes = percent_decode(user);
            bytes.push(b':');
            bytes.extend_from_slice(&percent_decode(password));
            bytes
        });
    Route::Via {
        endpoint: ProxyEndpoint { host, port, auth },
        variable: variable.to_string(),
    }
}

impl Proxies {
    /// Read the proxy configuration from the process environment.
    #[must_use]
    pub fn from_env() -> Proxies {
        Self::from_lookup(|name| {
            std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
        })
    }

    /// Read the configuration through an injected variable lookup.
    #[must_use]
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Proxies {
        let read = |upper: &str, lower: &str| -> Option<(String, String)> {
            lookup(upper)
                .map(|value| (upper.to_string(), value))
                .or_else(|| lookup(lower).map(|value| (lower.to_string(), value)))
        };
        let all = read("ALL_PROXY", "all_proxy");
        let route = |upper: &str, lower: &str| -> Route {
            match read(upper, lower).or_else(|| all.clone()) {
                Some((variable, value)) => parse_route(&variable, &value),
                None => Route::Direct,
            }
        };
        let http = route("HTTP_PROXY", "http_proxy");
        let https = route("HTTPS_PROXY", "https_proxy");
        let no_proxy = read("NO_PROXY", "no_proxy")
            .map(|(_, value)| split_list(value))
            .unwrap_or_default();
        Proxies {
            http,
            https,
            no_proxy,
        }
    }

    /// Build a configuration directly.
    #[must_use]
    pub fn new(
        http: Option<ProxyEndpoint>,
        https: Option<ProxyEndpoint>,
        no_proxy: Vec<String>,
    ) -> Proxies {
        let route = |endpoint: Option<ProxyEndpoint>, variable: &str| match endpoint {
            Some(endpoint) => Route::Via {
                endpoint,
                variable: variable.to_string(),
            },
            None => Route::Direct,
        };
        Proxies {
            http: route(http, "HTTP_PROXY"),
            https: route(https, "HTTPS_PROXY"),
            no_proxy,
        }
    }

    /// Whether `NO_PROXY` bypasses this target (curl's tail match: an entry
    /// matches its exact host and every subdomain; a `:port` qualifier
    /// restricts to that port; `*` bypasses everything).
    #[must_use]
    pub fn bypasses(&self, host: &str, port: u16) -> bool {
        let host = host.to_ascii_lowercase();
        let host = host.strip_prefix('[').unwrap_or(&host);
        let host = host.strip_suffix(']').unwrap_or(host);
        for entry in &self.no_proxy {
            let entry = entry.trim().to_ascii_lowercase();
            if entry == "*" {
                return true;
            }
            let (name, entry_port) = if let Some((inside, rest)) =
                entry.strip_prefix('[').and_then(|e| e.split_once(']'))
            {
                let entry_port = if rest.is_empty() {
                    None
                } else if let Some(port_text) = rest.strip_prefix(':') {
                    Some(port_text)
                } else {
                    continue;
                };
                (inside, entry_port)
            } else if entry.matches(':').count() > 1 {
                (entry.as_str(), None)
            } else {
                match entry.rsplit_once(':') {
                    Some((name, port_text))
                        if !name.is_empty() && port_text.parse::<u16>().is_ok() =>
                    {
                        (name, Some(port_text))
                    }
                    _ => (entry.as_str(), None),
                }
            };
            if let Some(entry_port) = entry_port
                && entry_port.parse::<u16>().ok() != Some(port)
            {
                continue;
            }
            let name = name.trim_start_matches('.');
            if name.is_empty() {
                continue;
            }
            let matched = match (
                host.parse::<std::net::Ipv6Addr>(),
                name.parse::<std::net::Ipv6Addr>(),
            ) {
                (Ok(host_ip), Ok(name_ip)) => host_ip == name_ip,
                _ => host == name || host.ends_with(&format!(".{name}")),
            };
            if matched {
                return true;
            }
        }
        false
    }

    /// The endpoint for one request, if any: the per-scheme variable (or the
    /// `ALL_PROXY` fallback) minus the `NO_PROXY` bypass list.
    ///
    /// A host in `NO_PROXY` is checked first and never sees an error. Another
    /// scheme than `http` or `https` is never proxied.
    pub fn endpoint_for(
        &self,
        scheme: &str,
        host: &str,
        port: u16,
    ) -> Result<Option<&ProxyEndpoint>, ProxyError> {
        let route = match scheme {
            "http" => &self.http,
            "https" => &self.https,
            _ => return Ok(None),
        };
        if self.bypasses(host, port) {
            return Ok(None);
        }
        match route {
            Route::Direct => Ok(None),
            Route::Via { endpoint, .. } => Ok(Some(endpoint)),
            Route::Unusable(err) => Err(err.clone()),
        }
    }

    /// Refuse an unusable proxy; add `Proxy-Authorization` to a plain-http
    /// request that goes to a proxy.
    pub fn prepare<B>(&self, request: &mut http::Request<B>) -> Result<(), ProxyError> {
        let uri = request.uri();
        let scheme = uri.scheme_str().unwrap_or("").to_ascii_lowercase();
        let host = uri.host().unwrap_or("").to_ascii_lowercase();
        let port = uri
            .port_u16()
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        let Some(endpoint) = self.endpoint_for(&scheme, &host, port)? else {
            return Ok(());
        };
        if scheme != "http" {
            return Ok(());
        }
        let Some(auth) = endpoint.auth.as_ref() else {
            return Ok(());
        };
        if let Ok(mut value) =
            http::header::HeaderValue::from_str(&format!("Basic {}", base64_encode(auth)))
        {
            value.set_sensitive(true);
            let _ = request
                .headers_mut()
                .try_insert(http::header::PROXY_AUTHORIZATION, value);
        }
        Ok(())
    }

    /// One line for `lca doctor`, without credentials.
    #[must_use]
    pub fn describe(&self, scheme: &str) -> String {
        let route = match scheme {
            "http" => &self.http,
            "https" => &self.https,
            _ => return "none".to_string(),
        };
        match route {
            Route::Direct => "none".to_string(),
            Route::Via { endpoint, variable } => {
                let suffix = if endpoint.auth.is_some() {
                    format!("{variable}, with credentials")
                } else {
                    variable.clone()
                };
                format!("http://{}:{} ({suffix})", endpoint.host, endpoint.port)
            }
            Route::Unusable(err) => format!("cannot be used: {err}"),
        }
    }

    /// The `NO_PROXY` entries as given (empty when none).
    #[must_use]
    pub fn no_proxy(&self) -> &[String] {
        &self.no_proxy
    }
}

/// Standard base-64 for `Proxy-Authorization`.
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let mut word = 0u32;
        for byte in chunk {
            word = (word << 8) | u32::from(*byte);
        }
        word <<= 8 * (3 - chunk.len());
        let digits = chunk.len() + 1;
        for index in 0..4 {
            if index < digits {
                out.push(ALPHABET[((word >> (18 - 6 * index)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn with_vars(pairs: &[(&str, &str)]) -> Proxies {
        let vars: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        Proxies::from_lookup(move |name| {
            vars.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        })
    }

    fn error_for(pairs: &[(&str, &str)], scheme: &str, host: &str, port: u16) -> ProxyError {
        with_vars(pairs)
            .endpoint_for(scheme, host, port)
            .expect_err("the proxy value must be refused")
    }

    // Verifies: gh #733 - every row of the value table behaves as specified.
    #[test]
    fn every_value_in_the_table() {
        // Unset: ALL_PROXY, or direct.
        assert_eq!(with_vars(&[]).endpoint_for("http", "h", 80), Ok(None));
        assert_eq!(with_vars(&[]).endpoint_for("https", "h", 443), Ok(None));
        let all = with_vars(&[("ALL_PROXY", "http://all:3128")]);
        assert_eq!(
            all.endpoint_for("http", "h", 80).unwrap().unwrap().host,
            "all"
        );
        assert_eq!(
            all.endpoint_for("https", "h", 443).unwrap().unwrap().host,
            "all"
        );
        assert!(all.describe("http").contains("(ALL_PROXY"));
        let all_lower = with_vars(&[("all_proxy", "socks5://all:1080")]);
        assert_eq!(
            all_lower.endpoint_for("http", "h", 80),
            Err(ProxyError {
                variable: "all_proxy".to_string(),
                problem: "a SOCKS proxy",
            })
        );

        // Empty or spaces: direct, even when ALL_PROXY is set.
        for value in ["", "   "] {
            let empty = with_vars(&[("HTTP_PROXY", value), ("ALL_PROXY", "http://all:3128")]);
            assert_eq!(empty.endpoint_for("http", "h", 80), Ok(None));
            let empty = with_vars(&[("HTTPS_PROXY", value), ("ALL_PROXY", "http://all:3128")]);
            assert_eq!(empty.endpoint_for("https", "h", 443), Ok(None));
        }

        // Accepted forms.
        for (value, host, port) in [
            ("proxy:3128", "proxy", 3128),
            ("http://proxy:3128", "proxy", 3128),
            ("http://[::1]:3128", "[::1]", 3128),
            ("http://proxy", "proxy", 1080),
        ] {
            let proxies = with_vars(&[("HTTP_PROXY", value), ("HTTPS_PROXY", value)]);
            for (scheme, p) in [("http", 80), ("https", 443)] {
                let endpoint = proxies.endpoint_for(scheme, "target", p).unwrap().unwrap();
                assert_eq!(
                    (endpoint.host.as_str(), endpoint.port),
                    (host, port),
                    "{value}"
                );
            }
        }
        for (value, expected) in [
            ("http://user:pass@proxy:3128", b"user:pass".as_slice()),
            ("http://user:p%40ss@proxy:3128", b"user:p@ss".as_slice()),
            ("http://user@proxy:3128", b"user:".as_slice()),
            ("http://user:100%@proxy:3128", b"user:100%".as_slice()),
        ] {
            let proxies = with_vars(&[("HTTP_PROXY", value), ("HTTPS_PROXY", value)]);
            for scheme in ["http", "https"] {
                let endpoint = proxies
                    .endpoint_for(scheme, "target", 443)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    endpoint.auth.as_deref(),
                    Some(expected),
                    "{value} for {scheme}"
                );
            }
        }

        // Unsupported schemes and malformed values are refused, naming the
        // variable and one of the fixed problem strings.
        let cases: &[(&str, &str)] = &[
            ("https://proxy:8443", "an https:// proxy"),
            ("socks5://proxy:1080", "a SOCKS proxy"),
            ("socks5h://proxy:1080", "a SOCKS proxy"),
            ("socks4://proxy:1080", "a SOCKS proxy"),
            ("socks4a://proxy:1080", "a SOCKS proxy"),
            ("ftp://proxy", "an address with an unknown scheme"),
            ("htp://proxy", "an address with an unknown scheme"),
            ("http://", "an address without a host name"),
            ("http://:3128", "an address without a host name"),
            ("proxy:80a", "an address with an unusable port"),
            ("proxy:99999", "an address with an unusable port"),
            ("proxy:0", "an address with an unusable port"),
            (
                "http://user:pa/ss@proxy:3128",
                "a user name or password with a character that must be percent-encoded",
            ),
            (
                "http://user:pa?ss@proxy:3128",
                "a user name or password with a character that must be percent-encoded",
            ),
            (
                "http://user:pa#ss@proxy:3128",
                "a user name or password with a character that must be percent-encoded",
            ),
            ("not a url", "an address that cannot be read"),
            (
                "http://pro\u{FFFD}xy:3128",
                "an address that cannot be read",
            ),
        ];
        for (value, problem) in cases {
            let err = error_for(&[("HTTP_PROXY", value)], "http", "target", 80);
            assert_eq!(err.variable, "HTTP_PROXY");
            assert!(
                err.to_string().contains(problem),
                "{value}: expected {problem:?}, got {err}"
            );
            assert!(!err.to_string().contains("s3cret"), "secret leaked: {err}");
        }
        let lower = error_for(&[("https_proxy", "socks5://p:1")], "https", "target", 443);
        assert_eq!(lower.variable, "https_proxy");
        assert!(lower.to_string().contains("https_proxy"));
    }

    // Verifies: gh #733 - an empty variable wins over ALL_PROXY for its scheme.
    #[test]
    fn an_empty_variable_turns_all_proxy_off() {
        let proxies = with_vars(&[
            ("HTTP_PROXY", ""),
            ("HTTPS_PROXY", "   "),
            ("ALL_PROXY", "http://all:3128"),
        ]);
        assert_eq!(proxies.endpoint_for("http", "target", 80), Ok(None));
        assert_eq!(proxies.endpoint_for("https", "target", 443), Ok(None));
        assert_eq!(proxies.describe("http"), "none");
        assert_eq!(proxies.describe("https"), "none");
    }

    // Verifies: gh #733 - an IPv6 NO_PROXY entry bypasses the proxy with or
    // without brackets, in expanded form, and beside other entries.
    #[test]
    fn an_ipv6_entry_bypasses_the_proxy_with_and_without_brackets() {
        for entry in [
            "::1",
            "[::1]",
            "[::1]:11434",
            "0:0:0:0:0:0:0:1",
            "localhost,127.0.0.1,::1",
        ] {
            let proxies = with_vars(&[("HTTP_PROXY", "socks5://proxy:1080"), ("NO_PROXY", entry)]);
            assert_eq!(
                proxies.endpoint_for("http", "[::1]", 11434),
                Ok(None),
                "{entry}"
            );
        }
        let other = with_vars(&[
            ("HTTP_PROXY", "http://proxy:3128"),
            ("NO_PROXY", "[::1]:80"),
        ]);
        assert!(
            other
                .endpoint_for("http", "[::1]", 11434)
                .expect("usable")
                .is_some()
        );
    }

    // Verifies: gh #733 - a percent that does not introduce two hex digits stays.
    #[test]
    fn an_escape_that_is_not_hex_stays() {
        for (value, expected) in [
            ("http://user:100%@proxy:3128", b"user:100%".as_slice()),
            ("http://user:p%zzss@proxy:3128", b"user:p%zzss".as_slice()),
            ("http://user:p%2@proxy:3128", b"user:p%2".as_slice()),
        ] {
            let proxies = with_vars(&[("HTTP_PROXY", value)]);
            let endpoint = proxies.endpoint_for("http", "target", 80).unwrap().unwrap();
            assert_eq!(endpoint.auth.as_deref(), Some(expected), "{value}");
        }
    }

    // Verifies: gh #733 - no proxy value or password reaches Debug or describe.
    #[test]
    fn neither_debug_nor_describe_leaks_credentials_or_the_raw_value() {
        let good = with_vars(&[("HTTP_PROXY", "http://user:s3cret@proxy.example:3128")]);
        let debug = format!("{good:?}");
        assert!(!debug.contains("s3cret"), "{debug}");
        assert!(debug.contains("<set>"), "{debug}");
        let described = good.describe("http");
        assert!(!described.contains("s3cret"), "{described}");
        assert!(described.contains("with credentials"), "{described}");
        assert!(described.contains("HTTP_PROXY"), "{described}");

        let bad = with_vars(&[("HTTP_PROXY", "socks5://user:s3cret@proxy.example:1080")]);
        let debug = format!("{bad:?}");
        assert!(!debug.contains("s3cret"), "{debug}");
        let described = bad.describe("http");
        assert!(described.starts_with("cannot be used: "), "{described}");
        assert!(!described.contains("s3cret"), "{described}");
        let err = bad.endpoint_for("http", "target", 80).unwrap_err();
        assert!(!err.to_string().contains("s3cret"), "{err}");
    }

    // Verifies: gh #733 - plain-http requests carry decoded credentials in a
    // sensitive header; https requests leave the header to CONNECT.
    #[test]
    fn prepare_sets_a_sensitive_proxy_authorization_only_for_plain_http() {
        let proxies = with_vars(&[("HTTP_PROXY", "http://user:p%40ss@proxy.example:3128")]);
        let mut plain = hyper::Request::builder()
            .uri("http://target.example/archive")
            .body(())
            .expect("request");
        proxies.prepare(&mut plain).expect("plain prepare");
        let header = plain
            .headers()
            .get(http::header::PROXY_AUTHORIZATION)
            .expect("proxy auth header");
        assert_eq!(header.to_str().expect("ascii"), "Basic dXNlcjpwQHNz");
        assert!(header.is_sensitive(), "the header is marked sensitive");

        let mut secure = hyper::Request::builder()
            .uri("https://target.example/archive")
            .body(())
            .expect("request");
        proxies.prepare(&mut secure).expect("https prepare");
        assert!(
            secure
                .headers()
                .get(http::header::PROXY_AUTHORIZATION)
                .is_none(),
            "https credentials ride CONNECT, not the request"
        );

        let bad = with_vars(&[("HTTP_PROXY", "socks5://proxy.example:1080")]);
        let mut request = hyper::Request::builder()
            .uri("http://target.example/")
            .body(())
            .expect("request");
        assert!(bad.prepare(&mut request).is_err());
    }
}
