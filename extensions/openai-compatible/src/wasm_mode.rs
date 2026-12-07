//! WASM delivery mode: **a declaration** (gh #633 slice 3).
//!
//! The guest shell is `lca_subscription::wasm_provider_guest!`, one copy for every
//! provider. What is here is OpenAI-compatible's: the chat driver it speaks, the
//! function that opens a stream (`crate::open_stream`, the same one the native
//! delivery calls), the picker rows its profiles resolve
//! (`crate::list_models_from`), and its login.
//!
//! Two things this deliberately makes visible instead of burying in a copy: the
//! guest passes `Settings::default()` to `open_stream` (a sandboxed guest sees no
//! environment - gh #31's documented divergence), and `usage` answers
//! `NotSupported` because the endpoint has no quota read.

lca_subscription::wasm_provider_guest! {
    struct OpenAiCompatWasm,
    driver: crate::StreamDriver<'static, dyn lca_protocol::ProviderCap>,
    open: |cap: &'static dyn lca_protocol::ProviderCap,
           request: &lca_protocol::CompletionRequest| {
        crate::open_stream(cap, &crate::Settings::default(), request)
    },
    models: |cap: &dyn lca_protocol::ProviderCap, settings: &[(String, String)]| {
        crate::list_models_from(cap, settings)
    },
    login: |cap: &dyn lca_protocol::ProviderCap, _oauth: &dyn lca_protocol::OauthCap| {
        Ok::<_, lca_subscription::IdentityFailure>(crate::run_login(
            cap,
            &crate::Settings::default(),
        ))
    },
    logout: |cap: &dyn lca_protocol::ProviderCap, _oauth: &dyn lca_protocol::OauthCap| {
        crate::run_logout(cap)
    },
    usage: |_cap: &dyn lca_protocol::ProviderCap| {
        Err::<lca_protocol::Usage, _>(lca_protocol::IdentityOutcome::NotSupported)
    },
    options: |cap: &dyn lca_protocol::ProviderCap| crate::login_options(cap),
    submit: |cap: &dyn lca_protocol::ProviderCap,
             _oauth: &dyn lca_protocol::OauthCap,
             answer: &lca_protocol::LoginAnswer| crate::login_submit(cap, answer),
}
