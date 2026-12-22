//! The command world's fixture (gh #123): the spec and the ordered plan both
//! delivery modes answer with.
//!
//! Split out of `lib.rs` for the 1,200-line ceiling; the two names are re-exported
//! from the crate root, so `crate::command_leaf()` and `crate::invoke_command(..)`
//! keep the paths their callers (the native handle, the wasm bridge, the tests)
//! already use.

/// The turn feed, rendered for comparison (gh #354).
///
/// Role and text per message, in order, so a divergence in either - or in the
/// count, or in the order - reddens the cross-mode row. Nothing here is
/// product behaviour: the fixture's job is to be a faithful bridge, and this is
/// the smallest faithful rendering of what the import said.
pub fn turns_report(turns: &[(String, String)]) -> String {
    let rendered: Vec<String> = turns
        .iter()
        .map(|(role, text)| format!("{role}={text}"))
        .collect();
    format!("turns: {}", rendered.join(";"))
}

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

/// The raw-argv arm (gh #171 slice 6): the `argv` mode reports the exact
/// words the host delivered, so a test can see boundaries an empty word and an
/// embedded space survive; every other argument line falls back to the old
/// slice-1 `invoke` behavior on the joined string.
pub fn invoke_command_argv(args: &[String]) -> Vec<lca_protocol::CommandEffect> {
    use lca_protocol::CommandEffect;
    if args.first().map(String::as_str) == Some("argv") {
        return vec![CommandEffect::ShowWidget(argv_report(args))];
    }
    invoke_command(&args.join(" "), &[])
}

/// One line per argv entry, in order (including the mode word at `[0]`).
fn argv_report(args: &[String]) -> String {
    let mut out = format!("argc={}", args.len());
    for (index, arg) in args.iter().enumerate() {
        out.push_str(&format!("\n[{index}]={arg}"));
    }
    out
}

/// The command plan both modes produce (gh #123's ordered effects).
///
/// Four arguments, and between them every shape the interface has to run:
///
/// - `submit` - the one-element plan that starts a turn;
/// - `insert:<text>` - an editor edit;
/// - `chain` - **two** effects in order, both applied (the order row's fixture);
/// - `deploy` - a `confirm` gate and the message behind it (the stop row's), which
///   is the pair a real `/deploy` command is made of;
/// - `echo:<text>` - a `show-widget` carrying the text verbatim, so a row can
///   prove exactly which argument string reached the command (gh #171's CLI
///   delegation delivers the joined CLI argv as that one string).
pub fn invoke_command(
    argument: &str,
    turns: &[(String, String)],
) -> Vec<lca_protocol::CommandEffect> {
    use lca_protocol::CommandEffect;
    match argument {
        // Gh #354: the session-turn feed, reported as a shape rather than as
        // content. The fixture is the boundary's proof, so what it must show is
        // that both delivery modes saw the *same* feed: the pair list is rendered
        // one way, in one place, and the test compares the two answers.
        "turns" => vec![CommandEffect::ShowWidget(turns_report(turns))],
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
        text => match (text.strip_prefix("echo:"), text.strip_prefix("insert:")) {
            (Some(rest), _) => vec![CommandEffect::ShowWidget(format!("echo:{rest}"))],
            (None, Some(rest)) => vec![CommandEffect::InsertText(rest.to_string())],
            (None, None) => vec![CommandEffect::None],
        },
    }
}
