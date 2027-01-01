//! Ordered raw/ordinary receiving turns and physical input ownership.
use super::*;
use crate::store::{occupant::ServerOccupant, riding::RidingGraph};

pub(super) struct PacketDrain {
    // Each connection with the incarnation it had when the pass began: a reused number is skipped.
    pub(super) conns: Vec<(u32, crate::lan::track::ConnIncarnation)>,
    pub(super) next: usize,
    pub(super) started: bool,
    // Ordinary action deferral survives raw yields until this guest turn ends.
    pub(super) movement_held: bool,
    // The entry the pass last paused at to enter its level: pausing there again skips it.
    routed: Option<usize>,
}

impl Hub {
    /// The level whose pass handles `g`'s packets: its own, while it is placed, held or respawning there.
    fn drain_dimension(g: &Guest) -> Option<&str> {
        (g.watches_level(&g.dimension) || g.respawning).then_some(g.dimension.as_str())
    }

    /// `MinecraftServer.processQueuedPackets`, once per server tick before any level: freezes every connection with its incarnation, in guest order.
    pub fn begin_ingress(&mut self) {
        if self.packet_drain.is_some() {
            log::error!("a packet pass began while the last one was still paused");
        }
        self.packet_drain = Some(PacketDrain {
            conns: self
                .guests
                .iter()
                .map(|g| (g.conn, g.incarnation()))
                .collect(),
            next: 0,
            started: false,
            movement_held: false,
            routed: None,
        });
    }

    /// Continues this tick's packet pass in `ctx.level` against `riding`, the authoritative seat graph, pausing for a game turn or when the next connection lives elsewhere ([`Self::packet_resume_dimension`]).
    pub fn drain_packets(
        &mut self,
        ctx: &mut TickCtx,
        players: &mut impl PlayerProgress,
        riding: &RidingGraph<ServerOccupant>,
    ) -> Vec<HostEvent> {
        let mut events = Vec::new();
        let level = ctx.level;
        let Some(mut pass) = self.packet_drain.take() else {
            return events;
        };
        while let Some(&(conn, incarnation)) = pass.conns.get(pass.next) {
            // A game turn may close the physical endpoint before its Left event reaches the next poll.
            if let Some(i) = self.guests.connection_index(conn)
                && self.guests[i].incarnation() == incarnation
                && !self.discard_closed_input(i)
                && let Some(here) = Self::drain_dimension(&self.guests[i])
                    .map(|dimension| dimension == self.row(level).key.id())
            {
                if !here {
                    if pass.routed != Some(pass.next) {
                        pass.routed = Some(pass.next);
                        self.packet_drain = Some(pass);
                        return events;
                    }
                    log::error!(
                        "connection {conn}'s packets wait in {}, which the pass could not enter",
                        self.guests[i].dimension
                    );
                } else {
                    pass.routed = None;
                    let g = &self.guests[i];
                    let frozen = g.handover.is_some() || g.held || g.respawning;
                    if frozen {
                        self.keep_acknowledgements(i, &mut events, &*players);
                    }
                    // A spectator's teleport is followed through the guest's own level instead.
                    let mut travelled = None;
                    if self.process_inbox_with_riding(
                        i,
                        ctx,
                        &mut events,
                        !pass.started,
                        &mut pass.movement_held,
                        &mut travelled,
                        players,
                        riding,
                    ) {
                        pass.started = true;
                        self.packet_drain = Some(pass);
                        return events;
                    }
                    if !frozen && self.here(level, &self.guests[i]) {
                        self.tick_floating_with_riding(i, &mut events, &*players, riding);
                    }
                }
            }
            pass.next += 1;
            pass.started = false;
            pass.movement_held = false;
            pass.routed = None;
        }
        events
    }

    /// Where the paused pass resumes: its current connection's level (a UUID teleport's destination included), or `None` to stay.
    pub fn packet_resume_dimension(&self) -> Option<&str> {
        let pass = self.packet_drain.as_ref()?;
        let &(conn, incarnation) = pass.conns.get(pass.next)?;
        Self::drain_dimension(self.guest_exact(conn, incarnation)?)
    }

    /// This tick's packet pass has connections left; resuming drains only the frozen pass, with no poll, maintenance or world tick.
    pub fn packets_paused(&self) -> bool {
        self.packet_drain.is_some()
    }

    pub(super) fn bind_raw_player(&self, guest: &Guest) {
        if let Some(epoch) = self.payload_player_epoch {
            guest
                .sender
                .payload_transport()
                .bind_player(mod_api::__private::game::player_ref(
                    epoch,
                    crate::lan::player_record::PlayerRecordMint::mint(guest.player),
                    guest.uuid,
                ));
        }
    }

    pub(super) fn poll_raw_payload(
        &mut self,
        delivery: Box<crate::raw_payloads::Delivery>,
        credit: crate::raw_payloads::ingress::ReceiveLease<NetEvent>,
        events: &mut Vec<HostEvent>,
        credits: &mut Vec<crate::lan::guest::InputCredit>,
    ) {
        if let Some(conn) = delivery.conn {
            self.update_guest(conn, |g| {
                if g.left_reason.is_empty() {
                    g.inbox.push_back(InboxItem::Raw(delivery, credit));
                }
            });
        } else {
            events.push(HostEvent::RawPayload(delivery));
            credits.push(credit.into());
        }
    }
}

impl Hub {
    pub(super) fn discard_closed_input(&mut self, i: usize) -> bool {
        // The I/O owner can also close concurrently between packets.
        if !self.guests[i].left_reason.is_empty()
            || self.guests[i].sender.payload_transport().closed()
        {
            let discarded = self.guests.update(i, |g| std::mem::take(&mut g.inbox));
            drop(discarded);
            true
        } else {
            false
        }
    }
}

pub(super) fn yield_raw(
    delivery: Box<crate::raw_payloads::Delivery>,
    credit: crate::raw_payloads::ingress::ReceiveLease<NetEvent>,
    events: &mut Vec<HostEvent>,
    credits: &mut Vec<crate::lan::guest::InputCredit>,
) -> bool {
    credits.push(credit.into());
    if !delivery.incoming.epoch.active() {
        return false;
    }
    events.push(HostEvent::RawPayload(delivery));
    events.push(HostEvent::InputCredits(std::mem::take(credits)));
    true
}
