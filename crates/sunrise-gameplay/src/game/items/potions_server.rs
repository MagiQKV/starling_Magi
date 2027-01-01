use crate::game::server_side::acting_state::mob_key_of;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use mod_api::{
    ActiveEffect, EffectApplicable, EffectTickChange, EntityId, EntityRef, Incarnation, LivingRef,
    PlayerFood,
};
use sunrise_core::nbt::Tag;
use sunrise_core::{
    geometry::{Aabb, Direction, Vec3},
    random::{LegacyRandom, RandomSource},
};
use sunrise_gameplay::particle_options::custom_particle_options;
use sunrise_gameplay_common::game::dragon_common::{Breath, FightWho};
use sunrise_gameplay_common::game::potions_common::{
    CloudParticle, CloudSettings, PotionCloud, PotionState, Victim,
};
use sunrise_level::random_source;
use sunrise_sim::health::{Attack, DirectEntity};
use sunrise_sim::projectiles::Hit;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
    cold::ColdBase,
    family::Family,
    key::EntityKey,
    occupant::ServerOccupant,
    query::{FamilyTest, QueryControl, QueryHit, QueryRoute},
};
use {
    sunrise_game_data::text::Text, sunrise_items::items::ItemStack, sunrise_level::brewing,
    sunrise_level::effects::EffectAction, sunrise_level::effects::EffectInstance,
    sunrise_level::effects::EffectTickHost, sunrise_level::effects::OmenTick,
    sunrise_level::effects::PlayerEffects, sunrise_level::effects::TickingEffect,
    sunrise_level::particle_options::ParticleType, sunrise_sim::mobs::Damage,
    sunrise_sim::mobs::DamageKind, sunrise_sim::mobs::Mob, sunrise_sim::mobs::MobEffectAction,
    sunrise_sim::mobs::MobSyncedRef, sunrise_sim::mobs::ModEffectTick,
    sunrise_sim::mobs::NamedDamage, sunrise_sim::mobs::Who, sunrise_sim::mobs::mob_synced_ref,
    sunrise_sim::projectiles::Projectile, sunrise_sim::projectiles::ProjectileKind,
};

/// `nextFloat` on the dying mob's own random, or the level's when a player dies.
fn death_float(
    random: Option<&mut LegacyRandom>,
    lp: &mut crate::game::server_side::ServerTurn,
) -> f32 {
    match random {
        Some(own) => own.next_float(),
        None => lp.common.lv.world.random.get_mut().next_float(),
    }
}

/// `nextInt(bound)` on the dying mob's own random, or the level's when a player dies.
fn death_int_bound(
    random: Option<&mut LegacyRandom>,
    lp: &mut crate::game::server_side::ServerTurn,
    bound: i32,
) -> i32 {
    match random {
        Some(own) => own.next_int_bound(bound),
        None => lp.common.lv.world.random.get_mut().next_int_bound(bound),
    }
    .unwrap_or(0)
}

/// Top-level keys an `AreaEffectCloud` owns on load beyond the shared base keys.
const CLOUD_KNOWN: &[&str] = &[
    "Age",
    "Duration",
    "WaitTime",
    "ReapplicationDelay",
    "DurationOnUse",
    "RadiusOnUse",
    "RadiusPerTick",
    "Radius",
    "custom_particle",
    "Owner",
    "potion_contents",
    "potion_duration_scale",
    "invulnerable_time",
    "Team",
];

