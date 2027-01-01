//! Living entities for native server mods, through a `LivingRef`
//! (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387): the equipment
//! of mobs, players and armor stands, throwing a stack, and whether a mob
//! is tamed. Reads return `None`, writes false, for a stale handle or on a
//! client; the exception is the reads marked side `both` (`living`, `with_equipment`,
//! `with_hand_item`, `health`, `max_health`, `attribute_value`, `attribute_base`,
//! `visit_attributes` and `visit_attribute_modifiers`), which on a client answer for the
//! local player from the client's own copy; and `effect`/`visit_effects`. Visitor reads
//! refuse with a typed error rather than returning `None`.
use super::commands::{Target, body_by_id, body_by_id_mut, entity_key_of, items::Owner};
use super::living_attributes::AttributeWrite;
use super::native_living_flags::live_mob;
use super::native_mob_refs::{mob_body, mob_body_mut, mob_key, mob_row};
use crate::game::ServerGame;
use mod_api::Hand;
use mod_api::{
    AttributeModifier, AttributeOperation, Direction, EntityRef, EquipmentSlot, Identifier,
    LivingRef, ModifierLifetime,
};
use mod_api::{EntityId, Incarnation};
use std::sync::atomic::Ordering;
use sunrise_gameplay_common::game::native_equipment_read::hand_slot;
pub(in crate::game::server_side) use sunrise_gameplay_common::game::native_living_body::{
    mob_attribute_modifiers, visit_attribute_modifiers,
};
use sunrise_gameplay_common::game::{irrevocable_gate::SharedResources, transactions::LevelKey};
use sunrise_items::items::{EntityTypeTags, ItemStack};
use sunrise_sim::health::{Attack, DamageLevel, HitEffects, Hurting, Knock, NO_ATTACK};
use sunrise_sim::mobs::Who;
use sunrise_sim::mobs::{
    Mob, MobRead,
    finalize::{self, EquipmentRead},
};
use sunrise_world::attributes::Operation;

use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;

/// The mob of wire id `id` beside its base and stored synced slots, removed or not.
fn mob_read_of(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<MobRead<'_>> {
    sunrise_sim::mobs::mob_read(
        &lp.common.lv.bodies.mobs,
        &lp.common.lv.store,
        mob_key(lp, id)?,
    )
}

/// [`mob_read_of`] for a mob that is not removed.
fn live_mob_read(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<MobRead<'_>> {
    mob_read_of(lp, id).filter(|r| !r.base.is_removed())
}

/// A player's armour slots (`armor`, head first) by equipment slot.
pub(in crate::game::server_side) fn armor_index(slot: EquipmentSlot) -> Option<usize> {
    match slot {
        EquipmentSlot::Head => Some(0),
        EquipmentSlot::Chest => Some(1),
        EquipmentSlot::Legs => Some(2),
        EquipmentSlot::Feet => Some(3),
        _ => None,
    }
}

/// The distinct armor indexes of `slots` in call order, and how many there are.
fn armor_indexes(slots: &[EquipmentSlot]) -> ([usize; 4], usize) {
    let mut worn = [0; 4];
    let mut count = 0;
    for index in slots.iter().copied().filter_map(armor_index) {
        if !worn[..count].contains(&index) {
            worn[count] = index;
            count += 1;
        }
    }
    (worn, count)
}

/// A player's stack in `slot`, from its inventory, armour and off hand.
pub(in crate::game::server_side) fn player_slot<'a>(
    inventory: &'a [Option<ItemStack>],
    selected: usize,
    armor: &'a [Option<ItemStack>; 4],
    offhand: &'a Option<ItemStack>,
    equipment: &'a sunrise_items::equipment::Equipment,
    slot: EquipmentSlot,
) -> Option<&'a ItemStack> {
    match slot {
        EquipmentSlot::MainHand => inventory.get(selected)?.as_ref(),
        EquipmentSlot::OffHand => offhand.as_ref(),
        EquipmentSlot::Body | EquipmentSlot::Saddle => equipment.get(slot as usize),
        _ => armor[armor_index(slot)?].as_ref(),
    }
}

/// The `/item` slot name of an equipment slot.
pub fn slot_name(slot: EquipmentSlot) -> &'static str {
    match slot {
        EquipmentSlot::MainHand => "weapon.mainhand",
        EquipmentSlot::OffHand => "weapon.offhand",
        EquipmentSlot::Head => "armor.head",
        EquipmentSlot::Chest => "armor.chest",
        EquipmentSlot::Legs => "armor.legs",
        EquipmentSlot::Feet => "armor.feet",
        EquipmentSlot::Body => "armor.body",
        EquipmentSlot::Saddle => "saddle",
    }
}

pub(in crate::game::server_side) fn world_equipment_slot(
    slot: EquipmentSlot,
) -> sunrise_core::equipment_slot::EquipmentSlot {
    use sunrise_core::equipment_slot::EquipmentSlot as WorldSlot;
    match slot {
        EquipmentSlot::MainHand => WorldSlot::MainHand,
        EquipmentSlot::OffHand => WorldSlot::OffHand,
        EquipmentSlot::Head => WorldSlot::Head,
        EquipmentSlot::Chest => WorldSlot::Chest,
        EquipmentSlot::Legs => WorldSlot::Legs,
        EquipmentSlot::Feet => WorldSlot::Feet,
        EquipmentSlot::Body => WorldSlot::Body,
        EquipmentSlot::Saddle => WorldSlot::Saddle,
    }
}

/// `LivingEntity.isAlive`'s health test: above 0, so a NaN health loaded from
/// a save is not alive either.
pub(in crate::game::server_side) fn alive_at(health: f32) -> bool {
    health > 0.0
}

pub(in crate::game::server_side) fn equipment_stack(stack: Option<ItemStack>) -> Option<ItemStack> {
    stack.filter(|s| s.count > 0 && &*s.item != "minecraft:air")
}

/// What a wear did to a slot.
pub(in crate::game) enum Worn {
    /// The slot is gone, a hook rewrote it, or the target takes no wear: nothing was written.
    Skipped,
    /// The wear left the stack as it was.
    Unchanged,
    /// The worn stack is written; the stack that broke, if it did.
    Written(Option<ItemStack>),
}

/// How many writes a mob's hands and armour have taken; none for another target.
pub(in crate::game) fn equipment_writes(
    lp: &crate::game::server_side::ServerTurn,
    target: Target,
) -> Option<u64> {
    match target {
        Target::Mob(id) => mob_body(lp, id).map(Mob::equipment_writes),
        _ => None,
    }
}

