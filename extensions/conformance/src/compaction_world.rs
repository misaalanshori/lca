wit_bindgen::generate!({
    path: "../../wit",
    world: "compaction",
    export_macro_name: "export_compaction",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/completion@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
    },
});

use exports::lca::ext::compact::{Guest as CompactGuest, SessionRecord};
use lca::host::completion;

fn to_capability(err: completion::Error) -> String {
    use lca_protocol::CapabilityError as E;
    match err {
        completion::Error::Permission(d) => E::Permission(d).to_string(),
        completion::Error::NotGranted(d) => E::NotGranted(d).to_string(),
        completion::Error::Io(d) => E::Io(d).to_string(),
        completion::Error::Invalid(d) => E::Invalid(d).to_string(),
    }
}

/// The `t` tag, from the document the host serialised (gh #149): the fixture's
/// summarizer keys on the tag text, and `body` is the record, so this is the same
/// vocabulary rather than a twenty-arm copy of it in a probe.
fn excerpt_kind(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value.get("t")?.as_str().map(str::to_string))
        .unwrap_or_default()
}

pub struct CompactionWasm;

impl CompactGuest for CompactionWasm {
    fn compact(records: Vec<SessionRecord>) -> Result<String, String> {
        let excerpts: Vec<(String, String)> = records
            .into_iter()
            // Gh #149: `kind` is a closed enum now. This probe summarizes by tag
            // text, so it reads the tag from the body - and the match below is what
            // proves the enum's cases reach it at all.
            .map(|record| {
                let _: lca::ext::types::SessionKind = record.kind;
                (excerpt_kind(&record.body), record.body)
            })
            .collect();
        let ask = || -> Result<String, String> {
            let request = completion::Message {
                role: lca::host::types::MessageRole::User,
                content: "conformance completion request".to_string(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                extras: Vec::new(),
            };
            let response = completion::request(&[request]).map_err(to_capability)?;
            Ok(response.text)
        };
        crate::compact_script(&excerpts, Some(&ask as &dyn Fn() -> Result<String, String>))
    }
}

export_compaction!(CompactionWasm);
