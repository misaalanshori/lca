//! WASM delivery mode: one component exporting the `serve-http` world and
//! reading the rendered screen through the additive `lca:host/screen` import.

#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod serve_http_world {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "serve-http",
        export_macro_name: "export_webcontrol_http",
        with: {
            "lca:host/log@0.7.0": generate,
            "lca:host/screen@0.7.0": generate,
        },
    });

    use exports::lca::ext::handler::{
        Error as WasmError, Guest as HandlerGuest, Request, Response,
    };
    use lca::host::screen;

    use crate::http::{Frame, ScreenAccess, ScreenError};

    fn map_error(err: screen::Error) -> ScreenError {
        match err {
            screen::Error::NotGranted(detail) => ScreenError::NotGranted(detail),
            screen::Error::Invalid(detail) => ScreenError::Invalid(detail),
            screen::Error::Io(detail) => ScreenError::Io(detail),
        }
    }

    struct WasmScreen;

    impl ScreenAccess for WasmScreen {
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

    /// The serve-http export implementation.
    pub struct WebcontrolHttp;

    impl HandlerGuest for WebcontrolHttp {
        fn handle(_base_url: String, request: Request) -> Result<Response, WasmError> {
            let response = crate::http::handle_http(
                &WasmScreen,
                &request.method,
                &request.path,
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
