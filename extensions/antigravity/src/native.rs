//! Native delivery mode: a declaration of the one adapter.

use super::*;

lca_subscription::native_provider! {
    struct Antigravity,
    name: "antigravity",
    models: |cap: &lca_tools::Capabilities| list_models(cap),
    stream: |cap: &lca_tools::Capabilities, request: &lca_protocol::CompletionRequest,
             emit: &mut dyn FnMut(lca_protocol::StreamEvent) -> bool| {
        run_provider_stream(cap, request, emit)
    },
    login: |cap: &lca_tools::Capabilities| run_login(cap, cap),
    logout: |cap: &lca_tools::Capabilities| run_logout(cap, cap),
    usage: |cap: &lca_tools::Capabilities| run_usage(cap),
    options: |_cap: &lca_tools::Capabilities| Vec::new(),
}
