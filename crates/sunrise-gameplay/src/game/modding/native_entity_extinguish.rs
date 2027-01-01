//! `Entity.extinguishFire`, distinct from the silent `clearFire` write.
use super::{
    commands::{Target, entity_key_of},
    powder_snow::extinguish_pitch,
};
use mod_api::{EntityRef, SoundSource};
use sunrise_gameplay_common::game::entity_ids::entity_id_bits;
use sunrise_sim::store::{
    base::SHARED_FLAG_ON_FIRE, classes_generated::EntityC, occupant::ServerOccupant,
};

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn entity_extinguish_fire(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> bool {
        match self.native_entity_target(lp, entity) {
            Some(target @ (Target::Player | Target::Guest(_))) => self
                .for_player(lp, target, |game, lp| {
                    let Some(player) = lp.common.pl.player.as_ref() else {
                        return false;
                    };
                    let ticks = player.fire_ticks;
                    let at = [player.position.x, player.position.y, player.position.z];
                    if player.is_on_fire() {
                        let pitch = extinguish_pitch(&mut game.server.effect_rng);
                        game.server_play_sound_on(
                            SoundSource::Players.index(),
                            "minecraft:entity.generic.extinguish_fire",
                            at,
                            0.7,
                            pitch,
                        );
                    }
                    if let Some(player) = lp.common.pl.player.as_mut() {
                        player.set_remaining_fire_ticks(ticks.min(0));
                    }
                    true
                })
                .unwrap_or(false),
            Some(Target::Mob(id)) => {
                let lv = &mut lp.common.lv;
                let Some(key) = entity_key_of(&lv.store, id) else {
                    return false;
                };
                let (Some(base), Some(mob)) = (lv.store.base(key), lv.bodies.mobs.get_mut(key))
                else {
                    return false;
                };
                // Own random, effective fire immunity, sound outbox, then clearFire.
                let mut base = *base;
                mob.extinguish_fire(&mut base);
                let fire_ticks = base.fire_ticks;
                let mut edit = self.edit_server(lp);
                edit.request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
                edit.commit();
                self.edit_actor(lp, key, |actor| actor.set_fire_ticks(fire_ticks));
                self.write_back_mob(lp, key, None);
                true
            }
            Some(Target::Item(id)) => {
                let lv = &mut lp.common.lv;
                let Some(key) = entity_key_of(&lv.store, id) else {
                    return false;
                };
                let (Some(base), Some(item)) = (lv.store.base(key), lv.bodies.items.get(key))
                else {
                    return false;
                };
                let (fire_ticks, at) = (base.fire_ticks, base.position().components());
                let immune =
                    self.stack_can_be_hurt_by(&item.stack, "minecraft:in_fire") == Some(false);
                let play = fire_ticks > 0 && !immune;
                let pitch = play
                    .then(|| lv.store.random_mut(key).map(extinguish_pitch))
                    .flatten();
                if self
                    .edit_actor(lp, key, |actor| actor.set_fire_ticks(fire_ticks.min(0)))
                    .is_none()
                {
                    return false;
                }
                if let Some(item) = lp.common.lv.bodies.items.get_mut(key) {
                    item.synced_fire = false;
                }
                self.sync_item_slots(lp, key, false);
                if let Some(pitch) = pitch {
                    self.server_play_sound_on(
                        SoundSource::Ambient.index(),
                        "minecraft:entity.generic.extinguish_fire",
                        at,
                        0.7,
                        pitch,
                    );
                }
                true
            }
            Some(target) => {
                let Some(view) = self.read_entity_base(lp, target) else {
                    return false;
                };
                let fire_ticks = view.base.fire_ticks.min(0);
                let burning = view.base.fire_ticks > 0 && !view.fire_immune;
                let at = self.target_position(lp, target);
                let pitch = burning.then(|| extinguish_pitch(&mut self.server.effect_rng));
                if !self.update_entity_base(lp, target, |b| b.fire_ticks = fire_ticks) {
                    return false;
                }
                if let Some(key) = self
                    .network_entity_id(lp, target)
                    .and_then(|id| entity_key_of(&lp.common.lv.store, entity_id_bits(id)))
                {
                    if let Some(p) = lp.common.lv.bodies.projectiles.get_mut(key) {
                        if let Some(a) = p.arrow.as_mut() {
                            a.synced_fire = false;
                        } else {
                            p.synced_fire = false;
                        }
                    }
                    let mut edit = self.edit_server(lp);
                    if let Some((mut actor, _)) = edit.turn_view(key) {
                        actor.set_fire_ticks(fire_ticks);
                    }
                    if let Some(mut synced) = edit.synced(ServerOccupant::Entity(key))
                        && let Some(mut view) = synced.view::<EntityC>()
                    {
                        let flags = view.get(EntityC::DATA_SHARED_FLAGS_ID);
                        let _ = view.set(
                            EntityC::DATA_SHARED_FLAGS_ID,
                            flags & !(SHARED_FLAG_ON_FIRE as i8),
                        );
                    }
                }
                if let (Some(at), Some(pitch)) = (at, pitch) {
                    self.server_play_sound_on(
                        SoundSource::Neutral.index(),
                        "minecraft:entity.generic.extinguish_fire",
                        at,
                        0.7,
                        pitch,
                    );
                }
                true
            }
            None => false,
        }
    }
}

use sunrise_gameplay_common::game::native_components::NativeComponentsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
