//! `Projectile.applyOnProjectileSpawned`: once a projectile is in the level,
//! the `minecraft:projectile_spawned` enchantment effects of the stack it was
//! made from, then of an arrow's weapon, run on it
//! (`EnchantmentHelper.onProjectileSpawned`). One path for every spawn site:
//! bows, crossbows, thrown items, dispensers, mobs and the mod host.
use super::enchant_effects::EntityEffectUse;
use serde_json::Value;
use sunrise_core::geometry::Vec3;
use sunrise_items::{enchant::EffectContext, items::ItemStack};
use sunrise_sim::{mobs::Who, projectiles::Projectile};
use sunrise_world::worldgen::value_provider::FloatProvider;

use super::projectile_spawned_validation::{requirements_supported, valid_ranges};

pub(in crate::game) const COMPONENT: &str = "minecraft:projectile_spawned";

/// An `EnchantmentEntityEffect` this path applies to a new projectile.
#[derive(Clone, Copy)]
pub(in crate::game) enum SpawnedEffect {
    AllOf,
    Ignite,
    Impulse,
    Sound,
    /// `ApplyMobEffect` and `ApplyExhaustion` act on a living entity or a
    /// player only: on a projectile they do nothing and draw nothing.
    Inert,
}

/// The effect `effect` names, None for one this path does not apply yet. A
/// bare type name is minecraft's own.
pub(in crate::game) fn spawned_effect(effect: &Value) -> Option<SpawnedEffect> {
    let kind = effect["type"].as_str()?;
    Some(match kind.strip_prefix("minecraft:").unwrap_or(kind) {
        "all_of" => SpawnedEffect::AllOf,
        "ignite" => SpawnedEffect::Ignite,
        "apply_impulse" => SpawnedEffect::Impulse,
        "play_sound" => SpawnedEffect::Sound,
        "apply_mob_effect" | "apply_exhaustion" => SpawnedEffect::Inert,
        _ => return None,
    })
}