impl crate::game::ServerGame<'_> {
    /// `InfestedMobEffect.onMobHurt` for the player: from half its height up,
    /// along where it looks.
    pub(in crate::game) fn player_infested(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if let Some(p) = lp.common.pl.player.as_ref() {
            let at = [
                p.position.x,
                p.position.y + f64::from(p.dimensions.height) / 2.0,
                p.position.z,
            ];
            let look = super::view_vector(lp.common.pl.yaw, lp.common.pl.pitch);
            // The player's draws come from the world's random.
            let velocities =
                sunrise_sim::mobs::infested_silverfish(lp.common.lv.world.random.get_mut(), look);
            self.spawn_infested(lp, at, velocities);
        }
    }
    /// `InfestedMobEffect.spawnSilverfish`: a silverfish at `at` (half the
    /// bearer's height up) for each of the velocities the bearer's random drew
    /// (`sunrise_client::mobs::infested_silverfish`).
    pub(in crate::game) fn spawn_infested(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        velocities: Vec<Vec3>,
    ) {
        for velocity in velocities {
            if let Some(mut mob) = self.create_mob_reason(
                lp,
                "minecraft:silverfish",
                at,
                false,
                sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                None,
            ) {
                mob.base.velocity = velocity;
                if let Some(joined) = self.insert_spawned_mob(lp, mob)
                    && let Some(key) = mob_key_of(lp, joined.id)
                {
                    self.lan_add_joined(lp, key);
                }
            }
            self.server_play_sound("minecraft:entity.silverfish.hurt", at, 1.0, 1.0);
        }
    }
    /// The local player's effects (`tick_mob_effects`); thrown potions and clouds tick as bodies in the entity walk.
    pub(in crate::game) fn tick_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        _running: bool,
    ) {
        crate::rng_count::in_consumer(crate::rng_count::Consumer::PlayerEffects, || {
            self.tick_mob_effects(lp)
        });
    }
    /// `LivingEntity.tickEffects` (server side) for `self.player`, the local
    /// player or a guest acting (`as_player`), then its attribute modifiers
    /// and status flags.
    pub fn tick_mob_effects(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.clear_dead_player_target(lp);
        let Some(player) = lp.common.pl.player.as_ref() else {
            return;
        };
        if player.health.dead_or_dying() {
            // LivingEntity.die → removeAllEffects. Vanilla runs the effects
            // that act on death (`onMobRemoved`) when the dead player is
            // removed, up to 20 ticks later; here it is as the effects go.
            let w = f64::from(player.dimensions.width) / 2.0;
            let bounds = Aabb::new(
                Vec3::new(
                    player.position.x - w,
                    player.position.y,
                    player.position.z - w,
                ),
                Vec3::new(
                    player.position.x + w,
                    player.position.y + f64::from(player.dimensions.height),
                    player.position.z + w,
                ),
            );
            let ids: Vec<&'static str> = lp
                .common
                .pl
                .potion_effects
                .list
                .iter()
                .map(|e| e.id)
                .collect();
            let indices: Vec<_> = lp
                .common
                .pl
                .potion_effects
                .list
                .iter()
                .map(|e| e.registry_index)
                .collect();
            lp.common.pl.potion_effects.clear();
            if !ids.is_empty() {
                self.remove_player_effect_attributes(lp, &indices);
                let silent = sunrise_gameplay_common::game::entity_sounds_common::saved_silent(
                    lp.pl.data.persistent.as_ref(),
                ) || self
                    .server_acting_body(lp)
                    .and_then(|body| lp.common.lv.store.player_body(body))
                    .is_some_and(|body| body.synced_base().silent());
                self.effects_on_death(lp, &ids, bounds, silent, None, None);
            }
        }
        // Keep `self.common.potions.effects` live on `ServerGame` during the pass so
        // tick-driven `addEffect` (`BadOmenMobEffect` -> `RaidOmen`) runs
        // `add_player_effect` with the live active-effect map, borrowing effect
        // metadata without cloning `EffectInstance`s and checking
        // `MobEffectEvent.Expired` only when an effect expires and has a listener.
        PlayerEffects::tick_on(&mut crate::game::server_side::ServerAt {
            g: &mut *self,
            lp: &mut *lp,
        });
        self.turtle_helmet_tick(lp);
        self.apply_effect_status(lp);
    }
    /// `Player.tick` -> `turtleHelmetTick`: with a turtle helmet on the head
    /// and the eyes out of the water, Water Breathing for 200 ticks (no
    /// particles, an icon).
    pub(in crate::game::server_side) fn turtle_helmet_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        let eye_y = p.position.y + f64::from(p.dimensions.eye_height);
        let (bx, by, bz) = (
            p.position.x.floor() as i32,
            eye_y.floor() as i32,
            p.position.z.floor() as i32,
        );
        let f = self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(bx, by, bz));
        let eye_in_water = f.fluid == sunrise_items::blocks::Fluid::Water && {
            let above = self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(bx, by + 1, bz));
            let height = if above.fluid == sunrise_items::blocks::Fluid::Water {
                1.0
            } else {
                f64::from(f.fluid_level) / 9.0
            };
            eye_y <= f64::from(by) + height
        };
        if !p.health.dead_or_dying()
            && lp.common.pl.armor[0]
                .as_ref()
                .is_some_and(|s| &*s.item == "minecraft:turtle_helmet")
            && !eye_in_water
        {
            let mut effect = EffectInstance::new("water_breathing", 200, 0);
            effect.visible = false;
            self.add_player_effect(lp, effect);
        }
    }
    /// Add an active effect to the player and update attributes / absorption.
    /// `LivingEntity.canBeAffected` with the `mob_effect_applicable` hook:
    /// the event fires first, for every effect, and `Allow` or `Deny`
    /// decides; unanswered, the vanilla tag check runs. `entity` is a mob's
    /// `Entity.getId`, None for the player.
    pub(in crate::game) fn can_be_affected(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: Option<i32>,
        kind: &str,
        effect: &str,
    ) -> bool {
        let key = brewing::effect(effect)
            .and_then(|def| mod_api::__private::effect_key_by_index(def.index));
        self.can_be_affected_resolved(lp, entity, kind, effect, key)
    }

    /// The validated registry path, also used by native operations without parsing a name again.
    pub(in crate::game) fn can_be_affected_resolved(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: Option<i32>,
        kind: &str,
        effect: &str,
        key: Option<mod_api::EffectKey>,
    ) -> bool {
        let mut answered = None;
        if let Some(living) = self.effect_living_ref(lp, entity)
            && let Some(key) = key
        {
            self.native_mob_effect_applicable(lp, living, key, &mut answered);
        }
        match answered {
            Some(EffectApplicable::Allow) => true,
            Some(EffectApplicable::Deny) => false,
            // An unanswered hook, or a future variant, defers to the
            // vanilla tag check.
            _ => {
                let tags = &self.items().entity_type_tags;
                mob_can_be_affected(tags, kind, tags.slot(kind), effect)
            }
        }
    }
    pub fn add_player_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effect: EffectInstance,
    ) -> bool {
        self.add_player_effect_from(lp, effect, None)
    }
    /// `LivingEntity.addEffect(MobEffectInstance, @Nullable Entity)` for the
    /// acting player (or a guest swapped in via `as_player`): checks
    /// `canBeAffected` / `mob_effect_applicable`, fires NeoForge's
    /// `MobEffectEvent.Added` before mutating active effects, updates the
    /// active map and status modifiers, runs `MobEffect.onEffectAdded`
    /// (vanilla sound + `MobEffectPart::on_effect_added`) only on first
    /// insertion, and then runs `AbsorptionMobEffect.onEffectStarted`.
    pub fn add_player_effect_from(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effect: EffectInstance,
        source: Option<EntityRef>,
    ) -> bool {
        // `LivingEntity.addEffect` refuses what cannot affect the entity;
        // players pass the tag check, but the `mob_effect_applicable` hook
        // is asked for every add.
        let key = effect
            .registry_index
            .and_then(mod_api::__private::effect_key_by_index);
        if !self.can_be_affected_resolved(lp, None, "minecraft:player", effect.id, key) {
            return false;
        }
        let id = effect.id;
        let amp = effect.amplifier;
        // NeoForge's `MobEffectEvent.Added`: fires for every accepted effect
        // (vanilla or mod, new or reapplied, changed or unchanged) before
        // `activeEffects` is mutated.
        if mod_api::__private::listened(mod_api::HookId::MobEffectAdded)
            && let Some(key) = key
            && let Some(living) = self.effect_living_ref(lp, None)
        {
            let old = lp
                .common
                .pl
                .potion_effects
                .get(id)
                .and_then(try_active_effect);
            let incoming = ActiveEffect::new(
                key,
                effect.duration,
                effect.amplifier,
                effect.ambient,
                effect.visible,
                effect.show_icon,
            );
            self.native_mob_effect_added(lp, living, old.as_ref(), &incoming, source);
        }
        let new = lp.common.pl.potion_effects.get(id).is_none();
        let changed = self.apply_player_effect(lp, effect);
        // `LivingEntity.onEffectAdded` + `MobEffect.onEffectAdded`: only on
        // first insertion (`existing == null`), after insertion and status
        // modifiers and before `onEffectStarted` (absorption).
        if new && changed {
            if let Some(sound) = sound_on_added(id)
                && let Some(p) = lp.common.pl.player.as_ref()
            {
                let at = [p.position.x, p.position.y, p.position.z];
                self.server_play_sound(sound, at, 1.0, 1.0);
            }
            if mod_api::__private::has_scoped_hook(mod_api::HookId::OnEffectAdded)
                && let Some(key) = key
                && let Some(living) = self.effect_living_ref(lp, None)
            {
                self.native_on_effect_added(lp, key, living, amp);
            }
        }
        if id == "absorption"
            && let Some(p) = lp.common.pl.player.as_mut()
        {
            let target = 4.0 * (amp + 1) as f32;
            let current = p.health.absorption();
            let _ = p.set_health(current.max(target), true);
        }
        changed
    }
    /// `LivingEntity.addEffect(MobEffectInstance, @Nullable Entity)` for a mob
    /// by entity `id`: refuses removed mobs and withers (`WitherBoss.addEffect`
    /// returns false for every effect), checks `canBeAffected` /
    /// `mob_effect_applicable`, fires NeoForge's `MobEffectEvent.Added` before
    /// mutating active effects, updates the mob's active effects and attribute
    /// modifiers (through `mutate_mob_effects` so open transactions journal
    /// the write), and on first insertion plays the vanilla added sound and
    /// dispatches `MobEffectPart::on_effect_added`.
    pub fn add_mob_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        instance: EffectInstance,
        source: Option<EntityRef>,
    ) -> bool {
        let Some(name) = instance
            .registry_index
            .and_then(sunrise_game_data::potions::effect_by_index)
            .map(|e| brewing::namespaced(e.id))
            .or_else(|| mob_effect_id(instance.id))
        else {
            return false;
        };
        let Some(kind) = live_mob(lp, id)
            .filter(|m| m.species() != sunrise_sim::mobs::Species::Wither)
            .map(|m| m.kind.id.clone())
        else {
            return false;
        };
        let key = instance
            .registry_index
            .and_then(mod_api::__private::effect_key_by_index);
        if !self.can_be_affected_resolved(lp, Some(id as i32), &kind, name, key) {
            return false;
        }
        let amplifier = instance.amplifier;
        // NeoForge's `MobEffectEvent.Added`: fires for every accepted effect
        // (vanilla or mod, new or reapplied, changed or unchanged) before
        // `activeEffects` is mutated.
        if mod_api::__private::listened(mod_api::HookId::MobEffectAdded)
            && let Some(key) = key
            && let Some(living) = self.effect_living_ref(lp, Some(id as i32))
        {
            let old = live_mob(lp, id).and_then(|m| {
                m.extra
                    .effects
                    .iter()
                    .find(|e| e.id == name)
                    .and_then(|e| try_mob_effect(m, e))
            });
            let incoming = ActiveEffect::new(
                key,
                instance.duration,
                instance.amplifier,
                instance.ambient,
                instance.visible,
                instance.show_icon,
            );
            self.native_mob_effect_added(lp, living, old.as_ref(), &incoming, source);
        }
        let Some((new, changed)) = self.mutate_mob_effects(lp, id, Some(name), |mob, synced| {
            let new = !mob.has_effect(name);
            let changed = mob.add_effect_instance(synced, name, instance);
            (new, changed)
        }) else {
            return false;
        };
        if new && changed {
            if let Some(sound) = sound_on_added(name)
                && live_mob(lp, id).is_some()
                && let Some(base) = mob_key_of(lp, id).and_then(|key| lp.common.lv.store.base(key))
            {
                self.server_play_sound(sound, base.position().components(), 1.0, 1.0);
            }
            if mod_api::__private::has_scoped_hook(mod_api::HookId::OnEffectAdded)
                && let Some(key) = key
                && let Some(living) = self.effect_living_ref(lp, Some(id as i32))
            {
                self.native_on_effect_added(lp, key, living, amplifier);
            }
        }
        changed
    }
    /// Store an admitted effect. Only a real update replaces its modifier and
    /// refreshes pending attributes; an add writes the modifier but defers refresh.
    pub fn apply_player_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effect: EffectInstance,
    ) -> bool {
        let id = effect.id;
        let new = lp.common.pl.potion_effects.get(id).is_none();
        let changed = lp.common.pl.potion_effects.add(effect);
        if changed {
            let active = lp.common.pl.potion_effects.get(id).unwrap();
            let (index, amplifier) = (active.registry_index, active.amplifier);
            self.update_player_effect_attributes(lp, index, amplifier, !new);
            self.apply_effect_status(lp);
        }
        changed
    }

    /// Removes one effect, or all effects, and refreshes the player's derived state.
    pub fn remove_player_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effect: Option<usize>,
    ) -> bool {
        let mut removed = Vec::new();
        let mut index = 0;
        while index < lp.common.pl.potion_effects.list.len() {
            let current = &lp.common.pl.potion_effects.list[index];
            // The one being removed, or all of them when `effect` is None.
            if effect.is_some_and(|index| current.registry_index != Some(index)) {
                index += 1;
                continue;
            }
            let amplifier = current.amplifier;
            // `MobEffectEvent.Remove`: refusing the removal keeps it, and the
            // next one is asked with this one still in place, as in vanilla.
            let mut cancel = false;
            if let Some(living) = self.effect_living_ref(lp, None) {
                self.native_mob_effect_remove(
                    lp,
                    living,
                    mod_api::__private::effect_key_by_index(
                        current
                            .registry_index
                            .expect("active effect registry index"),
                    )
                    .expect("effects resolved at load"),
                    amplifier,
                    &mut cancel,
                );
            }
            if cancel {
                index += 1;
            } else {
                removed.push(
                    lp.common
                        .pl
                        .potion_effects
                        .list
                        .remove(index)
                        .registry_index,
                );
            }
        }
        if !removed.is_empty() {
            self.remove_player_effect_attributes(lp, &removed);
            self.apply_effect_status(lp);
        }
        !removed.is_empty()
    }
    /// `MobEffectInstance.tickServer` for a content mod's effect: its
    /// `shouldApplyEffectTickThisTick`, then its `applyEffectTick`, which
    /// may end it. Whether it stays.
    pub(in crate::game::server_side) fn mod_effect_tick(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        index: Option<usize>,
        entity: Option<i32>,
        tick_count: i32,
        amplifier: i32,
        holder: LivingRef,
        health: f32,
        max_health: f32,
        food: Option<PlayerFood>,
        active_effects: impl Iterator<Item = usize>,
    ) -> (bool, Vec<EffectTickChange>) {
        if !mod_api::__private::has_part_hook(mod_api::HookId::ShouldApplyEffectTickThisTick) {
            return (true, Vec::new());
        }
        let Some(effect) = index.and_then(mod_api::__private::effect_key_by_index) else {
            static MISSING_EFFECT: std::sync::Once = std::sync::Once::new();
            MISSING_EFFECT.call_once(|| {
                log::debug!("Skipping mod effect tick: missing registry key or declaring mod for index {index:?}");
            });
            return (true, Vec::new());
        };
        let mut keep = true;
        let mut changes = Vec::new();
        let keys = std::cell::OnceCell::new();
        let (keep_out, changes_out) = (&mut keep, &mut changes);
        mod_api::__private::dispatch_mob_effect_tick(
            &crate::game::server_side::ServerAtRef { g: self, lp },
            tick_count,
            effect,
            amplifier,
            |effect, amplifier| {
                let keys = keys.get_or_init(|| {
                    let mut keys = self.common.potions.tick_keys.borrow_mut();
                    keys.clear();
                    keys.extend(active_effects.filter_map(mod_api::__private::effect_key_by_index));
                    keys
                });
                mod_api::__private::ApplyEffectTickCall {
                    effect,
                    dimension: lp.common.lv.dim().id(),
                    entity,
                    amplifier,
                    holder,
                    health,
                    max_health,
                    food,
                    active_effects: keys,
                    changes: changes_out,
                    keep: keep_out,
                }
            },
        );
        (keep, changes)
    }
    /// `LivingEntity.onEffectAdded` and `onEffectUpdated`: only a server
    /// writes the modifiers, vanilla's or a content mod's declared ones; an
    /// attribute the player has no instance of takes none. The client
    /// receives them with its attributes. `index` is the effect's resolved
    /// registry index (`EffectInstance::registry_index`).
    pub(in crate::game) fn update_player_effect_attributes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        index: Option<usize>,
        amplifier: i32,
        refresh: bool,
    ) {
        if let Some(body) = lp.common.pl.player.as_mut() {
            body.write_effect_modifiers(index, Some(amplifier));
        }
        if refresh {
            self.refresh_effect_attributes(lp);
        }
    }

    /// `LivingEntity.onEffectsRemoved`: refresh even if there was no modifier
    /// to remove; other writes can still have attributes pending.
    pub(in crate::game) fn remove_player_effect_attributes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effects: &[Option<usize>],
    ) {
        if let Some(body) = lp.common.pl.player.as_mut() {
            for index in effects {
                body.write_effect_modifiers(*index, None);
            }
        }
        self.refresh_effect_attributes(lp);
    }

    pub(in crate::game::server_side) fn refresh_effect_attributes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if let Some(player) = lp.common.pl.player.as_mut() {
            let _ = player.refresh_attributes();
        }
        self.apply_player_waypoint_updates(lp);
    }
    /// `AbstractThrownPotion.onHit` and `ThrownExperienceBottle.onHit` for `p`, the body of `key` its turn holds, struck at `at`; the caller discards the body.
    pub(in crate::game) fn potion_impact(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        p: &Projectile,
        at: Vec3,
        hit: Hit,
    ) {
        let Some(base) = lp.common.lv.store.base(key) else {
            return;
        };
        let (id, motion) = (base.id.get(), base.velocity);
        let (age, thrower, guest) = (p.age, p.owner, p.guest);
        let stack = match &p.kind {
            ProjectileKind::Potion(stack, _) => (**stack).clone(),
            ProjectileKind::ExperienceBottle => ItemStack::new("minecraft:experience_bottle", 1),
            _ => return,
        };
        let block = match hit {
            Hit::Block { pos, face, .. } => Some((
                pos,
                Direction::approximate_nearest(Vec3::new(
                    f64::from(face[0]),
                    f64::from(face[1]),
                    f64::from(face[2]),
                )),
            )),
            _ => None,
        };
        let mob = match hit {
            Hit::Entity {
                who: Who::Player, ..
            } => lp.common.pl.player.as_ref().map(|pv| pv.position),
            Hit::Entity {
                who: Who::Mob(mob), ..
            } => mob_key_of(lp, mob)
                .and_then(|key| lp.common.lv.store.base(key))
                .map(EntityBase::position),
            _ => None,
        };
        let mut owner = self.potion_owner(lp, thrower);
        if owner.player {
            owner.guest = guest;
        }
        let silent = self.entity_silent(lp, id);
        self.splash(lp, &stack, at, mob, block, age, id, &owner, silent, motion);
        if &*stack.item != "minecraft:experience_bottle" {
            self.native_potion_splash(lp, &stack.item, at.components());
        }
    }
    /// `AreaEffectCloud.readAdditionalSaveData`: loaded clouds join the same
    /// simulation as lingering potions, with their own timing and potion data.
    /// The caller retains their original compound for command queries.
    pub fn load_potion_cloud(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: &Tag,
    ) -> Option<u32> {
        self.load_potion_cloud_with_uuid(lp, tag, sunrise_sim::entity_nbt::uuid(tag))
    }
    /// `load_potion_cloud` with the saved UUID the chunk or command named; `None` keeps the constructor's.
    pub fn load_potion_cloud_with_uuid(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: &Tag,
        uuid: Option<[i32; 4]>,
    ) -> Option<u32> {
        let (_, cloud) = potion_cloud_from_nbt(tag)?;
        let mut cold = ColdBase::new();
        crate::game::server_side::entity_io::capture_unknown_on_load(tag, CLOUD_KNOWN, &mut cold);
        self.spawn_cloud_body_with_cold(lp, cloud, cold, uuid)
            .map(|(id, _)| id)
    }
    /// `ServerLevel.addFreshEntity` of an `AreaEffectCloud`: its store row and its body under one key.
    pub(in crate::game) fn spawn_cloud_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        cloud: Breath,
    ) -> Option<(u32, EntityKey)> {
        self.spawn_cloud_body_with_cold(lp, cloud, ColdBase::new(), None)
    }
    /// `spawn_cloud_body` keeping the unknown saved keys and the saved UUID a loaded cloud carried.
    fn spawn_cloud_body_with_cold(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        cloud: Breath,
        cold: ColdBase,
        saved_uuid: Option<[i32; 4]>,
    ) -> Option<(u32, EntityKey)> {
        let id = self.take_entity_id();
        let made = sunrise_sim::save::insecure_uuid(&mut random_source::entity());
        let uuid = saved_uuid.unwrap_or(made);
        let at = Vec3::new(cloud.at[0], cloud.at[1], cloud.at[2]);
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id)?,
            mod_api::__private::entity_types::AREA_EFFECT_CLOUD,
            uuid,
            at,
            DEFAULT_MAX_AIR,
        );
        base.velocity = Vec3::new(cloud.motion[0], cloud.motion[1], cloud.motion[2]);
        base.fall_distance = cloud.fall_distance;
        base.fire_ticks = cloud.fire_ticks;
        crate::game::server_side::entity_io::set_constructed_no_physics(&mut base);
        let bounds = cloud_bounds(cloud.at, cloud.radius);
        let mut edit = self.edit_server_tx(lp);
        let key = edit.spawn(base, cold, bounds, true).ok()?;
        edit.commit()?;
        lp.common.lv.bodies.clouds.insert(key, cloud);
        self.sync_family_slots(lp, key);
        self.native_joins_flush(lp, false, 0);
        self.lan_add_joined(lp, key);
        Some((id, key))
    }
    pub fn apply_effect_action(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        action: EffectAction,
    ) {
        let action = match action {
            EffectAction::Heal(mut amount) => {
                if let Some(player) = lp.common.pl.player.as_ref() {
                    let mut cancel = false;
                    let reads = || crate::game::server_side::entity_server::hit_reads_of!(lp; self);
                    let healed = sunrise_sim::mobs::LivingLend::player(
                        player.entity_id,
                        &player.attributes,
                        &player.health.data,
                        player.health.ids,
                        &reads,
                    );
                    sunrise_sim::hunger::native_living_heal(
                        &self.common.loop_context,
                        healed,
                        &mut amount,
                        &mut cancel,
                    );
                    if cancel {
                        return;
                    }
                }
                EffectAction::Heal(amount)
            }
            action => action,
        };
        let rules = self.level_data.health_rules;
        // An instant effect can land in a lent attack (a cloud's or a splash
        // potion's indirectMagic): its attacker is the source's causing entity.
        let causing = lp.pl.combat.0.attack().attacker;
        let Some(p) = lp.common.pl.player.as_mut() else {
            lp.pl.combat.0.forget_noted(false);
            return;
        };
        match action {
            EffectAction::Heal(amount) => {
                let max = p.attribute("minecraft:max_health").unwrap_or(20.0) as f32;
                let h = p.health.health();
                if h > 0.0 {
                    let _ = p.set_health((h + amount).min(max), false);
                }
            }
            EffectAction::Hurt(source, amount) => {
                let mut canceled = false;
                if let Some(id) = self.common.health_resources.damage.id(source)
                    && let Ok(o) = p.hurt_caused_by(
                        crate::game::server_side::entity_server::damage_level_of!(lp;
                            self,
                            lp.pl.combat.0.attack(),
                            no_push,
                            None,
                            acting_equipment!(lp.common.pl)
                        ),
                        &self.common.health_resources,
                        rules,
                        id,
                        amount,
                        None,
                        false,
                        causing,
                        false,
                    )
                {
                    canceled = o.canceled;
                }

                lp.pl.combat.0.forget_noted(canceled);
                self.finish_guest_damage(lp);
            }
            EffectAction::Poison => {
                if p.health.health() > 1.0
                    && let Some(id) = self.common.health_resources.damage.id("minecraft:magic")
                {
                    let _ = p.hurt(
                        crate::game::server_side::entity_server::damage_level_of!(lp;
                            self,
                            lp.pl.combat.0.attack(),
                            no_push,
                            None,
                            acting_equipment!(lp.common.pl)
                        ),
                        &self.common.health_resources,
                        rules,
                        id,
                        1.0,
                    );
                    self.finish_guest_damage(lp);
                }
            }
            EffectAction::Exhaust(amount) => {
                p.cause_food_exhaustion(amount);
            }
            EffectAction::Eat(nutrition, saturation) => {
                let food = &mut p.health.food;
                food.food = (food.food + nutrition).clamp(0, 20);
                food.saturation = (food.saturation + nutrition as f32 * saturation * 2.0)
                    .clamp(0.0, food.food as f32);
            }
            EffectAction::Update(_, index, amplifier) => {
                self.update_player_effect_attributes(lp, index, amplifier, true)
            }
            EffectAction::Remove(_, index) => self.remove_player_effect_attributes(lp, &[index]),
        }
    }
    /// `HealOrHarmMobEffect.applyInstantaneousEffect` with a source (a
    /// potion or a cloud): indirectMagic, not plain magic, credited to the
    /// mob that threw it when there is one.
    pub(in crate::game::server_side) fn apply_indirect_effect_action(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        a: EffectAction,
        owner: &PotionOwner,
    ) {
        let a = match a {
            EffectAction::Hurt("minecraft:magic", amount) => {
                match (owner.attacker, &owner.name) {
                    (Some(id), Some(name)) => {
                        self.note_named_attacker(lp, "minecraft:indirect_magic", id, name.clone())
                    }
                    _ => {
                        let name = owner.name.clone().unwrap_or_else(|| {
                            Text::translate("entity.minecraft.splash_potion", &[])
                        });
                        self.note_direct_entity(lp, "minecraft:indirect_magic", name);
                    }
                }
                EffectAction::Hurt("minecraft:indirect_magic", amount)
            }
            a => a,
        };
        self.apply_effect_action(lp, a);
    }
    /// `Arrow.doPostHurtEffects` and `SpectralArrow.doPostHurtEffects`: the
    /// arrow's item gives its target Glowing (spectral) or its potion contents
    /// at the stack's duration scale (a tipped arrow's default is an eighth);
    /// a mob's arrow without such an item (a stray's) carries its own effect.
    /// Instant effects act at once: harming hurts and healing heals, the
    /// other way round for the undead.
    pub(in crate::game::server_side) fn arrow_post_hurt_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: &Projectile,
        projectile_id: u32,
        who: Who,
    ) {
        let mut effects: Vec<(&'static str, i32, i32)> = match (&p.kind, p.arrow.as_deref()) {
            // SpectralArrow.doPostHurtEffects: Glowing for the arrow's own
            // (saved) Duration.
            (ProjectileKind::SpectralArrow { .. }, Some(a)) => {
                vec![("glowing", a.spectral_duration, 0)]
            }
            (_, Some(a)) => {
                let s = &a.pickup_item;
                let scale = s.potion_duration_scale();
                brewing::contents_effects(s)
                    .into_iter()
                    .map(|(id, d, amp)| {
                        (id, sunrise_level::effects::scaled_duration(d, scale), amp)
                    })
                    .collect()
            }
            (_, None) => Vec::new(),
        };
        if effects.is_empty()
            && let ProjectileKind::Arrow {
                effect: Some((id, ticks)),
                ..
            } = p.kind
            && let Some(e) = brewing::effect(id)
        {
            effects.push((e.id, ticks, 0));
        }
        if effects.is_empty() {
            return;
        }
        // `Projectile.getEffectSource`: owner when present, otherwise the projectile itself.
        let effect_source = self
            .potion_owner_entity(lp, p.owner, None)
            .or_else(|| self.entity(lp, projectile_id));
        match who {
            Who::Player => {
                for (id, duration, amp) in effects {
                    if brewing::effect(id).is_some_and(|e| e.instant) {
                        if let Some(a) = sunrise_level::effects::instant(id, amp, 1.0) {
                            self.apply_effect_action(lp, a);
                        }
                    } else {
                        self.add_player_effect_from(
                            lp,
                            EffectInstance::new(id, duration, amp),
                            effect_source,
                        );
                    }
                }
            }
            Who::Mob(id) => {
                let Some(slot) = live_mob(lp, id)
                    .filter(|_| mob_alive(lp, id))
                    .map(|m| m.kind.flags.entity_tag_slot)
                else {
                    return;
                };
                let inverted = self.items().entity_type_tags.has_bit(
                    slot,
                    sunrise_items::items::EntityTypeTags::INVERTED_HEALING_AND_HARM,
                );
                for (effect, duration, amp) in effects {
                    // A mod's `onEffectAdded` may have changed the mobs.
                    let Some(key) = mob_key_of(lp, id) else {
                        return;
                    };
                    let hit_dim = lp.common.lv.dim();
                    let Some(mut base) = lp.common.lv.store.base(key).copied() else {
                        return;
                    };
                    let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                        return;
                    };
                    let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                        return;
                    };
                    match effect {
                        "instant_damage" | "instant_health" => {
                            // `LivingEntity.addEffect` refuses nothing here; the
                            // tick hurts with magic (6 << amp) or heals (4 << amp).
                            if (effect == "instant_damage") != inverted {
                                m.damage(
                                    &mut base,
                                    &mut synced,
                                    crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                                        self,
                                        lp.pl.combat.0.attack(),
                                        no_push,
                                        None
                                    ),
                                    (6 << amp.min(30)) as f32,
                                    Damage::of(DamageKind::Magic),
                                );
                                self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                                self.finish_mob_damage_at(lp, key);
                            } else {
                                m.heal(
                                    &base,
                                    &mut synced,
                                    &self.common.loop_context,
                                    &|| {
                                        crate::game::server_side::entity_server::hit_reads_of!(lp; self)
                                    },
                                    (4 << amp.min(30)) as f32,
                                );
                                self.write_back_mob(lp, key, Some(&synced));
                            }
                        }
                        _ => {
                            self.add_mob_effect(
                                lp,
                                id,
                                EffectInstance::new(effect, duration, amp),
                                effect_source,
                            );
                        }
                    }
                }
            }
        }
    }
    /// The dragon's breath (`AreaEffectCloud` with instant damage at
    /// `amplifier`) on a mob: what a cloud puts on it, `indirectMagic(cloud,
    /// dragon)` with no owner to credit (the dragon is not a mob here).
    pub(in crate::game) fn breath_affect_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: u32,
        amplifier: i32,
        at: [f64; 3],
        cloud: Option<u32>,
    ) {
        let source = Text::translate("entity.minecraft.area_effect_cloud", &[]);
        let effect = [EffectInstance::new("instant_damage", 1, amplifier)];
        // DragonFireball.onHit and the flame phase: `setPotionDurationScale(0.25)`.
        self.cloud_affect(
            lp,
            Victim::Mob(mob),
            &effect,
            0.25,
            at,
            &source,
            (None, None),
            cloud,
        );
    }
    /// What a cloud puts on one entity: instant effects at half strength
    /// (`applyInstantaneousEffect` with 0.5), the others at the cloud's duration
    /// scale (`PotionContents.forEachEffect`).
    pub fn cloud_affect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        victim: Victim,
        effects: &[EffectInstance],
        duration_scale: f32,
        at: [f64; 3],
        source: &Text,
        owners: (Option<Who>, Option<u32>),
        cloud: Option<u32>,
    ) {
        self.cloud_affect_from(
            lp,
            victim,
            effects,
            duration_scale,
            at,
            source,
            owners,
            cloud,
            None,
        );
    }
    pub(in crate::game::server_side) fn cloud_affect_from(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        victim: Victim,
        effects: &[EffectInstance],
        duration_scale: f32,
        at: [f64; 3],
        source: &Text,
        (owner, guest): (Option<Who>, Option<u32>),
        cloud: Option<u32>,
        effect_source: Option<EntityRef>,
    ) {
        // `indirectMagic(cloud, owner)` names the cloud in the death message
        // (it gives no kill credit).
        let cloud_owner = PotionOwner {
            name: Some(source.clone()),
            ..Default::default()
        };
        // `MobEffectInstance.withScaledDuration` copies the details, not a
        // suppressed effect chain or client blend state.
        let scaled = |effect: &EffectInstance, id| EffectInstance {
            id,
            registry_index: effect.registry_index,
            duration: sunrise_level::effects::scaled_duration(effect.duration, duration_scale),
            amplifier: effect.amplifier,
            ambient: effect.ambient,
            visible: effect.visible,
            show_icon: effect.show_icon,
            hidden: None,
            client_blend: (false, false),
        };
        match victim {
            Victim::Player(who) => self.as_fight_player(lp, who, |g, lp| {
                let mut attack = g.potion_attack(
                    lp,
                    owner,
                    guest,
                    cloud.map(|id| (id, DirectEntity::Other, "minecraft:area_effect_cloud")),
                );
                attack.position = Some(at);
                for effect in effects {
                    let short = effect.id.strip_prefix("minecraft:").unwrap_or(effect.id);
                    let Some(def) = effect
                        .registry_index
                        .and_then(sunrise_game_data::potions::effect_by_index)
                    else {
                        continue;
                    };
                    if def.instant {
                        if let Some(a) =
                            sunrise_level::effects::instant(short, effect.amplifier, 0.5)
                        {
                            g.with_attack(lp, attack.clone(), |g, lp| {
                                g.apply_indirect_effect_action(lp, a, &cloud_owner)
                            });
                        }
                    } else {
                        // Player effects use the registry's short vanilla IDs.
                        g.add_player_effect_from(lp, scaled(effect, def.id), effect_source);
                    }
                }
            }),
            Victim::Mob(mob) => {
                let Some(slot) = mob_ref(lp, mob).map(|m| m.kind.flags.entity_tag_slot) else {
                    return;
                };
                // Undead invert healing and harming.
                let inverted = self.items().entity_type_tags.has_bit(
                    slot,
                    sunrise_items::items::EntityTypeTags::INVERTED_HEALING_AND_HARM,
                );
                for effect in effects {
                    // A mod's effect hooks may have changed the mobs.
                    let Some(key) = mob_key_of(lp, mob) else {
                        return;
                    };
                    let short = effect.id.strip_prefix("minecraft:").unwrap_or(effect.id);
                    match short {
                        "instant_damage" | "instant_health" => {
                            let amount = |base: i32| {
                                (0.5 * f64::from(base.wrapping_shl(effect.amplifier as u32)) + 0.5)
                                    as i32 as f32
                            };
                            if (short == "instant_damage") != inverted {
                                // HealOrHarmMobEffect.applyInstantaneousEffect: indirectMagic(cloud, owner).
                                let source = Damage::indirect_magic(
                                    "minecraft:area_effect_cloud",
                                    owner,
                                    at,
                                );
                                let attack = self.potion_attack(
                                    lp,
                                    owner,
                                    guest,
                                    cloud.map(|id| {
                                        (id, DirectEntity::Other, "minecraft:area_effect_cloud")
                                    }),
                                );
                                let plan =
                                    self.prepare_knockback_credit(lp, mob as i32, owner, &attack);
                                let Some(key) = mob_key_of(lp, mob) else {
                                    return;
                                };
                                let hit_dim = lp.common.lv.dim();
                                let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
                                let Some(mut base) = lp.common.lv.store.base(key).copied() else {
                                    return;
                                };
                                let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key)
                                else {
                                    return;
                                };
                                let Some(victim) = lp.common.lv.bodies.mobs.get_mut(key) else {
                                    return;
                                };
                                victim.damage_by(
                                    &mut base,
                                    &mut synced,
                                    crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                                        self,
                                        &attack,
                                        &mut credit,
                                        None
                                    ),
                                    amount(6),
                                    source,
                                    "minecraft:area_effect_cloud",
                                );
                                self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                                self.finish_mob_damage_at(lp, key);
                            } else {
                                let Some(base) = lp.common.lv.store.base(key).copied() else {
                                    return;
                                };
                                let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key)
                                else {
                                    return;
                                };
                                let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                                    return;
                                };
                                m.heal(
                                    &base,
                                    &mut synced,
                                    &self.common.loop_context,
                                    &|| {
                                        crate::game::server_side::entity_server::hit_reads_of!(lp; self)
                                    },
                                    amount(4),
                                );
                                self.write_back_mob(lp, key, Some(&synced));
                            }
                        }
                        _ => {
                            self.add_mob_effect(lp, mob, scaled(effect, effect.id), effect_source);
                        }
                    }
                }
            }
        }
    }
    /// `AreaEffectCloud.serverTick`: configured lifetime/radius changes and
    /// five-tick doses, with each victim's configured reapplication delay.
    /// False once the cloud is gone.
    /// `Entity.baseTick`'s fluid steps for a cloud: `updateFluidInteraction`
    /// (the box is `radius * 2` wide and 0.5 high) resets the fall distance
    /// in water and adds the currents to its motion, then lava halves it once
    /// `first_tick` has cleared (`Entity.isInLava` is false on the first tick).
    pub(in crate::game) fn cloud_fluid_step(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        c: &mut Breath,
    ) {
        let (r, [x, y, z]) = (f64::from(c.radius), c.at);
        let bounds = sunrise_core::geometry::Aabb::new(
            Vec3::new(x - r, y, z - r),
            Vec3::new(x + r, y + 0.5, z + r),
        );
        let mut motion = Vec3::new(c.motion[0], c.motion[1], c.motion[2]);
        // EntityDimensions.scalable: the eye at 0.85 of the height.
        let eye = y + f64::from(0.5_f32 * 0.85);
        let (water, lava, _) = sunrise_sim::entities::update_entity_fluids(
            bounds,
            Vec3::new(x, y, z),
            eye,
            &mut motion,
            &lp.common.lv.world,
            &self.common.res.motion().fluids,
            &self.common.loop_context,
        );
        c.motion = [motion.x, motion.y, motion.z];
        if water > 0.0 {
            c.fall_distance = 0.0;
        }
        if !c.first_tick && lava > 0.0 {
            c.fall_distance *= 0.5;
        }
        c.first_tick = false;
    }
    /// `LivingEntity.triggerOnDeathMobEffects` (`onMobRemoved` with the reason
    /// KILLED) for what Oozing, Weaving and Wind Charged do when their bearer
    /// dies. `bearer` is the dying mob's id, none when a player dies; `silent`
    /// whether that source is heard, and `random` the dying mob's own
    /// (`mob.getRandom()`; the world's for the player).
    pub(in crate::game) fn effects_on_death(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effects: &[&str],
        bounds: Aabb,
        silent: bool,
        bearer: Option<u32>,
        mut random: Option<&mut LegacyRandom>,
    ) {
        let player = bearer.is_none();
        let feet = bounds.bottom_center();
        if effects.contains(&"oozing") {
            // OozingMobEffect.numberOfSlimesToSpawn: two, fewer when the
            // slimes close by already fill the cramming limit.
            let limit = self
                .common
                .ui
                .rules
                .int_at(sunrise_game_data::gamerules::vanilla::MAX_ENTITY_CRAMMING);
            let mut count = 2;
            if limit >= 1 {
                let near = bounds.inflate(Vec3::new(2.0, 2.0, 2.0));
                let store = &lp.common.lv.store;
                let mut nearby = 0usize;
                store.visit(
                    near,
                    QueryRoute::Typed {
                        test: &FamilyTest(Family::Mob),
                        max: 0,
                    },
                    |hit| {
                        if let QueryHit::Occupant(ServerOccupant::Entity(key)) = hit
                            && let Some(m) = lp.common.lv.bodies.mobs.get(key)
                            && m.species() == sunrise_sim::mobs::Species::Slime
                            && store.base(key).is_some_and(|b| Some(b.id.get()) != bearer)
                        {
                            nearby += 1;
                        }
                        QueryControl::Continue
                    },
                );
                count = (limit - nearby.min(limit as usize) as i32).clamp(0, count);
            }
            for _ in 0..count {
                // spawnSlimeOffspring: a size 2 slime half a block up.
                if let Some(mob) = self.create_mob_reason(
                    lp,
                    "minecraft:slime",
                    [feet.x, feet.y + 0.5, feet.z],
                    false,
                    sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                    None,
                ) && let Some(joined) = self.insert_spawned_mob(lp, mob)
                    && let Some(key) = mob_key_of(lp, joined.id)
                {
                    self.with_mob_turn(lp, key, |t| {
                        sunrise_sim::mobs::cube::set_size(t.mob, t.synced, 2);
                    });
                    self.lan_add_joined(lp, key);
                }
            }
        }
        // `WeavingMobEffect.onMobRemoved`: `canEntityGrief` for the dying mob.
        if effects.contains(&"weaving") && (player || self.can_entity_grief(lp, bearer)) {
            self.spawn_cobwebs_around(
                lp,
                [
                    feet.x.floor() as i32,
                    feet.y.floor() as i32,
                    feet.z.floor() as i32,
                ],
                random.as_deref_mut(),
            );
        }
        if effects.contains(&"wind_charged") {
            // A burst centred at half the height, radius 3 to 5.
            let center = [feet.x, feet.y + bounds.size().y / 2.0, feet.z];
            let radius = 3.0 + death_float(random, lp) * 2.0;
            // WindChargedMobEffect: the bearer bursts, a living source.
            let bearer = if player {
                Some(self.own_entity_id(lp) as u32)
            } else {
                bearer
            };
            let cause = super::wind::BurstCause {
                source: bearer,
                owner: bearer,
            };
            let _ = self.wind_burst(
                lp,
                center,
                radius,
                1.0,
                super::wind::Source::wind_charged(player, silent).with_cause(cause),
            );
        }
    }
    /// `ItemUtils.createFilledResult`: replace one of the held stack.
    pub(in crate::game) fn fill_held(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        filled: ItemStack,
    ) {
        if lp.common.pl.creative {
            let _ = self.add_stack_to_inventory(lp, filled);
            return;
        }
        self.consume_held(lp);
        if self.common.held(&lp.common).is_none() {
            *self.common.held_mut(&mut lp.common) = Some(filled);
        } else if let Some(rest) = self.add_stack_to_inventory(lp, filled)
            && let Some(eye) = self.common.eye_position(&lp.common)
        {
            // `player.drop(stack, false)`.
            self.throw_from_eyes(lp, rest, eye, false, false);
        }
    }
    /// `PotionItem.finishUsingItem` (and `OminousBottleItem`'s) of `stack` in
    /// `slot`, the use complete: false for anything else.
    pub(in crate::game::server_side) fn finish_drinking(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: usize,
        stack: &ItemStack,
    ) -> bool {
        let ominous = &*stack.item == "minecraft:ominous_bottle";
        if &*stack.item != "minecraft:potion" && !ominous {
            return false;
        }
        let eye = self.common.eye_position(&lp.common).unwrap_or_default();
        lp.common.pl.using = None;
        self.send_use_item_complete(lp);
        let consumable = self.consumable(stack);
        if let Some(consumable) = &consumable {
            self.emit_consume(lp, consumable, stack, 16);
        }
        // Consumable.onConsume: the used statistic and the consume_item
        // trigger, with the stack as drunk (before it shrinks).
        self.award_stat(lp, "used", &stack.item, 1);
        self.trigger_item(lp, "minecraft:consume_item", stack);
        if ominous {
            self.drink_ominous_bottle(lp, stack);
        } else {
            // PotionContents.onConsume: the potion's and the custom effects,
            // at the stack's POTION_DURATION_SCALE.
            let (lasting, now) = PlayerEffects::contents_effects(
                &brewing::contents_effects(stack),
                stack.potion_duration_scale(),
            );
            for e in lasting {
                self.add_player_effect(lp, e);
            }
            for a in now {
                self.apply_effect_action(lp, a);
            }
        }
        if let Some(consumable) = &consumable {
            self.apply_drink_effects(lp, stack, consumable);
        }
        self.post_entity_event(lp, "minecraft:drink", sunrise_sim::mobs::Who::Player);
        if !lp.common.pl.creative && self.common.stack_in(&lp.common, slot) == Some(stack) {
            self.consume_player_slot(lp, slot, 1);
            if !ominous {
                let bottle = ItemStack::new("minecraft:glass_bottle", 1);
                if self.common.stack_in(&lp.common, slot).is_none() {
                    *self.common.stack_in_mut(&mut lp.common, slot) = Some(bottle);
                } else if let Some(rest) = self.add_stack_to_inventory(lp, bottle) {
                    self.spawn_item(lp, rest, eye, [0.0, 0.1, 0.0], 40);
                }
            }
        }
        true
    }
    /// Resolve a potion or projectile owner into an `EntityRef` when live.
    pub(in crate::game::server_side) fn potion_owner_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> Option<EntityRef> {
        let id = match owner? {
            Who::Mob(id) => id,
            Who::Player => match guest {
                Some(conn) => self.server.lan.as_ref()?.hub.guest(conn)?.entity_id as u32,
                None => self.own_entity_id(lp) as u32,
            },
        };
        self.entity(lp, id)
    }
    /// The attack of a potion's or cloud's hit: its thrower and what they hold, for
    /// `living_knockback`, and the cloud or potion as the direct entity
    /// (`DamageSources.indirectMagic`), separately from the causing owner.
    pub(in crate::game::server_side) fn potion_attack(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        owner: Option<Who>,
        guest: Option<u32>,
        direct: Option<(u32, DirectEntity, &str)>,
    ) -> Attack {
        let mut attack = match owner {
            Some(Who::Mob(id)) => self.attack_of(lp, id as i32),
            Some(Who::Player) => self.attack_of(
                lp,
                self.player_entity_id_by_connection(lp, guest)
                    .unwrap_or_default(),
            ),
            None => Attack::default(),
        };
        if let Some((id, kind, entity_type)) = direct {
            attack.direct = Some(id as i32);
            attack.direct_kind = Some(kind);
            attack.direct_type = Some(entity_type.to_owned());
        }
        attack
    }
    /// `Projectile.getOwner` of a thrown potion, as [`splash`](Self::splash)
    /// names it: a player's, a mob's (a witch keeps the kill credit), or
    /// nobody's (a dispenser's, a summoned potion's).
    pub fn potion_owner(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        owner: Option<Who>,
    ) -> PotionOwner {
        match owner {
            Some(Who::Player) => PotionOwner {
                name: Some(self.player_display_text(lp)),
                attacker: None,
                player: true,
                guest: self.server.players.actor_conn(),
            },
            Some(Who::Mob(id)) => PotionOwner {
                name: self.mob_display_name(lp, id),
                attacker: Some(id),
                player: false,
                guest: None,
            },
            None => PotionOwner::default(),
        }
    }
    /// Effects saved in level.dat (`Player.active_effects`).
    pub(in crate::game) fn restore_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.common.potions = PotionState::default();
        lp.common.pl.reset_potions();
        lp.pl.reset_potions();
        lp.common.pl.potion_effects = PlayerEffects::from_saved(&self.common.level.active_effects);
    }
    /// `WeavingMobEffect.spawnCobwebsRandomlyAround`: two or three cobwebs in
    /// free spaces with a solid floor, picked among 15 random blocks within one
    /// block of `pos`.
    pub(in crate::game::server_side) fn spawn_cobwebs_around(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        mut random: Option<&mut LegacyRandom>,
    ) {
        let wanted = 2 + death_int_bound(random.as_deref_mut(), lp, 2) as usize;
        let mut chosen: Vec<[i32; 3]> = Vec::new();
        for _ in 0..15 {
            let at = [
                pos[0] - 1 + death_int_bound(random.as_deref_mut(), lp, 3),
                pos[1] - 1 + death_int_bound(random.as_deref_mut(), lp, 3),
                pos[2] - 1 + death_int_bound(random.as_deref_mut(), lp, 3),
            ];
            let facts = self.common.res.facts();
            let here = facts.get(lp.common.lv.world.block(at[0], at[1], at[2]));
            let below = facts.get(lp.common.lv.world.block(at[0], at[1] - 1, at[2]));
            if !chosen.contains(&at)
                && here.replaceable
                && below.sturdy_full & (1 << Direction::Up as u8) != 0
            {
                chosen.push(at);
                if chosen.len() >= wanted {
                    break;
                }
            }
        }
        for at in chosen {
            if self
                .set_state_named(lp, at, "minecraft:cobweb", &[])
                .is_ok()
            {
                self.server_level_event_at(lp, 3018, at, 0);
            }
        }
    }
    /// `Creeper.spawnLingeringCloud`: an `AreaEffectCloud` of radius 2.5, wait time 10, duration 300,
    /// shrinking by `-radius / duration` a tick and by 0.5 for each entity it affects, applying
    /// the creeper's effects at 0.25 of their remaining duration.
    pub fn spawn_creeper_cloud(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        effects: Vec<EffectInstance>,
    ) {
        self.spawn_cloud_body(
            lp,
            Breath {
                attachment_lifetime: Default::default(),
                at,
                motion: [0.0; 3],
                fall_distance: 0.0,
                fire_ticks: 0,
                first_tick: true,
                radius: 2.5,
                age: 0,
                duration: 300,
                from_dragon: false,
                victims: Vec::new(),
                potion: Some(PotionCloud::new(
                    brewing::PotionContents {
                        custom_effects: effects,
                        ..Default::default()
                    },
                    CloudSettings::lingering(),
                    -2.5 / 300.0,
                )),
            },
        );
    }
    /// `AbstractThrownPotion.onHit` with `ThrownSplashPotion.onHitAsPotion`, or
    /// `ThrownLingeringPotion.onHitAsPotion` for a lingering potion, read from
    /// the stack's `potion_contents`; `mob` is where it hit a mob, `hit` the
    /// block and face it hit, `age` its age, `silent` its Silent flag, `motion` its motion as it hit.
    pub fn splash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        at: Vec3,
        mob: Option<Vec3>,
        hit: Option<([i32; 3], Direction)>,
        age: u32,
        potion_id: u32,
        owner: &PotionOwner,
        silent: bool,
        motion: Vec3,
    ) {
        let block = [at.x, at.y, at.z].map(|v| v.floor() as i32);
        if &*stack.item == "minecraft:experience_bottle" {
            // ThrownExperienceBottle.onHit: the water-coloured splash (level
            // event 2002, its sound 1053) and 3 to 11 experience.
            self.server_level_event_at(lp, 2002, block, 0xFF38_5DC6u32 as i32);
            if !silent {
                self.server_level_event_at(lp, 1053, block, 0);
            }
            let r = lp.common.lv.world.random.get_mut();
            let value = 3 + r.next_int_bound(5).unwrap_or(0) + r.next_int_bound(5).unwrap_or(0);
            // awardWithDirection: away from the face it hit, or back along
            // its own motion when it hit an entity (#11388).
            let roughly = match hit {
                Some((_, face)) => face.normal().map(f64::from),
                None => [-motion.x, -motion.y, -motion.z],
            };
            self.spawn_orbs_toward(lp, [at.x, at.y, at.z], roughly, value as u32);
            self.native_exp_bottle(lp, [at.x, at.y, at.z], value as u32);
            return;
        }
        // Projectile.onHit calls onHitBlock first, then the potion's
        // affectEntitiesAround; both read the stack's `potion_contents`.
        if let Some((cell, face)) = hit {
            // `AbstractThrownPotion.douseFire` passes `getOwner()` to the
            // campfire's `douse`, which is where the game event's source is.
            let who = if owner.player {
                Some(Who::Player)
            } else {
                owner.attacker.map(Who::Mob)
            };
            self.potion_hit_block(lp, stack, cell, face, who);
        }
        self.affect_entities_around(lp, stack, at, owner.player);
        let lingering = &*stack.item == "minecraft:lingering_potion";
        // AbstractThrownPotion.onHit: level event 2007 and sound 1054 for a
        // potion with instant effects, 2002 and 1053 otherwise.
        let potion = stack.potion().and_then(brewing::potion);
        let instant = potion.is_some_and(|d| {
            d.effects
                .iter()
                .any(|(id, ..)| brewing::effect(id).is_some_and(|e| e.instant))
        });
        // `PotionContents.getColor`: an explicit `custom_color` wins over the
        // amplifier-weighted mix of the potion's and the stack's custom effects.
        let contents = brewing::PotionContents::from_stack(stack);
        let color = contents.color();
        self.server_level_event_at(lp, if instant { 2007 } else { 2002 }, block, color as i32);
        if !silent {
            self.server_level_event_at(lp, if instant { 1054 } else { 1053 }, block, 0);
        }
        // `PotionContents.hasEffects`: the potion's effects and the stack's
        // custom ones; without either `onHitAsPotion` is not called at all.
        if contents.effects().next().is_none() {
            return;
        }
        if lingering {
            // The cloud sits at the mob it hit (its feet), else the impact;
            // radius 3, wait 10, 600 ticks, shrinking to nothing, with the
            // stack's `potion_contents` and `potion_duration_scale`.
            let at = mob.unwrap_or(at);
            let mut cloud = PotionCloud::new(
                contents,
                CloudSettings {
                    duration_scale: stack.potion_duration_scale(),
                    ..CloudSettings::lingering()
                },
                -3.0 / 600.0,
            );
            if let Some(source) = &owner.name {
                cloud.source = source.clone();
            }
            cloud.owner = owner.who();
            cloud.guest = owner.guest;
            self.spawn_cloud_body(
                lp,
                Breath {
                    attachment_lifetime: Default::default(),
                    at: [at.x, at.y, at.z],
                    motion: [0.0; 3],
                    fall_distance: 0.0,
                    fire_ticks: 0,
                    first_tick: true,
                    radius: 3.0,
                    age: 0,
                    duration: 600,
                    from_dragon: false,
                    victims: Vec::new(),
                    potion: Some(cloud),
                },
            );
            return;
        }
        let effects = contents
            .effects()
            .map(|e| {
                (
                    e.id.strip_prefix("minecraft:").unwrap_or(e.id),
                    e.duration,
                    e.amplifier,
                )
            })
            .collect::<Vec<_>>();
        let duration_scale = f64::from(stack.potion_duration_scale());
        // Every player in range (`ThrownSplashPotion.applySplash` over
        // `LivingEntity`s, the players among them).
        self.for_each_player(lp, |g, lp| {
            g.splash_on_player(lp, &effects, at, age, potion_id, owner, duration_scale)
        });
        // Mobs take the instant effects (undead invert healing and harming).
        let undead = &self.items().entity_type_tags;
        let effect_source = self.potion_owner_entity(lp, owner.who(), owner.guest);
        let mut hits = Vec::new();
        let reach = Aabb::new(
            Vec3::new(at.x - 0.125, at.y, at.z - 0.125),
            Vec3::new(at.x + 0.125, at.y + 0.25, at.z + 0.125),
        )
        .inflate(Vec3::new(4.0, 2.0, 4.0));
        let store = &lp.common.lv.store;
        store.visit(
            reach,
            QueryRoute::Typed {
                test: &FamilyTest(Family::Mob),
                max: 0,
            },
            |hit| {
                if let QueryHit::Occupant(ServerOccupant::Entity(key)) = hit
                    && let Some(m) = lp.common.lv.bodies.mobs.get(key)
                    && let Some(base) = store.base(key)
                    && mob_synced_ref(store, key).is_some_and(MobSyncedRef::alive)
                    && let Some(d2) = splash_distance_sqr(at, age, m.bounds(base))
                {
                    let inverted = undead.has_bit(
                        m.kind.flags.entity_tag_slot,
                        sunrise_items::items::EntityTypeTags::INVERTED_HEALING_AND_HARM,
                    );
                    hits.push((base.id.get(), 1.0 - d2.sqrt() / 4.0, inverted));
                }
                QueryControl::Continue
            },
        );
        for (mob_id, intensity, inverted) in hits {
            for (id, duration, amp) in &effects {
                let harm = match *id {
                    "instant_damage" => !inverted,
                    "instant_health" => inverted,
                    _ => {
                        // `Potion.applySplash`: timed effects last in
                        // proportion to how close the mob was.
                        let d = (intensity * f64::from(*duration) * duration_scale + 0.5) as i32;
                        if d > 20 {
                            self.add_mob_effect(
                                lp,
                                mob_id,
                                EffectInstance::new(id, d, *amp),
                                effect_source,
                            );
                        }
                        continue;
                    }
                };
                let Some(key) = mob_key_of(lp, mob_id) else {
                    break;
                };
                let alive =
                    mob_synced_ref(&lp.common.lv.store, key).is_some_and(MobSyncedRef::alive);
                let removed = lp.common.lv.store.base(key).is_none_or(|b| b.is_removed());
                let Some(m) = lp.common.lv.bodies.mobs.get_mut(key).filter(|_| !removed) else {
                    break;
                };
                if harm && m.species() == sunrise_sim::mobs::Species::Enderman {
                    // `Enderman.hurtServer` for a thrown potion: only water hurts
                    // (`hurtWithCleanWater`), then `repeatedlyTryToTeleport`, which
                    // the AI step runs and which does nothing while it rides.
                    if alive && !m.extra.passenger {
                        m.extra.counter2 = 64;
                    }
                } else if harm {
                    // HealOrHarmMobEffect.applyInstantaneousEffect: indirectMagic(potion, owner).
                    let harm = (intensity * f64::from(6 << amp) + 0.5) as i32 as f32;
                    let source = Damage::indirect_magic(
                        "minecraft:splash_potion",
                        owner.who(),
                        [at.x, at.y, at.z],
                    );
                    let mob = mob_id;
                    let mut attack = self.potion_attack(
                        lp,
                        owner.who(),
                        owner.guest,
                        (potion_id != 0).then_some((
                            potion_id,
                            DirectEntity::Projectile,
                            "minecraft:splash_potion",
                        )),
                    );
                    attack.projectile = lp.pl.combat.0.attack().projectile;
                    attack.projectile_kind = lp.pl.combat.0.attack().projectile_kind;
                    attack.projectile_type = lp.pl.combat.0.attack().projectile_type;
                    attack.enchantment_direct = lp.pl.combat.0.attack().enchantment_direct.clone();
                    let plan = self.prepare_knockback_credit(lp, mob as i32, owner.who(), &attack);
                    let hit_dim = lp.common.lv.dim();
                    let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
                    let Some(mut base) = lp.common.lv.store.base(key).copied() else {
                        break;
                    };
                    let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                        break;
                    };
                    let Some(victim) = lp.common.lv.bodies.mobs.get_mut(key) else {
                        break;
                    };
                    victim.damage_by(
                        &mut base,
                        &mut synced,
                        crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                            self,
                            &attack,
                            &mut credit,
                            None
                        ),
                        harm,
                        source,
                        "minecraft:splash_potion",
                    );
                    self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                    self.finish_mob_damage_at(lp, key);
                } else {
                    let Some(base) = lp.common.lv.store.base(key).copied() else {
                        break;
                    };
                    let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                        break;
                    };
                    m.heal(
                        &base,
                        &mut synced,
                        &self.common.loop_context,
                        &|| crate::game::server_side::entity_server::hit_reads_of!(lp; self),
                        (intensity * f64::from(4 << amp) + 0.5) as i32 as f32,
                    );
                    self.write_back_mob(lp, key, Some(&synced));
                }
            }
        }
    }
    /// A splash potion's effects on the player in place, by their distance,
    /// for the stack's `potion_duration_scale`.
    pub(in crate::game::server_side) fn splash_on_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        effects: &[(&'static str, i32, i32)],
        at: Vec3,
        age: u32,
        potion_id: u32,
        owner: &PotionOwner,
        duration_scale: f64,
    ) {
        if let Some(p) = lp.common.pl.player.as_ref() {
            let w = f64::from(p.dimensions.width) / 2.0;
            let bounds = Aabb::new(
                Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
                Vec3::new(
                    p.position.x + w,
                    p.position.y + f64::from(p.dimensions.height),
                    p.position.z + w,
                ),
            );
            if let Some(d2) = splash_distance_sqr(at, age, bounds) {
                let intensity = 1.0 - d2.sqrt() / 4.0;
                let mut attack = self.potion_attack(
                    lp,
                    owner.who(),
                    owner.guest,
                    (potion_id != 0).then_some((
                        potion_id,
                        DirectEntity::Projectile,
                        "minecraft:splash_potion",
                    )),
                );
                attack.position = Some([at.x, at.y, at.z]);
                for (id, duration, amp) in effects {
                    let instant = brewing::effect(id).is_some_and(|e| e.instant);
                    if instant {
                        if let Some(a) = sunrise_level::effects::instant(id, *amp, intensity) {
                            self.with_attack(lp, attack.clone(), |g, lp| {
                                g.apply_indirect_effect_action(lp, a, owner)
                            });
                        }
                    } else {
                        let d = (intensity * f64::from(*duration) * duration_scale + 0.5) as i32;
                        if d > 20
                            && let Some(e) = brewing::effect(id)
                        {
                            let effect_source =
                                self.potion_owner_entity(lp, owner.who(), owner.guest);
                            self.add_player_effect_from(
                                lp,
                                EffectInstance::new(e.id, d, *amp),
                                effect_source,
                            );
                        }
                    }
                }
            }
        }
    }
    /// Drinking a potion while right-click is held; true when handled.
    pub(in crate::game::server_side) fn tick_drinking(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: usize,
        ticks: u32,
        stack: &ItemStack,
    ) -> bool {
        let ominous = &*stack.item == "minecraft:ominous_bottle";
        if &*stack.item != "minecraft:potion" && !ominous {
            return false;
        }
        // the duration the use started with (32, as a mod's Start or Tick left it).
        let duration = lp.common.pl.use_duration;
        let remaining = duration.saturating_sub_unsigned(ticks);
        let ticks = ticks + 1;
        // ItemStack.onUseTick runs the consumable's own emission before the item's tick.
        if remaining > 0
            && let Some(consumable) = self.consumable(stack)
            && consumable.should_emit(remaining)
        {
            self.emit_consume(lp, &consumable, stack, 5);
        }
        // ItemStack.onUseTick: the item's own tick after the consumable's.
        if !self.item_on_use_tick(lp, stack, ticks - 1) {
            return true;
        }
        if i64::from(ticks) < i64::from(duration) {
            lp.common.pl.using = Some((slot, ticks));
            return true;
        }
        self.finish_drinking(lp, slot, stack);
        self.use_item_finished(lp, stack);
        true
    }
    /// `AreaEffectCloud.tick` after `baseTick` for lingering-potion clouds (`dragon::tick_cloud_body` dispatches here when `potion.is_some()`).
    pub fn tick_potion_cloud_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return Ok(());
        };
        let id = base.id.get();
        let Some(cloud) = lp.common.lv.bodies.clouds.get(key) else {
            return Ok(());
        };
        if cloud.potion.is_none() {
            return Ok(());
        }
        let Some(mut cloud) = lp.common.lv.bodies.clouds.remove(key) else {
            return Ok(());
        };
        self.cloud_fluid_step(lp, &mut cloud);
        // Entity.baseTick: `fireImmune()` clears the fire.
        cloud.fire_ticks = cloud.fire_ticks.min(0);
        if self.tick_potion_cloud(lp, key, &mut cloud) {
            lp.common.lv.bodies.clouds.insert(key, cloud);
            self.sync_cloud_slots(lp, key);
            return Ok(());
        }
        self.edit_server(lp).remove(key, RemovalReason::Discarded);
        crate::game::record_departure!(
            lp.common.lv.dim(),
            id,
            "minecraft:area_effect_cloud",
            Some("discarded")
        );
        self.forget_entity(lp, id);
        self.native_entity_left(lp, id);
        Ok(())
    }
    /// `AreaEffectCloud.serverTick`: lifetime and radius changes, then every five ticks a dose to what the live store query finds in its box; false once the cloud is gone.
    pub(in crate::game) fn tick_potion_cloud(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        c: &mut Breath,
    ) -> bool {
        c.age = c.age.wrapping_add(1);
        let Some(cloud_id) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return false;
        };
        let Some(potion) = c.potion.as_mut() else {
            return true;
        };
        if c.duration != -1 && c.age.wrapping_sub(potion.settings.wait_time) >= c.duration {
            return false;
        }
        if c.age < potion.settings.wait_time {
            return true;
        }
        if potion.radius_per_tick != 0.0 {
            c.radius += potion.radius_per_tick;
            if c.radius < 0.5 {
                return false;
            }
            c.radius = c.radius.clamp(0.0, 32.0);
        }
        if c.age % 5 != 0 {
            return true;
        }
        potion.victims.retain(|(_, until)| c.age < *until);
        let effects: Vec<_> = potion.contents.effects().collect();
        if effects.is_empty() {
            potion.victims.clear();
            return true;
        }
        let area = cloud_bounds(c.at, c.radius);
        let mut targets: Vec<CloudTarget> = self
            .fight_players(lp)
            .into_iter()
            .filter(|p| p.alive && !p.spectator && p.bounds.intersects(area))
            .map(|p| CloudTarget::Player(p.who, p.position.x, p.position.z))
            .collect();
        let mut occupants = Vec::new();
        lp.common
            .lv
            .store
            .visit(area, QueryRoute::Untyped { except: None }, |hit| {
                if let QueryHit::Occupant(occupant) = hit {
                    occupants.push(occupant);
                }
                QueryControl::Continue
            });
        for occupant in occupants {
            if let Some(target) = self.cloud_mob_target(lp, occupant) {
                targets.push(target);
            }
        }
        for target in targets {
            let (victim, x, z, applicable) = match target {
                CloudTarget::Player(who, x, z) => {
                    let victim = Victim::Player(who);
                    if potion.victims.iter().any(|(v, _)| *v == victim) {
                        continue;
                    }
                    // Check applicability before radius, victim recording, or cloud shrinking.
                    let ok = self.player_cloud_applicable(lp, who, &effects);
                    (victim, x, z, ok)
                }
                CloudTarget::Mob(mob_id, kind, x, z) => {
                    let victim = Victim::Mob(mob_id);
                    if potion.victims.iter().any(|(v, _)| *v == victim) {
                        continue;
                    }
                    if !mob_alive(lp, mob_id) {
                        continue;
                    }
                    let ok = effects.iter().any(|effect| {
                        let key = effect
                            .registry_index
                            .and_then(mod_api::__private::effect_key_by_index);
                        self.can_be_affected_resolved(
                            lp,
                            Some(mob_id as i32),
                            &kind,
                            effect.id,
                            key,
                        )
                    });
                    (victim, x, z, ok)
                }
            };
            if !applicable {
                continue;
            }
            let (dx, dz) = (x - c.at[0], z - c.at[2]);
            if dx * dx + dz * dz > f64::from(c.radius * c.radius) {
                continue;
            }
            potion.victims.push((
                victim,
                c.age.wrapping_add(potion.settings.reapplication_delay),
            ));
            let cloud_source = self
                .common
                .native_lifecycle
                .epoch()
                .zip(EntityId::new(cloud_id))
                .map(|(epoch, id)| EntityRef::new(epoch, id, Incarnation::ENTITY));
            self.cloud_affect_from(
                lp,
                victim,
                &effects,
                potion.settings.duration_scale,
                c.at,
                &potion.source,
                (potion.owner, potion.guest),
                Some(cloud_id),
                cloud_source,
            );
            if potion.settings.radius_on_use != 0.0 {
                c.radius += potion.settings.radius_on_use;
                if c.radius < 0.5 {
                    return false;
                }
                c.radius = c.radius.clamp(0.0, 32.0);
            }
            if potion.settings.duration_on_use != 0 && c.duration != -1 {
                c.duration = c.duration.wrapping_add(potion.settings.duration_on_use);
                if c.duration <= 0 {
                    return false;
                }
            }
        }
        true
    }
    /// Resolves one entity occupant hit from the live store query into a mob cloud target.
    fn cloud_mob_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        occupant: ServerOccupant,
    ) -> Option<CloudTarget> {
        let ServerOccupant::Entity(key) = occupant else {
            return None;
        };
        let (Some(m), Some(base)) = (
            lp.common.lv.bodies.mobs.get(key),
            lp.common.lv.store.base(key),
        ) else {
            return None;
        };
        let at = base.position();
        (mob_synced_ref(&lp.common.lv.store, key).is_some_and(MobSyncedRef::alive)
            && !base.is_removed())
        .then(|| CloudTarget::Mob(base.id.get(), m.kind.id.clone(), at.x, at.z))
    }
    /// Cloud-wide player applicability gate, swapping to a guest turn only when hooks listen.
    fn player_cloud_applicable(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        who: FightWho,
        effects: &[EffectInstance],
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::MobEffectApplicable) {
            let tags = &self.items().entity_type_tags;
            let slot = tags.slot("minecraft:player");
            return effects
                .iter()
                .any(|effect| mob_can_be_affected(tags, "minecraft:player", slot, effect.id));
        }
        let ask = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
            effects.iter().any(|effect| {
                let key = effect
                    .registry_index
                    .and_then(mod_api::__private::effect_key_by_index);
                game.can_be_affected_resolved(lp, None, "minecraft:player", effect.id, key)
            })
        };
        match who {
            FightWho::Host => ask(self, lp),
            FightWho::Guest(conn) => self.guest_hit_by(lp, conn, ask).unwrap_or(false),
        }
    }
    /// Right-click with a potion, splash/lingering potion or glass bottle.
    pub(in crate::game::server_side) fn use_potion_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) -> sunrise_game_data::Result<bool> {
        match &*stack.item {
            "minecraft:potion" | "minecraft:ominous_bottle" => {
                self.start_using_item(lp);
                Ok(true)
            }
            "minecraft:splash_potion"
            | "minecraft:lingering_potion"
            | "minecraft:experience_bottle" => {
                let Some(eye) = self.common.eye_position(&lp.common) else {
                    return Ok(true);
                };
                let pitch = 0.4 / (lp.common.lv.world.random.get_mut().next_float() * 0.4 + 0.8);
                let (sound, power) = match &*stack.item {
                    "minecraft:splash_potion" => ("minecraft:entity.splash_potion.throw", 0.5),
                    "minecraft:experience_bottle" => {
                        ("minecraft:entity.experience_bottle.throw", 0.7)
                    }
                    _ => ("minecraft:entity.lingering_potion.throw", 0.5),
                };
                self.server_play_sound(sound, eye, 0.5, pitch);
                // Projectile.shootFromRotation(xRot, yRot, -20, power, 1.0), with
                // what the thrower last moved (getKnownMovement).
                let known = self.known_player_movement(lp);
                let on_ground = lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .is_some_and(|p| p.ground.on_ground);
                let one = ItemStack {
                    count: 1,
                    ..stack.clone()
                };
                let mut shot =
                    thrown_projectile(one, Vec3::new(eye[0], eye[1] - 0.1, eye[2]), true);
                let mut own = sunrise_sim::save::Constructed::fresh();
                let mut velocity = Vec3::ZERO;
                shot.shoot_from_rotation(
                    &mut velocity,
                    &mut own.random,
                    lp.common.pl.pitch,
                    lp.common.pl.yaw,
                    -20.0,
                    power,
                    1.0,
                    known,
                    on_ground,
                );
                shot.guest = self.server.players.actor_conn();
                self.add_fresh_projectile(lp, shot, velocity, own);
                // ThrowablePotionItem.use / ExperienceBottleItem.use: awardStat(ITEM_USED).
                self.award_stat(lp, "used", &stack.item, 1);
                self.swing_arm(lp);
                self.consume_held(lp);
                Ok(true)
            }
            "minecraft:glass_bottle" => {
                // `BottleItem.use`: before the water check, it looks for a living
                // AreaEffectCloud owned by an EnderDragon within the player's box
                // grown by 2. If one is found, it shrinks the cloud's radius by 0.5,
                // plays item.bottle.fill_dragonbreath at the player, emits
                // GameEvent.FLUID_PICKUP, fires PLAYER_INTERACTED_WITH_ENTITY on the
                // cloud, and turns one bottle into dragon_breath.
                if let Some(player) = lp.common.pl.player.as_ref()
                    && let Some(cloud_at) =
                        collect_dragon_breath(player.bounds(), &mut lp.common.lv.bodies.clouds)
                {
                    let player_pos = [player.position.x, player.position.y, player.position.z];
                    self.server_play_sound(
                        "minecraft:item.bottle.fill_dragonbreath",
                        player_pos,
                        1.0,
                        1.0,
                    );
                    self.post_entity_event(lp, "minecraft:fluid_pickup", Who::Player);
                    let cloud = sunrise_sim::advancements::EntityView {
                        kind: "minecraft:area_effect_cloud".into(),
                        position: cloud_at,
                        ..Default::default()
                    };
                    self.trigger_item_entity(
                        lp,
                        "minecraft:player_interacted_with_entity",
                        stack,
                        &cloud,
                    );
                    // BottleItem.turnBottleIntoItem.
                    self.award_stat(lp, "used", &stack.item, 1);
                    self.fill_held(lp, ItemStack::new("minecraft:dragon_breath", 1));
                    return Ok(true);
                }
                let Some(hit) = self.pick_fluid(lp) else {
                    return Ok(false);
                };
                let state = lp.common.lv.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
                if self.common.res.facts().get(state).fluid != sunrise_items::blocks::Fluid::Water {
                    return Ok(false);
                }
                // The sound at the player, the game event at the water block.
                let Some(at) = lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .map(|p| [p.position.x, p.position.y, p.position.z])
                else {
                    return Ok(false);
                };
                self.server_play_sound("minecraft:item.bottle.fill", at, 1.0, 1.0);
                self.post_block_game_event(
                    lp,
                    "minecraft:fluid_pickup",
                    hit.pos,
                    Some(Who::Player),
                    None,
                );
                // BottleItem.turnBottleIntoItem.
                self.award_stat(lp, "used", &stack.item, 1);
                let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
                self.fill_held(lp, water);
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    /// `PotionItem.useOn`: a water bottle used on a block that turns to mud
    /// (`#convertible_to_mud`), not on its underside, is poured out and the
    /// block becomes mud.
    pub(in crate::game::server_side) fn use_water_bottle_on_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        face: [i32; 3],
        stack: &ItemStack,
    ) -> sunrise_game_data::Result<bool> {
        if &*stack.item != "minecraft:potion"
            || stack.potion() != Some("minecraft:water")
            || face == [0, -1, 0]
            || !self.named_block_in_tag("minecraft:convertible_to_mud", &self.block_name(lp, pos))
        {
            return Ok(false);
        }
        let centre = pos.map(|v| f64::from(v) + 0.5);
        self.server_play_sound("minecraft:entity.generic.splash", centre, 1.0, 1.0);
        self.fill_held(lp, ItemStack::new("minecraft:glass_bottle", 1));
        // PotionItem.useOn: five ServerLevel.sendParticles(SPLASH). The level
        // random places each one (count 1, no spread, speed 1).
        for _ in 0..5 {
            let r = lp.common.lv.world.random.get_mut();
            let at = [
                f64::from(pos[0]) + r.next_double(),
                f64::from(pos[1] + 1),
                f64::from(pos[2]) + r.next_double(),
            ];
            self.server_send_particles(
                sunrise_sim::lan::server_effects::ServerQueuedParticle {
                    dimension: lp.common.lv.dim().id(),
                    particle: sunrise_sim::lan::server_effects::ServerParticle::simple(
                        ParticleType::Splash,
                    ),
                    at,
                    spread: [0.0; 3],
                    speed: [1.0; 3],
                    count: 1,
                    randomization: 0,
                    except: None,
                },
                lp,
            );
        }
        self.server_play_sound("minecraft:item.bottle.empty", centre, 1.0, 1.0);
        self.post_block_game_event(lp, "minecraft:fluid_place", pos, None, None);
        if let Some(mud) = self
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:mud")
        {
            self.level_set(lp, pos, mud)?;
        }
        self.award_stat(lp, "used", &stack.item, 1);
        self.swing_arm(lp);
        Ok(true)
    }
}

/// Convert a player's `EffectInstance` to an `ActiveEffect` when its registry key is resolved.
fn try_active_effect(e: &EffectInstance) -> Option<ActiveEffect> {
    let key = e
        .registry_index
        .and_then(mod_api::__private::effect_key_by_index)?;
    Some(ActiveEffect::new(
        key,
        e.duration,
        e.amplifier,
        e.ambient,
        e.visible,
        e.show_icon,
    ))
}

/// Convert a mob's stored effect to an `ActiveEffect` when its registry key is resolved.
fn try_mob_effect(m: &Mob, e: &sunrise_sim::mobs::StoredEffect) -> Option<ActiveEffect> {
    let key = e
        .registry_index
        .and_then(mod_api::__private::effect_key_by_index)?;
    Some(ActiveEffect::new(
        key,
        e.duration,
        e.amplifier,
        m.extra.ambient_effects.contains(&e.id),
        !m.extra.hidden_effects.contains(&e.id),
        e.show_icon,
    ))
}

/// The live player's effect pass (`PlayerEffects::tick_on`), keeping
/// `self.common.potions.effects` resident on `ServerGame` without cloning
/// `EffectInstance`s and checking `MobEffectEvent.Expired` only when an effect
/// actually expires and a listener is subscribed.
impl EffectTickHost for crate::game::server_side::ServerAt<'_, '_> {
    fn effects(&self) -> &PlayerEffects {
        &self.lp.common.pl.potion_effects
    }
    fn effects_mut(&mut self) -> &mut PlayerEffects {
        &mut self.lp.common.pl.potion_effects
    }
    fn apply_action(&mut self, action: EffectAction) {
        self.g.apply_effect_action(&mut *self.lp, action);
    }
    fn tick_special(&mut self, e: TickingEffect, t: i32) -> OmenTick {
        match e.id {
            "bad_omen" => self.g.omen_tick(&mut *self.lp, e),
            "raid_omen" if t == 1 => self.g.omen_tick(&mut *self.lp, e),
            id if brewing::is_mod_effect(id) => {
                let Some((holder_id, health, max_health, food)) =
                    self.lp.common.pl.player.as_mut().map(|player| {
                        let max_health =
                            player.attribute("minecraft:max_health").unwrap_or(20.0) as f32;
                        let food = &player.health.food;
                        (
                            player.entity_id as u32,
                            player.health.health(),
                            max_health,
                            Some(PlayerFood::from(mod_api::__private::built::PlayerFood {
                                level: food.food,
                                saturation: food.saturation,
                                exhaustion: food.exhaustion,
                            })),
                        )
                    })
                else {
                    return OmenTick::Remove;
                };
                if let Some(holder) = self
                    .g
                    .server_mint_entity(&*self.lp, holder_id)
                    .map(LivingRef::new)
                {
                    let (keep, changes) = self.g.mod_effect_tick(
                        &*self.lp,
                        e.registry_index,
                        None,
                        t,
                        e.amplifier,
                        holder,
                        health,
                        max_health,
                        food,
                        self.lp
                            .common
                            .pl
                            .potion_effects
                            .list
                            .iter()
                            .filter_map(|effect| effect.registry_index),
                    );
                    let actions: Vec<EffectAction> = {
                        let registry = &self.g.common.health_resources.damage;
                        changes
                            .into_iter()
                            .filter_map(|change| match change {
                                EffectTickChange::Heal(amount) => Some(EffectAction::Heal(amount)),
                                // An unregistered damage type hurts nothing.
                                EffectTickChange::Hurt(source, amount) => {
                                    NamedDamage::registered(registry, &source)
                                        .map(|damage| EffectAction::Hurt(damage.name, amount))
                                }
                                EffectTickChange::AddExhaustion(amount) => {
                                    Some(EffectAction::Exhaust(amount))
                                }
                                EffectTickChange::Eat(nutrition, saturation) => {
                                    Some(EffectAction::Eat(nutrition, saturation))
                                }
                                _ => unreachable!("EffectTickChange: unhandled variant"),
                            })
                            .collect()
                    };
                    for action in actions {
                        self.g.apply_effect_action(&mut *self.lp, action);
                    }
                    if keep {
                        OmenTick::Continue
                    } else {
                        OmenTick::Remove
                    }
                } else {
                    OmenTick::Continue
                }
            }
            "absorption"
                if self
                    .lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .is_some_and(|p| p.health.absorption() <= 0.0) =>
            {
                OmenTick::Remove
            }
            _ => OmenTick::Continue,
        }
    }
    fn add_effect(&mut self, effect: EffectInstance) -> bool {
        let target_id = effect.id;
        let had = self.lp.common.pl.potion_effects.get(target_id).is_some();
        self.g.add_player_effect(&mut *self.lp, effect);
        !had && self.lp.common.pl.potion_effects.get(target_id).is_some()
    }
    fn on_promoted(&mut self, _: &'static str, registry_index: Option<usize>, amplifier: i32) {
        self.g
            .update_player_effect_attributes(&mut *self.lp, registry_index, amplifier, true);
    }
    fn on_removed(&mut self, _: &'static str, registry_index: Option<usize>) {
        self.g
            .remove_player_effect_attributes(&mut *self.lp, &[registry_index]);
    }
    fn keep_expired(&self, effect: TickingEffect) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::MobEffectExpired) {
            return false;
        }
        let Some(player) = self.g.effect_living_ref(&*self.lp, None) else {
            return false;
        };
        let index = effect.registry_index.expect("active effect registry index");
        let mut cancel = false;
        self.g.native_mob_effect_expired(
            &*self.lp,
            player,
            mod_api::__private::effect_key_by_index(index).expect("effects resolved at load"),
            effect.amplifier,
            &mut cancel,
        );
        cancel
    }
}

