pub trait SemanticListener: core::fmt::Debug {
    /// Whether this live listener accepts the runtime semantic action code.
    fn supports_semantic_action(&self, _action: u8) -> bool {
        false
    }
    fn on_semantic_tap(&self);
    fn on_semantic_increase(&self);
    fn on_semantic_decrease(&self);
    /// Our layer (UNIV-8194): the data's state changed while it blocks a
    /// press (`SemanticData::blocks_activation`). Called with the data
    /// borrowed, so the listener must not reach back into it.
    fn on_semantic_activation_blocked(&self) {}
}