/// Whether this path applies `effect`, with everything an `all_of` holds.
pub(in crate::game::server_side) fn applied(effect: &Value) -> bool {
    match spawned_effect(effect) {
        Some(SpawnedEffect::AllOf) => effect["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .all(applied),
        Some(_) => true,
        None => false,
    }
}

/// `PlaySoundEffect`'s sound for `level`: its list's entry at `level - 1`,
/// clamped to the list (`Mth.clamp`). An entry is a sound id or a
/// `{sound_id, range}` event.
pub(in crate::game) fn level_sound(effect: &Value, level: u32) -> Option<&str> {
    fn name(v: &Value) -> Option<&str> {
        v.as_str().or_else(|| v["sound_id"].as_str())
    }
    match &effect["sound"] {
        Value::Array(list) => {
            let last = list.len().checked_sub(1)?;
            let index = usize::try_from(level.saturating_sub(1)).unwrap_or(usize::MAX);
            name(&list[index.min(last)])
        }
        one => name(one),
    }
}

/// A `FloatProvider` field of an effect (a number or a provider object).
pub(in crate::game) fn float_provider(v: &Value) -> Option<FloatProvider> {
    FloatProvider::from_json(&v.to_string()).ok()
}

impl crate::game::ServerGame<'_> {
    /// `Projectile.spawnProjectile` once the shot is aimed: adds `projectile`
    /// to the level, then runs `applyOnProjectileSpawned` with `stack`, the
    /// item it was made from (the held or dispensed stack, an arrow's ammo).
    /// The projectile's id.
    pub fn spawn_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        projectile: Projectile,
        velocity: Vec3,
        own: sunrise_sim::save::Constructed,
        stack: &ItemStack,
    ) -> Option<u32> {
        let id = self.add_fresh_projectile(lp, projectile, velocity, own)?;
        self.apply_on_projectile_spawned(lp, id, stack);
        Some(id)
    }

    /// `Projectile.spawnProjectile` for a mob's shot: an arrow is made from its
    /// ammo, the mobs' other projectiles from fresh stacks with no
    /// enchantments. `Projectile.tick` posts on the first tick, through the
    /// shared arrow-state continuation for ordinary arrows and tridents.
    pub fn spawn_mob_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        projectile: Projectile,
        velocity: Vec3,
        own: sunrise_sim::save::Constructed,
    ) {
        let ammo = projectile.arrow.as_ref().map(|a| a.pickup_item.clone());
        let id = self.add_fresh_projectile(lp, projectile, velocity, own);
        if let (Some(id), Some(ammo)) = (id, ammo) {
            self.apply_on_projectile_spawned(lp, id, &ammo);
        }
    }

    /// `Projectile.applyOnProjectileSpawned` for the projectile `id`, already
    /// in the level: `stack`'s effects, then for an arrow those of the weapon
    /// it was fired from (its own copy, `AbstractArrow.getWeaponItem`) when
    /// that is another item than `stack`.
    pub(in crate::game::server_side) fn apply_on_projectile_spawned(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        stack: &ItemStack,
    ) {
        self.on_projectile_spawned(lp, id, stack);
        let weapon = self
            .spawned_projectile(lp, id)
            .and_then(|p| p.arrow.as_ref())
            .and_then(|a| a.fired_from_weapon.as_ref())
            .filter(|w| w.count > 0 && &*w.item != "minecraft:air" && w.item != stack.item)
            .cloned();
        if let Some(weapon) = weapon {
            self.on_projectile_spawned(lp, id, &weapon);
        }
    }

    /// Whether every `projectile_spawned` effect of `stack`'s enchantments is
    /// one this path applies, so a spawn from it loses none.
    pub(in crate::game::server_side) fn projectile_spawned_effects_applied(
        &self,
        stack: &ItemStack,
    ) -> bool {
        let table = &world_stations!(self).enchantments;
        stack.all_enchantments().iter().all(|(enchantment, _)| {
            table.get(enchantment).is_none_or(|def| {
                def.effects[COMPONENT]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .all(|(index, conditional)| {
                        requirements_supported(&conditional["requirements"])
                            && table
                                .entity_effect(enchantment, COMPONENT, index)
                                .map_or_else(
                                    || {
                                        valid_ranges(&conditional["effect"])
                                            && applied(&conditional["effect"])
                                    },
                                    |effect| {
                                        effect.all_builtins_match(|effect| {
                                            valid_ranges(effect) && applied(effect)
                                        })
                                    },
                                )
                    })
            })
        })
    }

    /// `EnchantmentHelper.onProjectileSpawned`: each enchantment of `stack`,
    /// in the stack's order, runs its effects on the projectile in their
    /// order (`Enchantment.onProjectileSpawned`). An effect's requirements are
    /// tested just before it would apply, against the projectile as `this`
    /// with the level's random (the loot context has no seed of its own); an
    /// effect draws from the projectile's own random.
    pub(in crate::game::server_side) fn on_projectile_spawned(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        stack: &ItemStack,
    ) {
        let table = server_world_stations!(self).enchantments.clone();
        for (enchantment, level) in stack.all_enchantments().iter() {
            let level = *level;
            let Some(entries) = table
                .get(enchantment)
                .and_then(|def| def.effects[COMPONENT].as_array())
            else {
                continue;
            };
            for (index, conditional) in entries.iter().enumerate() {
                let bound = table.entity_effect(enchantment, COMPONENT, index);
                let valid = bound.map_or_else(
                    || valid_ranges(&conditional["effect"]),
                    |node| node.all_builtins_match(valid_ranges),
                );
                // The live context cannot answer arbitrary entity predicates. Do not
                // run an unsupported predicate as if it matched, or evaluate invalid ranges.
                if !requirements_supported(&conditional["requirements"]) || !valid {
                    eprintln!(
                        "projectile_spawned refused enchantment {enchantment}: unsupported requirement context or invalid level-value range"
                    );
                    continue;
                }
                let Some(projectile) = self.spawned_projectile(lp, id) else {
                    return;
                };
                let kind = projectile.entity_type();
                let Some(position) = self
                    .projectile_key_by_id(lp, id)
                    .and_then(|key| lp.common.lv.store.base(key))
                    .map(|base| base.position().components())
                else {
                    return;
                };
                let holder = match projectile.owner {
                    Some(Who::Mob(id)) => Some(id),
                    Some(Who::Player) => self
                        .player_entity_id_by_connection(lp, projectile.guest)
                        .map(|id| id as u32),
                    None => None,
                };
                let clocks = self.common.ui.clocks.loot_values();
                let ctx = EffectContext {
                    this: Some(kind),
                    items: Some(server_world_items!(self)),
                    clocks: Some(&clocks),
                    ..Default::default()
                };
                if conditional.get("requirements").is_none_or(|r| {
                    match table.condition(r, level, &ctx, lp.common.lv.world.random.get_mut()) {
                        Ok(held) => held,
                        Err(error) => {
                            log::warn!("projectile enchantment condition refused: {error}");
                            false
                        }
                    }
                }) {
                    if let Some(bound) = bound {
                        let invocation = EntityEffectUse {
                            stack,
                            holder,
                            slot: None,
                            affected: id,
                            level,
                            position: Some(position),
                            attack: None,
                        };
                        self.apply_bound_entity_effect(
                            lp,
                            bound,
                            &invocation,
                            &mut |game, lp, effect| {
                                game.apply_spawned_effect(lp, id, effect, level)
                            },
                        );
                    } else {
                        self.apply_spawned_effect(lp, id, &conditional["effect"], level);
                    }
                }
            }
        }
    }

    pub(in crate::game::server_side) fn spawned_projectile<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<&'a Projectile> {
        let key = self.projectile_key_by_id(lp, id)?;
        lp.common.lv.bodies.projectiles.get(key)
    }

    /// `EnchantmentEntityEffect.apply` on the new projectile `id`, at its
    /// position.
    pub(in crate::game::server_side) fn apply_spawned_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        effect: &Value,
        level: u32,
    ) {
        let Some(kind) = spawned_effect(effect) else {
            return;
        };
        if let SpawnedEffect::AllOf = kind {
            for e in effect["effects"].as_array().into_iter().flatten() {
                self.apply_spawned_effect(lp, id, e, level);
            }
            return;
        }
        let Some(key) = self.projectile_key_by_id(lp, id) else {
            return;
        };
        let sound = match kind {
            SpawnedEffect::Ignite => {
                let duration = self.eval_enchant_level_value(&effect["duration"], level);
                if let Some(p) = lp.common.lv.bodies.projectiles.get_mut(key) {
                    p.ignite_for_seconds(duration);
                }
                None
            }
            // Entity.addDeltaMovement skips a non-finite impulse; the motion is synced either way.
            SpawnedEffect::Impulse => {
                let Some((yaw, pitch)) = lp
                    .common
                    .lv
                    .bodies
                    .projectiles
                    .get(key)
                    .map(|p| (p.yaw, p.pitch))
                else {
                    return;
                };
                let impulse = self.enchant_look_impulse(effect, level, yaw, pitch);
                if let Some(p) = lp.common.lv.bodies.projectiles.get_mut(key) {
                    p.request_sync(sunrise_sim::store::entity_store::SyncBits::NEEDS);
                }
                let mut edit = self.edit_server(lp);
                edit.request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
                if impulse.is_finite()
                    && let Some((mut actor, _)) = edit.turn_view(key)
                {
                    let velocity = actor.velocity_mut();
                    *velocity = velocity.add_vector(impulse);
                }
                None
            }
            // A new projectile is never silent: volume then pitch from its random, at its position.
            SpawnedEffect::Sound => 'sound: {
                let Some(sound) = level_sound(effect, level) else {
                    break 'sound None;
                };
                let (Some(volume), Some(pitch)) = (
                    float_provider(&effect["volume"]),
                    float_provider(&effect["pitch"]),
                ) else {
                    break 'sound None;
                };
                let store = &mut lp.common.lv.store;
                let Some(at) = store.base(key).map(|b| b.position().components()) else {
                    break 'sound None;
                };
                let Some(random) = store.random_mut(key) else {
                    break 'sound None;
                };
                let volume = volume.sample(random);
                let pitch = pitch.sample(random);
                Some((sound, at, volume, pitch))
            }
            SpawnedEffect::AllOf | SpawnedEffect::Inert => None,
        };
        if let Some((sound, at, volume, pitch)) = sound {
            self.server_play_sound_on(
                mod_api::SoundSource::Neutral as usize,
                sound,
                at,
                volume,
                pitch,
            );
        }
    }
}

