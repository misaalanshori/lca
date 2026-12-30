//! The `browse` world (gh #771): generates the host import bindings the probe
//! calls. It exports nothing; the component's tool exports live alongside.

wit_bindgen::generate!({
    path: "../../wit",
    world: "browse",
    with: {
        "lca:host/browse@0.7.0": generate,
    },
});
