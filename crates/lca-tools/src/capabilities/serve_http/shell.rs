//! The listener's own page: the shell at `/`, its two assets, and the HTML
//! escaping they need (gh #626).
//!
//! Extracted from `mod.rs` at gate 11's ceiling, and it is one subject rather
//! than a convenient chunk: everything here is content **the host** serves, to
//! distinguish it from the routing and the socket, which are the listener's.
//!
//! The shell exists because the URL the session notice prints is
//! `http://127.0.0.1:<port>/?token=…`, and `/` has no session and extension
//! segment - so it answered `404` and the product's own link opened nothing. It
//! is not a dashboard (ADR-0049 defers that): it lists what is mounted in this
//! session and links to it, and its stylesheet and script are host-owned so a
//! browser can load them with the token in a cookie rather than in their URLs
//! (see the cookie rule in `mod.rs`).
//!
//! The names it renders come from manifests, which are not this host's to trust,
//! so [`escape_html`] is not optional.

use std::sync::Arc;

use super::{HttpResponse, MountSource, ServeHttpNamespace};

/// The path the host serves its own shell at (gh #626).
pub const SHELL_PATH: &str = "/";

/// The shell's stylesheet path. Host-owned: a guest's `index.html` cannot set a
/// cookie for a URL the browser requests on its own.
pub const SHELL_CSS_PATH: &str = "/assets/shell.css";

/// The shell's script path.
pub const SHELL_JS_PATH: &str = "/assets/shell.js";

/// The cookie the listener sets, and reads back to authenticate a page's own
/// sub-resource requests (gh #626).
pub const TOKEN_COOKIE: &str = "lca_token";

/// The host's own paths, answered before any namespace (gh #626): the shell and
/// its two assets. `None` means "not a host path".
pub(super) fn host_response(path: &str, source: &dyn MountSource) -> Option<HttpResponse> {
    match path {
        SHELL_PATH => Some(HttpResponse {
            status: 200,
            headers: vec![
                (
                    "content-type".to_string(),
                    "text/html; charset=utf-8".to_string(),
                ),
                ("referrer-policy".to_string(), "no-referrer".to_string()),
            ],
            body: shell_html(&source.mounts()).into_bytes(),
        }),
        SHELL_CSS_PATH => Some(HttpResponse {
            status: 200,
            headers: vec![(
                "content-type".to_string(),
                "text/css; charset=utf-8".to_string(),
            )],
            body: SHELL_CSS.as_bytes().to_vec(),
        }),
        SHELL_JS_PATH => Some(HttpResponse {
            status: 200,
            headers: vec![(
                "content-type".to_string(),
                "text/javascript; charset=utf-8".to_string(),
            )],
            body: SHELL_JS.as_bytes().to_vec(),
        }),
        _ => None,
    }
}

/// The shell: what is mounted, and links to it.
///
/// Deliberately not a dashboard: ADR-0049 defers that, and what `/` needs to do
/// here is open the pages an extension already serves. Names are escaped because
/// they come from manifests, which are not this host's to trust.
fn shell_html(mounts: &[Arc<dyn ServeHttpNamespace>]) -> String {
    let mut rows = String::new();
    for mount in mounts {
        let session = escape_html(mount.session());
        let extension = escape_html(mount.extension());
        rows.push_str(&format!(
            "<li><a href=\"/{session}/{extension}/\">{extension}</a> <span>session {session}</span></li>\n"
        ));
    }
    let body = if rows.is_empty() {
        "<p id=\"empty\">No extension is serving a page in this session.</p>".to_string()
    } else {
        format!("<ul id=\"mounts\">\n{rows}</ul>")
    };
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n\
         <title>LCA</title>\n\
         <link rel=\"stylesheet\" href=\"{SHELL_CSS_PATH}\">\n\
         <script src=\"{SHELL_JS_PATH}\" defer></script>\n\
         </head>\n<body>\n<h1>LCA</h1>\n\
         <p id=\"status\">Served by lca on this machine - any program on it can reach this port.</p>\n\
         {body}\n</body>\n</html>\n"
    )
}

/// Escape the five characters that matter in HTML text and attributes.
fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// The shell's stylesheet. Host-owned so a page can load it with no token in the
/// URL (the cookie authenticates it), and so the shell does not depend on an
/// extension being mounted.
const SHELL_CSS: &str = "\
:root { color-scheme: light dark; }
body { font: 15px/1.5 system-ui, sans-serif; margin: 2rem auto; max-width: 46rem; padding: 0 1rem; }
h1 { font-size: 1.4rem; margin-bottom: .25rem; }
#status { color: #666; margin-top: 0; }
ul { padding-left: 1.1rem; }
li { margin: .35rem 0; }
li span { color: #666; font-size: .9em; margin-left: .5rem; }
a { color: #0b6bcb; }
";

/// The shell's script: proves the asset loaded and that the page is live, which
/// is also what the row asserts (a 2xx body could be anything).
const SHELL_JS: &str = "\
// Served by lca's listener. Marks the page as live for the reader and for the
// tests that check this asset loaded rather than merely answered.
document.documentElement.dataset.lca = 'served';
const status = document.getElementById('status');
if (status) status.textContent += ' (page loaded)';
";
