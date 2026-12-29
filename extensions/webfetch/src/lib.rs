//! Bounded HTML-to-Markdown URL inspection (gh #222): a read-only
//! URL reader ("smarter `curl`") that fetches through the `net`
//! capability and returns clean, bounded text. Not a search engine,
//! not a crawler: one URL in, bounded text out.
//!
//! Conversion is two passes: [`strip_boilerplate`] drops script,
//! style, and chrome blocks with a small scanner, then `htmd`
//! shapes the rest into Markdown (it does not strip scripts itself,
//! which the tests pin). The `text` format skips the second pass
//! and strips all tags instead.
//!
//! Bounds: the read loop stops at 1 MiB input (memory safety for the
//! sandbox) and, when the page continued past that, says so with
//! [`INPUT_TRUNCATION_MARKER`] (gh #351 — before it, the cut was silent
//! whenever the converted text stayed under 50 KiB, so a boilerplate-heavy
//! page came back empty and unmarked); the returned text truncates at
//! 50 KiB with an omission marker (token safety for the model). Timeouts
//! clamp to 1–120s (default 30) and wrap the whole fetch.
//!
//! **The input cut is not an arbitrary byte offset** (gh #634). Cutting a
//! body at exactly 1 MiB can land inside a multi-byte UTF-8 sequence (the
//! lossy decode then hands the model a `U+FFFD` it may reason about) or
//! inside a tag (`<script` with no `>` never opens the block a stripper would
//! drop, so the script's own body is emitted as page text). [`cut_at_boundaries`]
//! backs the cut up to the last complete character and then to the last
//! complete tag, so the converted page is always well-formed markup cut
//! short. A dropped block left **open** by the cut needs no repair: it starts
//! at its open tag, so [`strip_boilerplate`] swallows it to EOF and nothing of
//! its body reaches the text.
//!
//! **A timeout resolves its own consent.** The native handle runs the fetch
//! under the `timeout` argument, and a fetch that times out while a consent
//! modal is open must not leave that modal waiting: the deadline is passed to
//! the capability's ask ([`lca_tools`]'s `net_request_asking_until`), which
//! stops waiting for the human and refuses at the same instant the tool gives
//! up. See the native `Webfetch::execute_tool`.
//!
//! Delivery note: both halves run the **same** pipeline
//! (`fetch` → `convert`), over a `NetView` the mode supplies — the native
//! half over the capability engine, the WASM half over the `lca:host/net`
//! import the `tool` world gained in gh #302. So the two modes produce the
//! same bytes for the same input (NFR-25), and the consent behaviour is the
//! capability's own in both: an ungranted host asks on a user-initiated
//! call, and a denial surfaces the same permission error either way.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the
//! module holds the allowance.

#![deny(unsafe_code)]

mod markdown;

/// The manifest this form ships with (single source for
/// [`manifest_grants`]; a test keeps them in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The grants the manifest declares: `net` with no pre-granted hosts
/// (a bare `*` is rejected at manifest parse, so every host arrives
/// via consent or an ad-hoc grant) - and nothing else.
#[cfg(not(target_arch = "wasm32"))]
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        // Gh #302: the manifest DECLARES `net` with an empty host list -
        // every host arrives by consent or an ad hoc grant - and the
        // engine has to know that, or the first request dies on the
        // "never declared" gate instead of asking.
        net_declared: true,
        net: Vec::new(),
        ..Default::default()
    }
}

/// Returned text truncates here, with the omission marker.
pub const OUTPUT_MAX: usize = 50 * 1024;
/// The read loop stops here regardless of content length.
pub const INPUT_MAX: usize = 1024 * 1024;
/// Omission marker for truncated output.
pub const TRUNCATION_MARKER: &str = "\n…(truncated to the 50 KiB fetch bound)";

/// Omission marker for a page that ran past the **input** bound (gh #351).
///
/// Distinct from [`TRUNCATION_MARKER`] because it says something different: the
/// text that came back is not merely long, it is *missing whatever was after the
/// cut*. The read loop stops at 1 MiB, and until this marker existed that stop was
/// reported only when the converted text happened to exceed the output bound - so a
/// 1.4 MB page whose 1 MiB prefix was mostly `<script>` came back as an **empty
/// string with no marker at all**, which reads to the model as "the page was empty".
pub const INPUT_TRUNCATION_MARKER: &str =
    "\n…(page cut at the 1 MiB read bound; everything after it was not read)";

/// Output shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Boilerplate stripped, structure as Markdown.
    Markdown,
    /// All tags stripped, words only.
    Text,
    /// Raw body, bounded.
    Html,
}

