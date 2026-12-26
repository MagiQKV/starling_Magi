use super::*;

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ClientGame<'_> {
    /// Requests vanilla's menu background blur for this frame, with a per-frame guard
    /// so blur is applied at most once per frame. Returns true if blur was newly
    /// requested this frame, or false if it was already applied/requested this frame.
    /// API @API:screen_transparent_background@.
    pub(in crate::game) fn apply_screen_blur(&self) -> bool {
        if self.client.screen_blur_requested.get() {
            return false;
        }
        self.client.screen_blur_requested.set(true);
        true
    }
}

#[cfg(test)]
mod piping_tests {
    use super::piping_rects;

    #[test]
    fn separators_sit_immediately_above_and_below_an_offset_panel() {
        let [list, header, footer] = piping_rects([40.0, 60.0, 120.0, 80.0]).unwrap();
        assert_eq!(list, [40.0, 60.0, 120.0, 80.0]);
        assert_eq!(header, [40.0, 58.0, 120.0, 2.0]);
        assert_eq!(footer, [40.0, 140.0, 120.0, 2.0]);
        assert_eq!(piping_rects([0.0, 0.0, 0.0, 80.0]), None);
    }
}