/// A mob's content mod effects tick in its own tick (`ai::tick_effects_hurting`).
impl sunrise_sim::mobs::ModEffectTicks for crate::game::server_side::ServerAtRef<'_, '_> {
    fn tick_mod_effect(
        &self,
        effect: usize,
        mob: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        tick_count: i32,
        amplifier: i32,
    ) -> ModEffectTick {
        let Some(epoch) = self.g.common.native_lifecycle.epoch() else {
            return ModEffectTick {
                keep: true,
                actions: Vec::new(),
            };
        };
        let id = base.id.get();
        let holder = LivingRef::new(EntityRef::new(epoch, base.id, mod_api::Incarnation::ENTITY));
        let (keep, changes) = self.g.mod_effect_tick(
            self.lp,
            Some(effect),
            Some(id as i32),
            tick_count,
            amplifier,
            holder,
            synced.health(),
            mob.attrs.max_health,
            None,
            mob.extra
                .effects
                .iter()
                .filter_map(|effect| effect.registry_index),
        );
        let registry = &self.g.common.health_resources.damage;
        let actions = changes
            .into_iter()
            .filter_map(|change| match change {
                EffectTickChange::Heal(amount) => Some(MobEffectAction::Heal(amount)),
                // An unregistered damage type hurts nothing.
                EffectTickChange::Hurt(source, amount) => {
                    crate::game::ServerGame::registered_damage_kind(registry, &source)
                        .map(|kind| MobEffectAction::Hurt(kind, amount))
                }
                // Mobs have no FoodData.
                _ => None,
            })
            .collect();
        ModEffectTick { keep, actions }
    }
    fn effect_expired(&self, mob: u32, effect: usize, amplifier: i32, cancel: &mut bool) {
        if let Some(living) = self.g.effect_living_ref(self.lp, Some(mob as i32))
            && let Some(effect) = mod_api::__private::effect_key_by_index(effect)
        {
            self.g
                .native_mob_effect_expired(self.lp, living, effect, amplifier, cancel);
        }
    }
}

