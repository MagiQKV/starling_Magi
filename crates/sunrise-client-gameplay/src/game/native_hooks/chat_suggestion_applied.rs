/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// A chat completion applied after Tab or a click. `start..end` is in
    /// UTF-16 units of the list's `original` input, including when cycling;
    /// `input` is the resulting length-limited field value. Client-side,
    /// read-only.
    pub(in crate::game) fn native_chat_suggestion_applied(
        &self,
        lp: &crate::game::ClientTurn,
        original: &str,
        start: usize,
        end: usize,
        suggestion: &str,
        input: &str,
    ) {
        self.fire_chat_suggestion_applied(lp, original, start, end, suggestion, input);
    }
}
