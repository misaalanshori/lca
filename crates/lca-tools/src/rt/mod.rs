//! Runtime checkpoints for long blocking work (gh #687).
//!
//! On a single-threaded target nothing can set a cancel flag while a tool
//! runs, so every 64th entry of a walk and every file a search opens lets the
//! runtime poll its events here. #688 owns this module and gives the function
//! its body on wasm; native today needs no yield.

/// Let pending runtime events run, when the runtime has any.
pub fn checkpoint() {}
