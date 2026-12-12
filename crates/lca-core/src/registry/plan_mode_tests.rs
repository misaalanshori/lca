//! The mutation classification's own rows (gh #409 §4.1). The turn rows live
//! in `tests/plan_mode_409.rs`; these pin the one predicate in isolation, so a
//! new built-in or a new extension shape fails here first.

use super::plan_mode::{ToolFacts, mutates};
use super::{BUILTIN_TOOLS, TOOL_SEARCH_NAME};
use lca_ext_abi::{DeliveryMode, ExtensionDispatch, World};
use lca_protocol::{CommandSpec, DispatchError, ToolCall, ToolResult, ToolSpec};
use std::sync::Arc;

/// An extension whose grants say whether it can write.
struct Ext {
    may_write: bool,
}

impl ExtensionDispatch for Ext {
    fn name(&self) -> &str {
        "fixture"
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::Tool]
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn may_mutate_workspace(&self) -> bool {
        self.may_write
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: "fixture".to_string(),
            world: "tool",
        })))
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
        Ok(Vec::new())
    }
}

// Verifies: gh #409 §4.1 - the read-only built-in set is exact. Every
// built-in not named here is mutating, so a new tool lands on the safe side
// by default and this row must be edited deliberately to let it read.
#[test]
fn the_classification_is_one_predicate() {
    let read_only = ["read", "list", "glob", "grep", "skill", TOOL_SEARCH_NAME];
    for name in BUILTIN_TOOLS {
        let expected_read_only = read_only.contains(name);
        assert_eq!(
            !mutates(ToolFacts::Builtin(name)),
            expected_read_only,
            "`{name}`: the read-only set is explicit, not a default"
        );
    }
    // The aliases are canonical before they reach the predicate (`bash` is
    // `shell`); assert the mutating side by canonical name.
    for name in ["write", "edit", "shell"] {
        assert!(mutates(ToolFacts::Builtin(name)), "`{name}` mutates");
    }
    assert_eq!(BUILTIN_TOOLS.len(), 8, "the table this row enumerates");
}

// Verifies: gh #409 §4.1 - an extension tool is read-only only when **both**
// facts agree: the spec claims it and the grants cannot write. A hint on a
// write-capable extension is advice, not a gate.
#[test]
fn an_extension_tool_needs_the_hint_and_the_grants() {
    let reader = Ext { may_write: false };
    let writer = Ext { may_write: true };
    let read = |handle: &dyn ExtensionDispatch, hint: Option<bool>| {
        !mutates(ToolFacts::Extension {
            handle,
            read_only_hint: hint,
        })
    };
    assert!(read(&reader, Some(true)), "claim + no write grant = read");
    assert!(
        !read(&writer, Some(true)),
        "a write-capable extension's hint is not a gate"
    );
    assert!(!read(&reader, Some(false)), "an explicit false is mutating");
    assert!(!read(&reader, None), "no claim is mutating by default");
    assert!(!read(&writer, None), "no claim on a writer is mutating");
    // The trait's default is conservative: a handle that never answers is
    // mutating.
    struct Silent;
    impl ExtensionDispatch for Silent {
        fn name(&self) -> &str {
            "silent"
        }
        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }
        fn worlds(&self) -> Vec<World> {
            Vec::new()
        }
        fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
            Ok(Vec::new())
        }
        fn execute_tool<'a>(
            &'a self,
            _call: &'a ToolCall,
        ) -> lca_ext_abi::DispatchFuture<'a, Result<ToolResult, DispatchError>> {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "silent".to_string(),
                world: "tool",
            })))
        }
        fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
            Ok(Vec::new())
        }
        fn invoke_command(
            &self,
            _name: &str,
            _argument: &str,
        ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
            Ok(Vec::new())
        }
    }
    let silent = Silent;
    assert!(
        !read(&silent, Some(true)),
        "a handle that never answers is presumed able to write"
    );
    let _ = Arc::new(reader);
}