#[cfg(test)]
pub(in crate::game) mod tests {
    use serde_json::json;

    /// `PlaySoundEffect.apply`: `Mth.clamp(level - 1, 0, size - 1)` picks the
    /// event, so levels past the list keep its last sound.
    #[test]
    fn a_sound_list_is_indexed_by_level_and_clamped() {
        let effect = json!({"sound": ["a:one", {"sound_id": "a:two", "range": 8.0}]});
        let picks: Vec<_> = (0..4)
            .map(|level| super::level_sound(&effect, level))
            .collect();
        assert_eq!(
            picks,
            [Some("a:one"), Some("a:one"), Some("a:two"), Some("a:two")]
        );
        assert_eq!(
            super::level_sound(&json!({"sound": "a:solo"}), 3),
            Some("a:solo")
        );
        assert_eq!(super::level_sound(&json!({"sound": []}), 1), None);
    }

    /// An `all_of` is applied only when everything in it is.
    #[test]
    fn all_of_is_applied_only_when_every_effect_is() {
        let ignite = json!({"type": "ignite", "duration": 1});
        let explode = json!({"type": "minecraft:explode", "radius": 1});
        assert!(super::applied(
            &json!({"type": "minecraft:all_of", "effects": [ignite]})
        ));
        assert!(!super::applied(
            &json!({"type": "minecraft:all_of", "effects": [ignite, explode]})
        ));
        assert!(!super::applied(&json!({"type": "mod:ignite"})));
    }
}
