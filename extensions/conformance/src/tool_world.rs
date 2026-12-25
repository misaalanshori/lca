wit_bindgen::generate!({
    path: "../../wit",
    world: "tool",
    export_macro_name: "export_tool",
    with: {
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/process@0.7.0": generate,
        "lca:host/pty@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/tools@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
    },
});

use lca::ext::types::ToolCall;
use lca::host::{fs, net, process, pty, resources, state};

use crate::{Cap, mode_and_args, schema_json};
use exports::lca::ext::execute::Guest as ExecuteTrait;
use exports::lca::ext::execute::ToolResult as WasmResult;
use exports::lca::ext::tool_schema::{Guest as SchemaGuest, Schema};
use lca::host::log;

fn map_fs(err: fs::Error) -> crate::CapabilityError {
    use crate::CapabilityError as E;
    match err {
        fs::Error::Permission(d) => E::Permission(d),
        fs::Error::NotGranted(d) => E::NotGranted(d),
        fs::Error::NotFound(d) => E::NotFound(d),
        fs::Error::Io(d) => E::Io(d),
        fs::Error::Invalid(d) => E::Invalid(d),
    }
}

fn map_process(err: process::Error) -> crate::CapabilityError {
    use crate::CapabilityError as E;
    match err {
        process::Error::Permission(d) => E::Permission(d),
        process::Error::NotGranted(d) => E::NotGranted(d),
        process::Error::NotFound(d) => E::NotFound(d),
        process::Error::Io(d) => E::Io(d),
        process::Error::Invalid(d) => E::Invalid(d),
    }
}

fn map_pty(err: pty::Error) -> crate::CapabilityError {
    use crate::CapabilityError as E;
    match err {
        pty::Error::Permission(d) => E::Permission(d),
        pty::Error::NotGranted(d) => E::NotGranted(d),
        pty::Error::NotFound(d) => E::NotFound(d),
        pty::Error::Io(d) => E::Io(d),
        pty::Error::Invalid(d) => E::Invalid(d),
    }
}

fn map_net(err: net::Error) -> crate::CapabilityError {
    use crate::CapabilityError as E;
    match err {
        net::Error::Permission(d) => E::Permission(d),
        net::Error::NotGranted(d) => E::NotGranted(d),
        net::Error::Dns(d) => E::Io(format!("dns: {d}")),
        net::Error::Tls(d) => E::Io(format!("tls: {d}")),
        net::Error::Io(d) => E::Io(d),
        net::Error::Invalid(d) => E::Invalid(d),
    }
}

fn map_resources(err: resources::Error) -> crate::CapabilityError {
    use crate::CapabilityError as E;
    match err {
        resources::Error::Permission(d) => E::Permission(d),
        resources::Error::NotFound(d) => E::NotFound(d),
        resources::Error::Invalid(d) => E::Invalid(d),
    }
}

fn map_state(err: state::Error) -> crate::CapabilityError {
    use crate::CapabilityError as E;
    match err {
        state::Error::Permission(d) => E::Permission(d),
        state::Error::Invalid(d) => E::Invalid(d),
        state::Error::Io(d) => E::Io(d),
    }
}

/// The guest's capability view: host imports behind every call.
/// Shared with the catalog world: one guest, one host.
pub(crate) struct GuestCap;

