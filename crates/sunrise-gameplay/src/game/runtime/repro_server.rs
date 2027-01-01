use crate::game::ServerGame;
use sunrise_sim::save::root::RootHandle;

impl ServerGame<'_> {
    /// The open world's root for a recorder, which admits each write itself; `None` with no world open.
    #[inline(always)]
    #[allow(dead_code)]
    pub(in crate::game) fn start_recording_root_server(&self) -> Option<RootHandle> {
        self.server.session.0.root().ok().cloned()
    }
}
