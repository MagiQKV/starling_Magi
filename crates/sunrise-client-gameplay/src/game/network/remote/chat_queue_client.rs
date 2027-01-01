use super::{QueuedChat, QueuedChatKind, Remote, Signature};
use std::time::{Duration, Instant};

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `ChatListener.messageDelay`: Chat Delay in milliseconds, as Java
    /// truncates it.
    pub(in crate::game) fn chat_delay_ms(&self) -> i64 {
        (self.client.settings.chat_delay * 1000.0) as i64
    }
    /// `ChatListener.queueSize`: the messages Chat Delay holds, for the chat's
    /// `chat.queue` row.
    pub fn chat_queue_len(&self) -> usize {
        self.client
            .remote
            .as_ref()
            .map_or(0, |r| r.chat_queue.len())
    }

    /// `ChatListener.handleMessage`: hold the packet's receipt context or
    /// accept it immediately when there is no delay.
    pub(in crate::game) fn enqueue_chat(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        chat: QueuedChat,
    ) {
        if self.chat_delay_ms() > 0 {
            if let Some(r) = self.client.remote.as_mut() {
                r.chat_queue.push_back(chat);
            }
        } else {
            self.accept_chat(lp, chat);
        }
    }

    /// `ChatListener.Message.accept`: acknowledge a player message after
    /// deciding if it was shown. A validation error always acknowledges its
    /// invalid signature as not shown, even if its error line is visible.
    pub(in crate::game) fn accept_chat(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        chat: QueuedChat,
    ) -> bool {
        let signature = chat.signature;
        let error = matches!(chat.kind, QueuedChatKind::Error { .. });
        if error && let Some(signature) = &signature {
            self.mark_message_processed(lp, signature, false);
        }
        let shown = self.show_queued_chat(lp, chat);
        if shown && let Some(r) = self.client.remote.as_mut() {
            r.chat_previous = Some(Instant::now());
        }
        if !error && let Some(signature) = &signature {
            self.mark_message_processed(lp, signature, shown);
        }
        shown
    }

    /// `ChatListener.tick`: while paused the wait does not run down; with no
    /// Chat Delay the queue flushes; otherwise the next message the chat takes
    /// shows once the delay has passed since the last shown one.
    pub fn tick_chat_queue(&mut self, lp: &mut crate::game::ClientTurn) {
        let delay = self.chat_delay_ms();
        // Minecraft.isPaused: a single-player pausing screen, not every pause menu.
        if self.common.pause {
            if delay > 0
                && let Some(r) = self.client.remote.as_mut()
            {
                r.chat_previous = r.chat_previous.map(|t| t + Duration::from_millis(50));
            }
            return;
        }
        if delay == 0 {
            if self
                .client
                .remote
                .as_ref()
                .is_some_and(|r| !r.chat_queue.is_empty())
            {
                self.flush_chat_queue(lp);
            }
            return;
        }
        let ready = self.client.remote.as_ref().is_some_and(|r| {
            r.chat_previous
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(delay as u64))
        });
        if !ready {
            return;
        }
        // Rejected messages do not restart the wait; keep accepting until one shows.
        while let Some(chat) = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.chat_queue.pop_front())
        {
            if self.accept_chat(lp, chat) {
                break;
            }
        }
    }

    /// `ChatListener.flushQueue`: every held-back message shows now, and the
    /// delay starts over.
    pub(in crate::game) fn flush_chat_queue(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(queue) = self
            .client
            .remote
            .as_mut()
            .map(|r| std::mem::take(&mut r.chat_queue))
        else {
            return;
        };
        for chat in queue {
            self.accept_chat(lp, chat);
        }
        if let Some(r) = self.client.remote.as_mut() {
            r.chat_previous = None;
        }
    }

    /// `ChatListener.acceptNextDelayedMessage`: the queue row's click shows the
    /// next held-back message now, even before the delay has elapsed.
    pub fn accept_next_delayed_message(&mut self, lp: &mut crate::game::ClientTurn) {
        if let Some(chat) = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.chat_queue.pop_front())
        {
            self.accept_chat(lp, chat);
        }
    }
}

impl Remote {
    /// `removeFromDelayedMessageQueue`: suppress presentation and the pending
    /// acknowledgement. Invalid signatures are not queue deletion keys.
    pub(in crate::game::client_side) fn remove_queued_chat(
        &mut self,
        signature: &Signature,
    ) -> bool {
        let queued = self.chat_queue.len();
        self.chat_queue.retain(|chat| {
            !matches!(
                chat.kind,
                QueuedChatKind::Player { .. } | QueuedChatKind::Filtered
            ) || chat.signature.as_ref() != Some(signature)
        });
        self.chat_queue.len() != queued
    }
}
