//! The `cli` world's half of the cli-only probe: `wasi:cli/run` over the
//! host's inherited streams and argv.

wit_bindgen::generate!({
    path: "../../wit",
    world: "cli",
    export_macro_name: "export_cli_only_probe_cli",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "wasi:cli/environment@0.2.12": generate,
        "wasi:cli/exit@0.2.12": generate,
        "wasi:cli/stdin@0.2.12": generate,
        "wasi:cli/stdout@0.2.12": generate,
        "wasi:cli/stderr@0.2.12": generate,
        "wasi:cli/run@0.2.12": generate,
        "wasi:io/error@0.2.12": generate,
        "wasi:io/poll@0.2.12": generate,
        "wasi:io/streams@0.2.12": generate,
    },
});

use exports::wasi::cli::run::Guest as RunGuest;
use wasi::cli::{environment, stdout};

struct CliComponent;

impl RunGuest for CliComponent {
    fn run() -> Result<(), ()> {
        let args = environment::get_arguments();
        match args.get(1).map(String::as_str).unwrap_or("echo") {
            "echo" => stdout::get_stdout()
                .blocking_write_and_flush(crate::argv_report(&args).as_bytes())
                .map_err(|_| ()),
            "quiet" => Ok(()),
            _ => Err(()),
        }
    }
}

export_cli_only_probe_cli!(CliComponent);
