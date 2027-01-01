//! The sprites of item particles: `BreakingItemParticle.ItemParticleProvider.getSprite`
//! resolves the stack's model for the ground and picks a layer's particle sprite.
use crate::game::ClientGame;
use serde_json::Value;
use sunrise_assets::item_model::DisplayContext;
use sunrise_core::equipment_slot::EquipmentSlot;
use sunrise_core::random::RandomSource;
use sunrise_items::items::ItemStack;
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_sim::item_models::stack_view;

impl ClientGame<'_> {
    /// `ItemParticleOption(ITEM, stack)`: the layer particle sprites of the
    /// stack's model resolved for the ground, with seed 0.
    pub fn item_particle(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
    ) -> ParticleOptions {
        let state = self.resolve_item(lp, stack, DisplayContext::Ground, None, 0);
        ParticleOptions::item(
            state
                .layers
                .iter()
                .map(|l| l.particle.to_string())
                .collect(),
        )
        .with_source(&stack.item)
    }
    /// `LivingEntity.spawnItemParticles(stack, count)` for the local player,
    /// drawing from the world random as its eating sounds do.
    pub(in crate::game) fn eat_particles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        stack: &ItemStack,
        count: u32,
    ) {
        let Some(p) = lp.common.pl.player.as_ref().map(|p| p.position) else {
            return;
        };
        let eye_y = self.common.eye_position(&lp.common).map_or(p.y, |e| e[1]);
        let options = self.item_particle(lp, stack);
        let mut spawned = Vec::new();
        sunrise_level::particle_options::item_use_particles(
            &mut lp
                .common
                .pl
                .player
                .as_mut()
                .expect("spawning player")
                .random,
            lp.common.pl.pitch,
            lp.common.pl.yaw,
            [p.x, p.y, p.z],
            eye_y,
            count,
            |p, v| spawned.push((p, v)),
        );
        for (p, v) in spawned {
            self.client.particles.0.add(&options, p, v);
        }
    }
    /// `LivingEntity.handleEntityEvent` 47 to 52, 65 and 68 from a server:
    /// the entity's item in `slot` broke, so `breakItem` the stack this
    /// client still has there (the slot is emptied by a later update).
    pub(in crate::game::client_side) fn remote_equipment_break(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        slot: EquipmentSlot,
    ) {
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == id)
        {
            let stack = match slot {
                EquipmentSlot::MainHand => self.common.held(&lp.common).cloned(),
                EquipmentSlot::OffHand => lp.common.pl.offhand.clone(),
                EquipmentSlot::Head => lp.common.pl.armor[0].clone(),
                EquipmentSlot::Chest => lp.common.pl.armor[1].clone(),
                EquipmentSlot::Legs => lp.common.pl.armor[2].clone(),
                EquipmentSlot::Feet => lp.common.pl.armor[3].clone(),
                EquipmentSlot::Body | EquipmentSlot::Saddle => None,
            };
            let Some(stack) = stack else {
                return;
            };
            if let Some(p) = lp.common.pl.player.as_ref().map(|p| p.position) {
                self.break_sound_at(lp, &stack, [p.x, p.y, p.z]);
            }
            self.eat_particles(lp, &stack, 5);
            // The packet only names the slot. Its local contents are enough
            // for effects, not an authoritative pre-break stack for the hook.
            return;
        }
        let Some(key) = self.client.replicas.key_by_wire_i32(id) else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
            return;
        };
        let Some(stack) = m.item_by_slot(slot) else {
            return;
        };
        let Some(base) = self.client.replica_store.view().base(key) else {
            return;
        };
        let pos = base.position();
        let at = [pos.x, pos.y, pos.z];
        let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
        else {
            return;
        };
        let (eye, pitch, yaw, silent) = (m.eye_height(), base.pitch, base.yaw, synced.silent());
        if !silent {
            self.break_sound_at(lp, &stack, at);
        }
        let options = self.item_particle(lp, &stack);
        let mut spawned = Vec::new();
        sunrise_level::particle_options::item_use_particles(
            lp.common.lv.world.random.get_mut(),
            pitch,
            yaw,
            at,
            at[1] + eye,
            5,
            |p, v| spawned.push((p, v)),
        );
        for (p, v) in spawned {
            self.client.particles.0.add(&options, p, v);
        }
    }
    /// `LivingEntity.breakItem`'s sound: the stack's `break_sound` (none when
    /// the component is removed), heard by this client only
    /// (`playLocalSound`) at the entity's feet, at 0.8 volume and a pitch of
    /// 0.8 to 1.2.
    pub(in crate::game::client_side) fn break_sound_at(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        stack: &ItemStack,
        at: [f64; 3],
    ) {
        let models = &self.common.pack.item_models;
        let sound = match models
            .components(&stack_view(stack))
            .get("minecraft:break_sound")
        {
            Some(Value::String(id)) => id.clone(),
            Some(Value::Object(inline)) => match inline.get("sound_id") {
                Some(Value::String(id)) => id.clone(),
                _ => return,
            },
            _ => return,
        };
        let pitch = 0.8 + lp.common.lv.world.random.get_mut().next_float() * 0.4;
        self.play_audio_unshared(lp, &sound, Some(at), 0.8, pitch);
    }
    /// The slime ball, snowball and cobweb models behind `item_slime`,
    /// `item_snowball` and `item_cobweb`, resolved on first use.
    pub(in crate::game::client_side) fn ensure_item_particle_sprites(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        if !self.client.particles.0.item_sprites.is_empty() {
            return;
        }
        for (ty, item) in [
            (ParticleType::ItemSlime, "minecraft:slime_ball"),
            (ParticleType::ItemSnowball, "minecraft:snowball"),
            (ParticleType::ItemCobweb, "minecraft:cobweb"),
        ] {
            let sprites = self
                .item_particle(lp, &ItemStack::new(item, 1))
                .item
                .unwrap_or_default();
            self.client.particles.0.item_sprites.insert(ty, sprites);
        }
    }
}
