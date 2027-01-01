//! Armor stands: `ArmorStandItem.useOn` placement (snapped to 45 degrees),
//! falling, `interactAt` equipment swaps by clicked height, the two-hit break
//! of `hurtServer` (creative breaks at once), and `ArmorStandRenderer` with
//! the default pose, the hit wobble and humanoid armor layers.
use super::InteractTarget;
use super::entity::Entity;
use super::paintings::with_invisible;
use crate::game::deflect::with_flag;
use crate::game::server_side::creatures_server::borrowed_tick::drain_effect_latches;
use crate::game::server_side::{
    ServerTurn,
    lan_entities::{advance_entity_id_counter, candidate_entity_id},
    loot_rolls::{DamageRoll, EntityRoll, Subject},
};
use sunrise_core::{
    geometry::{Aabb, Vec3},
    random::RandomSource,
};
use sunrise_game_data::{Result, scoreboard::json_to_tag};
use sunrise_gameplay_common::game::armor_stands_common::{TYPE_ID, swap_with_equipment_slot};
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    entities::ArmorStand,
    mobs::Who,
    store::{
        base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase, RemovalReason, SHARED_FLAG_ON_FIRE},
        classes_generated::{ArmorStandC, EntityC, LivingEntityC},
        entity_store::{FamilyBody, ServerEdit},
        family::Family,
        key::EntityKey,
        occupant::ServerOccupant,
        synced::types::SlotComponent,
    },
};

/// `ArmorStand.DATA_CLIENT_FLAGS`'s `isSmall`, `isShowArms`, `isNoBasePlate` and `isMarker` bits.
const FLAG_SMALL: u8 = 1;
const FLAG_SHOW_ARMS: u8 = 4;
const FLAG_NO_BASE_PLATE: u8 = 8;
const FLAG_MARKER: u8 = 16;

/// The live stand a wire id names in the installed level.
fn stand_key_by_id(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    let key = lp
        .common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()?;
    lp.common
        .lv
        .bodies
        .armor_stands
        .contains(key)
        .then_some(key)
}

/// The base and stand body of the live stand `key`.
fn stand_row(lp: &ServerTurn, key: EntityKey) -> Option<(&EntityBase, &ArmorStand)> {
    let base = lp.common.lv.store.base(key).filter(|b| !b.is_removed())?;
    Some((base, lp.common.lv.bodies.armor_stands.get(key)?))
}

/// The id, position, velocity, fall distance and fire ticks of the live stand `key`.
fn stand_motion(lp: &ServerTurn, key: EntityKey) -> Option<(u32, Vec3, Vec3, f64, i32)> {
    let (base, _) = stand_row(lp, key)?;
    Some((
        base.id.get(),
        base.position(),
        base.velocity,
        base.fall_distance,
        base.fire_ticks,
    ))
}

/// `ArmorStand.onSyncedDataUpdated(DATA_CLIENT_FLAGS)`: the stand takes the flag byte's four flags and works out its physics again.
pub(crate) fn armor_stand_sync_client_flags(
    edit: &mut ServerEdit<'_>,
    bodies: &mut LevelBodies,
    at: ServerOccupant,
) {
    let Some(key) = at.entity_key() else {
        return;
    };
    let Some(flags) = edit
        .body(key)
        .and_then(FamilyBody::armor_stand_client_flags)
    else {
        return;
    };
    let flags = flags as u8;
    let Some(stand) = bodies.armor_stands.get_mut(key) else {
        return;
    };
    let marker = flags & FLAG_MARKER != 0;
    stand.small = flags & FLAG_SMALL != 0;
    stand.show_arms = flags & FLAG_SHOW_ARMS != 0;
    stand.no_base_plate = flags & FLAG_NO_BASE_PLATE != 0;
    if stand.marker != marker {
        stand.marker = marker;
        stand.no_physics = None;
    }
    let no_physics = stand.no_physics();
    let held_answer = stand
        .size_answer
        .filter(|answer| answer.size.is_some() && answer.vanilla == stand.default_dimensions());
    if let Some(answer) = held_answer
        && let Some(position) = edit.base(key).map(|base| base.position())
    {
        let [width, height, eye] = answer.effective();
        edit.set_bounds(at, width, height, eye, stand.bounds_at(position));
    }
    if let Some((mut actor, _)) = edit.turn_view(key) {
        actor.flags_mut().set(BaseFlags::NO_PHYSICS, no_physics);
    }
}

/// Packs a stand's four client flags into `ArmorStand.DATA_CLIENT_FLAGS`.
fn client_flags_of(stand: &ArmorStand) -> i8 {
    let bit = |on: bool, flag: u8| if on { flag } else { 0 };
    (bit(stand.small, FLAG_SMALL)
        | bit(stand.show_arms, FLAG_SHOW_ARMS)
        | bit(stand.no_base_plate, FLAG_NO_BASE_PLATE)
        | bit(stand.marker, FLAG_MARKER)) as i8
}

/// Writes every synced slot of the stand `key` from its legacy row, then drains the effect latches the writes set.
fn write_stand_slots(edit: &mut ServerEdit<'_>, bodies: &mut LevelBodies, key: EntityKey) {
    let Some(stand) = bodies.armor_stands.get(key) else {
        return;
    };
    let name = stand
        .custom_name
        .as_ref()
        .map(|name| SlotComponent(json_to_tag(&name.component())));
    let (air, health, flags, pose) = (stand.air, stand.health, client_flags_of(stand), stand.pose);
    let (invisible, name_visible, no_gravity) =
        (stand.invisible, stand.name_visible, stand.no_gravity);
    let at = ServerOccupant::Entity(key);
    let on_fire = edit
        .base(key)
        .is_some_and(|b| b.fire_ticks > 0 || b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
    if let Some(mut synced) = edit.synced(at) {
        if let Some(mut view) = synced.view::<EntityC>() {
            let shared = with_invisible(view.get(EntityC::DATA_SHARED_FLAGS_ID), invisible);
            let _ = view.set(
                EntityC::DATA_SHARED_FLAGS_ID,
                with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire),
            );
            let _ = view.set(EntityC::DATA_AIR_SUPPLY_ID, air);
            let _ = view.set(EntityC::DATA_CUSTOM_NAME, name);
            let _ = view.set(EntityC::DATA_CUSTOM_NAME_VISIBLE, name_visible);
            let _ = view.set(EntityC::DATA_NO_GRAVITY, no_gravity);
        }
        if let Some(mut view) = synced.view::<LivingEntityC>() {
            let _ = view.set(LivingEntityC::DATA_HEALTH_ID, health);
        }
        if let Some(mut view) = synced.view::<ArmorStandC>() {
            let _ = view.set(ArmorStandC::DATA_CLIENT_FLAGS, flags);
            let _ = view.set(ArmorStandC::DATA_HEAD_POSE, pose[0]);
            let _ = view.set(ArmorStandC::DATA_BODY_POSE, pose[1]);
            let _ = view.set(ArmorStandC::DATA_LEFT_ARM_POSE, pose[2]);
            let _ = view.set(ArmorStandC::DATA_RIGHT_ARM_POSE, pose[3]);
            let _ = view.set(ArmorStandC::DATA_LEFT_LEG_POSE, pose[4]);
            let _ = view.set(ArmorStandC::DATA_RIGHT_LEG_POSE, pose[5]);
        }
    }
    drain_effect_latches(edit, bodies, at);
    if let Some(no_physics) = bodies.armor_stands.get(key).map(ArmorStand::no_physics)
        && let Some((mut actor, _)) = edit.turn_view(key)
    {
        actor.flags_mut().set(BaseFlags::NO_PHYSICS, no_physics);
    }
}

/// Writes the stand `key`'s `Entity.airSupply` and `LivingEntity.DATA_HEALTH_ID` after the tick or a hit changed them.
fn write_stand_vitals(edit: &mut ServerEdit<'_>, bodies: &LevelBodies, key: EntityKey) {
    let Some(stand) = bodies.armor_stands.get(key) else {
        return;
    };
    let (air, health) = (stand.air, stand.health);
    let on_fire = edit
        .base(key)
        .is_some_and(|b| b.fire_ticks > 0 || b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
    let Some(mut synced) = edit.synced(ServerOccupant::Entity(key)) else {
        return;
    };
    if let Some(mut view) = synced.view::<EntityC>() {
        let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
        let _ = view.set(
            EntityC::DATA_SHARED_FLAGS_ID,
            with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire),
        );
        let _ = view.set(EntityC::DATA_AIR_SUPPLY_ID, air);
    }
    if let Some(mut view) = synced.view::<LivingEntityC>() {
        let _ = view.set(LivingEntityC::DATA_HEALTH_ID, health);
    }
}

/// Build the living-drops input at the loot-source boundary, before equipment pops.
pub(in crate::game::server_side) fn armor_stand_dying_drops<'a>(
    stand: &ArmorStand,
    at: Vec3,
    mob_drops: bool,
    dying: sunrise_gameplay_common::game::creatures::DyingDrops<'a>,
    roll: impl FnOnce(&str) -> Vec<ItemStack>,
) -> (
    sunrise_gameplay_common::game::creatures::DyingDrops<'a>,
    Vec<(ItemStack, [f64; 3])>,
) {
    let stacks = if stand.small || !mob_drops {
        Vec::new()
    } else {
        roll("minecraft:entities/armor_stand")
            .into_iter()
            .filter(|stack| stack.count > 0 && &*stack.item != "minecraft:air")
            .map(|stack| (stack, [at.x, at.y, at.z]))
            .collect()
    };
    (dying, stacks)
}

#[cfg(test)]
pub(in crate::game) mod death_loot_tests {
    use super::*;