/// One fetch: URL plus knobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    /// `http(s)://` URL.
    pub url: String,
    /// Output shape.
    pub format: Format,
    /// Seconds, 1–120.
    pub timeout_secs: u64,
}

/// Parse the tool's arguments: URL required, format defaulting to
/// Markdown, timeout defaulting to 30s and clamped to 1–120.
pub fn parse_webfetch_args(json: &str) -> Result<FetchRequest, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| format!("arguments are not JSON: {err}"))?;
    let url = value
        .get("url")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "the webfetch tool needs a `url` string".to_string())?
        .to_string();
    let format = match value.get("format").and_then(serde_json::Value::as_str) {
        None | Some("markdown") => Format::Markdown,
        Some("text") => Format::Text,
        Some("html") => Format::Html,
        Some(other) => return Err(format!("unknown webfetch format `{other}`")),
    };
    let timeout_secs = value
        .get("timeout")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(30);
    if !(1..=120).contains(&timeout_secs) {
        return Err(format!(
            "webfetch timeout must be 1–120s, got {timeout_secs}"
        ));
    }
    Ok(FetchRequest {
        url,
        format,
        timeout_secs,
    })
}

/// The network surface the fetch needs: request, status, headers, a
/// bounded body read, and close. Both delivery modes adapt their
/// host client behind it, so the flow below runs identically.
pub trait NetView {
    /// Start a GET; the response handle.
    fn request(&self, method: &str, url: &str, headers: &[(&str, &str)]) -> Result<u32, String>;
    /// The response status.
    fn status(&self, handle: u32) -> Result<u16, String>;
    /// The response headers, lowercased names preferred.
    fn headers(&self, handle: u32) -> Result<Vec<(String, String)>, String>;
    /// Up to `max` more body bytes; `None` at EOF.
    fn read_body(&self, handle: u32, max: usize) -> Result<Option<Vec<u8>>, String>;
    /// Release the handle (errors ignored: best effort).
    fn close(&self, handle: u32);
}

/// Blocks dropped before conversion: scripts, styles, and page
/// chrome. The issue's list, plus `svg` (inline sprite sheets flood
/// context) — the tests pin the set.
const DROP_BLOCKS: &[&str] = &[
    "script", "style", "noscript", "iframe", "nav", "header", "footer", "svg",
];

/// Drop boilerplate blocks, keeping the remaining HTML byte for
/// byte. Tag matching is ASCII case-insensitive; `<script`
/// attributes (including quoted `>` inside them) never confuse the
/// scanner; unclosed blocks swallow to EOF rather than emitting
/// half a page.
pub fn strip_boilerplate(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut index = 0;
    let mut in_code = false;
    while index < bytes.len() {
        if bytes[index] == b'<'
            && let Some((name, closing, after)) = read_tag(bytes, index)
        {
            let lower = name.to_ascii_lowercase();
            if !closing && DROP_BLOCKS.contains(&lower.as_str()) {
                index = skip_block(bytes, after, &lower);
                continue;
            }
            // Markup inside a code block is colouring and links. As Markdown it
            // would become part of the code.
            if lower == "pre" {
                in_code = !closing;
            } else if in_code && lower != "code" && !DROP_BLOCKS.contains(&lower.as_str()) {
                if lower == "br" {
                    out.push('\n');
                }
                index = after;
                continue;
            }
            out.push_str(&html[index..after]);
            index = after;
            continue;
        }
        // Copy one char (UTF-8 safe: advance by its width).
        let width = utf8_width(bytes[index]);
        out.push_str(&html[index..index + width.min(bytes.len() - index)]);
        index += width.min(bytes.len() - index);
    }
    out
}

/// Read `<...>` at `start`: (tag name, is-closing, end offset past
/// `>`). Handles comments and quoted attribute values; `None` when
/// no well-formed tag opens here.
fn read_tag(bytes: &[u8], start: usize) -> Option<(String, bool, usize)> {
    if bytes.get(start) != Some(&b'<') {
        return None;
    }
    let mut index = start + 1;
    // Comments: skip to `-->` wholesale.
    if bytes.get(index..index + 3) == Some(b"!--".as_ref()) {
        let mut end = index + 3;
        while end + 2 < bytes.len() {
            if &bytes[end..end + 3] == b"-->" {
                return Some(("!--".to_string(), true, end + 3));
            }
            end += 1;
        }
        return Some(("!--".to_string(), true, bytes.len()));
    }
    let closing = bytes.get(index) == Some(&b'/');
    if closing {
        index += 1;
    }
    while bytes
        .get(index)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        index += 1;
    }
    let name_start = index;
    while bytes
        .get(index)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'-' || *byte == b':')
    {
        index += 1;
    }
    if index == name_start {
        return None;
    }
    let name = String::from_utf8_lossy(&bytes[name_start..index]).into_owned();
    // Skip attributes (quoted `>` stays inside).
    let mut quote = None;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(open) = quote {
            if byte == open {
                quote = None;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
        } else if byte == b'>' {
            return Some((name, closing, index + 1));
        }
        index += 1;
    }
    None
}

