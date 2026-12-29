//! Native delivery mode: a declaration of the one adapter.

use super::*;

lca_subscription::native_provider! {
    struct Llama,
    name: "llama",
    models: |cap: &lca_tools::Capabilities| list_models(cap),
    stream: |cap: &lca_tools::Capabilities, request: &lca_protocol::CompletionRequest,
             emit: &mut dyn FnMut(lca_protocol::StreamEvent) -> bool| {
        run_provider_stream(cap, request, emit)
    },
    login: |cap: &lca_tools::Capabilities| run_login(cap),
    logout: |cap: &lca_tools::Capabilities| run_logout(cap),
    usage: |cap: &lca_tools::Capabilities| run_usage(cap),
    options: |cap: &lca_tools::Capabilities| login_options_for(cap),
    submit: |cap: &lca_tools::Capabilities, answer: &lca_protocol::LoginAnswer| login_submit(cap, answer),
    command: command_spec() => |cap: &lca_tools::Capabilities, argument: &str| invoke_command(cap, argument),
}
