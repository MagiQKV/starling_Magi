use crate::game::ClientGame;

impl ClientGame<'_> {
    pub(in crate::game) fn client_pick_section_move(&mut self, id: u32, to: [f64; 3]) {
        self.pick_section_move(id, to);
    }

    pub(in crate::game) fn client_pick_section_sync_moved_id(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        self.pick_section_sync_moved_id(lp, id);
    }

    pub(in crate::game) fn client_pick_section_remove(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        self.pick_section_remove(lp, id);
    }

    /// A client's entities after its tick: each one where its interpolation or its own move
    /// put it (its live position, not the packet's), and this window's player.
    pub fn client_entity_sections_stepped(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(scope) = self.entity_section_scope(lp) else {
            return;
        };
        let own = self.own_entity_id(lp);
        let mut sections = std::mem::take(&mut self.common.native_lifecycle.entity_sections);
        for key in self.client.replica_store.iter_live_keys() {
            let Some(entity) = self.client_entity_ref(key) else {
                continue;
            };
            if entity.wire_id() == own || entity.wire_id() <= 0 {
                continue;
            }
            if let Some(at) = self.entity_position(lp, entity) {
                sections.moved(scope, entity.id().get(), None, at);
            }
        }
        if let Some(player) = lp.common.pl.player.as_ref()
            && own > 0
        {
            let at = player.position;
            sections.moved(scope, own as u32, None, [at.x, at.y, at.z]);
        }
        self.common.native_lifecycle.entity_sections = sections;
        self.tell_entity_sections(lp);
    }
    /// A client handles one packet from its server ([`Game::apply_packet`]). A packet that adds,
    /// moves or removes an entity is a position-update boundary. The add handler files an
    /// admitted entity untold; a move (`handleMoveEntity`, `handleEntityPositionSync`,
    /// `handleTeleportEntity`, `handleMovePlayer`'s `PlayerPosition`, a vehicle's) is told when
    /// it put the entity in another section, and `handleRespawn`'s new player starts over.
    /// An entity a move only starts interpolating moves at the client's entity tick.
    pub fn handle_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        packet: sunrise_protocol::packets::play::Clientbound,
    ) -> super::Result<()> {
        use sunrise_protocol::packets::play::Clientbound as C;
        if self.entity_section_scope(lp).is_none() {
            return self.apply_packet(lp, packet);
        }
        if let C::RemoveEntities(p) = &packet {
            for &id in &p.ids {
                self.entity_section_forget(lp, id as u32);
            }
        }
        let respawned = matches!(packet, C::Respawn(_));
        let result = self.apply_packet(lp, packet);
        if respawned {
            self.entity_section_forget(lp, self.own_entity_id(lp) as u32);
        }
        result
    }
}

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
