use super::*;

impl crate::game::ClientGame<'_> {
    pub(in crate::game) fn window_hovered(&self) -> bool {
        self.client.window_hovered
    }

    pub(in crate::game) fn window_occluded(&self) -> bool {
        self.client.window_occluded
    }

    /// The same screen identifier provided to screen hooks.
    pub(in crate::game) fn observed_screen_id(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<ScreenId> {
        self.observed_screen_view(lp).map(|view| ScreenId {
            id: view.id.to_owned(),
        })
    }
    /// The last window focus state reported by the window system.
    pub(in crate::game) fn window_focused(&self) -> bool {
        self.client.focused
    }
}
