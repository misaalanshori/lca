//! WASM delivery mode: one component exporting the `serve-http` world and
//! reading the rendered screen plus its own state/credentials/clock through
//! the additive `lca:host` imports.

#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod serve_http_world {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "serve-http",
        export_macro_name: "export_webcontrol_http",
        with: {
            "lca:host/clock@0.7.0": generate,
            "lca:host/credentials@0.7.0": generate,
            "lca:host/log@0.7.0": generate,
            "lca:host/screen@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
        },
    });

    use exports::lca::ext::handler::{
        Error as WasmError, Guest as HandlerGuest, Request, Response,
    };
    use lca::host::{clock, credentials, screen, state};

    use crate::http::{Backend, Frame, ScreenAccess, ScreenError};

    fn map_error(err: screen::Error) -> ScreenError {
        match err {
            screen::Error::NotGranted(detail) => ScreenError::NotGranted(detail),
            screen::Error::Invalid(detail) => ScreenError::Invalid(detail),
            screen::Error::Io(detail) => ScreenError::Io(detail),
        }
    }

    fn state_error(err: state::Error) -> String {
        match err {
            state::Error::Invalid(detail) => format!("state invalid: {detail}"),
            state::Error::Permission(detail) => format!("state permission: {detail}"),
            state::Error::Io(detail) => format!("state io: {detail}"),
        }
    }

    fn credentials_error(err: credentials::Error) -> String {
        match err {
            credentials::Error::Permission(detail) => format!("credentials permission: {detail}"),
            credentials::Error::NotGranted(detail) => format!("credentials not granted: {detail}"),
            credentials::Error::Io(detail) => format!("credentials io: {detail}"),
            credentials::Error::Invalid(detail) => format!("credentials invalid: {detail}"),
        }
    }

    struct WasmHost;

    impl ScreenAccess for WasmHost {
        fn snapshot(&self) -> Result<Option<Frame>, ScreenError> {
            match screen::snapshot() {
                Ok(Some(frame)) => Ok(Some(Frame {
                    cols: frame.cols,
                    rows: frame.rows,
                    lines: frame.lines,
                })),
                Ok(None) => Ok(None),
                Err(err) => Err(map_error(err)),
            }
        }

        fn send_keys(&self, data: &str) -> Result<(), ScreenError> {
            screen::send_keys(data).map_err(map_error)
        }
    }

    impl Backend for WasmHost {
        fn state_read(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
            Ok(state::read(key))
        }

        fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String> {
            state::write(key, value).map_err(state_error)
        }

        fn credential_get(&self, key: &str) -> Option<String> {
            credentials::get(key)
        }

        fn credential_set(&self, key: &str, value: &str) -> Result<(), String> {
            credentials::set(key, value).map_err(credentials_error)
        }

        fn credential_delete(&self, key: &str) -> Result<(), String> {
            credentials::delete(key).map_err(credentials_error)
        }

        fn now_ms(&self) -> u64 {
            clock::now_ms()
        }
    }

    /// The serve-http export implementation.
    pub struct WebcontrolHttp;

    impl HandlerGuest for WebcontrolHttp {
        fn handle(base_url: String, request: Request) -> Result<Response, WasmError> {
            let response = crate::http::handle_http(
                &WasmHost,
                &base_url,
                &request.method,
                &request.path,
                &request.headers,
                &request.body,
            );
            Ok(Response {
                status: response.status,
                headers: response.headers,
                body: response.body,
            })
        }
    }

    export_webcontrol_http!(WebcontrolHttp);
}

/// The command world (gh #168 slice 3): `/webcontrol.settings` over host
/// dialogs, sharing the same state/credentials path as the HTTP toolbar.
#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod command_world {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "command",
        export_macro_name: "export_webcontrol_command",
        with: {
            "lca:host/ui-dialogs@0.7.0": generate,
            "lca:host/session-turns@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
            "lca:host/completion@0.7.0": generate,
            "lca:host/fs@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
            "lca:host/session-control@0.7.0": generate,
            "lca:host/net@0.7.0": generate,
            "lca:host/credentials@0.7.0": generate,
            "lca:host/trust@0.7.0": generate,
        "lca:host/log@0.7.0": generate,
    },
    });

    use exports::lca::ext::command_spec::{Completion, Guest as SpecGuest, Spec};
    use exports::lca::ext::invoke::{Effect, Guest as InvokeGuest};
    use lca::ext::types::ExtraPair;
    use lca::host::{credentials, state, ui_dialogs};

    use crate::command::{CommandDialogs, CommandHost};

    fn state_error(err: state::Error) -> String {
        match err {
            state::Error::Invalid(detail) => format!("state invalid: {detail}"),
            state::Error::Permission(detail) => format!("state permission: {detail}"),
            state::Error::Io(detail) => format!("state io: {detail}"),
        }
    }

    fn credentials_error(err: credentials::Error) -> String {
        match err {
            credentials::Error::Permission(detail) => format!("credentials permission: {detail}"),
            credentials::Error::NotGranted(detail) => format!("credentials not granted: {detail}"),
            credentials::Error::Io(detail) => format!("credentials io: {detail}"),
            credentials::Error::Invalid(detail) => format!("credentials invalid: {detail}"),
        }
    }

    struct WasmCommandHost;

    impl CommandHost for WasmCommandHost {
        fn state_read(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
            Ok(state::read(key))
        }

        fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String> {
            state::write(key, value).map_err(state_error)
        }

        fn credential_get(&self, key: &str) -> Option<String> {
            credentials::get(key)
        }

        fn credential_delete(&self, key: &str) -> Result<(), String> {
            credentials::delete(key).map_err(credentials_error)
        }
    }

    struct WasmDialogs;

    impl CommandDialogs for WasmDialogs {
        fn select(&mut self, title: &str, options: &[String]) -> Result<Option<String>, String> {
            ui_dialogs::select(title, options)
        }
    }

    /// The command world's exports.
    pub struct WebcontrolCommand;

    impl SpecGuest for WebcontrolCommand {
        fn get_spec() -> Spec {
            Spec {
                name: crate::command::COMMAND_NAME.to_string(),
                hint: crate::command::COMMAND_HINT.to_string(),
                completion: Completion::None,
                extras: vec![ExtraPair {
                    key: "dialogs".to_string(),
                    value: "true".to_string(),
                }],
            }
        }
    }

    impl InvokeGuest for WebcontrolCommand {
        fn run(argument: String) -> Vec<Effect> {
            let mut dialogs = WasmDialogs;
            let text = crate::command::run(&WasmCommandHost, &mut dialogs, &argument);
            vec![Effect::ShowWidget(text)]
        }
    }

    export_webcontrol_command!(WebcontrolCommand);
}
