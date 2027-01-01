//! Split from `lib.rs` (cycle 7, P3). Behaviour unchanged.

use super::*;

use lca_ext_abi::host::compaction::exports::lca::ext as compaction_exports;
use lca_ext_abi::host::context_transform::exports::lca::ext as transform_exports;

// ---------------------------------------------------------------------------
// Compaction and context-transform work
// ---------------------------------------------------------------------------

/// A record's kind -> the ABI's `session-kind` (gh #149). Twenty arms between two
/// enums, and the only place the mapping is written: the protocol's `RecordKind` is
/// the vocabulary, and this is the crossing.
fn to_wit_session_kind(
    kind: lca_protocol::RecordKind,
) -> lca_ext_abi::host::compaction::lca::ext::types::SessionKind {
    use lca_ext_abi::host::compaction::lca::ext::types::SessionKind as W;
    use lca_protocol::RecordKind as K;
    match kind {
        K::SessionStart => W::SessionStart,
        K::User => W::User,
        K::Assistant => W::Assistant,
        K::ToolCall => W::ToolCall,
        K::ToolResult => W::ToolResult,
        K::Permission => W::Permission,
        K::ExtensionEvent => W::ExtensionEvent,
        K::Compaction => W::Compaction,
        K::ForkPoint => W::ForkPoint,
        K::ModelChange => W::ModelChange,
        K::ThinkingLevelChange => W::ThinkingLevelChange,
        K::Usage => W::Usage,
        K::Label => W::Label,
        K::SessionInfo => W::SessionInfo,
        K::Custom => W::Custom,
        K::CustomMessage => W::CustomMessage,
        K::ContextEdit => W::ContextEdit,
        K::BranchPoint => W::BranchPoint,
        K::BranchSummary => W::BranchSummary,
        K::SessionEnd => W::SessionEnd,
    }
}

fn to_wit_session_record(
    record: &lca_protocol::Record,
) -> compaction_exports::compact::SessionRecord {
    compaction_exports::compact::SessionRecord {
        kind: to_wit_session_kind(record.kind()),
        id: record.id().unwrap_or_default().to_string(),
        body: serde_json::to_string(record).unwrap_or_default(),
        extras: Vec::new(),
    }
}

pub(super) fn compact_work(
    inner: &Inner,
    records: Vec<lca_protocol::Record>,
) -> Result<String, CallError> {
    let (mut store, instance) = inner.checkout_compaction(CallKind::Turn)?;
    let wit_records: Vec<_> = records.iter().map(to_wit_session_record).collect();
    let summary = instance
        .lca_ext_compact()
        .call_compact(&mut store, &wit_records)
        .map_err(|err| inner.classify(err, store.data().limits.refused()))?;
    // A refusal is the guest's healthy verdict, not a poisoned guest:
    // the instance stays cached (#103).
    let summary = match summary {
        Ok(summary) => summary,
        Err(reason) => {
            inner.checkin_compaction(store, instance);
            return Err(CallError::InvalidArguments(format!(
                "compaction refused: {reason}"
            )));
        }
    };
    inner.checkin_compaction(store, instance);
    Ok(summary)
}

/// Protocol messages -> the `context-transform` world's WIT records.
fn to_wit_messages(
    messages: &[lca_protocol::ChatMessage],
) -> Vec<transform_exports::transform::Message> {
    use lca_ext_abi::host::context_transform::lca::ext::types::MessageRole as transform_role;
    use transform_exports::transform::Message as WitMessage;
    messages
        .iter()
        .map(|message| WitMessage {
            role: match message.role {
                lca_protocol::MessageRole::System => transform_role::System,
                lca_protocol::MessageRole::User => transform_role::User,
                lca_protocol::MessageRole::Assistant => transform_role::Assistant,
                lca_protocol::MessageRole::Tool => transform_role::Tool,
            },
            content: message
                .content
                .iter()
                .filter_map(|block| match block {
                    lca_protocol::ContentBlock::Text { text } => Some(
                        lca_ext_abi::host::context_transform::lca::ext::types::ContentBlock::Text(
                            text.clone(),
                        ),
                    ),
                    lca_protocol::ContentBlock::Image { media_type, bytes } => Some(
                        lca_ext_abi::host::context_transform::lca::ext::types::ContentBlock::Image(
                            (media_type.clone(), bytes.clone()),
                        ),
                    ),
                    // 0.7 (gh #352): the reasoning block crosses typed in this world
                    // too - it shares `content-block` with the provider world, so a
                    // context transform can see and return a thinking run's text and
                    // signature (rather than only the text a transform would have
                    // folded into a `text` block, which loses the signature).
                    lca_protocol::ContentBlock::Reasoning {
                        reasoning,
                        signature,
                    } => Some(
                        lca_ext_abi::host::context_transform::lca::ext::types::ContentBlock::Reasoning(
                            lca_ext_abi::host::context_transform::lca::ext::types::ReasoningBlock {
                                text: reasoning.clone(),
                                signature: signature.clone(),
                            },
                        ),
                    ),
                    lca_protocol::ContentBlock::ToolCall { .. } => None,
                })
                .collect(),
            tool_calls: message
                .tool_calls
                .iter()
                .map(
                    |call| lca_ext_abi::host::context_transform::lca::ext::types::ToolCall {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                                parent: call.parent_call_id.clone(),
                        extras: Vec::new(),
                    },
                )
                .collect(),
            tool_call_id: message.tool_call_id.clone(),
            extras: message
                .extras
                .iter()
                .map(|(key, value)| {
                    lca_ext_abi::host::context_transform::lca::ext::types::ExtraPair {
                        key: key.clone(),
                        value: value.clone(),
                    }
                })
                .collect(),
        })
        .collect()
}

