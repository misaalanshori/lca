/// Whose markdown a pre-parse transform sees (gh #12, gh #390 gap 2):
/// pi's `MarkdownTransformContext["messageType"]`, Rust-side only.
///
/// `AssistantThinking` is pi's `assistant-thinking`: a **reasoning run**,
/// which is the model drafting to itself rather than the answer it stands
/// behind. A transformer that produces an artefact (mermaid, and anything
/// similar later) skips that type, so a diagram sketched in reasoning is not
/// drawn twice.
///
/// Additive and ABI-internal: no `wit/` declaration carries this type (the
/// WIT export ships with the first third-party-shaped consumer), so a new
/// variant breaks no guest. Every in-tree adapter is forced to handle it by
/// the compiler, which is the guard that matters - a `_ =>` arm is what would
/// silently mislabel a reasoning run as an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkdownMessageType {
    /// A user prompt's markdown.
    User,
    /// An assistant answer's markdown.
    Assistant,
    /// A reasoning run's markdown (gh #390 gap 2): pi's
    /// `assistant-thinking`.
    AssistantThinking,
}

/// What a pre-parse markdown transform sees alongside the source
/// (gh #12): pi's `MarkdownTransformContext`, Rust-side only. The
/// host converts it from the render pipeline's own context; a WIT
/// export ships with the first third-party-shaped consumer, not here.
#[derive(Debug, Clone)]
pub struct MarkdownTransformContext {
    /// Whose markdown this is.
    pub message_type: MarkdownMessageType,
    /// The message is still streaming.
    pub is_streaming: bool,
    /// The width the render was asked for, in columns.
    pub available_width: usize,
}

/// A pre-parse markdown transform (gh #12): pi's
/// `registerMarkdownTransformer` as a Rust closure. Runs in
/// registration order over the raw source before parsing; a
/// transform that panics behaves as identity (pi's try/catch).
pub type MarkdownTransformFn =
    std::sync::Arc<dyn Fn(&str, &MarkdownTransformContext) -> String + Send + Sync>;
