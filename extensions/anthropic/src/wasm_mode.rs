//! WASM delivery mode: **a declaration** (gh #633 slice 3).
//!
//! The guest shell is `lca_subscription::wasm_provider_guest!`, one copy for every
//! provider. What is here is Anthropic's: the Messages driver it speaks, the
//! function that opens a stream (`crate::open_stream`, which carries the one 401
//! rule and the key-refused remap and is the same function the native delivery
//! calls), and the identity functions it already had.
//!
//! This file used to be the 441-line hand-written guest whose CRLF bug silently
//! discarded a completion (gh #633 slice 1 fixed the parser; this removes the
//! second copy of the shell around it).

lca_subscription::wasm_provider_guest! {
    struct AnthropicWasm,
    driver: crate::MessagesDriver<'static>,
    open: |cap: &'static dyn lca_protocol::ProviderCap,
           request: &lca_protocol::CompletionRequest| crate::open_stream(cap, request),
    models: |cap: &dyn lca_protocol::ProviderCap, _settings: &[(String, String)]| {
        crate::list_models(cap)
    },
    login: |cap: &dyn lca_protocol::ProviderCap, oauth: &dyn lca_protocol::OauthCap| {
        crate::run_login(cap, oauth)
    },
    logout: |cap: &dyn lca_protocol::ProviderCap, _oauth: &dyn lca_protocol::OauthCap| {
        crate::run_logout(cap)
    },
    usage: |cap: &dyn lca_protocol::ProviderCap| {
        crate::run_usage(cap).map_err(|err| lca_protocol::IdentityOutcome::Failed(err.0))
    },
    options: |cap: &dyn lca_protocol::ProviderCap| crate::login_options_for(cap),
    submit: |cap: &dyn lca_protocol::ProviderCap,
             oauth: &dyn lca_protocol::OauthCap,
             answer: &lca_protocol::LoginAnswer| crate::login_submit(cap, oauth, answer),
}