/// `Projectile.getOwner` of a thrown potion: what its `indirectMagic` damage
/// is named after and who it counts against. Nothing for a dispenser's or a
/// summoned potion nobody owns, the potion itself then naming the death
/// message.
#[derive(Clone, Debug, Default)]
pub struct PotionOwner {
    /// The thrower's name, when it has one.
    pub name: Option<Text>,
    /// The mob that threw it (a witch): the hurt is its kill credit, as
    /// `indirectMagic(potion, owner)` gives it. A player's throw is the
    /// potion's own and only `name`s the message.
    pub attacker: Option<u32>,
    /// A player threw it: the water damage `indirectMagic` deals is theirs.
    pub player: bool,
    /// On a server, the guest (by connection) who threw it: whose kill the mobs it hurts are
    /// (`LivingEntity.lastHurtByPlayer`).
    pub guest: Option<u32>,
}

impl PotionOwner {
    /// The owner as a damage source's causing entity.
    pub(in crate::game) fn who(&self) -> Option<Who> {
        match self.attacker {
            Some(id) => Some(Who::Mob(id)),
            None => self.player.then_some(Who::Player),
        }
    }
}

/// A mob's effect ids carry the `minecraft:` namespace; a mod's has its own.
pub(in crate::game) fn mob_effect_id(id: &str) -> Option<&'static str> {
    brewing::effect(id).map(|e| brewing::namespaced(e.id))
}

