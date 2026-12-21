//! A compiled-in (native) CLI extension: the `cli-spec` + `run_cli` shape
//! from gh #171 slice 5.
//!
//! `lca_ext_native::default_native_extensions` registers this handle when the
//! binary assembles its extension registry. Its `World::Cli` declaration and
//! [`cli_spec`] name `native-cli-example.probe` in the same registry command
//! table a WASM `cli` verb uses; `lca native-cli-example.probe ...` calls
//! [`ExtensionDispatch::run_cli`] directly, with no component loaded.
//!
//! Modes (selected by `argv[1]`, default `echo`):
//!
//! - `echo <words...>` - print [`argv_report`] of every argument and exit 0.
//! - `exit <code>` - return the code (`0..=255`).
//! - `quiet` - exit 0 writing nothing.
//!
//! This is a reference pattern for first-party compiled-in code; it is not a
//! sandbox boundary (native delivery is unsandboxed by design).

#![forbid(unsafe_code)]

use std::io::Write;

use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_protocol::{
    CliSpec, CommandEffect, CommandSpec, DispatchError, ToolCall, ToolResult, ToolSpec,
};

/// The extension identity and dotted-verb prefix.
pub const NAME: &str = "native-cli-example";

/// The verb declaration `cli_spec()` returns (`native-cli-example.probe`).
#[must_use]
pub fn cli_spec() -> CliSpec {
    CliSpec {
        name: "probe".to_string(),
        hint: "echo|exit N|quiet".to_string(),
        description: Some(
            "Native-linked CLI example: echoes argv and chooses its exit status.".to_string(),
        ),
    }
}

/// One line per argv entry, including `argv[0]` (the registered verb).
#[must_use]
pub fn argv_report(args: &[String]) -> String {
    let mut out = format!("argc={}\n", args.len());
    for (index, arg) in args.iter().enumerate() {
        out.push_str(&format!("[{index}]={arg}\n"));
    }
    out
}

fn write_stdout(text: &str) -> Result<(), DispatchError> {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|err| DispatchError::Failed(format!("{NAME}: writing stdout failed: {err}")))
}

/// The compiled-in CLI example handle.
#[derive(Debug, Default)]
pub struct NativeCliExample;

impl NativeCliExample {
    /// Build the handle.
    #[must_use]
    pub fn new() -> NativeCliExample {
        NativeCliExample
    }

    fn missing_world(&self, world: &'static str) -> DispatchError {
        DispatchError::MissingWorld {
            extension: NAME.to_string(),
            world,
        }
    }
}

impl ExtensionDispatch for NativeCliExample {
    fn name(&self) -> &str {
        NAME
    }

    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }

    fn worlds(&self) -> Vec<World> {
        vec![World::Cli]
    }

    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Err(self.missing_world("tool"))
    }

    fn execute_tool<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(self.missing_world("tool"))))
    }

    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Err(self.missing_world("command"))
    }

    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Err(self.missing_world("command"))
    }

    fn cli_spec(&self) -> Result<Option<CliSpec>, DispatchError> {
        Ok(Some(cli_spec()))
    }

    fn run_cli(&self, argv: &[String]) -> Result<i32, DispatchError> {
        match argv.get(1).map(String::as_str).unwrap_or("echo") {
            "echo" => {
                write_stdout(&argv_report(argv))?;
                Ok(0)
            }
            "exit" => Ok(argv
                .get(2)
                .and_then(|word| word.parse::<u8>().ok())
                .map_or(2, i32::from)),
            "quiet" => Ok(0),
            other => {
                write_stdout(&format!("unknown mode: {other}\n"))?;
                Ok(2)
            }
        }
    }
}
