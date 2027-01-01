use crate::game::server_side::acting_state::entity_key_of;
use crate::game::server_side::creatures_server::borrowed_tick::mob_read;
use sunrise_core::geometry::Vec3;
use sunrise_game_data::scoreboard::teams_allow_damage;
use sunrise_gameplay_common::game::creatures::{KnownCause, pufferfish_player::PUFFER_FISH_STING};
use sunrise_protocol::packets::play::{Clientbound, GameEvent};
use sunrise_sim::mobs::Species;

impl crate::game::ServerGame<'_> {
    /// `Pufferfish.playerTouch`: accepted player damage, the sting game event, then poison with
    /// this fish as source.
    pub fn touch_pufferfish(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self.common.spectator(&lp.common) {
            return;
        }
        let Some(player) = lp
            .common
            .pl
            .player
            .as_ref()
            .filter(|p| !p.health.dead_or_dying())
        else {
            return;
        };
        let lv = &lp.common.lv;
        let mut fish = lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, _)| mob_read(&lv.bodies.mobs, &lv.store, key))
            .filter(|r| {
                r.mob.species() == Species::Pufferfish && r.synced.alive() && r.mob.extra.size > 0
            })
            .map(|r| (r.mob, r.base, r.synced))
            .peekable();
        if fish.peek().is_none() {
            return;
        }
        let own = player.bounds();
        let vehicle = self.server_acting_vehicle_id(lp).and_then(|id| {
            let key = entity_key_of(lp, id)?;
            lv.store
                .base(key)
                .filter(|base| !base.is_removed())
                .and_then(|_| lv.store.bounds(key))
        });
        let query = vehicle.map_or_else(
            || own.inflate(Vec3::new(1.0, 0.5, 1.0)),
            |b| own.union_bounds(b).inflate(Vec3::new(1.0, 0.0, 1.0)),
        );
        let touching: Vec<_> = fish
            .filter(|(m, base, _)| {
                query.intersects(m.bounds(base))
                    && teams_allow_damage(self.mob_team_of(lp, m, base), self.player_team(lp))
            })
            .map(|(m, base, synced)| {
                (
                    base.id.get(),
                    m.extra.size,
                    base.position().components(),
                    self.mob_entity(lp, m, base, synced),
                    synced.silent(),
                )
            })
            .collect();
        for (id, puff, at, source, silent) in touching {
            if !self.hurt_player_from(
                lp,
                (1 + puff) as f32,
                Some(at),
                "minecraft:mob_attack",
                KnownCause::Entity(id),
                false,
            ) {
                continue;
            }
            if !silent {
                self.puffer_fish_sting(lp);
            }
            let changes = lp.common.pl.potion_effects.changes;
            self.give_player_effect(lp, "minecraft:poison", 60 * puff, 0);
            if lp.common.pl.potion_effects.changes != changes {
                self.trigger_effects_changed_by(lp, Some(source));
            }
        }
    }
    /// `ServerPlayer.connection.send(ClientboundGameEventPacket(PUFFER_FISH_STING, 0.0F))`: the
    /// stung player's own client plays it (`ClientPacketListener.handleGameEvent`). A server has
    /// no player of its own, so the packet is the only way to reach it.
    pub(in crate::game) fn puffer_fish_sting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        lp.pl.out.packets.push(Clientbound::GameEvent(GameEvent {
            event: PUFFER_FISH_STING,
            param: 0.0,
        }));
    }
}

use sunrise_gameplay_common::game::scoreboard_common::CommonGameExt1 as _;