/// `LivingEntity.canBeAffected` with the mob overrides (`WitherBoss` and
/// `WitherSkeleton` shrug off wither, `Spider` and `AbstractNautilus` poison,
/// `Parched` weakness): the immune-to-infested and immune-to-oozing tags
/// decide first, then the tag of mobs that ignore poison and regeneration.
/// `WitherBoss.addEffect` refusing everything is `Mob::add_effect`'s: a cloud
/// still takes the wither as a victim (`AreaEffectCloud` asks `canBeAffected`),
/// so its instant effects land and it shrinks.
pub(in crate::game) fn mob_can_be_affected(
    tags: &sunrise_items::items::EntityTypeTags,
    kind: &str,
    slot: Option<usize>,
    effect: &str,
) -> bool {
    use sunrise_items::items::EntityTypeTags;
    let effect = effect.trim_start_matches("minecraft:");
    let overridden = match kind.trim_start_matches("minecraft:") {
        "wither" | "wither_skeleton" => effect == "wither",
        "spider" | "cave_spider" | "nautilus" | "zombie_nautilus" => effect == "poison",
        "parched" => effect == "weakness",
        _ => false,
    };
    if overridden {
        return false;
    }
    let in_tag = |flag| tags.has_bit(slot, flag);
    if in_tag(EntityTypeTags::IMMUNE_TO_INFESTED) {
        effect != "infested"
    } else if in_tag(EntityTypeTags::IMMUNE_TO_OOZING) {
        effect != "oozing"
    } else {
        !in_tag(EntityTypeTags::IGNORES_POISON_AND_REGEN)
            || (effect != "regeneration" && effect != "poison")
    }
}

