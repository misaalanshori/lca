//! The generated `lca:embed/agent` world (gh #690): the `imports` interfaces
//! map onto `lca-web-io`'s one generated copy, so the two worlds share every
//! import type.

wit_bindgen::generate!({
    path: "../lca-web-io/wit",
    world: "agent",
    with: {
        "lca:embed/io@0.1.0": lca_web_io::bindings::lca::embed::io,
        "lca:embed/siblings@0.1.0": lca_web_io::bindings::lca::embed::siblings,
        "lca:embed/output@0.1.0": lca_web_io::bindings::lca::embed::output,
    },
});