/// Skip a dropped block from after its open tag through the matching
/// close, depth-counting nested same-name opens.
fn skip_block(bytes: &[u8], mut index: usize, name: &str) -> usize {
    let mut depth = 1;
    while index < bytes.len() && depth > 0 {
        if bytes[index] == b'<'
            && let Some((found, closing, after)) = read_tag(bytes, index)
            && found.eq_ignore_ascii_case(name)
        {
            if closing {
                depth -= 1;
            } else if !is_void_close(bytes, after) {
                depth += 1;
            }
            index = after;
            continue;
        }
        index += utf8_width(bytes[index]).min(bytes.len() - index);
    }
    index
}

/// Whether the tag just read was self-closed (`<br/>`): check the
/// byte before `>` (attribute quotes already consumed by `read_tag`).
fn is_void_close(bytes: &[u8], after: usize) -> bool {
    after >= 2 && bytes.get(after - 2) == Some(&b'/')
}

/// UTF-8 leading-byte width (lone continuations count 1, never 0).
fn utf8_width(byte: u8) -> usize {
    if byte & 0x80 == 0 {
        1
    } else if byte & 0xe0 == 0xc0 {
        2
    } else if byte & 0xf0 == 0xe0 {
        3
    } else if byte & 0xf8 == 0xf0 {
        4
    } else {
        1
    }
}

/// Decode the common entities plus decimal/hex numeric refs;
/// anything unknown passes through verbatim.
pub fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find(';').filter(|end| *end < 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = if entity.starts_with("#x") || entity.starts_with("#X") {
            u32::from_str_radix(entity.trim_start_matches(['#', 'x', 'X']), 16)
                .ok()
                .and_then(char::from_u32)
        } else if let Some(number) = entity.strip_prefix('#') {
            number.parse::<u32>().ok().and_then(char::from_u32)
        } else {
            match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                _ => None,
            }
        };
        match decoded {
            Some(character) => out.push(character),
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Block-level tags break lines in the `text` format; inline tags
/// (`code`, `a`, `strong`, ...) emit nothing so sentences survive.
const BLOCK_TAGS: &[&str] = &[
    "p",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "li",
    "ul",
    "ol",
    "br",
    "tr",
    "table",
    "section",
    "article",
    "blockquote",
    "pre",
    "hr",
];
/// Strip every remaining tag for the `text` format: block
/// boundaries become newlines, runs collapse, entities decode.
pub fn html_to_text(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'<'
            && let Some((name, _closing, after)) = read_tag(bytes, index)
        {
            if !name.starts_with('!') && BLOCK_TAGS.contains(&name.to_ascii_lowercase().as_str()) {
                out.push('\n');
            }
            index = after;
            continue;
        }
        let width = utf8_width(bytes[index]).min(bytes.len() - index);
        out.push_str(&html[index..index + width]);
        index += width;
    }
    // Collapse blank runs, then decode.
    let mut collapsed = String::with_capacity(out.len());
    let mut blanks = 0;
    for line in out.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            blanks += 1;
            if blanks <= 1 {
                collapsed.push('\n');
            }
        } else {
            blanks = 0;
            collapsed.push_str(trimmed);
            collapsed.push('\n');
        }
    }
    decode_entities(collapsed.trim()).to_string()
}

/// Convert HTML to the requested shape: Markdown through the
/// boilerplate strip plus `htmd`, text through the tag strip,
/// both entity-decoded by construction of the passes.
pub fn convert(html: &str, format: Format) -> String {
    match format {
        Format::Html => html.to_string(),
        Format::Text => html_to_text(&strip_boilerplate(html)),
        Format::Markdown => {
            let stripped = strip_boilerplate(html);
            markdown::to_markdown(&stripped).unwrap_or_else(|| html_to_text(&stripped))
        }
    }
}

