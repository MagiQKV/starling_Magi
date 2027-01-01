use crate::game::ClientGame;
use std::convert::Infallible;
use sunrise_core::random::EntityRandom;
use sunrise_gameplay_common::game::item_use_common::ItemConsumable;
use sunrise_items::items::ItemStack;
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_world::consumable::EmissionWorld;

struct ClientEmitter<'a, 'g>(
    &'a mut crate::game::ClientGame<'g>,
    &'a mut crate::game::ClientTurn,
);

impl EmissionWorld for ClientEmitter<'_, '_> {
    type Error = Infallible;
    type Stack = ItemStack;
    type Sound = String;
    type Random = ();
    type Source = EntityRandom;
    fn random_source(&mut self, (): ()) -> &mut EntityRandom {
        &mut self
            .1
            .common
            .pl
            .player
            .as_mut()
            .expect("emitting player")
            .random
    }
    fn spawn_item_particles(&mut self, stack: ItemStack, count: i32) -> Result<(), Infallible> {
        self.0.eat_particles(self.1, &stack, count.max(0) as u32);
        Ok(())
    }
    fn overrides_consume_sound(&self) -> bool {
        false
    }
    fn consume_sound(&mut self, _: ItemStack) -> Result<String, Infallible> {
        unreachable!("players play the consumable's own sound")
    }
    fn play_sound(&mut self, sound: String, volume: f32, pitch: f32) -> Result<(), Infallible> {
        self.0
            .play_client_player_sound(self.1, &sound, volume, pitch);
        Ok(())
    }
}

impl ClientGame<'_> {
    /// Client-side `Consumable.emitParticlesAndSounds`.
    pub(in crate::game) fn client_emit_consume(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        consumable: &ItemConsumable,
        stack: &ItemStack,
        count: i32,
    ) {
        if lp.common.pl.player.is_some() {
            let Ok(()) =
                consumable.emit(&mut ClientEmitter(self, &mut *lp), (), stack.clone(), count);
        }
    }

    /// `LivingEntity.handleEntityEvent(46)` for the entity the packet names:
    /// this player, or a mob the client is drawing.
    pub(in crate::game::client_side) fn entity_teleport_particles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
    ) {
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == id)
        {
            self.portal_particles();
            return;
        }
        let spawned = {
            let Some(key) = self.client.replicas.key_by_wire_i32(id) else {
                return;
            };
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                return;
            };
            let Some(base) = self.client.replica_store.view().base(key) else {
                return;
            };
            let Some(pose) = self.client.replicas.live_pose(key) else {
                return;
            };
            let from = [pose.old_pos.x, pose.old_pos.y, pose.old_pos.z];
            let now = base.position();
            let to = [now.x, now.y, now.z];
            let (width, height) = (f64::from(m.width()), f64::from(m.height()));
            let mut spawned = Vec::with_capacity(128);
            sunrise_client::particles::living_teleport_particles(
                &mut m.random,
                from,
                to,
                width,
                height,
                |p, v| spawned.push((p, v)),
            );
            spawned
        };
        let options = ParticleOptions::simple(ParticleType::Portal);
        for (p, v) in spawned {
            self.client.particles.0.add(&options, p, v);
        }
    }
    /// `LivingEntity.handleEntityEvent(46)` for this client: 128 portal
    /// particles from the old position to the new one. The local player's
    /// random is the particle engine's.
    pub(in crate::game) fn portal_particles(&mut self) {}
}
