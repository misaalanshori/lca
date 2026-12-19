//! WASM delivery mode: **a declaration** (gh #633 slice 3).
//!
//! The guest shell is `lca_subscription::wasm_provider_guest!`, one copy for every
//! provider. What is here is Copilot's: the driver type it speaks, the function
//! that opens a stream (`crate::open_stream`, the same one the native delivery
//! calls), and the identity functions it already had - including the device-flow
//! picker, which the old guest mapped by hand like every other provider did.

lca_subscription::wasm_provider_guest! {
    struct GitHubCopilotWasm,
    driver: lca_subscription::ChatDriver<'static>,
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
        crate::run_usage(cap)
            .map_err(|err| lca_protocol::IdentityOutcome::Failed(err.0))
    },
    options: |cap: &dyn lca_protocol::ProviderCap| crate::login_options_for(cap),
    submit: |cap: &dyn lca_protocol::ProviderCap,
             oauth: &dyn lca_protocol::OauthCap,
             answer: &lca_protocol::LoginAnswer| crate::login_submit(cap, oauth, answer),
}