/// Fetch one URL through the capability: scheme gate, request,
/// status gate, MIME gate, bounded read, conversion, output bound.
/// Every refusal names itself; the handle closes on every path.
pub fn fetch(request: &FetchRequest, net: &dyn NetView) -> Result<String, String> {
    if !(request.url.starts_with("http://") || request.url.starts_with("https://")) {
        return Err(format!(
            "webfetch needs an http(s) URL, got `{}`",
            request.url.chars().take(32).collect::<String>()
        ));
    }
    if !(1..=120).contains(&request.timeout_secs) {
        return Err(format!(
            "webfetch timeout must be 1–120s, got {}",
            request.timeout_secs
        ));
    }
    // Follow redirects in the *shared* pipeline, so both delivery modes get
    // the same answer (NFR-25). The net capability hands back the 3xx as an
    // ordinary response - it does not chase it, because a redirect changes
    // the host being asked and that is a consent question, not a transport
    // detail - so the loop lives here, where one implementation serves both
    // modes.
    let mut url = secure(&request.url);
    let mut hops = 0u8;
    loop {
        let handle = net.request("GET", &url, &[])?;
        let status = net.status(handle);
        let location = match status {
            Ok(code) if (300..400).contains(&code) => {
                net.headers(handle).ok().and_then(|headers| {
                    headers
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case("location"))
                        .map(|(_, value)| value.clone())
                })
            }
            _ => None,
        };
        if let Some(location) = location {
            net.close(handle);
            if hops == MAX_REDIRECTS {
                return Err(format!(
                    "{url} kept redirecting; webfetch follows at most {MAX_REDIRECTS} hops"
                ));
            }
            hops += 1;
            url = secure(&resolve_redirect(&url, &location)?);
            continue;
        }
        let outcome = fetch_via(request, net, handle);
        net.close(handle);
        return outcome;
    }
}

/// LCA reaches public sites over HTTPS only. Ask for that address at once, not
/// for one that is refused after the user said yes. Local addresses and other
/// ports stay as they are.
fn secure(url: &str) -> String {
    let Some(rest) = url.strip_prefix("http://") else {
        return url.to_string();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (place, path) = rest.split_at(end);
    let host = place.strip_suffix(":80").unwrap_or(place);
    let name = host.trim_start_matches('[').trim_end_matches(']');
    let has_port = host.contains(':') && !host.starts_with('[');
    if has_port || is_local(name) {
        return url.to_string();
    }
    format!("https://{host}{path}")
}

fn is_local(name: &str) -> bool {
    use std::net::IpAddr;
    let name = name.to_ascii_lowercase();
    match name.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            let shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64;
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || shared
        }
        Ok(IpAddr::V6(_)) => true,
        Err(_) => name == "localhost" || name.ends_with(".localhost") || name.ends_with(".local"),
    }
}

/// How many redirects one fetch may follow. Five is what a docs site's
/// http->https -> canonical -> locale chain needs, and it bounds a loop.
pub const MAX_REDIRECTS: u8 = 5;

/// Resolve a `Location` against the URL that answered it: absolute passes
/// through, an origin-relative value keeps the scheme and host, and anything
/// else refuses rather than guessing (a relative path with no leading slash
/// would need full RFC 3986 resolution, which a fetch tool does not need and
/// a wrong guess would silently request the wrong page).
fn resolve_redirect(base: &str, location: &str) -> Result<String, String> {
    if location.starts_with("http://") || location.starts_with("https://") {
        return Ok(location.to_string());
    }
    if !location.starts_with('/') {
        return Err(format!(
            "webfetch cannot follow the redirect to `{location}` - it is relative to a path, and only absolute and origin-relative locations are resolved"
        ));
    }
    let scheme_end = base
        .find("://")
        .ok_or_else(|| format!("webfetch cannot parse `{base}`"))?;
    let after_scheme = scheme_end + 3;
    let host_end = base[after_scheme..]
        .find('/')
        .map(|offset| after_scheme + offset)
        .unwrap_or(base.len());
    Ok(format!("{}{location}", &base[..host_end]))
}