    #[test]
    fn loot_source_stacks_reach_dying_drops_and_obey_gates() {
        for (small, mob_drops) in [(false, true), (true, true), (false, false), (true, false)] {
            let at = Vec3::new(1.5, 64.0, -2.5);
            let mut stand = ArmorStand::new(at, 0.0);
            stand.small = small;
            let dying = sunrise_gameplay_common::game::creatures::DyingDrops {
                entity: 42,
                kind: "minecraft:armor_stand",
                player: None,
                source: None,
                recently_hit: false,
            };
            let mut called = false;
            let (dying, stacks) = armor_stand_dying_drops(&stand, at, mob_drops, dying, |table| {
                assert_eq!(table, "minecraft:entities/armor_stand");
                called = true;
                vec![
                    ItemStack::new("minecraft:stick", 3),
                    ItemStack::new("minecraft:stick", 0),
                ]
            });
            assert_eq!(dying.entity, 42);
            assert_eq!(dying.kind, "minecraft:armor_stand");
            assert_eq!(called, !small && mob_drops);
            if !small && mob_drops {
                assert_eq!(stacks.len(), 1);
                assert_eq!(stacks[0].0.item.as_ref(), "minecraft:stick");
                assert_eq!(stacks[0].0.count, 3);
                assert_eq!(stacks[0].1, [1.5, 64.0, -2.5]);
            } else {
                assert!(stacks.is_empty());
            }
        }
    }
}