impl ServerGame<'_> {
    /// What a living handle names now: a player, a mob, an armor stand or the dragon.
    pub(in crate::game) fn native_living_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<Target> {
        self.native_entity_target(lp, living.entity())
            .filter(|t| t.is_living())
    }
    /// A direct, non-damaging call to the short `LivingEntity.knockback` entry.
    pub(in crate::game) fn living_knockback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        strength: f64,
        [x, z]: [f64; 2],
    ) -> bool {
        if ![strength, x, z].into_iter().all(f64::is_finite) {
            return false;
        }
        let Some(target) = self.native_living_target(lp, living) else {
            return false;
        };
        const SOURCE: mod_api::HurtSource<'static> = mod_api::HurtSource {
            damage_type: "minecraft:generic",
            causing: 0,
            direct: 0,
            position: None,
            direct_type: None,
        };
        let knock = Knock { strength, x, z };
        let id = living.id();
        match target {
            Target::Player | Target::Guest(_) => self
                .player_knockback_from_mod(lp, living, target, knock, SOURCE)
                .is_some(),
            Target::Mob(_) => {
                let Some(key) = mob_key(lp, id.get()) else {
                    return false;
                };
                let Some(mut base) = lp.common.lv.store.base(key).copied() else {
                    return false;
                };
                let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                    return false;
                };
                let knocked = {
                    let plan = self.prepare_knockback_credit(lp, id.get() as i32, None, &NO_ATTACK);
                    self.journal_living(lp, key);
                    let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
                    crate::game::server_side::entity_server::damage_level_of!(lp;
                        self,
                        &NO_ATTACK,
                        &mut credit,
                        None => level
                    );
                    lp.common.lv.bodies.mobs.get_mut(key).map(|mob| {
                        mob.knockback(
                            &mut base,
                            &mut synced,
                            level,
                            strength,
                            x,
                            z,
                            &sunrise_sim::mobs::Damage::of(sunrise_sim::mobs::DamageKind::Generic),
                            0.0,
                        )
                    })
                };
                let Some(knocked) = knocked else {
                    return false;
                };
                self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                knocked
            }
            Target::Stand(id) => self.knock_back_armor_stand(lp, id, knock, SOURCE, &NO_ATTACK),
            Target::Dragon(dragon_id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, dragon_id) else {
                    return false;
                };
                let resistance = self.dragon_knockback_resistance(lp);
                let plan = self.prepare_knockback_credit(lp, id.get() as i32, None, &NO_ATTACK);
                self.journal_living(lp, key);
                let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
                crate::game::server_side::entity_server::damage_level_of!(lp;
                    self,
                    &NO_ATTACK,
                    &mut credit,
                    None => level
                );
                lp.common.lv.bodies.dragons.get_mut(key).is_some_and(|d| {
                    crate::game::server_side::dragon::knockback(d, level, knock, SOURCE, resistance)
                })
            }
            _ => false,
        }
    }

    /// Lend the victim's own body and level to the player path without switching turns or levels.
    pub(in crate::game::server_side) fn player_knockback_from_mod(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        target: Target,
        knock: Knock,
        source: mod_api::HurtSource<'_>,
    ) -> Option<()> {
        let id = living.id();
        // The hook's attacker falls back to the victim's `getLastHurtByMob`, resolved in any
        // level; the source stays unattributed and kill credit is planned on its own.
        let remembered = self
            .living_last_attacker(lp, living)
            .map(|attacker| self.last_attacker_attack(lp, attacker.id().get()));
        let attack = remembered.as_ref().unwrap_or(&NO_ATTACK);
        let key = entity_key_of(&lp.common.lv.store, id.get());
        if let Some(key) = key {
            self.journal_living(lp, key);
        }
        let key = key.unwrap_or_else(|| sunrise_sim::store::key::EntityKey::from_parts(0, 0));
        let hub = &self.server.lan.as_ref()?.hub;
        let player = match target {
            Target::Player => {
                hub.guest(self.server.players.actor_conn()?)?;
                lp.common.pl.player.as_ref()?
            }
            Target::Guest(conn) => self
                .server
                .players
                .get(hub.guest(conn)?.player)?
                .body_view()
                .body
                .motion()?,
            _ => return None,
        };
        let mut random = player.random.clone();
        let plan = self.prepare_knockback_credit(lp, id.get() as i32, None, attack);
        let level_dim = lp.common.lv.dim();
        let dimension = self
            .resident_target_dimension(lp, target)
            .unwrap_or(level_dim);
        let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
        let world = if dimension == level_dim {
            &mut lp.common.lv.world
        } else {
            &mut self.server.levels.0.home_mut(dimension)?.common.world
        };
        let mut level = DamageLevel::of(
            world,
            self.common.level_data.game_time,
            self.common.pack.assets.registry,
            Some(server_world_items!(self)),
            Some(&self.common.pack.block_registries),
            &self.common.damage_hooks,
            server_damage_tags!(self),
            &sunrise_sim::mobs::EmptyRides,
        )
        .with_clocks(self.common.ui.clocks.loot_values())
        .attacked_by(attack)
        .with_knockback_credit(&mut credit)
        .with_effects(HitEffects::new(
            &mut self.server.pending_native_sounds,
            Some(hub),
            dimension.id(),
            self.common.native_lifecycle.epoch(),
            None,
        ));
        let velocity =
            sunrise_gameplay_common::game::creatures::knockback::player_knockback_velocity(
                player,
                &mut random,
                &mut level,
                knock,
                source,
            );
        // The retries drew from the victim's own random, landed or not.
        self.write_player_random(lp, target, random);
        let velocity = velocity?;
        self.write_player_velocity(lp, target, |_| Some(velocity))
            .then_some(())
    }

    /// [`Self::attack_of`] for a remembered attacker, which may be a mob in another loaded
    /// level: its main-hand stack is read there.
    pub(in crate::game::server_side) fn last_attacker_attack(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        attacker: u32,
    ) -> Attack {
        let mut attack = self.attack_of(lp, attacker as i32);
        if let Some((_, mob)) = self.mob_in_other_level(lp, attacker)
            && !mod_api::__private::mods().is_empty()
        {
            attack.held[0] = mob.extra.main_hand_stack().cloned();
        }
        attack
    }

    pub(in crate::game::server_side) fn knock_back_armor_stand(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        mut knock: Knock,
        source: mod_api::HurtSource<'_>,
        attack: &Attack,
    ) -> bool {
        let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
            return false;
        };
        let (Some(stand), Some(base)) = (
            lp.common.lv.bodies.armor_stands.get(key),
            lp.common.lv.store.base(key),
        ) else {
            return false;
        };
        let (mut velocity, on_ground) = (base.velocity, stand.ground.on_ground);
        let resistance = stand
            .live
            .read(
                self.common.motion.attributes(),
                "minecraft:armor_stand",
                "minecraft:knockback_resistance",
                sunrise_world::attribute_map::ValueKind::Computed,
                Vec::new,
            )
            .unwrap_or(0.0);
        let plan = self.prepare_knockback_credit(lp, id as i32, None, attack);
        self.journal_living(lp, key);
        let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
        crate::game::server_side::entity_server::damage_level_of!(lp;
            self,
            attack,
            &mut credit,
            None => level
        );
        let pushed = Hurting::ArmorStand(id as i32, source);
        if level.knockback_canceled(pushed, &mut knock) {
            return false;
        }
        let Ok(random) = level.random() else {
            return false;
        };
        let applied = knock.apply(&mut velocity, resistance, on_ground, random);
        self.edit_actor(lp, key, |actor| actor.set_velocity(velocity));
        applied
    }

    /// Server arm for living handle resolution.
    pub(in crate::game) fn server_living_read_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<Target> {
        self.native_living_target(lp, living)
    }

    /// Server arm for whether a remembered hurt target is still alive (`native_surface`).
    pub(in crate::game) fn server_living_target_alive(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        self.last_hurt_target_alive(lp, id)
    }

    /// Server arm for how long `living` has been using its active item (`native_living_blocking`).
    pub(in crate::game) fn server_living_use_ticks(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<Option<u32>> {
        match self.server_living_read_target(lp, living)? {
            Target::Player => Some(lp.common.pl.using.map(|(_, ticks)| ticks)),
            Target::Guest(conn) => Some(
                self.server
                    .players
                    .by_conn(self.server.lan.as_ref()?, conn)?
                    .using()
                    .map(|(_, t)| t),
            ),
            Target::Mob(id) => {
                let mob = mob_body(lp, id)?;
                Some(
                    sunrise_sim::mobs::spear_use::is_using_item(mob)
                        .then(|| mob.extra.using_item.unsigned_abs() - 1),
                )
            }
            _ => None,
        }
    }

    /// Server arm for `LivingEntity.getUsedItemHand` (`native_living_blocking`).
    pub(in crate::game) fn server_living_used_item_hand(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<Hand> {
        self.living_used_item_hand(lp, living)
    }

    /// Server arm for `AttributeMap.getValue`.
    pub(in crate::game) fn server_living_attribute_value(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
        id: &str,
    ) -> Option<f64> {
        let target = self.native_living_read_target(lp, living)?;
        self.native_target_attribute(
            lp,
            target,
            id,
            sunrise_world::attribute_map::ValueKind::Computed,
        )
    }

    /// Adds an attribute modifier (`AttributeInstance.addTransientModifier`
    /// or `addPermanentModifier`). A permanent one is saved with the entity;
    /// a transient one lasts until it unloads. It goes where `/attribute`
    /// writes (`Game::write_attribute`), so gameplay and the entity's clients
    /// see it. False when the entity already has a modifier with that id on
    /// the attribute (vanilla throws), for an attribute the entity type does
    /// not have, a non-finite amount, the dragon (whose attributes nothing
    /// reads yet), a stale handle, or on a client.
    pub(in crate::game) fn living_add_attribute_modifier(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        attribute: &str,
        modifier: AttributeModifier,
        lifetime: ModifierLifetime,
    ) -> bool {
        self.native_living_add_modifier(lp, living, attribute, modifier, lifetime, false)
    }

    /// Adds an attribute modifier in place of the one with the same id, if
    /// any (`addOrUpdateTransientModifier`, `addOrReplacePermanentModifier`):
    /// the new one's lifetime wins. False as `add_attribute_modifier` is,
    /// except that a taken id is replaced.
    pub(in crate::game) fn living_replace_attribute_modifier(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        attribute: &str,
        modifier: AttributeModifier,
        lifetime: ModifierLifetime,
    ) -> bool {
        self.native_living_add_modifier(lp, living, attribute, modifier, lifetime, true)
    }

    /// Removes the modifier with id `id` from the attribute
    /// (`AttributeInstance.removeModifier`), whatever its lifetime. False when
    /// there was none, and in the cases `add_attribute_modifier` is.
    pub(in crate::game) fn living_remove_attribute_modifier(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        attribute: &str,
        id: &Identifier,
    ) -> bool {
        self.native_living_write(
            lp,
            living,
            attribute,
            AttributeWrite::Remove(id.to_string()),
        )
    }

    /// Sets the attribute's base value (`AttributeInstance.setBaseValue`);
    /// the value stays within the attribute's range. False for a non-finite
    /// base, and in the cases `add_attribute_modifier` is.
    pub fn living_set_attribute_base(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        attribute: &str,
        base: f64,
    ) -> bool {
        base.is_finite()
            && self.native_living_write(
                lp,
                living,
                attribute,
                AttributeWrite::Base(self.mod_base_in_range(attribute, base)),
            )
    }

    /// A mod's base clamped to the attribute's range, which `/attribute base set` and the entity's own code skip.
    pub(in crate::game::server_side) fn mod_base_in_range(
        &self,
        attribute: &str,
        base: f64,
    ) -> f64 {
        self.common
            .motion
            .attributes()
            .definition(attribute)
            .map_or(base, |d| d.sanitize(base))
    }

    pub(in crate::game::server_side) fn native_living_add_modifier(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        attribute: &str,
        modifier: AttributeModifier,
        lifetime: ModifierLifetime,
        replace: bool,
    ) -> bool {
        let operation = match modifier.operation {
            AttributeOperation::AddValue => Operation::AddValue,
            AttributeOperation::AddMultipliedBase => Operation::AddMultipliedBase,
            AttributeOperation::AddMultipliedTotal => Operation::AddMultipliedTotal,
            _ => unreachable!("AttributeOperation: unhandled variant"),
        };
        let permanent = match lifetime {
            ModifierLifetime::Transient => false,
            ModifierLifetime::Permanent => true,
            _ => unreachable!("ModifierLifetime: unhandled variant"),
        };
        if !modifier.amount.is_finite() {
            return false;
        }
        AttributeWrite::add(
            &modifier.id.to_string(),
            modifier.amount,
            operation,
            permanent,
            replace,
        )
        .is_some_and(|write| self.native_living_write(lp, living, attribute, write))
    }

    pub(in crate::game::server_side) fn native_living_write(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        name: &str,
        write: AttributeWrite,
    ) -> bool {
        self.native_living_target(lp, living)
            .and_then(|t| self.write_attribute(lp, t, name, write))
            .unwrap_or(false)
    }

    /// `Entity.canUsePortal`: the decision the game's own portal trip runs —
    /// a player's (alive, nobody's passenger, not asleep: the engine's own
    /// `player_can_use_portal`, the one gate the client's portal entry, the
    /// guest trip and this read answer), a mob's walk gate
    /// (`mob_can_use_portal`, #1275's read: not a boss that never travels,
    /// not a creaking bound to its heart, not asleep in its bed, riding
    /// nothing, carrying no one this side holds back). None for a stale
    /// handle, an armor stand or the dragon: the portal walk carries
    /// neither as its own traveller.
    pub(in crate::game) fn living_can_use_portal(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<bool> {
        match self.native_living_read_target(lp, living)? {
            // The engine's own gate, the one the client's portal entry runs
            // (`player_can_use_portal`, #943).
            Target::Player => {
                let riding = self.server_acting_vehicle_id(lp).is_some();
                Some(self.common.player_can_use_portal(&lp.common, riding))
            }
            Target::Guest(conn) => {
                let g = self.command_guest_read(lp, conn)?;
                let p = g.body.body.motion()?;
                Some(self.common.can_use_portal_of(
                    p,
                    self.server_player_vehicle_id(lp, g.row.player).is_some(),
                    g.mode.is_sleeping(),
                ))
            }
            Target::Mob(id) => {
                let m = live_mob_read(lp, id)?;
                Some(self.mob_portal_eligible(lp, m))
            }
            _ => None,
        }
    }

    /// `Mob.isWithinMeleeAttackRange`: the melee goal's own reach check — the
    /// mob's box inflated by sqrt(2.04) − 0.6 over the target's box, or an
    /// active item's attack range for a mob (a spear's reach) — whether this
    /// living entity's next melee strike reaches `target`. The check is a
    /// mob's; a player's attack reach is another rule (the interaction range
    /// attribute), so a player answers None.
    pub(in crate::game) fn living_in_melee_range(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
        target: EntityRef,
    ) -> Option<bool> {
        let Target::Mob(id) = self.native_living_read_target(lp, living)? else {
            return None;
        };
        let sunrise_sim::mobs::MobRead {
            mob: m,
            base,
            synced,
        } = live_mob_read(lp, id)?;
        let [min, max] = self.entity_bounding_box(lp, target)?;
        let bounds = sunrise_core::geometry::Aabb::new(
            sunrise_core::geometry::Vec3::new(min[0], min[1], min[2]),
            sunrise_core::geometry::Vec3::new(max[0], max[1], max[2]),
        );
        let mob_at = crate::game::server_side::ServerAtRef { g: self, lp };
        let w = mob_at.mob_world_base(&[]);
        Some(m.melee_reaches(base, synced, &w, bounds))
    }

    /// `LivingEntity.canFreeze`: the decision the freeze tick itself runs — a
    /// mob's (`ai::can_freeze`: not `#freeze_immune_entity_types`, no
    /// `#freeze_immune_wearables` worn), a player's (`PlayerMotion::can_freeze`:
    /// not a spectator, no immune armor). None for a stale handle, an armor
    /// stand or the dragon.
    pub(in crate::game) fn living_can_freeze(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<bool> {
        match self.native_living_read_target(lp, living)? {
            Target::Mob(id) => {
                let m = live_mob(lp, id)?;
                let mob_at = crate::game::server_side::ServerAtRef { g: self, lp };
                let w = mob_at.mob_world_base(&[]);
                Some(sunrise_sim::mobs::ai::can_freeze(m, &w))
            }
            t => Some(self.native_player_body(lp, t)?.can_freeze()),
        }
    }

    /// Membership in the live `#can_breathe_under_water` tag for a mob.
    /// The tag read only, not the whole drown decision. None for a stale handle,
    /// an armor stand or the dragon.
    pub(in crate::game) fn living_can_breathe_underwater(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<bool> {
        match self.native_living_read_target(lp, living)? {
            Target::Mob(id) => {
                let mob = live_mob(lp, id)?;
                Some(self.items().entity_type_tags.has_bit(
                    mob.kind.flags.entity_tag_slot,
                    EntityTypeTags::CAN_BREATHE_UNDER_WATER,
                ))
            }
            Target::Player | Target::Guest(_) => Some(false),
            _ => None,
        }
    }

    /// The bed a sleeper lies in, as its block faces
    /// (`LivingEntity.getBedOrientation` over `BedBlock.getBedOrientation`):
    /// the block at the sleeping position, its `facing` where that block is
    /// one of `#minecraft:beds`. None where the sleeper keeps no position,
    /// the block is not a bed, or the handle is stale.
    pub(in crate::game) fn living_bed_orientation(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<Direction> {
        let pos = self.living_sleeping_pos(lp, living)?;
        let mob_at = crate::game::server_side::ServerAtRef { g: self, lp };
        let w = mob_at.mob_world_base(&[]);
        let name = w.block_name(pos[0], pos[1], pos[2]);
        if !w.has_tag("minecraft:beds", name) {
            return None;
        }
        match w.prop(pos[0], pos[1], pos[2], "facing") {
            Some("north") => Some(Direction::North),
            Some("south") => Some(Direction::South),
            Some("west") => Some(Direction::West),
            Some("east") => Some(Direction::East),
            _ => None,
        }
    }

    /// Whether the entity is alive (`LivingEntity.isAlive`; Paper's
    /// `Entity#isDead` is its inverse). A dying mob, mid death
    /// animation, is not.
    pub(in crate::game) fn living_alive(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<bool> {
        self.living_health(lp, living).map(alive_at)
    }

    /// Sets the entity's health (`LivingEntity.setHealth`; Paper's
    /// `Damageable#setHealth`), cut to its maximum health. No heal or damage
    /// hook runs. False for a stale handle, a non-finite value, an armor stand
    /// or the dragon.
    pub(in crate::game) fn living_set_health(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        health: f32,
    ) -> bool {
        if !health.is_finite() {
            return false;
        }
        match self.native_living_target(lp, living) {
            Some(t @ (Target::Player | Target::Guest(_))) => self
                .for_player(lp, t, |g, lp| {
                    let max = lp
                        .common
                        .pl
                        .player
                        .as_mut()?
                        .attribute("minecraft:max_health")
                        .ok()? as f32;
                    let health = health.min(max);
                    let revived =
                        lp.common.pl.player.as_ref()?.health.health() <= 0.0 && health > 0.0;
                    g.journal_player_health(lp);
                    lp.common
                        .pl
                        .player
                        .as_mut()?
                        .set_health(health, false)
                        .ok()?;
                    if revived
                        && g.server.players.actor_conn().is_some()
                        && lp.pl.death.death_canceled
                    {
                        lp.pl.death.death_canceled = false;
                        lp.pl.death.death_time = 0;
                        lp.common.pl.player.as_mut()?.health.dead = false;
                    }
                    Some(())
                })
                .flatten()
                .is_some(),
            Some(Target::Mob(id)) => {
                self.journal_mob_health(lp, id);
                let Some(key) = live_mob_read(lp, id).and_then(|_| mob_key(lp, id)) else {
                    return false;
                };
                let revived = self.with_mob_turn(lp, key, |t| {
                    let max = t.mob.attrs.max_health;
                    let revived =
                        t.mob.death_canceled && t.synced.health() <= 0.0 && health.min(max) > 0.0;
                    t.synced.set_health(health.clamp(0.0, max));
                    if revived {
                        t.mob.death_canceled = false;
                        t.mob.death_time = 0;
                    }
                    revived
                });
                let Some(revived) = revived else {
                    return false;
                };
                self.edit_server(lp)
                    .request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
                if revived {
                    self.clear_living_died(lp, id);
                }
                true
            }
            _ => false,
        }
    }
    /// Heals the entity by `amount` (`LivingEntity.heal`), through the
    /// `living_heal` hook, which may change or cancel it. A dead or dying
    /// entity isn't healed, and health stops at the maximum. False for a stale
    /// handle, a non-finite amount, a zero-health entity, an armor stand or the dragon.
    pub(in crate::game) fn living_heal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        amount: f32,
    ) -> bool {
        if !amount.is_finite()
            || !self
                .living_health(lp, living)
                .is_some_and(|health| health > 0.0)
        {
            return false;
        }
        match self.native_living_target(lp, living) {
            Some(t @ (Target::Player | Target::Guest(_))) => self
                .for_player(lp, t, |g, lp| {
                    g.apply_effect_action(lp, sunrise_level::effects::EffectAction::Heal(amount));
                })
                .is_some(),
            Some(Target::Mob(id)) => {
                let Some(key) = live_mob_read(lp, id).and_then(|_| mob_key(lp, id)) else {
                    return false;
                };
                let Some(base) = lp.common.lv.store.base(key).copied() else {
                    return false;
                };
                let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                    return false;
                };
                let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    return false;
                };
                m.heal(
                    &base,
                    &mut synced,
                    &self.common.loop_context,
                    &|| crate::game::entity_server::hit_reads_of!(lp; self),
                    amount,
                );
                self.write_back_mob(lp, key, Some(&synced));
                self.edit_server(lp)
                    .request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
                true
            }
            _ => false,
        }
    }

    /// `LivingEntity.getKillCredit`: the remembered player takes precedence,
    /// even if the player cannot be resolved; otherwise the last hurting mob,
    /// in whichever loaded level it is now (`credited_entity`).
    pub(in crate::game) fn living_kill_credit(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<EntityRef> {
        let credit = match self.native_living_target(lp, living)? {
            Target::Player => lp.pl.combat.0.player_credit(self.level_data.game_time),
            Target::Guest(conn) => self
                .server
                .lan
                .as_ref()
                .and_then(|host| self.server.players.by_conn(host, conn))
                .and_then(|p| p.server.combat.0.record())
                .and_then(|combat| combat.player_credit(self.level_data.game_time)),
            Target::Mob(id) => self.living_credit(lp, id),
            _ => None,
        };
        if let Some(credit) = credit {
            let conn = self.resolve_player_credit(lp, credit)?;
            let id = self.player_entity_id_by_connection(lp, conn)?;
            return self.entity(
                lp,
                sunrise_gameplay_common::game::entity_ids::entity_id_bits(id),
            );
        }
        self.living_last_attacker(lp, living)
    }

    /// `LivingEntity.getLastHurtByMob`: the entity that last hurt this one,
    /// within a hundred ticks of the hurt (the window of
    /// `CombatTracker.getKiller`'s credit and a mob's hurt-by memory, as
    /// `armadillo.rs` reads it). None for a stale handle, a window that has
    /// passed, an attacker that is gone, an armor stand, the dragon or a
    /// client.
    pub(in crate::game) fn living_last_attacker(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<EntityRef> {
        match self.native_living_target(lp, living)? {
            Target::Player => lp
                .pl
                .combat
                .0
                .kill_credit(self.level_data.game_time)
                .and_then(|id| self.credited_entity(lp, id)),
            Target::Guest(conn) => self
                .server
                .players
                .by_conn(self.server.lan.as_ref()?, conn)?
                .server
                .combat
                .0
                .record()?
                .kill_credit(self.level_data.game_time)
                .and_then(|id| self.credited_entity(lp, id)),
            Target::Mob(id) => {
                let read = live_mob_read(lp, id)?;
                let who = read.mob.recent_hurt_by(read.base)?;
                let attacker = match who {
                    Who::Mob(attacker) => {
                        return self.credited_entity(lp, attacker);
                    }
                    // A player's hurt carries no id in `Who`: the hit's
                    // record names the player (`last_hurt_by_player`), the
                    // hub the guest's entity. The acting guest is resolved
                    // without the hub, which their turn takes out; the
                    // host's own record is suspended for that turn — the
                    // guest's body stands in as `player`, so the host's id
                    // is out of reach (the same None the other players'
                    // handles read while the hub is out).
                    Who::Player => {
                        let conn = self.resolve_player_credit(lp, self.living_credit(lp, id)?)?;
                        match conn {
                            None if self.server.players.actor_conn().is_some() => None,
                            None => Some(lp.common.pl.player.as_ref()?.entity_id as u32),
                            Some(conn) if self.server.players.actor_conn() == Some(conn) => {
                                Some(self.server.players.actor_entity()?)
                            }
                            Some(conn) => Some(
                                self.server
                                    .lan
                                    .iter()
                                    .flat_map(|h| h.hub.guests.iter())
                                    .find(|g| g.conn == conn)?
                                    .entity_id as u32,
                            ),
                        }
                    }
                }?;
                self.entity(lp, attacker)
            }
            _ => None,
        }
    }

    pub(in crate::game) fn living_last_hurt_mob(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<(EntityRef, i32)> {
        let (id, timestamp) = self.living_last_hurt_record(lp, living)?;
        let target = self.entity(lp, id)?;
        self.last_hurt_target_alive(lp, id)
            .then_some((target, timestamp))
    }

    /// The holder's `lastHurtMob` id and `lastHurtMobTimestamp`, its target unresolved.
    pub(in crate::game::server_side) fn living_last_hurt_record(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<(u32, i32)> {
        match self.native_living_target(lp, living)? {
            Target::Player => lp.common.pl.player.as_ref()?.health.last_hurt_mob,
            Target::Guest(conn) => {
                let guest = self.command_guest_read(lp, conn)?;
                match guest.body.body.motion() {
                    Some(body) => body.health.last_hurt_mob,
                    None => guest.body.carry.carried_last_hurt_mob,
                }
            }
            Target::Mob(id) => {
                let (_, occupant) = self.last_hurt_living_target(lp, id)?;
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(occupant.entity_key()?)?
                    .last_hurt_mob
            }
            Target::Stand(id) => {
                let (_, occupant) = self.last_hurt_living_target(lp, id)?;
                lp.common
                    .lv
                    .bodies
                    .armor_stands
                    .get(occupant.entity_key()?)?
                    .last_hurt_mob
            }
            Target::Dragon(id) => {
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.dragons, id)?.last_hurt_mob
            }
            _ => None,
        }
    }

    /// `EntityReference.getEntity` for a kill credit, which looks through
    /// every level (`getEntityInAnyDimension`): the entity `id` in the level
    /// in place, else [`Self::credited_elsewhere`].
    pub(in crate::game::server_side) fn credited_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityRef> {
        self.entity(lp, id)
            .or_else(|| self.credited_elsewhere(lp, id))
    }

    /// A credited mob that is not in the level in place under `id`: the same
    /// id in another loaded level (a vehicle keeps it), or the id the
    /// dimension changes since gave that same mob (`Levels::travelled`), in
    /// whichever loaded level it is now. Never another entity holding its UUID.
    pub(in crate::game::server_side) fn credited_elsewhere(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        let mut id = id;
        loop {
            if self.mob_in_other_level(lp, id).is_some() {
                return Some(EntityRef::new(
                    epoch,
                    EntityId::new(id)?,
                    Incarnation::ENTITY,
                ));
            }
            id = self.server.levels.0.travelled(id)?;
            if let Some(found) = self.entity(lp, id) {
                return Some(found);
            }
        }
    }

    /// Server arm for resolving one live equipment slot without copying.
    pub(in crate::game) fn server_living_equipment_stack<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        living: LivingRef,
        slot: EquipmentSlot,
    ) -> Option<EquipmentRead<'a>> {
        self.equipment_stack_for(lp, self.server_living_read_target(lp, living)?, slot)
    }

    /// Read one equipment slot of an already resolved target.
    pub(in crate::game) fn equipment_stack_for<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        target: Target,
        slot: EquipmentSlot,
    ) -> Option<EquipmentRead<'a>> {
        let body = match target {
            // A removed mob still lends what it wears.
            Target::Mob(id) => {
                let sunrise_sim::mobs::MobRead { mob, base, synced } = mob_read_of(lp, id)?;
                sunrise_sim::health::LivingBody::Mob(mob, base, synced)
            }
            target => self.native_living_body(lp, target)?,
        };
        super::native_living_body::body_equipment(body, slot)
    }

    /// Read the drop chance for one equipment slot of a mob in the active level.
    pub(in crate::game) fn living_equipment_drop_chance(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
        slot: EquipmentSlot,
    ) -> Option<f32> {
        if !self.common.is_logical_server() {
            return None;
        }
        let Target::Mob(id) = self.native_living_target(lp, living)? else {
            return None;
        };
        let mob = mob_body(lp, id)?;
        let slot = match slot {
            EquipmentSlot::MainHand => "mainhand",
            EquipmentSlot::OffHand => "offhand",
            EquipmentSlot::Feet => "feet",
            EquipmentSlot::Legs => "legs",
            EquipmentSlot::Chest => "chest",
            EquipmentSlot::Head => "head",
            EquipmentSlot::Body => "body",
            EquipmentSlot::Saddle => "saddle",
        };
        Some(sunrise_sim::mobs::drops::drop_chance(mob, slot))
    }

    /// Damage an equipped stack without an equip/unequip notification.
    pub fn living_hurt_and_break(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        slot: EquipmentSlot,
        amount: i32,
    ) -> Option<ItemStack> {
        let target = self.native_living_target(lp, living)?;
        if matches!(target, Target::Player | Target::Guest(_)) {
            return self
                .for_player(lp, target, |game, lp| {
                    game.damage_player_equipment(lp, slot, amount)
                })
                .flatten();
        }
        match self.worn_equipment(lp, living, target, slot, amount) {
            Worn::Written(broken) => broken,
            Worn::Unchanged | Worn::Skipped => None,
        }
    }

    /// The wear of a mob's, stand's or dragon's `slot`, and what became of it: the wear is not
    /// written when a hook it asked has written the slot meanwhile, whatever value it left.
    pub(in crate::game) fn worn_equipment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        target: Target,
        slot: EquipmentSlot,
        amount: i32,
    ) -> Worn {
        let Some(stack) = self
            .equipment_stack_for(lp, target, slot)
            .map(|stack| stack.project().into_owned())
        else {
            return Worn::Skipped;
        };
        let writes = equipment_writes(lp, target);
        let wearer = super::durability::Wearer::Living(living.id().get());
        let (updated, broken) = self.damage_stack_worn(lp, &stack, amount, wearer);
        if equipment_writes(lp, target) != writes {
            return Worn::Skipped;
        }
        if updated.as_ref() == Some(&stack) {
            return Worn::Unchanged;
        }
        if self
            .living_equipment_stack(lp, living, slot)
            .is_none_or(|now| now.project().as_ref() != &stack)
        {
            return Worn::Skipped;
        }
        match target {
            Target::Mob(id) => {
                let Some(mob) = mob_body_mut(lp, id) else {
                    return Worn::Skipped;
                };
                mob.set_equipment_stack(slot as usize, updated);
            }
            Target::Stand(id) => {
                let lv = &mut lp.common.lv;
                let Some(stand) = body_by_id_mut(&lv.store, &mut lv.bodies.armor_stands, id) else {
                    return Worn::Skipped;
                };
                stand.equipment.set(slot as usize, updated);
            }
            Target::Dragon(id) => {
                let lv = &mut lp.common.lv;
                let Some(dragon) = body_by_id_mut(&lv.store, &mut lv.bodies.dragons, id) else {
                    return Worn::Skipped;
                };
                dragon.equipment.set(slot as usize, updated);
            }
            _ => return Worn::Skipped,
        }
        if broken.is_some() {
            let event =
                sunrise_sim::mobs::item_break::equipment_break_event(world_equipment_slot(slot));
            // Non-player equipment writes above are unjournaled and take effect immediately; keep
            // the coupled break event on the same immediate side of the rollback boundary.
            self.broadcast_entity_event_immediate(lp, living.entity(), event as u8);
        }
        Worn::Written(broken)
    }

    /// The wear half of `getDamageAfterArmorAbsorb`: `doHurtEquipment` of `slots`,
    /// unless `damage_type` is in `#bypasses_armor`.
    pub fn living_hurt_armor(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        damage_type: &str,
        damage: f32,
        slots: &[EquipmentSlot],
    ) -> bool {
        // Wear is irrevocable and an `armor_hurt` listener must not nest another wear.
        if !self.common.is_logical_server()
            || !damage.is_finite()
            || self.server.armor_hurt_dispatching.load(Ordering::Acquire)
            || self.common.transactions.has_open_frames()
            || self
                .admit_irrevocable_strict(
                    lp,
                    Some(LevelKey::of(&lp.common.lv)),
                    SharedResources::NONE,
                )
                .is_err()
        {
            return false;
        }
        let damage_types = &self.common.health_resources.damage;
        let Some(type_id) = damage_types.id(damage_type) else {
            return false;
        };
        let bypasses = damage_types.in_tag(type_id, "minecraft:bypasses_armor");
        let source = sunrise_sim::health::HurtSource {
            damage_type,
            causing: 0,
            direct: 0,
            direct_type: None,
            position: None,
        };
        match self.native_living_target(lp, living) {
            Some(target @ (Target::Player | Target::Guest(_))) => self
                .for_player_in_own_level(lp, target, |game, lp| {
                    if !bypasses {
                        let (worn, count) = armor_indexes(slots);
                        game.hurt_equipment(lp, &source, damage, &worn[..count]);
                    }
                })
                .is_some(),
            Some(Target::Mob(id)) => {
                if !bypasses {
                    self.hurt_mob_equipment(lp, id, damage, &source, slots);
                }
                true
            }
            _ => false,
        }
    }

    pub fn damage_player_equipment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: EquipmentSlot,
        amount: i32,
    ) -> Option<ItemStack> {
        let stack = player_slot(
            &lp.common.pl.inventory,
            lp.common.pl.selected,
            &lp.common.pl.armor,
            &lp.common.pl.offhand,
            &lp.common.pl.equipment,
            slot,
        )?
        .clone();
        let (updated, broken) = self.damage_stack(lp, &stack, amount, true);
        if updated.as_ref() == Some(&stack) {
            return None;
        }
        let cell = match slot {
            EquipmentSlot::MainHand => &mut lp.common.pl.inventory[lp.common.pl.selected],
            EquipmentSlot::OffHand => &mut lp.common.pl.offhand,
            EquipmentSlot::Body | EquipmentSlot::Saddle => {
                if lp.common.pl.equipment.get(slot as usize) != Some(&stack) {
                    return None;
                }
                lp.common.pl.equipment.set(slot as usize, updated);
                if let Some(ref broken) = broken {
                    self.award_stat(lp, "broken", &broken.item, 1);
                    self.player_equipment_broke(lp, world_equipment_slot(slot), broken);
                    self.player_item_destroyed(lp, &stack, None);
                }
                return broken;
            }
            _ => &mut lp.common.pl.armor[armor_index(slot)?],
        };
        if cell.as_ref() != Some(&stack) {
            return None;
        }
        *cell = updated;
        if let Some(ref broken) = broken {
            self.award_stat(lp, "broken", &broken.item, 1);
            self.player_equipment_broke(lp, world_equipment_slot(slot), broken);
            let hand = match slot {
                EquipmentSlot::MainHand => Some(Hand::Main),
                EquipmentSlot::OffHand => Some(Hand::Off),
                _ => None,
            };
            self.player_item_destroyed(lp, &stack, hand);
            if armor_index(slot).is_some() {
                self.apply_equipment(lp);
            }
        }
        broken
    }

    /// The effects of `LivingEntity.onEquipItem` once the guards passed (server
    /// side, not a spectator, not the first tick, another item): the equip
    /// sound when there is one, and the `equip` (the stack is equippable) or
    /// `unequip` game event.
    pub(in crate::game) fn equip_item_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        sound: Option<String>,
        equips: bool,
        ctx: sunrise_level::sculk::Context,
    ) {
        if let Some(sound) = sound {
            self.server_play_sound(&sound, at, 1.0, 1.0);
        }
        self.post_game_event(
            lp,
            if equips {
                "minecraft:equip"
            } else {
                "minecraft:unequip"
            },
            at,
            ctx,
        );
    }

    /// Puts `stack` in hand `hand` (`LivingEntity.setItemInHand`): the main
    /// hand's slot or the off hand's, written as `set_equipment`
    /// writes them, with its equip events and sound. None, air or a zero count
    /// empties the hand. False means unsupported or stale.
    pub fn living_set_hand_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        hand: Hand,
        stack: Option<ItemStack>,
    ) -> bool {
        self.living_set_equipment(lp, living, hand_slot(hand), stack)
    }
    /// Puts `stack` in `slot` (`LivingEntity.setItemSlot`); None, air or a
    /// zero count empties it. Players, guests, mobs, armor stands and the
    /// dragon store all eight slots. An armor stand stores body and saddle
    /// too: `ArmorStand.canUseSlot` only stops interaction, and
    /// `LivingEntity.setItemSlot` keeps whatever it is given. False means
    /// unsupported or stale.
    /// This is a direct write: it takes effect and is final immediately, even
    /// inside `host.transaction`. A mob's write makes any equip/unequip event
    /// and equip sound immediately; a stand's or the dragon's makes neither. API 382.
    pub fn living_set_equipment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        slot: EquipmentSlot,
        stack: Option<ItemStack>,
    ) -> bool {
        self.write_living_equipment(lp, living, slot, stack, false)
    }
    /// The write `native_living_set_equipment` makes (#932): with `defer`,
    /// its equip sound and game event wait for the root commit of the open
    /// transaction — an abort stays quiet — while the equipment and the
    /// attribute map change at once, as later steps of the same transaction
    /// read them.
    pub(in crate::game::server_side) fn write_living_equipment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        slot: EquipmentSlot,
        stack: Option<ItemStack>,
        defer: bool,
    ) -> bool {
        // A client's copy changes only when the server says so.
        if !self.common.is_logical_server() {
            return false;
        }
        let Some(t) = self.native_living_target(lp, living) else {
            return false;
        };
        let stack = equipment_stack(stack);
        let equippable = stack.as_ref().and_then(|s| self.equippable_slot_sound(s));
        if let Target::Mob(id) = t {
            let Some(at) = mob_row(lp, id).map(|(_, base)| base.position()) else {
                return false;
            };
            let Some(silent) = mob_read_of(lp, id).map(|r| r.synced.silent()) else {
                return false;
            };
            let Some(mob) = mob_body_mut(lp, id) else {
                return false;
            };
            let changed = {
                let old = if (slot as usize) <= finalize::HEAD {
                    finalize::item_stack(mob, slot as usize).map(std::borrow::Cow::Owned)
                } else {
                    mob.extra
                        .slot_stack(slot as usize)
                        .map(std::borrow::Cow::Borrowed)
                };
                match (old.as_deref(), &stack) {
                    (None, None) => false,
                    (Some(a), Some(b)) => !a.same_item_same_components(b),
                    _ => true,
                }
            };
            if !mob.set_equipment_stack(slot as usize, stack) {
                return false;
            }
            if changed && !mob.first_tick {
                let sound = equippable.as_ref().and_then(|(equip_slot, sound)| {
                    (!silent && *equip_slot as usize == slot as usize)
                        .then(|| {
                            super::dispenser::equip_sound(mob, *equip_slot, Some(sound.clone()))
                        })
                        .flatten()
                });
                if defer {
                    self.after_commit(
                        lp,
                        sunrise_gameplay_common::game::transactions::After::Equip {
                            at: [at.x, at.y, at.z],
                            sound,
                            equips: equippable.is_some(),
                            who: id,
                        },
                    );
                } else {
                    let ctx = self.who_context(lp, Some(sunrise_sim::mobs::Who::Mob(id)), None);
                    self.equip_item_effects(
                        lp,
                        [at.x, at.y, at.z],
                        sound,
                        equippable.is_some(),
                        ctx,
                    );
                }
            }
            // The stack's attribute modifiers go on the live map at once, so
            // the next read — a hit's armor, a `LivingRef`'s — sees them (#941).
            let before = if defer {
                self.snapshot_mob_modifiers(lp, id)
            } else {
                None
            };
            self.collect_mob_equipment_attributes(lp, id, before);
            return true;
        }
        // `LivingEntity.onEquipItem` for the entities that keep no equip state
        // of their own: the stand and the dragon (not silent, never spectators).
        let equip_event_at = match t {
            Target::Stand(id) => {
                let lv = &lp.common.lv;
                entity_key_of(&lv.store, id).and_then(|key| {
                    let a = lv.bodies.armor_stands.get(key)?;
                    Some((
                        a.equipment.get(slot as usize),
                        lv.store.base(key)?.position(),
                        a.first_tick,
                    ))
                })
            }
            Target::Dragon(id) => body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.dragons, id)
                .map(|d| (d.equipment.get(slot as usize), d.position, d.first_tick())),
            _ => None,
        }
        .and_then(|(old, at, first_tick)| {
            let same = match (old, stack.as_ref()) {
                (None, None) => true,
                (Some(a), Some(b)) => a.same_item_same_components(b),
                _ => false,
            };
            (!first_tick && !same).then_some(at)
        });
        let written = match self
            .slots_named(lp, &Owner::Entity(t), slot_name(slot))
            .as_slice()
        {
            // This path owns onEquipItem below, including immediate writes.
            // The generic stand slot writer must not emit it a second time.
            [s] => self.slot_set_with_effects(lp, s, stack, false),
            _ => false,
        };
        if let (true, Some(at)) = (written, equip_event_at) {
            let sound = equippable.as_ref().and_then(|(equip_slot, sound)| {
                (*equip_slot as usize == slot as usize).then(|| sound.clone())
            });
            let (Target::Stand(id) | Target::Dragon(id)) = t else {
                unreachable!("only a stand or the dragon gets here")
            };
            if defer {
                self.after_commit(
                    lp,
                    sunrise_gameplay_common::game::transactions::After::Equip {
                        at: [at.x, at.y, at.z],
                        sound,
                        equips: equippable.is_some(),
                        who: id,
                    },
                );
            } else {
                let ctx_who = Some(sunrise_sim::mobs::Who::Mob(id));
                let ctx = self.who_context(lp, ctx_who, None);
                self.equip_item_effects(lp, [at.x, at.y, at.z], sound, equippable.is_some(), ctx);
            }
        }
        written
    }

    /// The slot and sound `stack`'s `equippable` component names
    /// (`Equippable.slot`, `equipSound`).
    pub(in crate::game::server_side) fn equippable_slot_sound(
        &self,
        stack: &ItemStack,
    ) -> Option<(super::dispenser::Slot, String)> {
        let name = sunrise_sim::item_sync::equippable_slot(stack, self.items())?;
        let equip_slot = super::dispenser::Slot::from_name(&name)?;
        let sound = match stack.data().and_then(|d| d.other("minecraft:equippable")) {
            Some(component) => match component.get("equip_sound") {
                Some(sunrise_core::nbt::Tag::String(sound)) => Some(sound.to_string_lossy()),
                _ => None,
            },
            None => self
                .items()
                .get(&stack.item)
                .and_then(|i| i.equip_sound.clone()),
        }
        .unwrap_or_else(|| "minecraft:item.armor.equip_generic".into());
        Some((equip_slot, sound))
    }

    /// Throws `stack`, which the mod holds, from the eyes (`LivingEntity.drop`,
    /// `ServerPlayer.drop`), never through a slot: along the view with a
    /// main-hand swing, or with `throw_randomly` scattered with none, as a
    /// death's drops. `include_thrower_name` sets the thrower, and a player's
    /// throw along the view then counts in its stats and fires `item_toss`.
    /// None for an empty stack, a stand or the dragon, a stale handle, or an
    /// item a mod kept out. API @API:living_refs@.
    pub fn living_drop(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        stack: ItemStack,
        throw_randomly: bool,
        include_thrower_name: bool,
    ) -> Option<EntityRef> {
        if self.entity_ids_exhausted() {
            return None;
        }
        let target = self.native_living_target(lp, living)?;
        let stack = equipment_stack(Some(stack))?;
        let mut item = None;
        match target {
            Target::Mob(id) => {
                if !throw_randomly {
                    self.living_swing(lp, living, Hand::Main, true);
                }
                item = self.native_mob_drop(lp, id, stack, throw_randomly, include_thrower_name);
            }
            Target::Player | Target::Guest(_) => {
                self.native_as_living_player(lp, target, |g, lp| {
                    item = g.native_player_drop(lp, stack, throw_randomly, include_thrower_name);
                });
            }
            _ => {}
        }
        Some(EntityRef::new(
            living.entity().epoch(),
            EntityId::new(item?)?,
            Incarnation::ENTITY,
        ))
    }
    /// `TamableAnimal.isTame`, `AbstractHorse.isTamed`: None for a kind that
    /// can't be tamed or a stale handle. API @API:living_refs@.
    pub fn living_is_tamed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<bool> {
        self.native_tamable(lp, living).map(|m| m.extra.tame)
    }
    /// The owner's UUID (`OwnableEntity.getOwnerReference`): None for a wild
    /// mob, a kind that can't be tamed, or a stale handle. API @API:living_refs@.
    pub fn living_owner(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<u128> {
        let owner = self.native_tamable(lp, living)?.extra.owner?;
        Some(sunrise_sim::lan::playerdata::ints_uuid(owner))
    }
    /// The living entity as a player, with its UUID: the player in place (a guest's while it
    /// acts) or a guest. Resolved through [`Self::player`], so it names the same player
    /// `host.player(uuid)` does, and only when that player is this entity. None for any other
    /// living entity, a fake player acting, a stale handle or on a client.
    pub(in crate::game) fn living_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<mod_api::PlayerRef> {
        if !self.common.is_logical_server() {
            return None;
        }
        let uuid = match self.native_living_target(lp, living)? {
            Target::Player => self.server.players.actor_uuid().or_else(|| {
                self.common
                    .level
                    .player_uuid
                    .map(sunrise_sim::lan::playerdata::ints_uuid)
            })?,
            Target::Guest(conn) => self.command_guest(conn)?.uuid,
            _ => return None,
        };
        self.player(lp, uuid).filter(|player| {
            player.epoch() == living.entity().epoch()
                && self
                    .player_body(lp, *player)
                    .is_some_and(|body| body.entity() == living.entity())
        })
    }
    /// The mob a handle names, when it is a `TamableAnimal` or an `AbstractHorse`.
    pub(in crate::game::server_side) fn native_tamable<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<&'a Mob> {
        let Target::Mob(id) = self.native_living_target(lp, living)? else {
            return None;
        };
        mob_body(lp, id).filter(|m| m.is_tamable())
    }
    /// Runs `f` as the player `target` names: the one acting now, or a guest
    /// in the level in place through `as_player` (`native_as_player`). False
    /// when it didn't run.
    pub(in crate::game::server_side) fn native_as_living_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) -> bool {
        let uuid = match target {
            Target::Guest(conn) => match self.command_guest(conn) {
                Some(g) if g.dimension == lp.common.lv.dim().id() => g.uuid,
                _ => return false,
            },
            _ => self.native_acting_id(lp),
        };
        self.native_as_player(lp, uuid, f)
    }
    /// The acting player's half of `living_drop`: the id of the item entity.
    pub fn native_player_drop(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: ItemStack,
        randomly: bool,
        thrown_from_hand: bool,
    ) -> Option<u32> {
        if randomly {
            let eye = self.common.eye_position(&lp.common)?;
            self.throw_from_eyes(lp, stack, eye, true, thrown_from_hand)
        } else if thrown_from_hand {
            self.player_drop(lp, stack)
        } else {
            self.drop_plain(lp, stack)
        }
    }
    /// A mob's half of `living_drop`: the id of the item entity.
    pub(in crate::game::server_side) fn native_mob_drop(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        stack: ItemStack,
        randomly: bool,
        thrown_from_hand: bool,
    ) -> Option<u32> {
        let key = mob_key(lp, id)?;
        let (m, base) = mob_row(lp, id)?;
        let (yaw, pitch, position, eye_y) = (base.yaw, base.pitch, base.position(), m.eye_y(base));
        let m = lp.common.lv.bodies.mobs.get_mut(key)?;
        let v = sunrise_sim::entities::drop_motion(&mut m.random, yaw, pitch, randomly);
        let at = [position.x, eye_y - f64::from(0.3f32), position.z];
        let thrower = thrown_from_hand.then(|| self.uuid_for(lp, id));
        self.spawn_item(lp, stack, at, v, 40);
        let item_key = self.just_spawned_item_key(lp)?;
        lp.common.lv.bodies.items.get_mut(item_key)?.thrower = thrower;
        Some(lp.common.lv.store.base(item_key)?.id.get())
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::server_side::native_living_refs::tests::ZOMBIE_NBT;

    use super::*;

    pub fn summon_mob(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        nbt: &str,
    ) -> u32 {
        match game
            .summon_with_nbt(lp, kind, [0.5, 70.0, 0.5], nbt)
            .unwrap()
            .unwrap()
        {
            Target::Mob(id) => id,
            other => panic!("{kind} summoned as {other:?}"),
        }
    }

    /// Force the Nether's spawn chunk loaded, back in the Overworld, so it stays parked beside it.
    pub fn force_load_the_nether(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        use std::sync::Arc;
        use sunrise_gameplay_common::game::Dim;
        use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
        use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;
        game.server
            .session
            .0
            .install_fixture_root(&lp.lv.save.0.root);
        game.set_root_dim(lp, Dim::Nether).unwrap();
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
            .unwrap();
        game.build_registries();
        assert!(game.as_console(lp, |game, lp| game.run_command(lp, "forceload add 0 0")));
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        fixture_resident_column(&mut lp.common.lv.world, (0, 0));
    }

    /// A pig hurt by a zombie of [`ZOMBIE_UUID`] in the Overworld, with the
    /// Nether's spawn chunk forced loaded so it stays parked beside it.
    pub fn hurt_pig(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> (u32, u32) {
        force_load_the_nether(game, lp);
        let pig = summon_mob(game, lp, "minecraft:pig", "{NoAI:1b}");
        let zombie = summon_mob(game, lp, "minecraft:zombie", ZOMBIE_NBT);
        let hit = sunrise_sim::mobs::Damage::mob(zombie, [0.5, 70.0, 0.5]);
        assert!(game.mob_hits_mob(lp, pig, 1.0, hit));
        let living = game.living(lp, game.entity(lp, pig).unwrap()).unwrap();
        assert_eq!(
            living.kill_credit(&game.at_ref(lp)).map(|e| e.id().get()),
            Some(zombie)
        );
        (pig, zombie)
    }

    pub fn send_to_the_nether(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: u32,
    ) {
        use {crate::game::vehicle_teleport::TeleportMotion, sunrise_gameplay_common::game::Dim};
        game.test_admit_dim(lp, Dim::Nether);
        assert!(
            game.teleport_across(
                lp,
                Target::Mob(mob),
                Dim::Nether,
                [0.5, 70.0, 0.5],
                None,
                false,
                TeleportMotion::Stop,
            )
            .unwrap()
        );
        assert_eq!(lp.common.lv.dim(), Dim::Overworld);
    }

    /// `LivingEntity.getKillCredit` resolves the remembered player. The mod
    /// handle must preserve all of that player's entity ID bits.
    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn kill_credit_keeps_a_high_bit_player_id() {
        use crate::game::native_guest_turn_tests::with_guests_at;
        use sunrise_core::prepared_test_support::{SERVER_INPUTS, WORLDGEN_INPUTS};
        use sunrise_gameplay_common::game::{
            combat_common::PlayerCredit, in_own_process, test_fixtures::fixture_resident_column,
        };

        const NAME: &str =
            "game::server_side::native_living_refs::tests::kill_credit_keeps_a_high_bit_player_id";
        in_own_process(NAME, || {
            let root = crate::prepared_test_root::prepared_root(&[
                WORLDGEN_INPUTS,
                SERVER_INPUTS,
                &["movement-properties.nbt"],
            ]);
            with_guests_at(root, |game| {
                game.with_turn(|game, lp| {
                    const HIGH_BIT_ID: i32 = -2_147_483_647;
                    let hub = &mut game.server.lan.as_mut().unwrap().hub;
                    hub.guests.update(0, |guest| guest.entity_id = HIGH_BIT_ID);
                    let (key, conn, uuid) = {
                        let guest = &hub.guests[0];
                        (guest.player, guest.conn, guest.uuid)
                    };
                    game.server.players.sync_identity(
                        key,
                        conn,
                        uuid,
                        HIGH_BIT_ID,
                        false,
                        "guest12",
                    );
                    let mut body = sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        sunrise_core::geometry::Vec3::new(3.0, 64.0, 5.0),
                    );
                    body.entity_id = HIGH_BIT_ID;
                    crate::game::native_guest_turn_tests::give_admitted_guest_body(
                        game, lp, conn, body, false,
                    );
                    fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                    let pig = summon_mob(game, lp, "minecraft:pig", "{NoAI:1b}");
                    let pig_key = mob_key(lp, pig).unwrap();
                    let living = game.living(lp, game.entity(lp, pig).unwrap()).unwrap();
                    // `with_guests_at` puts the guest with UUID 12 in the first row.
                    game.set_living_credit(lp, pig_key, Some(PlayerCredit(12)));
                    assert_eq!(
                        living
                            .kill_credit(&game.at_ref(lp))
                            .map(|e| e.wire_id() as u32),
                        Some(0x8000_0001)
                    );
                })
            });
        });
    }

    #[cfg(test)]
    #[test]
    fn alive_is_health_above_zero_as_in_vanilla() {
        assert!(alive_at(0.5));
        assert!(!alive_at(0.0));
        assert!(!alive_at(-1.0));
        assert!(!alive_at(f32::NAN));
    }

    #[cfg(test)]
    #[test]
    fn air_and_zero_count_are_empty_on_write() {
        assert!(equipment_stack(Some(ItemStack::new("minecraft:air", 1))).is_none());
        assert!(equipment_stack(Some(ItemStack::new("minecraft:stone", 0))).is_none());
        assert!(equipment_stack(Some(ItemStack::new("minecraft:stone", 1))).is_some());
    }

    #[cfg(test)]
    #[test]
    fn a_players_slots_come_from_its_inventory_armour_and_off_hand() {
        let stack = |id: &str| Some(ItemStack::new(id, 1));
        let inventory = vec![stack("minecraft:stone"), stack("minecraft:dirt")];
        let armor = [
            stack("minecraft:iron_helmet"),
            None,
            None,
            stack("minecraft:iron_boots"),
        ];
        let offhand = stack("minecraft:shield");
        let mut equipment = sunrise_items::equipment::Equipment::default();
        equipment.set(sunrise_items::equipment::SADDLE, stack("minecraft:saddle"));
        let at = |slot| player_slot(&inventory, 1, &armor, &offhand, &equipment, slot);
        let id = |slot| at(slot).map(|s| s.item.as_ref());
        assert!(std::ptr::eq(
            at(EquipmentSlot::MainHand).unwrap(),
            inventory[1].as_ref().unwrap()
        ));
        assert_eq!(id(EquipmentSlot::MainHand), Some("minecraft:dirt"));
        assert_eq!(id(EquipmentSlot::OffHand), Some("minecraft:shield"));
        assert_eq!(id(EquipmentSlot::Head), Some("minecraft:iron_helmet"));
        assert_eq!(id(EquipmentSlot::Feet), Some("minecraft:iron_boots"));
        assert_eq!(id(EquipmentSlot::Chest), None);
        assert_eq!(id(EquipmentSlot::Body), None);
        assert_eq!(id(EquipmentSlot::Saddle), Some("minecraft:saddle"));
    }

    #[cfg(test)]
    #[test]
    fn every_equipment_slot_has_its_own_item_command_name() {
        let names = EquipmentSlot::ALL.map(slot_name);
        for (i, n) in names.iter().enumerate() {
            assert!(!names[..i].contains(n), "{n} named twice");
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::block_props::BlockPropsGameExt2 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_living_body::NativeLivingBodyGameExt1 as _;

use sunrise_gameplay_common::game::native_living_body::NativeLivingBodyGameExt3 as _;

use sunrise_gameplay_common::game::native_living_body::NativeLivingBodyGameExt4 as _;

use sunrise_gameplay_common::game::native_living_body::NativeLivingBodyGameExt6 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;

use sunrise_gameplay_common::game::resident_state::ResidentStateGameExt1 as _;
