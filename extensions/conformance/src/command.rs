//! The command world's fixture (gh #123): the spec and the ordered plan both
//! delivery modes answer with.
//!
//! Split out of `lib.rs` for the 1,200-line ceiling; the two names are re-exported
//! from the crate root, so `crate::command_leaf()` and `crate::invoke_command(..)`
//! keep the paths their callers (the native handle, the wasm bridge, the tests)
//! already use.

/// The command leaf both modes register (`<extension>.probe` once the
/// host namespaces it).
///
/// The completion is a **typed candidate list** (gh #123) rather than the string
/// `"none"`: the fixture is the boundary's proof, so it carries the case whose
/// items would otherwise have had to ride a side channel.
pub fn command_leaf() -> lca_protocol::CommandSpec {
    lca_protocol::CommandSpec {
        name: "probe".to_string(),
        hint: "conformance command probe".to_string(),
        completion: lca_protocol::Completion::List(
            ["submit", "insert:", "chain", "deploy"]
                .into_iter()
                .map(str::to_string)
                .collect(),
        ),
        extras: Default::default(),
    }
}

/// The command plan both modes produce (gh #123's ordered effects).
///
/// Four arguments, and between them every shape the interface has to run:
///
/// - `submit` - the one-element plan that starts a turn;
/// - `insert:<text>` - an editor edit;
/// - `chain` - **two** effects in order, both applied (the order row's fixture);
/// - `deploy` - a `confirm` gate and the message behind it (the stop row's), which
///   is the pair a real `/deploy` command is made of.
pub fn invoke_command(argument: &str) -> Vec<lca_protocol::CommandEffect> {
    use lca_protocol::CommandEffect;
    match argument {
        "submit" => vec![CommandEffect::SubmitPrompt(
            "conformance submitted".to_string(),
        )],
        "chain" => vec![
            CommandEffect::ShowWidget("chain first".to_string()),
            CommandEffect::ShowWidget("chain second".to_string()),
        ],
        "deploy" => vec![
            CommandEffect::ShowWidget("deploy: asking first".to_string()),
            CommandEffect::Confirm("conformance: deploy to production?".to_string()),
            CommandEffect::SendMessage("conformance deployed".to_string()),
        ],
        text => match text.strip_prefix("insert:") {
            Some(rest) => vec![CommandEffect::InsertText(rest.to_string())],
            None => vec![CommandEffect::None],
        },
    }
}
