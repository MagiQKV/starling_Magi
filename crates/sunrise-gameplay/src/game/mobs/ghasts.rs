//! Happy ghasts on the game side: putting a harness on (and shearing it
//! off), riding, getting off on top, and the ghastling a dried ghast block
//! hatches.
use crate::game::ServerGame;
use mod_api::SoundSource;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::level_sounds_common::LevelSound;
use sunrise_sim::mobs::{MobEvent, happy_ghast};
use sunrise_world::registry::BlockStateId;

impl ServerGame<'_> {
    /// Getting off lands on top of it.
    pub(in crate::game) fn dismount_happy_ghast(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        // removePassenger: held still for half a second, and with no one
        // aboard the ghast forgets its home.
        if let Some(key) = self.mob_key_by_id(lp, id) {
            self.set_happy_ghast_still_timeout(lp, key, 10);
        }
        if let Some(m) = self.mob_object_mut(lp, id) {
            m.ai.clear_home();
        }
        let Some((_, m, base)) = self.mob_and_base(lp, id) else {
            return;
        };
        let top = crate::game::mounts::on_top(m, base);
        let up: MobEvent = happy_ghast::goggles(false, m, base);
        if let Some(p) = lp.common.pl.player.as_mut() {
            p.position = top;
            p.velocity = Vec3::ZERO;
        }
        let _ = self.handle_mob_events(lp, vec![up]);
    }
    /// `setServerStillTimeout` outside the ghast's turn: the timeout through [`happy_ghast::set_still_timeout`], its positive edge's exact pose sent at once.
    pub(in crate::game) fn set_happy_ghast_still_timeout(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
        timeout: i32,
    ) {
        let _ = self.with_mob_turn(lp, key, |t| {
            happy_ghast::set_still_timeout(t.mob, t.base, t.synced, timeout)
        });
        self.publish_happy_ghast_still_edge(lp, key);
    }
    /// The `ClientboundEntityPositionSyncPacket` a positive still-timeout edge owes the ghast's trackers, carrying the pose captured at the edge and entering its tracker stream now (journaled with an open transaction), after its `Pair`.
    pub(in crate::game) fn publish_happy_ghast_still_edge(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
    ) {
        use sunrise_protocol::packets::play::{Clientbound, EntityPositionSync, PositionPath};
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let Some(pose) = happy_ghast::take_still_edge(m) else {
            return;
        };
        let Some(base) = lp.common.lv.store.base(key) else {
            return;
        };
        let packet = Clientbound::EntityPositionSync(EntityPositionSync {
            id: base.id.get() as i32,
            path: PositionPath::Linear(pose.position),
            yaw: pose.yaw,
            pitch: pose.pitch,
            on_ground: pose.on_ground,
        });
        self.lan_broadcast_tracked(lp, key, packet);
    }
    /// `DriedGhastBlock.spawnGhastling`: a ghastling facing the way the block did.
    pub(in crate::game) fn spawn_ghastling(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
    ) {
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]),
            f64::from(pos[2]) + 0.5,
        ];
        let facing = self
            .common
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("facing").cloned());
        let yaw = match facing.as_deref() {
            Some("north") => 180.0,
            Some("east") => 270.0,
            Some("west") => 90.0,
            _ => 0.0,
        };
        if let Some(id) = self.spawn_mob_raw(lp, "minecraft:happy_ghast", at, false)
            && let Some(key) = self.mob_key_by_id(lp, id)
            && let Some(at) = self.with_mob_turn(lp, key, |t| {
                // The baby age lands before the first tick, so the ghastling setup runs now.
                sunrise_sim::mobs::finalize::set_age(t.mob, t.base, t.synced, -24000, None);
                t.mob.body_yaw = yaw;
                t.mob.head_yaw = yaw;
                t.base.yaw = yaw;
                t.base.position()
            })
        {
            self.lan_add_joined(lp, key);
            // DriedGhastBlock.spawnGhastling: level.playSound(null, ghastling, GHASTLING_SPAWN, BLOCKS, 1, 1).
            let sound = LevelSound::new(
                "minecraft:entity.ghastling.spawn",
                [at.x, at.y, at.z],
                1.0,
                1.0,
            )
            .in_source(SoundSource::Blocks);
            self.play_bound_sound(sound, id, None);
        }
    }
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

#[cfg(test)]
mod tests {
    use sunrise_sim::mobs::happy_ghast;

    /// `HappyGhast.removePassenger`'s `setServerStillTimeout(10)`: the getting-off edge goes through the one setter and its pose is sent at once.
    #[test]
    #[ignore = "daily"]
    fn getting_off_starts_the_still_timeout_through_its_edge() {
        use crate::game::native_entity_refs::tests::with_resident_game;
        use sunrise_gameplay_common::game::creatures::SpawnSite;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let at = [0.5, 64.0, 0.5];
                let id = game
                    .spawn_mob(lp, "minecraft:happy_ghast", at, true, SpawnSite::Raw)
                    .unwrap();
                let key = game.mob_key_by_id(lp, id).unwrap();
                assert!(!happy_ghast::on_still_timeout(
                    lp.common.lv.bodies.mobs.get(key).unwrap()
                ));
                game.dismount_happy_ghast(lp, id);
                let m = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                assert_eq!(m.extra.counter, 10);
                assert!(
                    happy_ghast::take_still_edge(m).is_none(),
                    "the edge was published"
                );
            });
        });
    }
}