/// Velocity `AbstractMinecart.push` adds: the cart, and a quarter on the stand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::game) struct CartShove {
    pub(in crate::game) cart_x: f64,
    pub(in crate::game) cart_z: f64,
    pub(in crate::game) stand_x: f64,
    pub(in crate::game) stand_z: f64,
}
/// `ArmorStand.pushEntities` for one cart. `None` when the cart is not the
/// plain rideable kind, the boxes miss, `distanceToSqr` is past 0.2, the
/// stand is a passenger of the cart, or the horizontal gap is under
/// `1.0E-4F` (where `AbstractMinecart.push` does nothing).
pub(in crate::game::server_side) fn armor_stand_cart_shove(
    stand_pos: Vec3,
    stand_box: Aabb,
    cart_pos: Vec3,
    cart_box: Aabb,
    kind: super::minecarts::CartKind,
    cart_carries_stand: bool,
) -> Option<CartShove> {
    if kind != super::minecarts::CartKind::Rideable
        || cart_carries_stand
        || !stand_box.intersects(cart_box)
    {
        return None;
    }
    let (dx, dy, dz) = (
        stand_pos.x - cart_pos.x,
        stand_pos.y - cart_pos.y,
        stand_pos.z - cart_pos.z,
    );
    if dx * dx + dy * dy + dz * dz > 0.2 {
        return None;
    }
    let (xa, za) = super::minecarts::cart_push_from(stand_pos, cart_pos)?;
    Some(CartShove {
        cart_x: -xa,
        cart_z: -za,
        stand_x: xa / 4.0,
        stand_z: za / 4.0,
    })
}
impl crate::game::ServerGame<'_> {
    /// Admits a stand the server built into the level's store, with its body in the stand column.
    pub fn admit_new_armor_stand(
        &mut self,
        lp: &mut ServerTurn,
        mut base: EntityBase,
        cold: sunrise_sim::store::cold::ColdBase,
        stand: ArmorStand,
    ) -> EntityKey {
        base.flags.set(BaseFlags::NO_PHYSICS, stand.no_physics());
        let bounds = stand.bounds_at(base.position());
        let kind = base.kind;
        let key = crate::game::server_side::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            move |bodies, key| {
                bodies.armor_stands.insert(key, stand);
            },
        )
        .expect("a new armor stand's id and UUID are free in its pinned level");
        self.sync_family_slots(lp, key);
        key
    }

    /// Writes every synced slot of the stand `key` from its row, then drains the latches the writes set.
    pub(in crate::game) fn sync_stand_slots(&mut self, lp: &mut ServerTurn, key: EntityKey) {
        self.edit_server_with_bodies(lp, |edit, bodies| write_stand_slots(edit, bodies, key));
    }

    /// Writes the stand `key`'s air and health slots from its row, after the tick or a hit changed them.
    pub(in crate::game) fn sync_stand_vitals(&mut self, lp: &mut ServerTurn, key: EntityKey) {
        let store = &lp.common.lv.store;
        let (Some(stand), Some(base)) =
            (lp.common.lv.bodies.armor_stands.get(key), store.base(key))
        else {
            return;
        };
        let held_health = store.body(key).and_then(FamilyBody::health);
        let on_fire = base.fire_ticks > 0 || base.flags.contains(BaseFlags::HAS_VISUAL_FIRE);
        if base.synced().air == stand.air
            && held_health == Some(stand.health)
            && base.synced().shared_flag(SHARED_FLAG_ON_FIRE) == on_fire
        {
            return;
        }
        self.edit_server_with_bodies(lp, |edit, bodies| write_stand_vitals(edit, bodies, key));
    }

    /// Writes the stand `key`'s moved position, velocity, fall distance, fire and ground state through one store edit.
    fn commit_stand_motion(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        (pos, vel, fall, fire): (Vec3, Vec3, f64, i32),
        on_ground: bool,
    ) {
        let no_physics = lp
            .common
            .lv
            .bodies
            .armor_stands
            .get(key)
            .is_some_and(ArmorStand::no_physics);
        let mut edit = self.edit_server(lp);
        if edit.base(key).is_some_and(|b| b.position() != pos) {
            let _ = edit.set_position(ServerOccupant::Entity(key), pos);
        }
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(vel);
            actor.set_fall_distance(fall);
            actor.set_fire_ticks(fire);
            actor.set_on_ground(on_ground);
            actor.flags_mut().set(BaseFlags::NO_PHYSICS, no_physics);
        }
    }

    /// `ArmorStandItem.useOn`.
    pub(in crate::game::server_side) fn place_armor_stand(
        &mut self,
        lp: &mut ServerTurn,
        hit: &super::Hit,
        stack: &ItemStack,
    ) -> bool {
        if &*stack.item != "minecraft:armor_stand" {
            return false;
        }
        let Some((pos, mut stand, uuid, random)) =
            self.common.armor_stand_spawn(&lp.common, hit, stack)
        else {
            return false;
        };
        let id = candidate_entity_id(self.server.next_entity);
        let Some(entity_id) = mod_api::EntityId::new(id) else {
            return false;
        };
        let yaw = stand.body_yaw;
        // EntityType.create(.., tryMoveDown, movedUp): the new stand falls onto what is under it,
        // up to two blocks (a bottom slab, the block under replaced grass).
        let drop = self.drop_offset_from(lp, 0.5, 1.975, (pos[0], pos[1], pos[2]), true);
        let mut foot = Vec3::new(
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + drop,
            f64::from(pos[2]) + 0.5,
        );
        stand.previous = foot;
        // `EntityType.createDefaultStackConfig`: the item's `custom_data`, then its
        // `entity_data` merged over the stand; `ArmorStandItem.useOn` then snaps it
        // to the placement yaw with pitch 0.
        let mut base = EntityBase::new(
            entity_id,
            mod_api::__private::entity_types::ARMOR_STAND,
            uuid,
            foot,
            DEFAULT_MAX_AIR,
        );
        base.yaw = yaw;
        let own = sunrise_sim::entity_nbt::armor_stand_to_nbt(
            &stand,
            &base,
            None,
            self.common.res.items(),
        );
        let mut raw = sunrise_sim::block_entity_item::stack_configured_entity(
            stack,
            "minecraft:armor_stand",
            &own,
        );
        let mut velocity = Vec3::ZERO;
        let mut fall = 0.0;
        if let Some((mut loaded, at, motion, _, loaded_fall)) =
            sunrise_sim::entity_nbt::armor_stand_from_nbt(&raw)
        {
            loaded.first_tick = stand.first_tick;
            loaded.previous_yaw = stand.previous_yaw;
            loaded.body_yaw = stand.body_yaw;
            loaded.previous_body_yaw = stand.previous_body_yaw;
            loaded.previous_pitch = 0.0;
            loaded.previous = at;
            (stand, foot, velocity, fall) = (loaded, at, motion, loaded_fall);
        }
        if let sunrise_core::nbt::Tag::Compound(map) = &mut raw {
            map.remove(&"UUID".into());
        }
        // EntityType.create's spawn yaw, `level.getRandom().nextFloat() * 360`, before
        // ArmorStandItem.useOn turns the stand to face the player.
        lp.common.lv.world.random.get_mut().next_float();
        advance_entity_id_counter(&mut self.server.next_entity);
        self.server_play_sound(
            "minecraft:entity.armor_stand.place",
            [foot.x, foot.y, foot.z],
            0.75,
            0.8,
        );
        // ArmorStandItem.useOn: the stand's ENTITY_PLACE, by the player.
        let ctx = self.player_context(lp, None);
        self.post_game_event(lp, "minecraft:entity_place", [foot.x, foot.y, foot.z], ctx);
        lp.common
            .lv
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
        let mut base = EntityBase::new(
            entity_id,
            mod_api::__private::entity_types::ARMOR_STAND,
            uuid,
            foot,
            DEFAULT_MAX_AIR,
        );
        base.yaw = yaw;
        base.velocity = velocity;
        base.fall_distance = fall;
        let stand_key = self.admit_new_armor_stand(
            lp,
            base,
            sunrise_sim::store::cold::ColdBase::with_random(random),
            stand,
        );
        self.edit_server(lp).replace_raw(stand_key, Some(raw));
        self.lan_add_joined(lp, stand_key);
        if !lp.common.pl.creative {
            self.consume_held(lp);
        }
        // ItemStack.useOn counts the use.
        self.award_stat(lp, "used", &stack.item, 1);
        // ArmorStandItem.useOn returns SUCCESS: the hand swings.
        self.swing_arm(lp);
        true
    }
    pub(in crate::game::server_side) fn equipment_slot(&self, stack: &ItemStack) -> usize {
        match self
            .common
            .res
            .items()
            .get(&stack.item)
            .and_then(|i| i.equip_slot.as_deref())
        {
            Some("feet") => 2,
            Some("legs") => 3,
            Some("chest") => 4,
            Some("head") => 5,
            Some("offhand") => 1,
            _ => 0,
        }
    }
    /// `ArmorStand.interactAt` for the stand under the crosshair, or for the
    /// stand a guest's interact packet named (its client's click point).
    pub fn interact_armor_stand(
        &mut self,
        lp: &mut ServerTurn,
        target: Option<InteractTarget>,
    ) -> bool {
        let Some((mut key, d, point)) = (match target {
            // interactAt gets the packet's location, measured from the stand's
            // position, so getClickedSlot reads the height the client clicked.
            Some(t) => u32::try_from(t.id)
                .ok()
                .and_then(|id| stand_key_by_id(lp, id))
                .and_then(|key| {
                    let p = lp.common.lv.store.base(key)?.position();
                    Some((
                        key,
                        0.0,
                        [
                            p.x + t.location[0],
                            p.y + t.location[1],
                            p.z + t.location[2],
                        ],
                    ))
                }),
            None => self.armor_stand_hit(lp),
        }) else {
            return false;
        };
        // Only a client's own pick is stopped by a block: the range check passed.
        if target.is_none() && !self.before_block(lp, d) {
            return false;
        }
        let held = self.common.held(&lp.common).cloned();
        if let Some(stack) = held.as_ref().filter(|h| &*h.item == "minecraft:name_tag") {
            let Some((id, p)) = lp
                .common
                .lv
                .store
                .base(key)
                .map(|base| (base.id.get(), base.position()))
            else {
                return false;
            };
            let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
                return false;
            };
            let alive = stand.health > 0.0;
            if !stand.name_with_tag(stack) {
                return false;
            }
            let at = [p.x, p.y, p.z];
            let name = stand.custom_name.as_ref().map(|name| name.plain());
            if alive {
                // `Player.interactOn` gives a creative player the count back.
                self.consume_held(lp);
                if let (Some(player), Some(player_name), Some(name)) = (
                    self.server.players.actor_uuid(),
                    self.server.players.actor_name().map(str::to_owned),
                    name,
                ) {
                    self.native_player_name_entity(lp, player, &player_name, id, &name);
                }
            }
            // `Player.interactOn`: the tag consumed the use, so the stand
            // posts `gameEvent(GameEvent.ENTITY_INTERACT)` from the player,
            // alive or not (`NameTagItem` succeeds either way).
            let ctx = self.who_context(lp, Some(Who::Player), None);
            self.post_game_event(lp, "minecraft:entity_interact", at, ctx);
            self.swing_arm(lp);
            return true;
        }
        let Some((base, a)) = stand_row(lp, key) else {
            return false;
        };
        let slot = match &held {
            Some(h) => {
                let slot = self.equipment_slot(h);
                // ArmorStand.interactAt: a disabled slot, or a hand without
                // arms, is FAIL.
                if a.is_disabled(slot) {
                    return true;
                }
                slot
            }
            None => {
                // getClickedSlot by the height of the click.
                let y = (point[1] - base.position().y) / if a.small { 0.5 } else { 1.0 };
                let has = |s: usize| a.equipment[s].is_some();
                let small = a.small;
                if y >= 0.1 && y < 0.1 + if small { 0.8 } else { 0.45 } && has(2) {
                    2
                } else if y >= 0.9 + if small { 0.3 } else { 0.0 }
                    && y < 0.9 + if small { 1.0 } else { 0.7 }
                    && has(4)
                {
                    4
                } else if y >= 0.4 && y < 0.4 + if small { 1.0 } else { 0.8 } && has(3) {
                    3
                } else if y >= 1.6 && has(5) {
                    5
                } else if !has(0) && has(1) {
                    1
                } else {
                    0
                }
            }
        };
        // An empty hand takes from the main hand when the clicked slot is
        // disabled (`isDisabled(clickedSlot) ? slot : clickedSlot`).
        let slot = if held.is_none() && a.is_disabled(slot) {
            0
        } else {
            slot
        };
        // ArmorStand.swapItem: taking from a filled slot or putting into an
        // empty one can be disabled; the click then passes.
        if a.swap_locked(slot) {
            return false;
        }
        let current = a.equipment[slot].clone();
        if held.is_none() && current.is_none() {
            return false;
        }
        // A server's mods hear the swap before it happens, and may stop it.
        // A stack of several on an occupied slot goes nowhere (below).
        let moves = held
            .as_ref()
            .is_none_or(|h| h.count <= 1 || current.is_none());
        if moves
            && target.is_some()
            && let (Some(player), Some(name)) = (
                self.server.players.actor_uuid(),
                self.server.players.actor_name().map(str::to_owned),
            )
        {
            let stand_id = base.id.get();
            let slot_name = ["mainhand", "offhand", "feet", "legs", "chest", "head"][slot];
            let mut cancel = false;
            self.native_armor_stand_manipulate(
                lp,
                player,
                &name,
                stand_id as i32,
                slot_name,
                &mut cancel,
            );
            if cancel {
                return true;
            }
            // The listener had the game in its hands: find the stand again by
            // its id and check the click's facts. A change spends the click.
            let Some(now) = stand_key_by_id(lp, stand_id) else {
                return true;
            };
            let Some((_, stand)) = stand_row(lp, now) else {
                return true;
            };
            if !Self::same_item_and_count(stand.equipment[slot].as_ref(), current.as_ref())
                || !Self::same_item_and_count(self.common.held(&lp.common), held.as_ref())
                || stand.swap_locked(slot)
            {
                return true;
            }
            key = now;
        }
        // ArmorStand.swapItem.
        match held {
            // A player with infinite materials puts a copy of one on an empty
            // slot and keeps the stack.
            Some(h) if lp.common.pl.creative && current.is_none() => {
                if let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) {
                    stand.equipment[slot] = Some(ItemStack { count: 1, ..h });
                }
            }
            Some(h) if h.count > 1 => {
                if current.is_some() {
                    return true;
                }
                if let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) {
                    stand.equipment[slot] = Some(ItemStack {
                        count: 1,
                        ..h.clone()
                    });
                }
                *self.common.held_mut(&mut lp.common) = Some(ItemStack {
                    count: h.count - 1,
                    ..h
                });
            }
            h => {
                if let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) {
                    stand.equipment[slot] = h;
                }
                *self.common.held_mut(&mut lp.common) = current;
            }
        }
        let Some(p) = lp.common.lv.store.base(key).map(|base| base.position()) else {
            return true;
        };
        lp.common
            .lv
            .world
            .modified
            .insert(((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4));
        self.swing_arm(lp);
        true
    }
    /// `ArmorStand.hurtServer` from a player attack.
    pub(in crate::game::server_side) fn attack_armor_stand(&mut self, lp: &mut ServerTurn) -> bool {
        let Some((key, d, _)) = self.armor_stand_hit(lp) else {
            return false;
        };
        if !self.before_block(lp, d) || self.mob_hit(lp).is_some_and(|m| m.1 < d) {
            return false;
        }
        let Some(stand_id) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return false;
        };
        let ((_, scale, crit, magic), admitted) =
            self.melee_damage_with_admission(lp, "minecraft:armor_stand", true, Some(stand_id));
        let sweep = self.sweep_before_hit(lp, "minecraft:armor_stand", crit);
        let hurt = self.hit_armor_stand(lp, key, |g, lp, area, id| {
            let knockback = if admitted {
                g.extra_knockback(lp, "minecraft:armor_stand", id, scale, None)
                    .0
            } else {
                0.0
            };
            g.attack_effects(
                lp,
                area,
                sweep,
                Some(id as i32),
                crit,
                super::mace::Spared::Stand(id),
                magic.then_some(id as i32),
            );
            g.special_attack_slowdown(lp, knockback);
            if admitted {
                g.remember_player_target(lp, Some(id));
            }
        });
        // Player.onAttack: the hit starts the attack strength again, hurt or
        // not (skipAttackInteraction only asks mayInteract).
        lp.pl.attack_ticks = 0;
        if hurt {
            if admitted {
                self.special_attack_exhaustion(lp);
            }
            self.swing_arm(lp);
        }
        hurt
    }
    /// A player's attack on the stand `key` once it is picked: the stand's own
    /// hurt, `before_weapon` (the attack's sounds and particles, given the
    /// stand's box and id) and `Player.itemAttackInteraction`, which treats
    /// the stand as a living target: the held weapon's hit and post-attack
    /// effects.
    pub(in crate::game::server_side) fn hit_armor_stand(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        before_weapon: impl FnOnce(&mut Self, &mut ServerTurn, Aabb, u32),
    ) -> bool {
        // The stand's box, id and place, before the hit may remove it.
        let Some((base, stand)) = stand_row(lp, key) else {
            return false;
        };
        let (id, center) = (base.id.get(), base.position());
        let (area, on_ground) = (stand.bounds_at(center), stand.ground.on_ground);
        let hurt = self.punch_armor_stand(lp, key);
        if hurt {
            before_weapon(self, lp, area, id);
            self.weapon_hit_stand(lp, id, center, on_ground);
        }
        hurt
    }
    /// `ArmorStand.hurtServer` for a player's attack (also a sweep's): a
    /// creative player breaks it, otherwise the first hit wobbles it and a
    /// second within five ticks breaks it.
    pub fn punch_armor_stand(&mut self, lp: &mut ServerTurn, key: EntityKey) -> bool {
        // `Entity.isInvulnerableTo` before ArmorStand's own branches (#916):
        // the saved flag or window refuses the hit — past only for
        // #bypasses_invulnerability damage and a creative player's hit
        // (`DamageSource.isCreativePlayer`).
        let Some(id) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return false;
        };
        let attacker = self.own_entity_id(lp);
        let vanilla =
            self.saved_refuses_damage(lp, id, "minecraft:player_attack", lp.common.pl.creative);
        let source = sunrise_sim::health::HurtSource {
            damage_type: "minecraft:player_attack",
            causing: attacker,
            direct: attacker,
            position: None,
            direct_type: None,
        };
        if super::entity_server::damage_level_of!(lp;
            self,
            lp.pl.combat.0.attack(),
            no_push,
            None
        )
        .invulnerability_check(
            sunrise_sim::health::Hurting::ArmorStand(id as i32, source),
            vanilla,
        ) {
            return false;
        }

        self.break_armor_stand_by_hit(
            lp,
            key,
            lp.common.pl.creative,
            false,
            Some(super::commands::Target::Player),
            "minecraft:player_attack",
            attacker as u32,
        )
    }
    /// `Entity.gameEvent(event, attributedTo)` for a stand at `at`: the
    /// causing player (a LAN guest too) or mob, else the stand itself (which
    /// no listener tells apart from none).
    pub(in crate::game) fn stand_game_event(
        &mut self,
        lp: &mut ServerTurn,
        event: &'static str,
        at: [f64; 3],
        by: Option<super::commands::Target>,
    ) {
        self.entity_event_by(lp, event, at, by);
    }

    /// Ticks every stand's body once, without the turn the ordered walk wraps around each.
    #[cfg(any(test, feature = "test-support"))]
    pub fn tick_armor_stands(&mut self, lp: &mut ServerTurn) -> Result<()> {
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .armor_stands
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            self.tick_armor_stand_body(lp, key)?;
        }
        Ok(())
    }

    /// `ArmorStand.tick` after `Entity.baseTick`, for the stand `key`: its own turn up to its drowning and death.
    pub fn tick_armor_stand_body(&mut self, lp: &mut ServerTurn, key: EntityKey) -> Result<()> {
        let stand_breathes_under_water = self.items().entity_type_tags.has_flag(
            TYPE_ID,
            sunrise_items::items::EntityTypeTags::CAN_BREATHE_UNDER_WATER,
        );
        let Some((base, stand)) = stand_row(lp, key) else {
            return Ok(());
        };
        let id = base.id.get();
        let ticks = base.tick_count.wrapping_add(1);
        let has_equipment = !stand.equipment.is_empty();
        // Entity.commonTick's `tickCount++` precedes the stand's tick.
        {
            let mut edit = self.edit_server(lp);
            if let Some((mut actor, _)) = edit.turn_view(key) {
                *actor.tick_count_mut() = ticks;
            }
        }
        if has_equipment {
            self.tick_equipment_enchantments(lp, super::commands::Target::Stand(id), id);
        }
        let target_dead = lp
            .common
            .lv
            .bodies
            .armor_stands
            .get(key)
            .and_then(|stand| stand.last_hurt_mob)
            .is_some_and(|(hurt, _)| !self.last_hurt_target_alive(lp, hurt));
        // The slow end of a death: a stand at 0 health goes at a death time of 20 with no drops.
        let mut death: Option<Option<&'static str>> = None;
        let mut drowned: Option<i32> = None;
        let mut died_of_age = false;
        let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
            return Ok(());
        };
        stand.first_tick = false;
        if target_dead {
            stand.last_hurt_mob = None;
        }
        // LivingEntity.baseTick -> tickDeath: a stand at 0 health or less is dead.
        if stand.health <= 0.0 {
            stand.death_time = stand.death_time.wrapping_add(1);
            if stand.death_time >= 20 {
                death = Some(None);
                died_of_age = true;
            }
        }
        self.armor_stand_location_effects(lp, key, false);
        let Some((_, stand)) = stand_row(lp, key) else {
            return Ok(());
        };
        // ArmorStand.travel: a marker or a NoGravity stand does not move.
        let travels = !stand.marker && !stand.no_gravity;
        let obstacles = travels.then(|| self.stand_entity_collisions(lp));
        let Some((_, mut pos, mut vel, mut fall, mut fire)) = stand_motion(lp, key) else {
            return Ok(());
        };
        let Some((base, _)) = stand_row(lp, key) else {
            return Ok(());
        };
        let (yaw, pitch) = (base.yaw, base.pitch);
        let level_dim = lp.common.lv.dim();
        let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
            return Ok(());
        };
        a.previous = pos;
        a.previous_yaw = yaw;
        a.previous_pitch = pitch;
        a.previous_head_yaw = a.head_yaw;
        // aiStep's freezing step (removeFrost) makes the speed instance.
        a.speed_instance = true;
        // LivingEntity.aiStep -> EntityEquipment.tick, before movement.
        super::inventory_tick::equipment_inventory_tick(
            &lp.common.lv.world,
            self.common.res.facts(),
            level_dim.id(),
            &mut a.equipment,
        );
        // Entity.baseTick's updateFluidInteraction; a marker takes none.
        let (water_height, lava_height, eye_in_water) = if a.marker {
            (0.0, 0.0, false)
        } else {
            sunrise_sim::entities::update_entity_fluids(
                a.bounds_at(pos),
                pos,
                a.fluid_eye_y(pos),
                &mut vel,
                &lp.common.lv.world,
                &self.common.res.motion().fluids,
                &self.common.loop_context,
            )
        };
        let in_water = water_height > 0.0;
        // LivingEntity.baseTick: shared air logic, then hurt time; aiStep clears fall flying.
        let stand_air = if a.health > 0.0 {
            let in_bubble_column = eye_in_water && {
                let eye = a.fluid_eye_y(pos);
                let eye_block =
                    sunrise_core::position::BlockPos::containing(Vec3::new(pos.x, eye, pos.z));
                &*self
                    .common
                    .res
                    .facts()
                    .get(
                        lp.common
                            .lv
                            .world
                            .block(eye_block.x, eye_block.y, eye_block.z),
                    )
                    .name
                    == "minecraft:bubble_column"
            };
            let drowns = eye_in_water && !in_bubble_column && !stand_breathes_under_water;
            let vanilla = sunrise_sim::breathing::Breath {
                can_breathe: !drowns,
                consume: 1,
                refill: if drowns { 0 } else { 4 },
            };
            Some(sunrise_sim::breathing::AirStep::generic(
                a.air, 300, vanilla,
            ))
        } else {
            None
        };
        if let Some(step) = stand_air {
            let answer = if sunrise_sim::breathing::heard() {
                self.ask_stand_breath(lp, id, step)
            } else {
                Some(step.vanilla)
            };
            let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
                return Ok(());
            };
            if let Some(breath) = answer
                && a.air == step.air
                && let Some(drowning) =
                    step.finish(&self.common.loop_context, id, TYPE_ID, &mut a.air, breath)
            {
                // Stand refuses drown damage; queue entity event 67 / bubble particles.
                drowned = Some(drowning.bubbles);
            }
        }
        let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
            return Ok(());
        };
        if a.hurt_time > 0 {
            a.hurt_time -= 1;
        }
        a.fall_flying = false;
        let medium = sunrise_sim::entities::StandMedium::from_heights(water_height, lava_height);
        // Entity.collide asks for the entities meeting the box stretched by this tick's movement.
        let mut nearby = Vec::new();
        if let Some(mut grid) = obstacles {
            let area = a.bounds_at(pos).expand_towards(vel);
            let area = area.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
            grid.near_except(area, Some(id), &mut nearby);
        }
        let (world, registry, collision) = (
            &lp.common.lv.world,
            self.common.pack.assets.registry,
            self.common.collision,
        );
        let scene = sunrise_level::collisions::SceneCollisions {
            world,
            binding: collision,
            subject: None,
        };
        let side = server_game_side!(lp; self; level_dim);
        let from = pos;
        let step = a.tick_move(
            id,
            &mut pos,
            &mut vel,
            &mut fall,
            &scene,
            self.common.res.facts(),
            Some(&self.common.res.motion().blocks),
            &self.common.res.motion().climbing,
            in_water,
            Some(lp.common.lv.border.geometry()),
            &nearby,
            &self.common.loop_context,
            &side,
        );
        if let Some(step) = step {
            // LivingEntity.aiStep: `travel` settles before applyEffectsFromBlocks.
            a.tick_settle(&mut vel, medium, step);
        }
        if in_water {
            fall = 0.0;
        } else {
            // Entity.checkFallDamage narrows each movement before adding to the double.
            fall += f64::from((from.y - pos.y).max(0.0) as f32);
        }
        let landed = a.ground.on_ground && fall > 0.0;
        let on_ground = a.ground.on_ground;
        if on_ground {
            fall = 0.0;
        }
        self.commit_stand_motion(lp, key, (pos, vel, fall, fire), on_ground);
        // LivingEntity.checkFallDamage: onChangedBlock before the block's fallOn.
        if landed {
            self.armor_stand_location_effects(lp, key, true);
        }
        self.armor_stand_turtle_eggs(lp, key, landed)?;
        if landed && let Some((base, stand)) = stand_row(lp, key) {
            let (position, bounds) = (base.position(), stand.bounds_at(base.position()));
            self.post_landing_event(lp, position, bounds, true);
        }
        let Some((_, stand)) = stand_row(lp, key) else {
            return Ok(());
        };
        if step.is_some() && !stand.no_physics() {
            let (footprint, ground) = ((pos, stand.bounds_at(pos)), stand.ground);
            let writes = self.body_step_on(lp, (id, TYPE_ID), footprint, &ground, &mut vel);
            // A stand has no stuck multiplier or active-effect list in its travel row.
            super::entity::apply_contact_writes(
                writes,
                &mut vel,
                Some(&mut fall),
                None,
                Some(&mut fire),
            );
            // BubbleColumnBlock.entityInside runs in the sweep after Block.stepOn.
            let mut tops = Vec::new();
            if let Some(stand) = lp.common.lv.bodies.armor_stands.get(key) {
                sunrise_sim::motion::bubble_column_push_over(
                    &lp.common.lv.world,
                    registry,
                    self.common.res.facts(),
                    collision,
                    stand.bounds_at(pos),
                    &mut vel,
                    |at| tops.push(at),
                );
            }
            for at in tops {
                self.bubble_column_particles(lp, at);
            }
        }
        if let Some(stand) = lp.common.lv.bodies.armor_stands.get(key) {
            stand.apply_honey_slide(
                pos,
                &mut vel,
                &mut fall,
                &lp.common.lv.world,
                self.common.res.facts(),
            );
        }
        if let Some(stand) = lp.common.lv.bodies.armor_stands.get(key)
            && !stand.marker
            && !stand.no_gravity
        {
            let bounds = stand.bounds_at(pos);
            self.entity_powder_snow_particles(lp, from, pos, bounds, vel, true);
        }
        self.commit_stand_motion(lp, key, (pos, vel, fall, fire), on_ground);
        // LivingEntity.aiStep calls pushEntities after travel; only this shove runs.
        self.push_rideable_minecarts(lp, key);
        let Some((_, pos, vel, _, _)) = stand_motion(lp, key) else {
            return Ok(());
        };
        let prev_fire = fire;
        let saved = ["minecraft:on_fire", "minecraft:in_fire"]
            .map(|damage| self.saved_refuses_damage(lp, id, damage, false));
        let tags = world_items!(self);
        let registry = self.common.pack.assets.registry;
        let game_time = self.common.level_data.game_time;
        let block_registries = &self.common.pack.block_registries;
        let hooks = &self.common.damage_hooks;
        let damage_tags = server_damage_tags!(self);
        if let Some(damage_type) = lp.common.lv.bodies.armor_stands.get_mut(key).and_then(|a| {
            a.environment_tick_with_hook(
                pos,
                &mut fire,
                &mut lp.common.lv.world,
                self.common.res.facts(),
                registry,
                |world, damage| {
                    let vanilla = if damage == "minecraft:on_fire" {
                        saved[0]
                    } else {
                        saved[1]
                    };
                    let source = sunrise_sim::health::HurtSource {
                        damage_type: damage,
                        causing: 0,
                        direct: 0,
                        position: None,
                        direct_type: None,
                    };
                    sunrise_sim::health::DamageLevel::of(
                        world,
                        game_time,
                        registry,
                        Some(tags),
                        Some(block_registries),
                        hooks,
                        damage_tags,
                        &sunrise_sim::mobs::EmptyRides,
                    )
                    .with_clocks(self.common.ui.clocks.loot_values())
                    .no_push()
                    .invulnerability_check(
                        sunrise_sim::health::Hurting::ArmorStand(id as i32, source),
                        vanilla,
                    )
                },
            )
        }) && !died_of_age
        {
            death = Some(Some(damage_type));
        }
        if fire > 0 && fire >= prev_fire {
            let _ = self.edit_server(lp).mutate_raw(key, |slot| {
                if let Some(sunrise_core::nbt::Tag::Compound(map)) = slot {
                    map.remove(&"TicksFrozen".into());
                }
            });
        }
        self.commit_stand_motion(lp, key, (pos, vel, fall, fire), on_ground);
        // ArmorStand.tickHeadTurn copies the view angle to its body after aiStep.
        if let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) {
            stand.previous_body_yaw = stand.previous_yaw;
            stand.body_yaw = yaw;
            // The end of LivingEntity.tick.
            if stand.impulse_grace > 0 {
                stand.impulse_grace -= 1;
            }
        }
        if from != pos {
            self.entity_section_step(lp, id, [from.x, from.y, from.z], [pos.x, pos.y, pos.z]);
        }
        self.sync_stand_vitals(lp, key);
        self.settle_armor_stand_turn(lp, key, drowned, death);
        Ok(())
    }

    fn settle_armor_stand_turn(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        drowned: Option<i32>,
        death: Option<Option<&'static str>>,
    ) {
        if let Some(bubbles) = drowned
            && let Some((id, at, v, _, _)) = stand_motion(lp, key)
                .map(|(id, p, v, f, fire)| (id, [p.x, p.y, p.z], [v.x, v.y, v.z], f, fire))
            && self.drown_bubbles(lp, at, v, bubbles)
        {
            self.lan_entity_event(
                lp,
                id as i32,
                sunrise_gameplay_common::game::combat_common::DROWN_EVENT,
                at,
            );
        }
        match death {
            Some(Some(damage_type)) => {
                if stand_row(lp, key).is_some() {
                    self.break_armor_stand_by_anything(lp, key, damage_type, 0);
                }
            }
            // Entity event 60 (the poof), then remove(KILLED).
            Some(None) => {
                if let Some((id, at, ..)) = stand_motion(lp, key) {
                    let at = at.components();
                    self.remove_armor_stand_after(lp, key, |game, lp| {
                        game.lan_entity_event(lp, id as i32, 60, at);
                        let (x, z) = (at[0].floor() as i32, at[2].floor() as i32);
                        lp.common.lv.world.modified.insert((x >> 4, z >> 4));
                    });
                }
            }
            None => {}
        }
    }
    /// `Entity.move(mover, delta)` for a stand with physics (not a marker or
    /// `NoGravity`). Mob lids act on the shulker's turn; block-entity lids act
    /// after the entity ticks.
    /// `grid` holds the stands' obstacles, built once per lid at its first stand.
    pub(in crate::game) fn shoves_armor_stand(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        mover: sunrise_world::entity_move::MoverType,
        delta: Vec3,
        grid: &mut Option<sunrise_sim::entities::ObstacleGrid>,
    ) {
        let Some((id, mut pos, mut vel, fall, fire)) = stand_motion(lp, key) else {
            return;
        };
        let grid = grid.get_or_insert_with(|| self.stand_entity_collisions(lp));
        let mut nearby = Vec::new();
        let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
            return;
        };
        let from = pos;
        // Entity.collide: the entities meeting the box stretched by the push.
        let reach = a.bounds_at(pos).expand_towards(delta);
        let reach = reach.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        grid.near_except(reach, Some(id), &mut nearby);
        let scene = sunrise_level::collisions::SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        a.shove(
            id,
            &mut pos,
            &mut vel,
            fall,
            scene,
            delta,
            Some(lp.common.lv.border.geometry()),
            &nearby,
            !self.common.options.execution_role.is_client(),
            mover,
            &self.common.loop_context,
        );
        let on_ground = a.ground.on_ground;
        self.commit_stand_motion(lp, key, (pos, vel, fall, fire), on_ground);
        self.entity_section_moved(lp, id, Some(from.components()), pos.components());
    }
    /// `Ravager.roar` with `mob_griefing` on: every armor stand in `area` (the
    /// ravager's box grown by 4) takes `strongKnockback` from the ravager at
    /// `from`. Its `mobAttack` leaves the stand whole (`ArmorStand.hurtServer`:
    /// not a damage type that breaks one).
    pub(in crate::game::server_side) fn roar_pushes_armor_stands(
        &mut self,
        lp: &mut ServerTurn,
        area: Aabb,
        from: [f64; 3],
    ) {
        let mut pushed = Vec::new();
        for (key, a) in lp.common.lv.bodies.armor_stands.iter() {
            let Some(base) = lp.common.lv.store.base(key) else {
                continue;
            };
            let (width, height) = stand_box(a);
            let half = f64::from(width) / 2.0;
            let p = base.position();
            let bounds = Aabb::new(
                Vec3::new(p.x - half, p.y, p.z - half),
                Vec3::new(p.x + half, p.y + f64::from(height), p.z + half),
            );
            if a.health <= 0.0 || !bounds.intersects(area) {
                continue;
            }
            let (xd, zd) = (p.x - from[0], p.z - from[2]);
            let dd = (xd * xd + zd * zd).max(0.001);
            // Entity.push.
            pushed.push((
                key,
                base.velocity
                    .add_vector(Vec3::new(xd / dd * 4.0, 0.2, zd / dd * 4.0)),
            ));
        }
        let mut edit = self.edit_server(lp);
        for (key, velocity) in pushed {
            if let Some((mut actor, _)) = edit.turn_view(key) {
                actor.set_velocity(velocity);
            }
        }
    }
    /// `ArmorStand.pushEntities`: a plain minecart (`RIDABLE_MINECARTS`,
    /// `AbstractMinecart.isRideable`) whose box meets the stand's is shoved
    /// when `distanceToSqr` is at most 0.2. `AbstractMinecart.push` of a
    /// non-cart adds the push to the cart and a quarter of it to the stand
    /// (`Entity.push(double)` does not consult `isPushable`). A stand with no
    /// physics (`Marker` or `NoGravity`, `ArmorStand.hasPhysics` / `noPhysics`)
    /// or one riding that cart does not shove it.
    pub(in crate::game::server_side) fn push_rideable_minecarts(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
    ) {
        let Some((base, stand)) = stand_row(lp, key) else {
            return;
        };
        if stand.marker || stand.no_gravity {
            return;
        }
        let stand_pos = base.position();
        let stand_box = stand.bounds_at(stand_pos);
        let vehicle = lp
            .common
            .lv
            .store
            .riding()
            .vehicle_of(ServerOccupant::Entity(key));
        let mut applied = Vec::new();
        for (cart_key, cart) in lp.common.lv.bodies.carts.iter() {
            let (Some(cart_base), Some(cart_box)) = (
                lp.common.lv.store.base(cart_key),
                lp.common.lv.store.bounds(cart_key),
            ) else {
                continue;
            };
            let Some(shove) = armor_stand_cart_shove(
                stand_pos,
                stand_box,
                cart_base.position(),
                cart_box,
                cart.kind,
                vehicle == Some(ServerOccupant::Entity(cart_key)),
            ) else {
                continue;
            };
            applied.push((cart_key, cart_base.velocity, shove));
        }
        let mut stand_x = 0.0;
        let mut stand_z = 0.0;
        let mut edit = self.edit_server(lp);
        for (cart_key, velocity, shove) in applied {
            if let Some((mut actor, _)) = edit.turn_view(cart_key) {
                actor.set_velocity(Vec3::new(
                    velocity.x + shove.cart_x,
                    velocity.y,
                    velocity.z + shove.cart_z,
                ));
            }
            stand_x += shove.stand_x;
            stand_z += shove.stand_z;
        }
        if stand_x != 0.0 || stand_z != 0.0 {
            let own = edit.base(key).map(|b| b.velocity);
            if let (Some(own), Some((mut actor, _))) = (own, edit.turn_view(key)) {
                actor.set_velocity(Vec3::new(own.x + stand_x, own.y, own.z + stand_z));
            }
        }
    }
    /// An armor stand is a `LivingEntity`, so the egg under it
    /// (`getOnPosLegacy`) cracks like under a mob: `TurtleEggBlock.fallOn` one
    /// landing in 3 (`Entity.move`'s `checkFallDamage`), then `stepOn` one tick
    /// in 100 while it is on the ground (`LivingEntity.aiStep`'s
    /// `applyEffectsFromBlocks`, after `travel`, so a marker that has landed
    /// still steps). `canDestroyEgg` wants mob griefing before the level's roll.
    pub(in crate::game::server_side) fn armor_stand_turtle_eggs(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        landed: bool,
    ) -> Result<()> {
        let Some((base, stand)) = stand_row(lp, key) else {
            return Ok(());
        };
        if !stand.ground.on_ground || self.common.options.execution_role.is_client() {
            return Ok(());
        }
        let p = stand.on_pos_legacy(base.position(), |p| {
            let name = &self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(p.x, p.y, p.z))
                .name;
            let tags = &self.common.res.items().block_tags;
            [
                "minecraft:fences",
                "minecraft:walls",
                "minecraft:fence_gates",
            ]
            .iter()
            .any(|t| tags.get(*t).is_some_and(|s| s.contains(&**name)))
        });
        for chance in [landed.then_some(3), Some(100)].into_iter().flatten() {
            let egg = self
                .common
                .pack
                .assets
                .registry
                .state(lp.common.lv.world.block(p.x, p.y, p.z))
                .is_some_and(|s| s.name == "minecraft:turtle_egg");
            if egg
                && self
                    .common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
                && lp
                    .common
                    .lv
                    .world
                    .random
                    .get_mut()
                    .next_int_bound(chance)
                    .unwrap_or(1)
                    == 0
            {
                self.crack_turtle_egg(lp, [p.x, p.y, p.z])?;
            }
        }
        Ok(())
    }
    /// `ArmorStand.brokenByAnything` rolls the stand's entity loot table before
    /// the equipment. The resulting list crosses the existing living-drops hook;
    /// the stand item and equipment pop outside it, as in vanilla.
    pub(in crate::game) fn armor_stand_death_drops(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        stand: &ArmorStand,
        damage_type: &str,
        causing: u32,
    ) {
        let Some((id, at)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| (base.id.get(), base.position()))
        else {
            return;
        };
        let source = (!mod_api::__private::mods().is_empty()).then(|| {
            sunrise_gameplay_common::game::creatures::death_hurt_source(damage_type, causing)
        });
        let ask_entity = self.loot_entity_ref(Some(id)).map(mod_api::LivingRef::new);
        let ask_attacker = self.loot_entity_ref(Some(causing));
        let dying = sunrise_gameplay_common::game::creatures::DyingDrops {
            entity: id,
            kind: "minecraft:armor_stand",
            player: None,
            source,
            recently_hit: false,
        };
        let mob_drops = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_DROPS);
        let (dying, stacks) = armor_stand_dying_drops(stand, at, mob_drops, dying, |table| {
            if !self.common.res.items().has_loot_table(table) {
                return Vec::new();
            }
            let subject = Subject::Store { key, baby: false };
            let roll = EntityRoll {
                table,
                origin: Some([at.x, at.y, at.z]),
                this: Some(&subject),
                damage: Some(DamageRoll {
                    kind: damage_type,
                    source_pos: None,
                }),
                ask: ask_entity.zip(source.as_ref()).map(|(entity, source)| {
                    crate::game::loot_rolls::EntityAsk {
                        entity,
                        source,
                        attacker: ask_attacker,
                    }
                }),
                ..EntityRoll::default()
            };
            match self.roll_entity_loot(lp, &roll) {
                Ok(stacks) => stacks,
                Err(error) => {
                    log::error!("armor stand loot of {table}: {error}");
                    Vec::new()
                }
            }
        });
        self.drop_death_items(
            lp,
            &dying,
            stacks
                .into_iter()
                .map(|(stack, at)| (stack, at, 0))
                .collect(),
            10,
            |_, _lp| None,
        );
    }
    pub(in crate::game) fn remove_armor_stand_after(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        effects: impl FnOnce(&mut Self, &mut ServerTurn),
    ) -> bool {
        let Some(id) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return false;
        };
        self.with_vehicle_removal_effects(
            lp,
            super::commands::Target::Stand(id),
            effects,
            |game, lp| {
                if lp.common.lv.bodies.armor_stands.contains(key) {
                    game.edit_server(lp).remove(key, RemovalReason::Killed);
                    lp.common.lv.bodies.remove(Family::ArmorStand, key);
                    crate::game::record_departure!(lp.common.lv.dim(), id, TYPE_ID, None);
                }
            },
        )
        .is_some()
    }

    /// `ArmorStand.hurtServer` for a command's damage of `damage_type` from the
    /// causing entity `causing`, up to its sources that act and still return
    /// false: a blast breaks the stand (`brokenByAnything`, `kill`), fire that
    /// ignites stands lights it (or burns a burning one 0.15), and burning
    /// takes 4 health, all returning false. A source in
    /// `#can_break_armor_stand` or `#always_kills_armor_stands` hurts the
    /// stand as a player's hit does and returns true; every other source is
    /// refused (false), as `/damage` fails for it in vanilla.
    pub fn command_damage_stand(
        &mut self,
        lp: &mut ServerTurn,
        id: u32,
        damage_type: &str,
        causing: Option<super::commands::Target>,
    ) -> bool {
        let direct = causing
            .and_then(|target| self.network_entity_id(lp, target))
            .unwrap_or(0) as u32;
        self.hurt_armor_stand(lp, id, damage_type, causing, direct, None)
    }
    /// `ArmorStand.hurtServer`: shared damage entry for commands and projectiles.
    pub(in crate::game) fn hurt_armor_stand(
        &mut self,
        lp: &mut ServerTurn,
        id: u32,
        damage_type: &str,
        causing: Option<super::commands::Target>,
        direct: u32,
        position: Option<[f64; 3]>,
    ) -> bool {
        use super::commands::Target;
        if stand_key_by_id(lp, id).is_none() {
            return false;
        }
        let Some(kind) = self.common.health_resources.damage.id(damage_type) else {
            return false;
        };
        let tagged = |game: &Self, tag: &str| game.health_resources.damage.in_tag(kind, tag);
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
            && matches!(causing, Some(Target::Mob(_)))
        {
            return false;
        }
        if tagged(self, "minecraft:bypasses_invulnerability") {
            self.kill_target(lp, Target::Stand(id));
            return false;
        }
        // Entity.isInvulnerableToBase: the flag, unless a creative player hits.
        let creative = match causing {
            Some(Target::Player) => lp.common.pl.creative,
            Some(Target::Guest(conn)) => self
                .command_guest_read(lp, conn)
                .is_some_and(|g| g.creative()),
            _ => false,
        };
        let causing_id = causing
            .and_then(|target| self.network_entity_id(lp, target))
            .unwrap_or(0) as u32;
        let invulnerable = self.saved_refuses_damage(lp, id, damage_type, creative);
        let source = sunrise_sim::health::HurtSource {
            damage_type,
            causing: causing_id as i32,
            direct: direct as i32,
            position,
            direct_type: None,
        };
        if super::entity_server::damage_level_of!(lp;
            self,
            lp.pl.combat.0.attack(),
            no_push,
            None
        )
        .invulnerability_check(
            sunrise_sim::health::Hurting::ArmorStand(id as i32, source),
            invulnerable,
        ) {
            return false;
        }
        // Re-locate after invulnerability hooks may have removed or moved the stand.
        let Some(key) = stand_key_by_id(lp, id) else {
            return false;
        };
        let Some((base, a)) = stand_row(lp, key) else {
            return false;
        };
        let (mod_fire_immune, invisible, marker) = (a.mod_fire_immune, a.invisible, a.marker);
        let on_fire = a.is_on_fire(base.fire_ticks);
        if (mod_fire_immune && tagged(self, "minecraft:is_fire"))
            || invisible
            || marker
            || self.stand_immune_to_damage(lp, key, damage_type, causing)
        {
            return false;
        }
        // ArmorStand.hurtServer attributes its game events to the source entity.
        let by = match causing {
            Some(Target::Player | Target::Guest(_) | Target::Mob(_)) => causing,
            _ => None,
        };
        let (explosion, ignites, burns) = (
            tagged(self, "minecraft:is_explosion"),
            tagged(self, "minecraft:ignites_armor_stands"),
            tagged(self, "minecraft:burns_armor_stands"),
        );
        let (breaks, always_kills) = (
            tagged(self, "minecraft:can_break_armor_stand"),
            tagged(self, "minecraft:always_kills_armor_stands"),
        );
        if explosion {
            self.break_armor_stand_by_anything(lp, key, damage_type, causing_id);
            return false;
        }
        if ignites {
            if mod_fire_immune {
                return false;
            }
            if on_fire {
                self.cause_stand_damage(lp, key, 0.15, damage_type, causing_id);
            } else {
                // igniteForSeconds(5.0f): at least 100 ticks, and clearFreeze.
                let ticks = lp
                    .common
                    .lv
                    .store
                    .base(key)
                    .map_or(100, |b| b.fire_ticks.max(100));
                if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
                    actor.set_fire_ticks(ticks);
                }
                let _ = self.edit_server(lp).mutate_raw(key, |slot| {
                    if let Some(sunrise_core::nbt::Tag::Compound(map)) = slot {
                        map.remove(&"TicksFrozen".into());
                    }
                });
                self.sync_stand_vitals(lp, key);
            }
            return false;
        }
        if burns
            && lp
                .common
                .lv
                .bodies
                .armor_stands
                .get(key)
                .is_some_and(|a| a.health > 0.5)
        {
            self.cause_stand_damage(lp, key, 4.0, damage_type, causing_id);
            return false;
        }
        if !breaks && !always_kills {
            return false;
        }
        // A causing player who may not build (adventure, spectator) cannot.
        let may_build = match causing {
            Some(Target::Player) => self.may_build(lp),
            Some(Target::Guest(conn)) => self
                .command_guest_read(lp, conn)
                .is_none_or(|g| g.mode.abilities.may_build),
            _ => true,
        };
        if !may_build {
            return false;
        }
        self.break_armor_stand_by_hit(lp, key, creative, always_kills, by, damage_type, causing_id)
    }
    /// `EnchantmentHelper.isImmuneToDamage` for the stand `key`: whether an
    /// enchantment on an active equipment slot has a `minecraft:damage_immunity`
    /// effect whose requirements hold for `damage_type` and `causing`.
    pub(in crate::game::server_side) fn stand_immune_to_damage(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        damage_type: &str,
        causing: Option<super::commands::Target>,
    ) -> bool {
        let mut checks = Vec::new();
        let Some((_, stand)) = stand_row(lp, key) else {
            return false;
        };
        for (stack, slot) in stand.equipment.iter().zip(ArmorStand::SLOTS) {
            let Some(stack) = stack else { continue };
            let armor = matches!(slot, "head" | "chest" | "legs" | "feet");
            let hand = matches!(slot, "mainhand" | "offhand");
            for (id, level) in stack.enchantments() {
                let Some(def) = self.common.res.stations().enchantments.get(id) else {
                    continue;
                };
                if !def.slots.iter().any(|s| {
                    s == slot || s == "any" || (s == "armor" && armor) || (s == "hand" && hand)
                }) {
                    continue;
                }
                let immunity = &def.effects["minecraft:damage_immunity"];
                for entry in immunity.as_array().into_iter().flatten() {
                    checks.push((entry.get("requirements").cloned(), *level));
                }
            }
        }
        if checks.is_empty() {
            return false;
        }
        let attack = self.current_attack(lp);
        let causing = causing
            .and_then(|target| self.network_entity_id(lp, target))
            .unwrap_or(0);
        let source = attack.player_source(damage_type, causing);
        let clocks = self.common.ui.clocks.loot_values();
        let mut ctx = attack.enchantment_context(source, "minecraft:armor_stand");
        ctx.clocks = Some(&clocks);
        let ench = &self.common.res.stations().enchantments;
        let rng = lp.common.lv.world.random.get_mut();
        for (req, level) in checks {
            if req.is_none_or(|r| match ench.condition(&r, level, &ctx, rng) {
                Ok(held) => held,
                Err(error) => {
                    log::warn!("armor stand enchantment condition refused: {error}");
                    false
                }
            }) {
                return true;
            }
        }
        false
    }
    /// `ArmorStand.causeDamage`: the health less `amount`, broken by anything
    /// at 0.5 or less.
    pub(in crate::game::server_side) fn cause_stand_damage(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        amount: f32,
        damage_type: &str,
        causing: u32,
    ) {
        let Some((base, stand)) = stand_row(lp, key) else {
            return;
        };
        let (at, health) = (base.position(), stand.health - amount);
        if health <= 0.5 {
            self.break_armor_stand_by_anything(lp, key, damage_type, causing);
        } else {
            if let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) {
                stand.health = health;
            }
            self.sync_stand_vitals(lp, key);
            self.stand_game_event(
                lp,
                "minecraft:entity_damage",
                [at.x, at.y, at.z],
                self.level_entity(lp, causing as i32),
            );
        }
    }
    /// `ArmorStand.brokenByAnything`, then `kill`.
    pub fn break_armor_stand_by_anything(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        damage_type: &str,
        causing: u32,
    ) -> bool {
        let Some((base, stand)) = stand_row(lp, key) else {
            return false;
        };
        let (id, pos) = (base.id.get(), base.position());
        let a = stand.clone();
        let at = pos.components();
        let removed = self.remove_armor_stand_after(lp, key, |game, lp| {
            game.server_play_sound("minecraft:entity.armor_stand.break", at, 1.0, 1.0);
            game.armor_stand_death_drops(lp, key, &a, damage_type, causing);
            let (pos, drops) = broken_armor_stand_equipment(a, Vec3::new(at[0], at[1], at[2]));
            for stack in drops {
                game.pop_resource(lp, pos, stack);
            }
            lp.common
                .lv
                .world
                .modified
                .insert((pos[0] >> 4, pos[2] >> 4));
        });
        if removed {
            let source = self
                .level_entity(lp, causing as i32)
                .or(Some(super::commands::Target::Stand(id)));
            self.entity_killed_event_by(lp, at, source);
        }
        removed
    }
    /// The end of `ArmorStand.hurtServer` for `#can_break_armor_stand` or `#always_kills_armor_stands`.
    pub(in crate::game) fn break_armor_stand_by_hit(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        creative: bool,
        always_kills: bool,
        by: Option<super::commands::Target>,
        damage_type: &str,
        causing_id: u32,
    ) -> bool {
        let time = self.level_data.game_time;
        let Some((base, stand)) = stand_row(lp, key) else {
            return false;
        };
        let id = base.id.get() as i32;
        let at = base.position();
        let at = [at.x, at.y, at.z];
        if creative {
            let (width, height) = stand_box(stand);
            if !self.remove_armor_stand_after(lp, key, |game, lp| {
                game.server_play_sound("minecraft:entity.armor_stand.break", at, 1.0, 1.0);
                game.show_breaking_particles(lp, at, f64::from(width), f64::from(height));
            }) {
                return false;
            }
            self.stand_game_event(lp, "minecraft:entity_die", at, by);
            return true;
        }
        if time - stand.last_hit > 5 && !always_kills {
            self.lan_entity_event(lp, id, 32, at);
            self.stand_game_event(lp, "minecraft:entity_damage", at, by);
            if let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) {
                stand.last_hit = time;
            }
            return true;
        }
        let a = stand.clone();
        let removed = self.remove_armor_stand_after(lp, key, |game, lp| {
            let (width, height) = stand_box(&a);
            let center = [at[0], at[1] + if a.small { 0.4875 } else { 0.9875 }, at[2]];
            let mut stand = ItemStack::new("minecraft:armor_stand", 1);
            if let Some(name) = &a.custom_name {
                stand
                    .data_mut()
                    .set_loot_name("minecraft:custom_name", &name.component());
            }
            game.spawn_item(lp, stand, center, [0.0; 3], 10);
            game.server_play_sound("minecraft:entity.armor_stand.break", at, 1.0, 1.0);
            game.armor_stand_death_drops(lp, key, &a, damage_type, causing_id);
            for stack in a.equipment.into_iter().flatten() {
                let r = lp.common.lv.world.random.get_mut();
                let v = [
                    f64::from(r.next_float()) * 0.2 - 0.1,
                    0.2,
                    f64::from(r.next_float()) * 0.2 - 0.1,
                ];
                game.spawn_item(lp, stack, center, v, 10);
            }
            game.show_breaking_particles(lp, at, f64::from(width), f64::from(height));
        });
        if removed {
            self.stand_game_event(lp, "minecraft:entity_die", at, by);
        }
        removed
    }
    /// `ArmorStand.showBreakingParticles`: ten oak plank crumbs sent via `server_level_particles`.
    pub(in crate::game::server_side) fn show_breaking_particles(
        &mut self,
        lp: &ServerTurn,
        at: [f64; 3],
        width: f64,
        height: f64,
    ) {
        let Some(state) = self
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:oak_planks")
        else {
            return;
        };
        let centre = [at[0], at[1] + height * (2.0 / 3.0), at[2]];
        let spread = [width / 4.0, height / 4.0, width / 4.0];
        self.server_level_particles(
            &sunrise_sim::lan::server_effects::ServerParticle::block(
                sunrise_level::particle_options::ParticleType::Block,
                state,
            ),
            centre,
            spread,
            0.05,
            10,
            lp,
        );
    }
}
impl crate::game::ServerGame<'_> {
    /// `Equippable.swapWithEquipmentSlot`: right-clicking armor swaps it into
    /// its slot (the worn piece comes back to the hand). It runs on a client
    /// too (`Item.use`), as the prediction the server's slot packets confirm.
    pub(in crate::game) fn equip_from_hand(
        &mut self,
        lp: &mut ServerTurn,
        stack: &ItemStack,
    ) -> bool {
        let Some(info) = self.items().get(&stack.item) else {
            return false;
        };
        let components = self
            .common
            .pack
            .item_models
            .components(&sunrise_sim::item_models::stack_view(stack));
        let Some(equippable) = components.get("minecraft:equippable") else {
            return false;
        };
        let actual = stack
            .data()
            .and_then(|data| data.other("minecraft:equippable"));
        // Only adopt the default-allowed shape here. Restricted or otherwise
        // shaped overrides keep their existing admission until supported.
        let supported = actual.is_none_or(|tag| {
            matches!(tag, sunrise_core::nbt::Tag::Compound(map)
                if map.keys().all(|key| matches!(key.to_string_lossy().as_str(), "slot" | "swappable")))
                && matches!(tag.get("slot"), Some(sunrise_core::nbt::Tag::String(_)))
                && tag.get("swappable").is_none_or(|flag| {
                    sunrise_items::item_data::component_bool(flag).is_some()
                })
        });
        let slot = if supported {
            equippable.get("slot").and_then(serde_json::Value::as_str)
        } else {
            info.equip_slot.as_deref()
        };
        let (index, slot) = match slot {
            Some("head") => (0, "head"),
            Some("chest") => (1, "chest"),
            Some("legs") => (2, "legs"),
            Some("feet") => (3, "feet"),
            _ => return false,
        };
        // The component codec replaces the whole value: an override which
        // omits swappable uses true, rather than its item's prototype flag.
        let swappable = if !supported {
            info.swappable
        } else if let Some(actual) = actual {
            actual
                .get("swappable")
                .and_then(sunrise_items::item_data::component_bool)
                .unwrap_or(true)
        } else {
            equippable
                .get("swappable")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true)
        };
        if !swappable {
            return false;
        }
        let current = lp.common.pl.armor[index].clone();
        // PREVENT_ARMOR_CHANGE (Curse of Binding) outside creative, or the same item.
        if current.as_ref().is_some_and(|c| {
            (world_stations!(self).enchantments.prevents_armor_change(c) && !lp.common.pl.creative)
                || c.same_item_same_components(stack)
        }) {
            return true;
        }
        self.award_stat(lp, "used", &stack.item, 1);
        let swap = swap_with_equipment_slot(stack, current, lp.common.pl.creative);
        lp.common.pl.armor[index] = Some(swap.worn.clone());
        self.player_equipped(lp, slot, Some(&swap.worn));
        *self.common.held_mut(&mut lp.common) = swap.hand;
        if let Some(old) = swap.to_inventory
            && let Some(rest) = self.add_stack_to_inventory(lp, old)
            && !lp.common.pl.creative
            && let Some(eye) = self.common.eye_position(&lp.common)
        {
            self.throw_from_eyes(lp, rest, eye, false, false);
        }
        self.apply_equipment(lp);
        self.swing_arm(lp);
        true
    }
}
/// `ArmorStand.getBbWidth` and `getBbHeight`: a marker has no box, a small stand is half size.
pub(in crate::game) fn stand_box(a: &ArmorStand) -> (f32, f32) {
    match (a.marker, a.small) {
        (true, _) => (0.0, 0.0),
        (false, true) => (0.25, 0.9875),
        (false, false) => (0.5, 1.975),
    }
}
/// `ArmorStand.ignoreExplosion` (an invisible stand), and `hurtServer`
/// refusing an invisible or marker stand: such a stand outlasts any blast.
pub(in crate::game::server_side) fn spared_by_blast(a: &ArmorStand) -> bool {
    a.invisible || a.marker
}

