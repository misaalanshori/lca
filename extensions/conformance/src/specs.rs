//! The declarations both delivery modes register: the single-tool schema and the
//! three-tool suite (gh #77), plus gh #353's output schema on the two tools that
//! declare one.
//!
//! Split out of `lib.rs` for the 1,200-line ceiling; the names are re-exported
//! from the crate root, so `crate::schema_json()` and `crate::catalog_specs()`
//! keep the paths their callers already use.

use crate::output_schema_value;

/// The tool schema, identical in both modes.
pub fn schema_json() -> (String, String, String) {
    (
        "conformance".to_string(),
        "ABI conformance probe: dispatches on the mode argument.".to_string(),
        r#"{"type":"object","properties":{"mode":{"type":"string"}}}"#.to_string(),
    )
}

/// The suite both modes register (gh #77, EFG-035's three tools):
/// the legacy `conformance` tool stays `direct` with no namespace, and
/// two namespaced tools exercise discovery (`deferred`) and
/// registration-time callability (`codemode`). All three dispatch
/// through the same shared modes.
pub fn catalog_specs() -> Vec<lca_protocol::ToolSpec> {
    let parameters = serde_json::json!({"type":"object","properties":{"mode":{"type":"string"}}});
    vec![
        lca_protocol::ToolSpec {
            name: "conformance".to_string(),
            description: "ABI conformance probe: dispatches on the mode argument.".to_string(),
            parameters: parameters.clone(),
            // Gh #353: the same declaration the single-tool world makes, so the
            // catalog's result crossing is validated too.
            output_schema: Some(output_schema_value()),
            exposure: lca_protocol::ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: Default::default(),
        },
        lca_protocol::ToolSpec {
            name: "conformance-deferred".to_string(),
            description: "ABI conformance probe (deferred discovery).".to_string(),
            parameters: parameters.clone(),
            output_schema: None,
            exposure: lca_protocol::ToolExposure::Deferred,
            namespace: Some(lca_protocol::ToolNamespace {
                name: "demo".to_string(),
                description: "Deferred demonstration tools.".to_string(),
                instructions: Some("Search for these, then call them nested.".to_string()),
            }),
            annotations: None,
            extras: Default::default(),
        },
        lca_protocol::ToolSpec {
            name: "conformance-code".to_string(),
            description: "ABI conformance probe (codemode callability).".to_string(),
            parameters,
            output_schema: None,
            exposure: lca_protocol::ToolExposure::Codemode,
            namespace: Some(lca_protocol::ToolNamespace {
                name: "demo".to_string(),
                description: "Deferred demonstration tools.".to_string(),
                instructions: None,
            }),
            annotations: None,
            extras: Default::default(),
        },
    ]
}
