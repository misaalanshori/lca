//! The one native provider handle (gh #755): the component-shell twin of
//! [`wasm_provider_guest!`](crate::wasm_provider_guest).

/// Expand a provider's native handle from its declaration (gh #755). The sandboxed
/// twin is `wasm_provider_guest!`; both call the same functions of the provider.
#[macro_export]
macro_rules! native_provider {
    (
        struct $handle:ident,
        name: $name:literal,
        models: $models:expr,
        stream: $stream:expr,
        login: $login:expr,
        logout: $logout:expr,
        usage: $usage:expr,
        options: $options:expr
        $(, submit: $submit:expr)?
        $(, command: $spec:expr => $run:expr)?
        $(,)?
    ) => {
        use std::sync::Arc;

        use ::lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
        use ::lca_protocol::{DispatchError, IdentityOutcome};

        /// The native handle over the shared capability engine.
        pub struct $handle {
            cap: Arc<::lca_tools::Capabilities>,
        }

        impl $handle {
            /// Build from the engine the manifest's grants live in.
            pub fn new(cap: Arc<::lca_tools::Capabilities>) -> $handle {
                $handle { cap }
            }

            /// The engine, for tests that inspect recorded denials.
            pub fn capabilities(&self) -> &Arc<::lca_tools::Capabilities> {
                &self.cap
            }

            /// Run one identity call on the blocking pool: they wait on the network.
            async fn blocking<T: Send + 'static>(
                cap: Arc<::lca_tools::Capabilities>,
                what: &'static str,
                work: impl FnOnce(&::lca_tools::Capabilities) -> T + Send + 'static,
            ) -> Result<T, DispatchError> {
                ::tokio::task::spawn_blocking(move || work(cap.as_ref()))
                    .await
                    .map_err(|_| DispatchError::Failed(format!("{}: {what} panicked", $name)))
            }
        }

        impl ExtensionDispatch for $handle {
            fn name(&self) -> &str {
                $name
            }

            fn manifest_text(&self) -> Option<String> {
                Some(super::MANIFEST.to_string())
            }

            fn delivery(&self) -> DeliveryMode {
                DeliveryMode::Native
            }

            fn worlds(&self) -> Vec<World> {
                let mut worlds = vec![World::Provider];
                $( let _ = stringify!($spec); worlds.push(World::Command); )?
                worlds
            }

            fn interrupt(&self) {
                self.cap.cancel();
            }

            fn turn_started(&self) {
                self.cap.reset_cancellation();
            }

            fn tool_specs(&self) -> Result<Vec<::lca_protocol::ToolSpec>, DispatchError> {
                Err(DispatchError::MissingWorld {
                    extension: $name.to_string(),
                    world: "tool",
                })
            }

            fn execute_tool<'a>(
                &'a self,
                _call: &'a ::lca_protocol::ToolCall,
            ) -> DispatchFuture<'a, Result<::lca_protocol::ToolResult, DispatchError>> {
                Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                    extension: $name.to_string(),
                    world: "tool",
                })))
            }

            $( fn command_specs(&self) -> Result<Vec<::lca_protocol::CommandSpec>, DispatchError> {
                Ok(vec![$spec])
            }

            fn invoke_command(
                &self,
                _name: &str,
                argument: &str,
            ) -> Result<Vec<::lca_protocol::CommandEffect>, DispatchError> {
                let cap = self.cap.clone();
                Ok(vec![($run)(cap.as_ref(), argument)])
            } )?

            fn provider_models(
                &self,
                _settings: &[(String, String)],
            ) -> Result<Vec<::lca_protocol::ModelInfo>, DispatchError> {
                let cap = self.cap.clone();
                Ok(($models)(cap.as_ref()))
            }

            fn stream_completion<'a>(
                &'a self,
                request: ::lca_protocol::CompletionRequest,
                sink: &'a dyn ::lca_protocol::EventSink,
            ) -> DispatchFuture<'a, Result<(), DispatchError>> {
                let cap = self.cap.clone();
                Box::pin(async move {
                    let result = ::lca_tools::bridge_stream(
                        move |bridge| {
                            ($stream)(
                                cap.as_ref(),
                                &request,
                                &mut |event| bridge.push(event),
                            )
                        },
                        sink,
                    )
                    .await;
                    match result {
                        Ok(()) => Ok(()),
                        Err(::lca_tools::BridgeError::Work(failure)) => Err(
                            DispatchError::provider_failed(
                                $name,
                                failure.message,
                                failure.class,
                                failure.retryable,
                            ),
                        ),
                        Err(::lca_tools::BridgeError::Panicked) => Err(DispatchError::Failed(
                            format!("{}: the provider call panicked", $name),
                        )),
                    }
                })
            }

            fn identity_login(
                &self,
            ) -> DispatchFuture<'static, Result<IdentityOutcome, DispatchError>> {
                let cap = self.cap.clone();
                Box::pin(async move {
                    Self::blocking(cap, "login", $login)
                        .await?
                        .map_err(|err| DispatchError::Failed(format!("{}: {}", $name, err.0)))
                })
            }

            fn identity_logout(
                &self,
            ) -> DispatchFuture<'static, Result<IdentityOutcome, DispatchError>> {
                let cap = self.cap.clone();
                Box::pin(async move { Self::blocking(cap, "logout", $logout).await })
            }

            fn identity_usage(
                &self,
            ) -> DispatchFuture<
                'static,
                Result<Result<::lca_protocol::Usage, IdentityOutcome>, DispatchError>,
            > {
                let cap = self.cap.clone();
                Box::pin(async move {
                    let outcome = Self::blocking(cap, "usage", $usage).await?;
                    Ok(outcome.map_err(|err| IdentityOutcome::Failed(err.0)))
                })
            }

            fn login_options(
                &self,
            ) -> DispatchFuture<'static, Result<Vec<::lca_protocol::LoginOption>, DispatchError>>
            {
                let cap = self.cap.clone();
                Box::pin(async move { Self::blocking(cap, "login options", $options).await })
            }

            $( fn login_submit(
                &self,
                answer: ::lca_protocol::LoginAnswer,
            ) -> DispatchFuture<'static, Result<Vec<(String, String)>, DispatchError>> {
                let cap = self.cap.clone();
                Box::pin(async move {
                    Self::blocking(cap, "login submit", move |cap| ($submit)(cap, &answer))
                        .await?
                        .map_err(DispatchError::Failed)
                })
            } )?
        }
    };
}