fn from_wit_messages(
    messages: Vec<transform_exports::transform::Message>,
) -> Vec<lca_protocol::ChatMessage> {
    use lca_ext_abi::host::context_transform::lca::ext::types::MessageRole as transform_role;
    messages
        .into_iter()
        .map(|message| lca_protocol::ChatMessage {
            role: match message.role {
                transform_role::System => lca_protocol::MessageRole::System,
                transform_role::User => lca_protocol::MessageRole::User,
                transform_role::Assistant => lca_protocol::MessageRole::Assistant,
                transform_role::Tool => lca_protocol::MessageRole::Tool,
            },
            content: message
                .content
                .into_iter()
                .map(|block| {
                    match block {
                    lca_ext_abi::host::context_transform::lca::ext::types::ContentBlock::Text(
                        text,
                    ) => lca_protocol::ContentBlock::Text { text },
                    lca_ext_abi::host::context_transform::lca::ext::types::ContentBlock::Image(
                        (media_type, bytes),
                    ) => lca_protocol::ContentBlock::Image { media_type, bytes },
                    lca_ext_abi::host::context_transform::lca::ext::types::ContentBlock::Reasoning(
                        block,
                    ) => lca_protocol::ContentBlock::Reasoning {
                        reasoning: block.text,
                        signature: block.signature,
                    },
                }
                })
                .collect(),
            tool_calls: message
                .tool_calls
                .iter()
                .map(|call| ToolCall {
                    call_id: call.call_id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                    parent_call_id: call.parent.clone(),
                })
                .collect(),
            tool_call_id: message.tool_call_id,
            usage: None,
            extras: message
                .extras
                .into_iter()
                .map(|pair| (pair.key, pair.value))
                .collect(),
        })
        .collect()
}

/// One transform pass: the guest's `Err(reason)` is the rejection
/// (FR-CTX-3), not a host failure.
pub(super) fn transform_work(
    inner: &Inner,
    messages: Vec<lca_protocol::ChatMessage>,
) -> Result<Result<Vec<lca_protocol::ChatMessage>, String>, CallError> {
    let (mut store, instance) = inner.checkout_transform(CallKind::Turn)?;
    let wit_messages = to_wit_messages(&messages);
    let outcome = instance
        .lca_ext_transform()
        .call_transform(&mut store, &wit_messages)
        .map_err(|err| inner.classify(err, store.data().limits.refused()))?;
    // A rejection is the guest's healthy verdict (FR-CTX-3), not a
    // poisoned guest: the instance stays cached (#103).
    inner.checkin_transform(store, instance);
    Ok(match outcome {
        Ok(list) => Ok(from_wit_messages(list)),
        Err(reason) => Err(reason),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // The submit-mode marker (ADR-0038) must survive the WIT boundary, so a
    // context-transform extension can see `extras["queue"]`.
    #[test]
    fn message_extras_round_trip_through_the_wit_boundary() {
        let mut message =
            lca_protocol::ChatMessage::text(lca_protocol::MessageRole::User, "steer me");
        message
            .extras
            .insert("queue".to_string(), "steer".to_string());
        let wit = to_wit_messages(std::slice::from_ref(&message));
        assert_eq!(wit[0].extras.len(), 1);
        assert_eq!(wit[0].extras[0].key, "queue");
        assert_eq!(wit[0].extras[0].value, "steer");
        let back = from_wit_messages(wit);
        assert_eq!(
            back[0].extras.get("queue").map(String::as_str),
            Some("steer")
        );
    }
}