fn fetch_via(request: &FetchRequest, net: &dyn NetView, handle: u32) -> Result<String, String> {
    let status = net.status(handle)?;
    if !(200..300).contains(&status) {
        return Err(format!("{} answered HTTP {status}", request.url));
    }
    let headers = net.headers(handle)?;
    let mime = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        });
    let is_html = mime.as_deref().is_none_or(|mime| mime.contains("html"));
    let is_text = is_html
        || mime.as_deref().is_some_and(|mime| {
            mime.starts_with("text/") || mime.contains("json") || mime.contains("xml")
        });
    if !is_text {
        return Err(format!(
            "webfetch refuses non-text content: {}",
            mime.as_deref().unwrap_or("(no content type)")
        ));
    }
    let mut body = Vec::new();
    while body.len() < INPUT_MAX {
        match net.read_body(handle, 64 * 1024)? {
            Some(chunk) if !chunk.is_empty() => body.extend(chunk),
            _ => break,
        }
    }
    // **Did the page continue past the cap?** (gh #351.) `body.len() >= INPUT_MAX`
    // says the loop ran out of budget, not that the source ended there, and the
    // difference is the whole point: a source that ended exactly on the cap loses
    // nothing. One extra read answers it, and only when the budget was reached.
    //
    // A failed peek is answered as "no continuation" rather than propagated: the
    // page is already in hand, and losing a 1 MiB fetch because the connection
    // closed a moment early would be a worse outcome than an unmarked cut.
    let cut_at_input = body.len() >= INPUT_MAX
        && net
            .read_body(handle, 64 * 1024)
            .ok()
            .flatten()
            .is_some_and(|chunk| !chunk.is_empty());
    // Gh #634: the cut is on a character and a tag boundary, so nothing below
    // sees a split codepoint or half a tag. A body that ended on its own keeps
    // every byte it read (the lossy decode is then about the source's own
    // invalid bytes, which is a different fact from this cut).
    let body: &[u8] = if cut_at_input {
        cut_at_boundaries(&body)
    } else {
        &body
    };
    let text = String::from_utf8_lossy(body).into_owned();
    let converted = if is_html {
        convert(&text, request.format)
    } else {
        // Plain text needs no conversion; the html shape still
        // bounds it like everything else.
        text
    };
    let mut out = bound(&converted);
    if cut_at_input {
        // After `bound`, so a page that is long in *both* senses carries both facts.
        out.push_str(INPUT_TRUNCATION_MARKER);
    }
    Ok(out)
}

/// Cut the read body at a **character** and **tag** boundary (gh #634).
///
/// Called on the 1 MiB body the read loop stopped at, before any decode, so
/// the lossy UTF-8 step never has a split sequence to replace. Two rules, in
/// this order because the second is a byte scan over ASCII delimiters:
///
/// 1. **Character boundary.** A UTF-8 sequence is at most four bytes, so a cut
///    can only ever split one inside its last three: walk back over the
///    trailing continuation bytes to the sequence's lead and keep it only if
///    every byte of it arrived. A straddling character is **dropped whole**,
///    which is the same rule the `@file` inline cut follows (gh #263).
/// 2. **Tag boundary.** Scan back to the nearest `<` or `>`: a `>` first means
///    the cut is in text and stands, a `<` first means it landed inside a tag
///    and the cut moves in front of that `<`. Only a complete tag is ever
///    emitted, so a truncated open tag cannot be printed as page text.
///
/// A *complete* open tag at the cut (a `<script>` whose body was past the
/// bound) is left for [`strip_boilerplate`], which drops an unterminated block
/// to EOF: the alternative — closing the tag at the cut — would emit the
/// script's first bytes as text, which is the leak this rule exists to prevent.
pub fn cut_at_boundaries(body: &[u8]) -> &[u8] {
    let end = cut_mid_character(body);
    &body[..cut_inside_tag(body, end)]
}

/// The last offset at or before `body.len()` that ends a complete character.
fn cut_mid_character(body: &[u8]) -> usize {
    let mut lead = body.len();
    let mut steps = 0;
    while lead > 0 && steps < 3 && (body[lead - 1] & 0xC0) == 0x80 {
        lead -= 1;
        steps += 1;
    }
    if lead == 0 {
        return 0;
    }
    let width = utf8_width(body[lead - 1]);
    if width > 1 && lead - 1 + width > body.len() {
        lead - 1
    } else {
        body.len()
    }
}

/// Move `end` in front of a tag the cut landed inside.
fn cut_inside_tag(body: &[u8], end: usize) -> usize {
    let mut index = end;
    while index > 0 {
        index -= 1;
        match body[index] {
            // The last tag closed before the cut: what follows is text.
            b'>' => return end,
            // No `>` since this `<`: the cut is inside a tag.
            b'<' => return index,
            _ => {}
        }
    }
    end
}

/// Truncate to the output bound with the omission marker (char
/// boundary safe).
pub fn bound(text: &str) -> String {
    if text.len() <= OUTPUT_MAX {
        return text.to_string();
    }
    let mut end = OUTPUT_MAX;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{TRUNCATION_MARKER}", &text[..end])
}