impl Cap for GuestCap {
    fn dialog_confirm(&self, title: &str, message: &str) -> Result<bool, String> {
        lca::host::ui_dialogs::confirm(title, message)
    }
    /// Gh #407 §4.8: the picker crosses the one import, unchanged.
    fn dialog_select(&self, title: &str, options: &[String]) -> Result<Option<String>, String> {
        lca::host::ui_dialogs::select(title, options)
    }
    /// The multi-line editor, same crossing.
    fn dialog_editor(&self, title: &str, prefill: Option<&str>) -> Result<Option<String>, String> {
        lca::host::ui_dialogs::editor(title, prefill)
    }
    /// The single-line field, same crossing. An empty submit is `None`, the
    /// host's own rule for it.
    fn dialog_input(
        &self,
        label: &str,
        placeholder: Option<&str>,
    ) -> Result<Option<String>, String> {
        lca::host::ui_dialogs::input(label, placeholder)
    }
    /// Gh #407: the questionnaire crosses the one import, mapped record for
    /// record.
    fn dialog_questionnaire(
        &self,
        title: &str,
        questions: &[lca_protocol::UiQuestion],
    ) -> Result<Option<Vec<lca_protocol::UiAnswer>>, String> {
        let asked: Vec<lca::host::ui_dialogs::Question> = questions
            .iter()
            .map(|question| lca::host::ui_dialogs::Question {
                header: question.header.clone(),
                prompt: question.prompt.clone(),
                options: question.options.clone(),
                multiple: question.multiple,
            })
            .collect();
        Ok(
            lca::host::ui_dialogs::questionnaire(title, &asked)?.map(|answers| {
                answers
                    .into_iter()
                    .map(|answer| lca_protocol::UiAnswer {
                        header: answer.header,
                        picks: answer
                            .picks
                            .into_iter()
                            .map(|pick| lca_protocol::UiPick {
                                text: pick.text,
                                custom: pick.custom,
                            })
                            .collect(),
                    })
                    .collect()
            }),
        )
    }
    fn tools_execute(&self, _parent_call_id: &str, name: &str, args: &str) -> crate::ModeOutcome {
        // The host parents the call; the guest only names it (gh #77).
        // #49: nested structured data stops here this train - the
        // `nested-result` WIT record carries no extras (formalized
        // next ABI train); content and verdict cross.
        let result = lca::host::tools::execute_tool(name, args);
        crate::ModeOutcome {
            ok: !result.is_error,
            text: result.content,
            extras: Default::default(),
        }
    }
    fn fs_read(&self, scope: &str, path: &str) -> Result<Vec<u8>, crate::CapabilityError> {
        fs::read(scope, path).map_err(map_fs)
    }
    fn fs_write(
        &self,
        scope: &str,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), crate::CapabilityError> {
        fs::write(scope, path, bytes).map_err(map_fs)
    }
    fn fs_stat(&self, scope: &str, path: &str) -> Result<(bool, u64), crate::CapabilityError> {
        let info = fs::stat(scope, path).map_err(map_fs)?;
        Ok((info.is_dir, info.len))
    }
    fn fs_list(&self, scope: &str, path: &str) -> Result<Vec<String>, crate::CapabilityError> {
        fs::list_entries(scope, path).map_err(map_fs)
    }
    fn resource_list(&self, prefix: &str) -> Result<Vec<(String, u64)>, crate::CapabilityError> {
        resources::list_resources(prefix)
            .map(|entries| {
                entries
                    .into_iter()
                    .map(|entry| (entry.path, entry.size))
                    .collect()
            })
            .map_err(map_resources)
    }
    fn resource_read(&self, path: &str) -> Result<Vec<u8>, crate::CapabilityError> {
        resources::read(path).map_err(map_resources)
    }
    fn state_read(&self, key: &str) -> Result<Option<Vec<u8>>, crate::CapabilityError> {
        Ok(state::read(key))
    }
    fn state_write(&self, key: &str, value: &[u8]) -> Result<(), crate::CapabilityError> {
        state::write(key, value).map_err(map_state)
    }
    fn state_delete(&self, key: &str) -> Result<(), crate::CapabilityError> {
        state::delete(key).map_err(map_state)
    }
    fn state_list(&self) -> Result<Vec<(String, u64)>, crate::CapabilityError> {
        state::list_keys()
            .map(|entries| {
                entries
                    .into_iter()
                    .map(|entry| (entry.key, entry.size))
                    .collect()
            })
            .map_err(map_state)
    }
    fn process_spawn(
        &self,
        program: &str,
        args: &[String],
        cwd: &str,
    ) -> Result<u32, crate::CapabilityError> {
        process::spawn(program, args, cwd).map_err(map_process)
    }
    fn process_read_stdout(
        &self,
        handle: u32,
        max: usize,
    ) -> Result<Option<Vec<u8>>, crate::CapabilityError> {
        process::read_stdout(handle, max as u64).map_err(map_process)
    }
    fn process_read_stderr(
        &self,
        handle: u32,
        max: usize,
    ) -> Result<Option<Vec<u8>>, crate::CapabilityError> {
        process::read_stderr(handle, max as u64).map_err(map_process)
    }
    fn process_write_stdin(
        &self,
        handle: u32,
        bytes: &[u8],
    ) -> Result<u64, crate::CapabilityError> {
        process::write_stdin(handle, bytes).map_err(map_process)
    }
    fn process_wait(&self, handle: u32) -> Result<i32, crate::CapabilityError> {
        process::wait(handle).map_err(map_process)
    }
    fn process_kill(&self, handle: u32) -> Result<(), crate::CapabilityError> {
        process::kill(handle).map_err(map_process)
    }
    fn pty_spawn(
        &self,
        program: &str,
        args: &[String],
        cwd: &str,
        rows: u16,
        cols: u16,
    ) -> Result<u32, crate::CapabilityError> {
        pty::spawn(program, args, cwd, rows, cols).map_err(map_pty)
    }
    fn pty_read(&self, handle: u32, max: usize) -> Result<Option<Vec<u8>>, crate::CapabilityError> {
        pty::read(handle, max as u64).map_err(map_pty)
    }
    fn pty_write(&self, handle: u32, bytes: &[u8]) -> Result<u64, crate::CapabilityError> {
        pty::write(handle, bytes).map_err(map_pty)
    }
    fn pty_resize(&self, handle: u32, rows: u16, cols: u16) -> Result<(), crate::CapabilityError> {
        pty::resize(handle, rows, cols).map_err(map_pty)
    }
    fn pty_wait(&self, handle: u32) -> Result<i32, crate::CapabilityError> {
        pty::wait(handle).map_err(map_pty)
    }
    fn pty_kill(&self, handle: u32) -> Result<(), crate::CapabilityError> {
        pty::kill(handle).map_err(map_pty)
    }
    /// Gh #302: a whole GET through `lca:host/net`, which the `tool`
    /// world now imports. This is the conformance obligation the import
    /// carries - if the guest stops delegating, granted/denied/unlisted
    /// all collapse into one shape and the matrix catches it.
    /// Gh #170: inside a component `std::env::var` is served by
    /// `wasi:cli/environment`, which the host populated with exactly the
    /// variables the manifest declared - so this is the grant, observed from
    /// the guest side, with no separate capability call needed.
    fn env_get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn net_fetch(&self, url: &str) -> Result<(u16, Vec<u8>), crate::CapabilityError> {
        let handle = net::request("GET", url, &[], None).map_err(map_net)?;
        let outcome = (|| {
            let status = net::response_status(handle).map_err(map_net)?;
            let mut body = Vec::new();
            while let Some(chunk) = net::read_body(handle, 64 * 1024).map_err(map_net)? {
                if chunk.is_empty() {
                    break;
                }
                body.extend_from_slice(&chunk);
                if body.len() >= 1024 * 1024 {
                    break;
                }
            }
            Ok((status, body))
        })();
        let _ = net::close_response(handle);
        outcome
    }
}