/// `ArmorStand.brokenByAnything`: the equipment, less what curse of vanishing
/// keeps (`PREVENT_EQUIPMENT_DROP`), popped at `blockPosition().above()`.
pub(in crate::game) fn broken_armor_stand_equipment(
    a: ArmorStand,
    at: Vec3,
) -> ([i32; 3], Vec<ItemStack>) {
    let pos = [
        at.x.floor() as i32,
        at.y.floor() as i32 + 1,
        at.z.floor() as i32,
    ];
    let drops = a
        .equipment
        .into_iter()
        .flatten()
        .filter(|stack| stack.enchantment_level("minecraft:vanishing_curse") == 0)
        .collect();
    (pos, drops)
}
#[cfg(test)]
pub(in crate::game) mod swap_tests {
    use super::*;
    fn stack(item: &str, count: u32) -> ItemStack {
        ItemStack::new(item, count)
    }
    #[test]
    fn disabled_slots_lock_by_filter_flag() {
        let mut a = ArmorStand::new(sunrise_core::geometry::Vec3::ZERO, 0.0);
        // Hands need arms.
        assert!(a.is_disabled(0) && a.is_disabled(1));
        a.show_arms = true;
        assert!(!a.is_disabled(0) && !a.is_disabled(1));
        // Bit 4 locks the head (equipment index 5), bit 5 the off hand (1).
        a.disabled_slots = (1 << 4) | (1 << 5);
        assert!(a.is_disabled(5) && a.is_disabled(1));
        assert!(!a.is_disabled(4) && !a.is_disabled(0));
        // Taking (+8) from a filled slot and putting (+16) into an empty one.
        a.disabled_slots = (1 << (3 + 8)) | (1 << (1 + 16));
        assert!(!a.swap_locked(4), "an empty chest slot is not take-locked");
        a.equipment[4] = Some(stack("minecraft:iron_chestplate", 1));
        assert!(a.swap_locked(4));
        assert!(a.swap_locked(2), "an empty feet slot is put-locked");
        a.equipment[2] = Some(stack("minecraft:iron_boots", 1));
        assert!(!a.swap_locked(2));
    }
    #[test]
    fn creative_swap_gives_the_worn_piece_to_the_hand() {
        let swap = swap_with_equipment_slot(
            &stack("minecraft:diamond_chestplate", 1),
            Some(stack("minecraft:iron_chestplate", 1)),
            true,
        );
        assert_eq!(swap.worn, stack("minecraft:diamond_chestplate", 1));
        assert_eq!(swap.hand, Some(stack("minecraft:iron_chestplate", 1)));
        assert_eq!(swap.to_inventory, None);
    }
    #[test]
    fn creative_equip_with_nothing_worn_keeps_the_hand() {
        let swap = swap_with_equipment_slot(&stack("minecraft:diamond_helmet", 1), None, true);
        assert_eq!(swap.worn, stack("minecraft:diamond_helmet", 1));
        assert_eq!(swap.hand, Some(stack("minecraft:diamond_helmet", 1)));
    }
    #[test]
    fn survival_swap_gives_the_worn_piece_or_empties_the_hand() {
        let worn = Some(stack("minecraft:iron_boots", 1));
        let swap = swap_with_equipment_slot(&stack("minecraft:diamond_boots", 1), worn, false);
        assert_eq!(swap.hand, Some(stack("minecraft:iron_boots", 1)));
        let swap = swap_with_equipment_slot(&stack("minecraft:diamond_boots", 1), None, false);
        assert_eq!(swap.hand, None);
    }
    #[test]
    fn a_larger_stack_wears_one_and_sends_the_old_piece_to_the_inventory() {
        // Armour stacks past one only with a max_stack_size component.
        let worn = Some(stack("minecraft:leather_helmet", 1));
        let swap =
            swap_with_equipment_slot(&stack("minecraft:golden_helmet", 3), worn.clone(), false);
        assert_eq!(swap.worn, stack("minecraft:golden_helmet", 1));
        assert_eq!(swap.hand, Some(stack("minecraft:golden_helmet", 2)));
        assert_eq!(swap.to_inventory, worn);
        let swap =
            swap_with_equipment_slot(&stack("minecraft:golden_helmet", 3), worn.clone(), true);
        assert_eq!(swap.hand, Some(stack("minecraft:golden_helmet", 3)));
        assert_eq!(swap.to_inventory, worn);
    }
}
#[cfg(test)]
pub(in crate::game) mod burn_drop_tests {
    use super::*;
    #[test]
    fn only_visible_non_marker_stands_are_broken_by_blasts() {
        let mut stand = ArmorStand::new(Vec3::new(0.5, 64.0, 0.5), 0.0);
        assert!(!spared_by_blast(&stand));
        stand.invisible = true;
        assert!(spared_by_blast(&stand));
        stand.invisible = false;
        stand.marker = true;
        assert!(spared_by_blast(&stand));
    }
    #[test]
    fn burnt_equipment_drops_above_the_block_and_vanishing_items_do_not_drop() {
        let at = Vec3::new(-0.1, 4.8, 0.0);
        let mut stand = ArmorStand::new(at, 0.0);
        let kept = ItemStack::new("minecraft:diamond_boots", 1);
        let mut vanished = ItemStack::new("minecraft:diamond_helmet", 1);
        vanished
            .data_mut()
            .enchantments
            .push(("minecraft:vanishing_curse".into(), 1));
        stand.equipment[0] = Some(kept.clone());
        stand.equipment[1] = Some(vanished);
        let (pos, drops) = broken_armor_stand_equipment(stand, at);
        assert_eq!(pos, [-1, 5, 0]);
        assert_eq!(drops, vec![kept]);
    }
    #[test]
    fn a_broken_stand_pops_body_and_saddle_after_the_other_six_slots() {
        use sunrise_items::equipment::{BODY, HEAD, MAINHAND, SADDLE};
        let at = Vec3::new(0.5, 4.0, 0.5);
        let mut stand = ArmorStand::new(at, 0.0);
        let stacks: Vec<_> = [SADDLE, BODY, HEAD, MAINHAND]
            .into_iter()
            .map(|slot| {
                let mut stack = ItemStack::new("minecraft:stone", 1 + slot as u32);
                stack.damage = slot as u32;
                stand.equipment[slot] = Some(stack.clone());
                (slot, stack)
            })
            .collect();
        let (_, drops) = broken_armor_stand_equipment(stand, at);
        let order = |slots: [usize; 4]| {
            slots
                .map(|s| {
                    stacks
                        .iter()
                        .find(|(slot, _)| *slot == s)
                        .unwrap()
                        .1
                        .clone()
                })
                .to_vec()
        };
        assert_eq!(drops, order([MAINHAND, HEAD, BODY, SADDLE]));
    }
}
#[cfg(test)]
pub(in crate::game) mod push_tests {
    use super::super::minecarts::CartKind;
    use super::*;