/// The `webfetch` tool spec the model sees.
pub fn webfetch_tool_spec() -> lca_protocol::ToolSpec {
    lca_protocol::ToolSpec {
        name: "webfetch".to_string(),
        description:
            "Fetch an http(s) URL and return bounded Markdown or text; refuses non-text content. Does not run JavaScript, so a page that is built by scripts comes back almost empty."
                .to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "The http(s) URL to fetch."},
                "format": {"type": "string", "enum": ["markdown", "text", "html"], "default": "markdown"},
                "timeout": {"type": "integer", "description": "Seconds, 1-120, default 30.", "default": 30}
            },
            "required": ["url"]
        }),
        output_schema: None,
        exposure: lca_protocol::ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras: Default::default(),
    }
}

// ---------------------------------------------------------------------------
// Native delivery mode
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::sync::Arc;

    use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
    use lca_protocol::DispatchError;

    impl NetView for lca_tools::Capabilities {
        fn request(
            &self,
            method: &str,
            url: &str,
            headers: &[(&str, &str)],
        ) -> Result<u32, String> {
            let owned: Vec<(&str, &str)> = headers.to_vec();
            // Gh #302: a webfetch call is user/model intent - the model
            // chose this URL, or the user asked for it - so an ungranted
            // host asks for the ad hoc grant rather than dead-ending.
            // Every other caller keeps the plain deny: a provider's model
            // discovery or login probe must never pop a modal.
            self.net_request_asking(method, url, &owned, None)
                .map_err(|err| err.to_string())
        }

        fn status(&self, handle: u32) -> Result<u16, String> {
            self.net_response_status(handle)
                .map_err(|err| err.to_string())
        }

        fn headers(&self, handle: u32) -> Result<Vec<(String, String)>, String> {
            self.net_response_headers(handle)
                .map_err(|err| err.to_string())
        }

        fn read_body(&self, handle: u32, max: usize) -> Result<Option<Vec<u8>>, String> {
            self.net_read_body(handle, max)
                .map_err(|err| err.to_string())
        }

        fn close(&self, handle: u32) {
            let _ = self.net_close_response(handle);
        }
    }

    /// The native handle. Timeouts wrap the whole fetch: the host's
    /// read timeouts guard each read, the parameter guards the total.
    ///
    /// Gh #634: a timeout used to *abandon* the fetch thread, and with it the
    /// consent ask it was blocked in - a modal nobody could answer, and the
    /// prompt's lock held for the rest of the session. The deadline now belongs
    /// to the call: the ask is refused at it, and this returns only after the
    /// thread has unwound (bounded by `TIMED_OUT_FETCH_GRACE`), detaching only
    /// a thread that is in a socket read and therefore holds no prompt.
    pub struct Webfetch {
        cap: Arc<lca_tools::Capabilities>,
    }

    /// How long a timed-out fetch is given to unwind before it is left detached.
    ///
    /// The consent ask stops waiting at the fetch's own deadline and the prompt
    /// poll is 50 ms, so the thread returns within one poll of it; this is the
    /// bound on "the machinery is free again" rather than a second timeout. A
    /// thread that misses it is in a socket read (its ask is over, so it holds no
    /// prompt) and is detached - see [`Webfetch::execute_tool`].
    pub const TIMED_OUT_FETCH_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

    /// The capability engine as the fetch's network, **with the call's
    /// deadline** (gh #634).
    ///
    /// The deadline is what makes a timeout resolve the consent ask it left
    /// open: [`lca_tools::Capabilities::net_request_asking_until`] hands it to the
    /// prompt, which stops waiting at that instant instead of holding the
    /// prompt's lock for the rest of the session.
    struct DeadlineNet<'a> {
        cap: &'a lca_tools::Capabilities,
        deadline: std::time::Instant,
    }

    impl NetView for DeadlineNet<'_> {
        fn request(
            &self,
            method: &str,
            url: &str,
            headers: &[(&str, &str)],
        ) -> Result<u32, String> {
            let owned: Vec<(&str, &str)> = headers.to_vec();
            self.cap
                .net_request_asking_until(Some(self.deadline), method, url, &owned, None)
                .map_err(|err| err.to_string())
        }

        fn status(&self, handle: u32) -> Result<u16, String> {
            <lca_tools::Capabilities as NetView>::status(self.cap, handle)
        }

        fn headers(&self, handle: u32) -> Result<Vec<(String, String)>, String> {
            <lca_tools::Capabilities as NetView>::headers(self.cap, handle)
        }

        fn read_body(&self, handle: u32, max: usize) -> Result<Option<Vec<u8>>, String> {
            <lca_tools::Capabilities as NetView>::read_body(self.cap, handle, max)
        }

        fn close(&self, handle: u32) {
            <lca_tools::Capabilities as NetView>::close(self.cap, handle);
        }
    }

    impl Webfetch {
        /// Build from the engine whose manifest grants carry `net`.
        pub fn new(cap: Arc<lca_tools::Capabilities>) -> Webfetch {
            Webfetch { cap }
        }
    }

    impl ExtensionDispatch for Webfetch {
        fn name(&self) -> &str {
            "webfetch"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::Tool]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Ok(vec![webfetch_tool_spec()])
        }

        fn execute_tool<'a>(
            &'a self,
            call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            let cap = self.cap.clone();
            let arguments = call.arguments.clone();
            let call_id = call.call_id.clone();
            Box::pin(async move {
                let (status, content) = match parse_webfetch_args(&arguments) {
                    Err(reason) => (lca_protocol::ToolResultStatus::Error, reason),
                    Ok(fetched) => {
                        let timeout = std::time::Duration::from_secs(fetched.timeout_secs);
                        let deadline = std::time::Instant::now() + timeout;
                        let owned = fetched.clone();
                        let task_cap = cap.clone();
                        let mut task = tokio::task::spawn_blocking(move || {
                            fetch(
                                &owned,
                                &DeadlineNet {
                                    cap: task_cap.as_ref(),
                                    deadline,
                                },
                            )
                        });
                        match tokio::time::timeout_at(deadline.into(), &mut task).await {
                            Ok(Ok(Ok(text))) => (lca_protocol::ToolResultStatus::Ok, text),
                            Ok(Ok(Err(reason))) => (
                                lca_protocol::ToolResultStatus::Error,
                                // Gh #634: a refusal that arrived **because** the
                                // deadline passed is the timeout in disguise - the
                                // consent ask stopped waiting and answered denied -
                                // so the cause is what this reports. The downstream
                                // sentence ("matches no granted pattern") reads like
                                // a policy denial the user never made.
                                if std::time::Instant::now() >= deadline {
                                    format!("webfetch timed out after {}s", fetched.timeout_secs)
                                } else {
                                    reason
                                },
                            ),
                            Ok(Err(err)) => (
                                lca_protocol::ToolResultStatus::Error,
                                format!("fetch task failed: {err}"),
                            ),
                            Err(_) => {
                                // The deadline already refused the ask inside the
                                // thread; wait for it to unwind so the prompt is
                                // free when this returns. A thread still running
                                // after the grace is in a socket read - it cannot
                                // hold a prompt, so it is safe to detach.
                                let _ = tokio::time::timeout(TIMED_OUT_FETCH_GRACE, task).await;
                                (
                                    lca_protocol::ToolResultStatus::Error,
                                    format!("webfetch timed out after {}s", fetched.timeout_secs),
                                )
                            }
                        }
                    }
                };
                Ok(lca_protocol::ToolResult {
                    call_id,
                    status,
                    content,
                    truncated: false,
                    exit_code: None,
                    full_output_path: None,
                    nested: Vec::new(),
                    duration_ms: None,
                    images: Vec::new(),
                    extras: Default::default(),
                })
            })
        }

        fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
            Ok(Vec::new())
        }

        fn invoke_command(
            &self,
            _name: &str,
            _argument: &str,
        ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
            Ok(vec![lca_protocol::CommandEffect::None])
        }

        fn transform_messages(
            &self,
            _messages: Vec<lca_protocol::ChatMessage>,
        ) -> DispatchFuture<
            'static,
            Result<Result<Vec<lca_protocol::ChatMessage>, String>, DispatchError>,
        > {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "webfetch".to_string(),
                world: "tool",
            })))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::Webfetch;