/// `ThrownSplashPotion.onHitAsPotion`: the squared distance from the potion's
/// box at the hit point to an entity's box grown by the hit margin
/// (`ProjectileUtil.computeMargin`), for entities that meet the potion's box
/// grown by (4, 2, 4); none when it is 16 or more.
pub(in crate::game) fn splash_distance_sqr(at: Vec3, age: u32, bounds: Aabb) -> Option<f64> {
    let potion = Aabb::new(
        Vec3::new(at.x - 0.125, at.y, at.z - 0.125),
        Vec3::new(at.x + 0.125, at.y + 0.25, at.z + 0.125),
    );
    if !potion.inflate(Vec3::new(4.0, 2.0, 4.0)).intersects(bounds) {
        return None;
    }
    let margin = ((f64::from(age) - 2.0) / 20.0).clamp(0.0, 0.3);
    let d2 = potion.distance_squared_to_box(bounds.inflate(Vec3::new(margin, margin, margin)));
    (d2 < 16.0).then_some(d2)
}

/// A splash potion, lingering potion or experience bottle about to fly (the
/// player's throws and dispensers both make one): `ThrownSplashPotion`,
/// `ThrownLingeringPotion` or `ThrownExperienceBottle`, which
/// `level.addFreshEntity` makes a level entity like a summoned one, so
/// selectors and `/data` find it (#13201).
pub fn thrown_projectile(stack: ItemStack, position: Vec3, by_player: bool) -> Projectile {
    let owner = by_player.then_some(Who::Player);
    match &*stack.item {
        "minecraft:experience_bottle" => {
            let mut proj = Projectile::new(ProjectileKind::ExperienceBottle, position, owner);
            proj.set_thrown_item(Some(stack));
            proj
        }
        item => {
            let lingering = item == "minecraft:lingering_potion";
            Projectile::new(
                ProjectileKind::Potion(Box::new(stack), lingering),
                position,
                owner,
            )
        }
    }
}