    /// A stand at the origin and a cart at `cart_at`, with the cart's 0.98 by 0.7 box.
    fn boxes(cart_at: Vec3) -> (Aabb, Aabb) {
        let stand = ArmorStand::new(Vec3::ZERO, 0.0);
        let cart = Aabb::new(
            Vec3::new(cart_at.x - 0.49, cart_at.y, cart_at.z - 0.49),
            Vec3::new(cart_at.x + 0.49, cart_at.y + 0.7, cart_at.z + 0.49),
        );
        (stand.bounds_at(Vec3::ZERO), cart)
    }

    #[test]
    fn a_rideable_minecart_inside_the_0_2_gate_is_shoved() {
        // 0.25² is inside the 0.2 gate; 0.5² is not. The function's Some/None is the check.
        let near = Vec3::new(0.25, 0.0, 0.0);
        let far = Vec3::new(0.5, 0.0, 0.0);
        let (stand_box, cart_box) = boxes(near);
        let shove = armor_stand_cart_shove(
            Vec3::ZERO,
            stand_box,
            near,
            cart_box,
            CartKind::Rideable,
            false,
        )
        .expect("a rideable cart 0.25 away is shoved");
        // AbstractMinecart.push: gap 0.25, length 0.25, pow capped at 1, then 0.1F * 0.5.
        // The cart moves east, away from the stand; the stand takes a quarter west.
        let scale = f64::from(0.1_f32) * 0.5;
        assert_eq!(shove.cart_x, scale);
        assert_eq!(shove.cart_z, 0.0);
        assert_eq!(shove.stand_x, -scale / 4.0);
        assert_eq!(shove.stand_z, 0.0);

        let (stand_box, cart_box) = boxes(far);
        assert!(
            armor_stand_cart_shove(
                Vec3::ZERO,
                stand_box,
                far,
                cart_box,
                CartKind::Rideable,
                false
            )
            .is_none(),
            "past 0.2 the cart stays"
        );
        for kind in [
            CartKind::Chest,
            CartKind::Hopper,
            CartKind::Furnace,
            CartKind::Tnt,
            CartKind::CommandBlock,
            CartKind::Spawner,
        ] {
            let (stand_box, cart_box) = boxes(near);
            assert!(
                armor_stand_cart_shove(Vec3::ZERO, stand_box, near, cart_box, kind, false)
                    .is_none(),
                "{} is not a rideable minecart",
                kind.id()
            );
        }
        let (stand_box, cart_box) = boxes(near);
        assert!(
            armor_stand_cart_shove(
                Vec3::ZERO,
                stand_box,
                near,
                cart_box,
                CartKind::Rideable,
                true
            )
            .is_none(),
            "a cart does not shove the stand riding it"
        );
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::entity_common::EntityCommonGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

use sunrise_gameplay_common::game::player_equip::PlayerEquipGameExt2 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