pub struct ToolComponent;

impl SchemaGuest for ToolComponent {
    fn get_schema() -> Schema {
        let (name, description, parameters) = schema_json();
        Schema {
            name,
            description,
            parameters,
            output_schema: Some(crate::OUTPUT_SCHEMA.to_string()),
            extras: crate::schema_extras()
                .into_iter()
                .map(|(key, value)| lca::ext::types::ExtraPair { key, value })
                .collect(),
        }
    }
}

impl ExecuteTrait for ToolComponent {
    fn run(call: ToolCall) -> WasmResult {
        let (mode, args) = mode_and_args(&call.arguments);
        if mode == "log" {
            log::info(&"x".repeat(50_000));
        }
        let outcome = crate::run_tool_mode(
            &GuestCap,
            &call.call_id,
            call.parent.as_deref(),
            &mode,
            &args,
        );
        WasmResult {
            call_id: call.call_id,
            // Gh #149: the four-value status crosses as an enum, and every case
            // is mapped - the fixture's `status` mode is what lets a row prove
            // `denied` is not quietly reported as `error`.
            status: match crate::mode_status(&outcome) {
                lca_protocol::ToolResultStatus::Ok => lca::ext::types::ToolStatus::Ok,
                lca_protocol::ToolResultStatus::Error => lca::ext::types::ToolStatus::Error,
                lca_protocol::ToolResultStatus::Denied => lca::ext::types::ToolStatus::Denied,
                lca_protocol::ToolResultStatus::Timeout => lca::ext::types::ToolStatus::Timeout,
            },
            content: Some(outcome.text),
            truncated: false,
            images: Vec::new(),
            extras: outcome
                .extras
                .into_iter()
                .map(|(key, value)| lca::ext::types::ExtraPair { key, value })
                .collect(),
        }
    }
}

export_tool!(ToolComponent);