/// `AreaEffectCloud.readAdditionalSaveData`: load the cloud's simulation state and decode
/// its custom particle once. The entity id is the caller's (`load_potion_cloud`).
pub(in crate::game) fn potion_cloud_from_nbt(tag: &Tag) -> Option<(Vec3, Breath)> {
    use sunrise_sim::save::{float, number};
    let at = sunrise_sim::entity_nbt::position(tag)?;
    let motion = sunrise_sim::entity_nbt::loaded_motion(tag);
    let int = |key, default| number(tag.get(key)).map_or(default, |v| v as i32);
    let real = |key, default| float(tag.get(key)).map_or(default, |v| v as f32);
    let mut cloud = PotionCloud::new(
        tag.get("potion_contents")
            .map_or_else(Default::default, brewing::PotionContents::from_nbt),
        CloudSettings {
            wait_time: int("WaitTime", 20),
            reapplication_delay: int("ReapplicationDelay", 20),
            radius_on_use: real("RadiusOnUse", 0.0),
            duration_on_use: int("DurationOnUse", 0),
            duration_scale: real("potion_duration_scale", 1.0),
        },
        real("RadiusPerTick", 0.0),
    );
    cloud.custom_particle = tag.get("custom_particle").and_then(|tag| {
        let options = custom_particle_options(tag)?;
        let vanilla_tag = options.typed_particle.is_none().then(|| tag.clone());
        Some(CloudParticle {
            options,
            vanilla_tag,
        })
    });
    Some((
        at,
        Breath {
            attachment_lifetime: Default::default(),
            at: [at.x, at.y, at.z],
            motion: [motion.x, motion.y, motion.z],
            fall_distance: sunrise_sim::entity_nbt::ground_from_nbt(tag).1,
            fire_ticks: sunrise_sim::entity_nbt::fire_ticks_from_nbt(tag),
            first_tick: true,
            radius: real("Radius", 3.0).clamp(0.0, 32.0),
            age: int("Age", 0),
            duration: int("Duration", -1),
            from_dragon: false,
            victims: Vec::new(),
            potion: Some(cloud),
        },
    ))
}

