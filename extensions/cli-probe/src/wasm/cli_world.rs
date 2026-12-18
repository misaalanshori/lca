//! The `cli` world's half of the probe: a real WASI command entry point that
//! reads argv from `wasi:cli/environment`, streams stdin/stdout and chooses
//! its exit status.

wit_bindgen::generate!({
    path: "../../wit",
    world: "cli",
    export_macro_name: "export_cli_probe_cli",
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
use wasi::cli::{environment, exit, stdin, stdout};
use wasi::io::streams::StreamError;

fn write_stdout(bytes: &[u8]) -> Result<(), ()> {
    stdout::get_stdout()
        .blocking_write_and_flush(bytes)
        .map_err(|_| ())
}

fn copy_stdin_to_stdout() -> Result<(), ()> {
    let input = stdin::get_stdin();
    loop {
        match input.blocking_read(64 * 1024) {
            Ok(chunk) if chunk.is_empty() => return Ok(()),
            Ok(chunk) => write_stdout(&chunk)?,
            // WASI reports EOF as `closed` on the stream, not as an empty read.
            Err(StreamError::Closed) => return Ok(()),
            Err(StreamError::LastOperationFailed(_)) => return Err(()),
        }
    }
}

struct CliComponent;

impl RunGuest for CliComponent {
    fn run() -> Result<(), ()> {
        let args = environment::get_arguments();
        let mode = args.get(1).map(String::as_str).unwrap_or("echo");
        match mode {
            "echo" => {
                write_stdout(crate::argv_report(&args).as_bytes())?;
                Ok(())
            }
            "stdin" => copy_stdin_to_stdout(),
            "exit" => {
                let code = args
                    .get(2)
                    .and_then(|word| word.parse::<u8>().ok())
                    .unwrap_or(2);
                exit::exit_with_code(code);
                // `exit-with-code` ends the guest on the host side; this arm
                // only satisfies the return type if it somehow returns.
                Err(())
            }
            "quiet" => Ok(()),
            "fail" => Err(()),
            "trap" => std::arch::wasm32::unreachable(),
            other => {
                let _ = write_stdout(format!("unknown mode: {other}\n").as_bytes());
                Err(())
            }
        }
    }
}

export_cli_probe_cli!(CliComponent);
