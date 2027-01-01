//! Advance ordered payload dispatch on the physical receiver's maintenance turn.
use super::*;

impl PlayConn {
    pub(super) fn payload_tick(&mut self, now: Instant) -> Option<Vec<u8>> {
        self.drain_pending_payloads();
        if self.payload_transport.closed() || self.sent_at.is_some() || now < self.next_keep_alive {
            return None;
        }
        let id = i64::try_from(self.watch.start.elapsed().as_millis()).unwrap_or(0);
        self.sent_at = Some((id, now));
        self.next_keep_alive = now + KEEP_ALIVE_EVERY;
        Some(play::Clientbound::KeepAlive(cfg::KeepAlive { id }).encode())
    }
}