/// `BottleItem.use`: find a living `AreaEffectCloud` owned by an `EnderDragon`
/// within the player's box grown by 2, and shrink its radius by 0.5. Gives
/// the cloud's position when one was found.
pub fn collect_dragon_breath(
    player_box: Aabb,
    clouds: &mut sunrise_sim::store::column::SlotColumn<Breath>,
) -> Option<[f64; 3]> {
    let search_box = player_box.inflate(Vec3::new(2.0, 2.0, 2.0));
    let (_, cloud) = clouds.iter_mut().find(|(_, c)| {
        c.from_dragon
            && c.potion.is_none()
            && !sunrise_gameplay_common::game::dragon_common::breath_expired(c.age, c.duration)
            && search_box.intersects(cloud_bounds(c.at, c.radius))
    })?;
    cloud.radius = (cloud.radius - 0.5).max(0.0);
    Some(cloud.at)
}

/// A cloud's box: `radius` either side, half a block high.
pub(in crate::game) fn cloud_bounds(at: [f64; 3], radius: f32) -> Aabb {
    let r = f64::from(radius);
    Aabb::new(
        Vec3::new(at[0] - r, at[1], at[2] - r),
        Vec3::new(at[0] + r, at[1] + 0.5, at[2] + r),
    )
}

/// A live occupant of a cloud's box a dose may reach.
enum CloudTarget {
    Player(FightWho, f64, f64),
    Mob(u32, String, f64, f64),
}

/// The live, non-removed mob of wire id `id`.
fn live_mob(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<&Mob> {
    let key = mob_key_of(lp, id)?;
    if lp.common.lv.store.base(key).is_none_or(|b| b.is_removed()) {
        return None;
    }
    lp.common.lv.bodies.mobs.get(key)
}

/// The mob of wire id `id`, removed or not.
fn mob_ref(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<&Mob> {
    lp.common.lv.bodies.mobs.get(mob_key_of(lp, id)?)
}

/// Whether the mob of wire id `id` is alive by its synced health.
fn mob_alive(lp: &crate::game::server_side::ServerTurn, id: u32) -> bool {
    mob_key_of(lp, id)
        .and_then(|key| mob_synced_ref(&lp.common.lv.store, key))
        .is_some_and(MobSyncedRef::alive)
}

/// `MobEffect.withSoundOnAdded`: the sound `onEffectAdded` plays when the
/// effect is new on an entity (`MobEffects`: the three omens).
pub(in crate::game) fn sound_on_added(effect: &str) -> Option<&'static str> {
    match effect.strip_prefix("minecraft:").unwrap_or(effect) {
        "bad_omen" => Some("minecraft:event.mob_effect.bad_omen"),
        "trial_omen" => Some("minecraft:event.mob_effect.trial_omen"),
        "raid_omen" => Some("minecraft:event.mob_effect.raid_omen"),
        _ => None,
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