// ---------------------------------------------------------------------------
// WASM delivery mode: the tool world over the net import
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "tool",
        export_macro_name: "export_webfetch",
        with: {
            "lca:host/session-turns@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
            "lca:host/log@0.7.0": generate,
            "lca:host/fs@0.7.0": generate,
            "lca:host/process@0.7.0": generate,
            "lca:host/pty@0.7.0": generate,
            "lca:host/ui-dialogs@0.7.0": generate,
            "lca:host/tools@0.7.0": generate,
            "lca:host/resources@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
            "lca:host/net@0.7.0": generate,
            "lca:host/trust@0.7.0": generate,
    },
    });

    use exports::lca::ext::execute::{Guest as ExecuteTrait, ToolResult as WasmResult};
    use exports::lca::ext::tool_schema::{Guest as SchemaGuest, Schema};
    use lca::ext::types::ToolCall;
    use lca::ext::types::ToolStatus;
    use lca::host::net;

    /// The `net` import, as a [`super::NetView`] - so the WASM half runs
    /// the *same* fetch pipeline the native half does (`super::fetch`),
    /// which is what NFR-25 asks: one implementation, two delivery modes,
    /// identical bytes.
    ///
    /// Gh #302 added `lca:host/net` to the `tool` world for this. The
    /// consent rules are the capability's, unchanged: the host asks for an
    /// ungranted host because a `tool`-world request is a call the model or
    /// user deliberately made, and a denial comes back as the same
    /// permission error the native path returns.
    /// The `net` import as a [`super::NetView`], carrying the call's **consent
    /// budget** (gh #407 §4.4).
    ///
    /// The budget is what makes the host's permission question stop being asked
    /// when this fetch gives up: without it the question outlived its asker, and
    /// its countdown went on to auto-approve a request nobody was waiting for.
    /// A budget is passed, not a deadline, because a guest's clock is its own -
    /// the host starts its own.
    struct HostNet {
        deadline: std::time::Instant,
    }

    impl super::NetView for HostNet {
        fn request(
            &self,
            method: &str,
            url: &str,
            headers: &[(&str, &str)],
        ) -> Result<u32, String> {
            // Per request, so a redirect hop cannot spend the budget twice.
            let left = self
                .deadline
                .saturating_duration_since(std::time::Instant::now());
            net::request_with_timeout(
                method,
                url,
                &headers
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.to_string()))
                    .collect::<Vec<_>>(),
                None,
                u64::try_from(left.as_millis()).unwrap_or(u64::MAX),
            )
            .map_err(map_net)
        }

        fn status(&self, handle: u32) -> Result<u16, String> {
            net::response_status(handle).map_err(map_net)
        }

        fn headers(&self, handle: u32) -> Result<Vec<(String, String)>, String> {
            net::response_headers(handle).map_err(map_net)
        }

        fn read_body(&self, handle: u32, max: usize) -> Result<Option<Vec<u8>>, String> {
            net::read_body(handle, max as u64).map_err(map_net)
        }

        fn close(&self, handle: u32) {
            let _ = net::close_response(handle);
        }
    }

    /// The host's `net` error as the string the pipeline reports. The
    /// `permission` variant carries the host's own sentence (the consent
    /// refusal or the unmatched pattern), so a denial reads the same in
    /// both modes.
    fn map_net(err: net::Error) -> String {
        match err {
            net::Error::Permission(detail) => detail,
            net::Error::NotGranted(detail) => detail,
            net::Error::Dns(detail) => detail,
            net::Error::Tls(detail) => detail,
            net::Error::Io(detail) => detail,
            net::Error::Invalid(detail) => detail,
        }
    }

    pub struct WebfetchWasm;

    impl SchemaGuest for WebfetchWasm {
        fn get_schema() -> Schema {
            let spec = super::webfetch_tool_spec();
            Schema {
                name: spec.name,
                description: spec.description,
                parameters: spec.parameters.to_string(),
                output_schema: None,
                extras: Vec::new(),
            }
        }
    }

    impl ExecuteTrait for WebfetchWasm {
        fn run(call: ToolCall) -> WasmResult {
            let fail = |content: String| WasmResult {
                call_id: call.call_id.clone(),
                status: ToolStatus::Error,
                content: Some(content),
                truncated: false,
                images: Vec::new(),
                extras: Vec::new(),
            };
            let request = match super::parse_webfetch_args(&call.arguments) {
                Ok(request) => request,
                Err(reason) => return fail(reason),
            };
            // The `timeout` argument bounds the consent question as well as the
            // transfer: the host withdraws the question at this instant instead
            // of leaving a modal behind a fetch that has given up.
            let deadline =
                std::time::Instant::now() + std::time::Duration::from_secs(request.timeout_secs);
            match super::fetch(&request, &HostNet { deadline }) {
                Ok(text) => WasmResult {
                    call_id: call.call_id,
                    status: ToolStatus::Ok,
                    content: Some(text),
                    truncated: false,
                    images: Vec::new(),
                    extras: Vec::new(),
                },
                Err(reason) => fail(reason),
            }
        }
    }

    export_webfetch!(WebfetchWasm);
}
