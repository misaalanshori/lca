//! Account-id extraction from tokens and the userinfo endpoint (gh #567 split;
//! moved from `token.rs` when gh #722 grew the lifecycle past the kit guard's
//! 400-line bound).

use lca_protocol::ProviderCap;

use crate::IdentityFailure;
use crate::crypto::base64url_decode;
use crate::json_error_message;

/// Decode the account id from the access token's JWT payload.
/// Exported for live smokes, which seed a scratch namespace from an
/// operator-provided token.
pub fn account_from_jwt(token: &str, claim: &str, field: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let json: serde_json::Value = serde_json::from_slice(&base64url_decode(payload)?).ok()?;
    json.get(claim)?.get(field)?.as_str().map(str::to_string)
}

/// GET the userinfo endpoint with the token and read one field.
pub(crate) fn account_from_userinfo(
    cap: &dyn ProviderCap,
    url: &str,
    token: &str,
    field: &str,
) -> Result<String, IdentityFailure> {
    let bearer = format!("Bearer {token}");
    let handle = cap
        .net_request("GET", url, &[("authorization", bearer.as_str())], None)
        .map_err(|err| IdentityFailure(err.to_string()))?;
    let status = cap
        .net_response_status(handle)
        .map_err(|err| IdentityFailure(err.to_string()))?;
    let mut text = Vec::new();
    while let Some(chunk) = cap
        .net_read_body(handle, 64 * 1024)
        .map_err(|err| IdentityFailure(err.to_string()))?
    {
        text.extend_from_slice(&chunk);
        if text.len() > 1024 * 1024 {
            break;
        }
    }
    let _ = cap.net_close_response(handle);
    if !(200..300).contains(&status) {
        return Err(IdentityFailure(format!(
            "account lookup failed: {}",
            json_error_message(&String::from_utf8_lossy(&text))
        )));
    }
    serde_json::from_slice::<serde_json::Value>(&text)
        .ok()
        .and_then(|json| json.get(field)?.as_str().map(str::to_string))
        .ok_or_else(|| IdentityFailure("account lookup returned no account".to_string()))
}
