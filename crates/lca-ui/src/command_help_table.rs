//! The `/help` description table (gh #418 Phase G split).
//!
//! It moved out of `chat_commands.rs` when the router and this table together
//! crossed the 1,200-line gate. `chat_command_guards` reads the router's arms
//! from `chat_commands.rs` by source text and asks this table for each one's
//! line, so the two halves stay checked against each other across the split -
//! which is the property that makes the move safe rather than a way to escape
//! the guard.

/// One-line descriptions for the interface's own commands.
pub(crate) fn command_help(command: &str) -> &'static str {
    match command {
        "/help" => "list commands and keys",
        "/hotkeys" => "list every key binding",
        "/fullscreen" => "toggle terminal scrollback and app-owned screen (fullscreen)",
        "/theme" => "pick a theme with live preview",
        "/thinking" => "set the reasoning level",
        "/plan" => "toggle plan mode (read-only exploration; Ctrl+Alt+P)",
        "/tree" => "browse the session's entry tree and branch in place",
        "/rename" => "rename this session (usage: /rename <name>)",
        "/name" => "rename this session, pi's spelling (usage: /name <name>)",
        "/resume" => "search and reopen a session",
        "/fork" => "fork a branch at a message (picker, or /fork <n>)",
        "/clone" => "duplicate this session at its tip and switch (usage: /clone [name])",
        "/label" => "bookmark a message (usage: /label [message-index] <name>)",
        "/labels" => "list every bookmark",
        "/jump" => "branch at a bookmark and switch (usage: /jump <name>)",
        "/scoped-models" => "choose the quick-cycle rotation (Ctrl+P)",
        "/changelog" => "show the latest released changes",
        "/reload" => {
            "re-run discovery without restarting (settings, extensions, prompts, themes, keys)"
        }
        "/exit" => "leave the interface",
        "/login" => "sign in to a provider",
        "/logout" => "clear the provider's stored key",
        "/usage" => "show the provider's usage, when it has one",
        "/model" => "list or switch the session's model",
        "/persona" => "apply a named bundle of model, thinking, tools, and instructions",
        "/compact" => "summarize the session to free context",
        "/copy" => "copy the last assistant turn, or /copy N turns, to the clipboard",
        "/attach" => "attach an image to the next message",
        "/paste" => "paste the clipboard image to the next message",
        "/ext" => "manage extensions (enable/disable, compaction strategy)",
        "/config" => "list resources by owner and scope; toggle packaged files with filters",
        "/extensions" => "browse and install extensions from the hub",
        "/export" => "write the session out (add html for the transcript page)",
        "/import" => "import JSONL lines as a new session",
        "/bug" => "write a local diagnostic bundle",
        "/trust" => "trust the project folder (auto-approve in-workspace commands)",
        "/permissions" => "manage allow/deny rules (session, project, global)",
        "/grants" => "review this project's grants and rules",
        "/mcp" => {
            "manage MCP servers: open the manager, or run a verb (login, reconnect, enable, exposure)"
        }
        "/settings" => "show the merged configuration and where each value came from",
        "/session" => "show this session's tokens, cache, and cost",
        "/diff" => "show the unified diff of workspace changes since the session start snapshot",
        "/claude-plugins" => {
            "ingest Claude Code plugin catalogs: add/list/install/remove (skills + MCP servers)"
        }
        "/js" => "list JS extension commands, or run /js <file>.<command> [args]",
        "/revert" => {
            "restore workspace changes from a snapshot (latest turn, session start, before turn N, or picked files)"
        }
        "/skill" => "list installed skills, or load one by name (/skill:name [args])",
        "/quit" => "leave the interface (alias for /exit)",
        "/marketplace" => "browse and install extensions (alias for /extensions)",
        _ => "",
    }
}
