wit_bindgen::generate!({
    path: "../../wit",
    world: "context-transform",
    export_macro_name: "export_transform",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        // Gh #634: the world imports it, so the mapping is required. The probe
        // *calls* it - that is the point of a conformance component - so a host
        // that forgot to wire the interface fails this guest's own load.
        "lca:host/trust@0.7.0": generate,
    },
});

use exports::lca::ext::transform::{Guest as TransformGuest, Message as WasmMessage};
use lca::ext::types::ToolCall as WasmToolCall;

pub struct TransformWasm;

impl TransformGuest for TransformWasm {
    fn transform(messages: Vec<WasmMessage>) -> Result<Vec<WasmMessage>, String> {
        let protocol: Vec<lca_protocol::ChatMessage> = messages
            .iter()
            .map(|message| lca_protocol::ChatMessage {
                role: match message.role {
                    lca::ext::types::MessageRole::System => lca_protocol::MessageRole::System,
                    lca::ext::types::MessageRole::User => lca_protocol::MessageRole::User,
                    lca::ext::types::MessageRole::Assistant => lca_protocol::MessageRole::Assistant,
                    lca::ext::types::MessageRole::Tool => lca_protocol::MessageRole::Tool,
                },
                content: message
                    .content
                    .iter()
                    .map(|block| match block {
                        lca::ext::types::ContentBlock::Text(text) => {
                            lca_protocol::ContentBlock::Text { text: text.clone() }
                        }
                        lca::ext::types::ContentBlock::Image((media_type, bytes)) => {
                            lca_protocol::ContentBlock::Image {
                                media_type: media_type.clone(),
                                bytes: bytes.clone(),
                            }
                        }
                        // 0.7 (gh #352): a reasoning block crosses typed, with its replay
                        // signature; a guest that needs the signature reads it from here.
                        lca::ext::types::ContentBlock::Reasoning(block) => {
                            lca_protocol::ContentBlock::Reasoning {
                                reasoning: block.text.clone(),
                                signature: block.signature.clone(),
                            }
                        }
                    })
                    .collect(),
                tool_calls: message
                    .tool_calls
                    .iter()
                    .map(|call| lca_protocol::ToolCall {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                        parent_call_id: call.parent.clone(),
                    })
                    .collect(),
                tool_call_id: message.tool_call_id.clone(),
                usage: None,
                extras: Default::default(),
            })
            .collect();
        // Gh #634: exercise the `trust` import. The answer does not change this
        // probe's output (a conformance transform must stay deterministic), but
        // calling it proves the host wired the interface: a component that names
        // an import the linker lacks fails at instantiation, and this line is
        // what makes that true for `lca:host/trust`.
        let _trusted = lca::host::trust::project_trusted();
        let transformed = crate::transform_script(protocol)?;
        Ok(transformed
            .into_iter()
            .map(|message| WasmMessage {
                role: match message.role {
                    lca_protocol::MessageRole::System => lca::ext::types::MessageRole::System,
                    lca_protocol::MessageRole::User => lca::ext::types::MessageRole::User,
                    lca_protocol::MessageRole::Assistant => lca::ext::types::MessageRole::Assistant,
                    lca_protocol::MessageRole::Tool => lca::ext::types::MessageRole::Tool,
                },
                content: message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        lca_protocol::ContentBlock::Text { text } => {
                            Some(lca::ext::types::ContentBlock::Text(text.clone()))
                        }
                        lca_protocol::ContentBlock::Image { media_type, bytes } => {
                            Some(lca::ext::types::ContentBlock::Image((
                                media_type.clone(),
                                bytes.clone(),
                            )))
                        }
                        // 0.7 (gh #352): the reasoning block crosses typed, so the
                        // fixture's transform path carries the signature too.
                        lca_protocol::ContentBlock::Reasoning {
                            reasoning,
                            signature,
                        } => Some(lca::ext::types::ContentBlock::Reasoning(
                            lca::ext::types::ReasoningBlock {
                                text: reasoning.clone(),
                                signature: signature.clone(),
                            },
                        )),
                        // Tool calls never cross (the host filters them); drop
                        // them here too.
                        lca_protocol::ContentBlock::ToolCall { .. } => None,
                    })
                    .collect(),
                tool_calls: message
                    .tool_calls
                    .iter()
                    .map(|call| WasmToolCall {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                        parent: call.parent_call_id.clone(),
                        extras: Vec::new(),
                    })
                    .collect(),
                tool_call_id: message.tool_call_id,
                extras: Vec::new(),
            })
            .collect())
    }
}

export_transform!(TransformWasm);
