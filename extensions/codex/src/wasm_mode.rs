//! WASM delivery mode: **a declaration** (gh #633 slice 3).
//!
//! The guest shell is `lca_subscription::wasm_provider_guest!`, one copy for every
//! provider. What is here is Codex's: the Responses driver it speaks, the function
//! that opens a stream (`crate::open_stream`, the same one the native delivery
//! calls), and the identity functions it already had.
//!
//! This file used to invoke a second, Responses-only macro that carried its own copy
//! of the guest shell; that macro is gone, and this is the same declaration shape as
//! every other provider's.

lca_subscription::wasm_provider_guest! {
    struct CodexWasm,
    driver: lca_wire_openai::ResponseStreamDriver<'static>,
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
    // No picker presets: the identity flow runs directly (the host routes an
    // option-less provider to it, ADR-0033).
    options: |_cap: &dyn lca_protocol::ProviderCap| Vec::<lca_protocol::LoginOption>::new(),
    submit: |_cap: &dyn lca_protocol::ProviderCap,
             _oauth: &dyn lca_protocol::OauthCap,
             _answer: &lca_protocol::LoginAnswer| Ok(Vec::new()),
}
