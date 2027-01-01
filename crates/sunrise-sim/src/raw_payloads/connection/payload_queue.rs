//! One physical connection's ordered receiving turns, including a main root in flight.
use super::{Connection, Epoch};
use crate::raw_payloads::Incoming;
use std::sync::atomic::Ordering;
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct PayloadQueue {
    pending: VecDeque<Incoming>,
    payload_active: bool,
    gameplay_barriers: usize,
}

#[derive(Clone, Copy)]
enum TurnKind {
    Payload,
    Gameplay,
}

/// Finishing or cancelling a root releases the next receiving turn, never invokes it.
pub struct PayloadTurn {
    connection: Weak<Connection>,
    kind: TurnKind,
}
impl Drop for PayloadTurn {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.upgrade() {
            let mut queue = connection.payloads.lock().unwrap();
            let notify = match self.kind {
                TurnKind::Payload => {
                    queue.payload_active = false;
                    true
                }
                TurnKind::Gameplay => {
                    queue.gameplay_barriers = queue.gameplay_barriers.saturating_sub(1);
                    queue.gameplay_barriers == 0 && !queue.payload_active
                }
            };
            drop(queue);
            if notify {
                connection.payload_ready.notify_all();
            }
        }
    }
}

impl Connection {
    /// An idle modded connection's maintenance turn only reads this flag.
    pub fn payloads_pending(&self) -> bool {
        self.payload_pending.load(Ordering::Acquire)
    }

    pub(in crate::raw_payloads) fn queue_payload(
        self: &Arc<Self>,
        mut incoming: Incoming,
    ) -> Option<Incoming> {
        let mut queue = self.payloads.lock().unwrap();
        let blocked = queue.payload_active
            || !queue.pending.is_empty()
            || (incoming.runs_on_receiver() && queue.gameplay_barriers != 0);
        if blocked {
            queue.pending.push_back(incoming);
            self.payload_pending.store(true, Ordering::Release);
            return None;
        }
        // The normal, uncontended path needs no queue allocation.
        queue.payload_active = true;
        incoming.turn = Some(PayloadTurn {
            connection: Arc::downgrade(self),
            kind: TurnKind::Payload,
        });
        Some(incoming)
    }

    /// Holds receiving-thread payloads behind a flushed packet until gameplay runs it; `None` while older payloads wait.
    pub(crate) fn hold_turn(self: &Arc<Self>) -> Option<PayloadTurn> {
        let mut queue = self.payloads.lock().unwrap();
        if !queue.pending.is_empty() {
            return None;
        }
        queue.gameplay_barriers += 1;
        Some(PayloadTurn {
            connection: Arc::downgrade(self),
            kind: TurnKind::Gameplay,
        })
    }

    pub(in crate::raw_payloads) fn next_payload(self: &Arc<Self>) -> Option<Incoming> {
        let mut queue = self.payloads.lock().unwrap();
        if queue.payload_active
            || queue
                .pending
                .front()
                .is_some_and(|next| next.runs_on_receiver() && queue.gameplay_barriers != 0)
        {
            return None;
        }
        let mut incoming = queue.pending.pop_front()?;
        self.payload_pending
            .store(!queue.pending.is_empty(), Ordering::Release);
        queue.payload_active = true;
        incoming.turn = Some(PayloadTurn {
            connection: Arc::downgrade(self),
            kind: TurnKind::Payload,
        });
        Some(incoming)
    }

    /// Park a dedicated receiver until the active root finishes or its epoch ends.
    pub(crate) fn wait_payloads(&self, epoch: &Epoch) -> bool {
        let queue = self.payloads.lock().unwrap();
        let queue =
            self.payload_ready
                .wait_while(queue, |queue| {
                    let blocked_head = queue.pending.front().is_some_and(|next| {
                        next.runs_on_receiver() && queue.gameplay_barriers != 0
                    });
                    let waiting = (queue.payload_active || blocked_head) && epoch.active();
                    #[cfg(test)]
                    if waiting {
                        super::test_hooks::notify();
                    }
                    waiting
                })
                .unwrap();
        epoch.active() && !queue.pending.is_empty()
    }

    pub(super) fn clear_payloads(&self) {
        let mut queue = self.payloads.lock().unwrap();
        let pending = std::mem::take(&mut queue.pending);
        self.payload_pending.store(false, Ordering::Release);
        drop(queue);
        self.payload_ready.notify_all();
        // Opaque mod work must never be destroyed under the queue mutex.
        drop(pending);
    }
}
