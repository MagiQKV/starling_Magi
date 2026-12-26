use super::{R, Target, err};
pub(in crate::game::server_side) use crate::game::commands::data::DataRef;
use crate::game::commands::data::set_key;
use crate::game::commands::data::strip_finalize_tree;
pub(in crate::game::server_side) use crate::game::commands::data::summon_type_name;
use sunrise_core::nbt::{Compound, Tag};
#[allow(unused_imports)]
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::native_entity_base::owned;
use sunrise_gameplay_common::game::potions_common::area_effect_cloud_to_nbt;
#[allow(unused_imports)]
use sunrise_level::containers::BlockEntity;
#[allow(unused_imports)]
use sunrise_sim::{
    entity_nbt,
    save::{self, random_uuid},
};

/// The saved fields `Entity.load` and `AreaEffectCloud.readAdditionalSaveData`
/// read, including common fields Sunrise does not model for clouds. A command
/// may change these; any other top-level key is not saved entity data.
const CLOUD_SAVED_KEYS: &[&str] = &[
    "id",
    "UUID",
    "Pos",
    "Motion",
    "Rotation",
    "fall_distance",
    "Fire",
    "Air",
    "OnGround",
    "Invulnerable",
    "PortalCooldown",
    "NoGravity",
    "CustomName",
    "CustomNameVisible",
    "Silent",
    "Glowing",
    "HasVisualFire",
    "Tags",
    "Age",
    "Duration",
    "Radius",
    "WaitTime",
    "ReapplicationDelay",
    "DurationOnUse",
    "RadiusOnUse",
    "RadiusPerTick",
    "potion_duration_scale",
    "potion_contents",
    "custom_particle",
];

impl crate::game::ServerGame<'_> {
    /// `Entity.load` of new data (`EntityDataAccessor.setData`): the entity is
    /// rebuilt from its compound, keeping its id and UUID. Also what
    /// `TypedEntityData.loadInto` is: a spawn egg's data on the mob it spawned.
    pub fn apply_entity_nbt(&mut self, t: Target, mut tag: Tag) -> R<()> {
        let stale = || err("commands.data.merge.failed", &[]);
        // `Entity.load` keeps only the fields it reads, so vanilla drops a key it
        // does not know on `EntityDataAccessor.setData` (and on
        // `TypedEntityData.loadInto`). `sunrise:finalize` is worldgen's, and
        // `Game::load_mob` would run the finalize it asks for on the next load.
        strip_finalize_tree(&mut tag);
        // `Entity.load`'s `setPos` moves the entity in its section storage like any other write.
        let before = self.target_position(t);
        // Entity.load does not read Passengers: the live riders stay, and the
        // merged compound keeps the raw key of the saved entity it loads into
        // (or its absence), whatever the entity family. A `/data merge` reads
        // the live tree first, so storing that tree would save a copy of the
        // riders and the next read would append them again. Players and the
        // unsaved targets have no compound to write here.
        let kept_passengers = match t {
            Target::Player
            | Target::Guest(_)
            | Target::Hook(_)
            | Target::DragonPart(_)
            | Target::General(_) => None,
            Target::Mob(id)
            | Target::Item(id)
            | Target::Orb(id)
            | Target::Projectile(id)
            | Target::Stand(id)
            | Target::Frame(id)
            | Target::Painting(id)
            | Target::Boat(id)
            | Target::Cart(id)
            | Target::Other(id)
            | Target::Fangs(id)
            | Target::Crystal(id)
            | Target::Dragon(id)
            | Target::Tnt(id)
            | Target::Cushion(id)
            | Target::Falling(id)
            | Target::Rocket(id)
            | Target::Trident(id)
            | Target::Spawner(id)
            | Target::Cloud(id)
            | Target::Bolt(id)
            | Target::Knot(id) => Some(
                self.common
                    .persist
                    .raw
                    .get(&id)
                    .and_then(|raw| raw.get("Passengers"))
                    .cloned(),
            ),
        };
        match t {
            // EntityDataAccessor.setData: players can't be modified, guests neither.
            Target::Player | Target::Guest(_) => {
                return Err(err("commands.data.entity.invalid", &[]));
            }
            Target::Mob(id) => {
                Self::normalize_loaded_mob_tags(&mut tag);
                let uuid = self.uuid_for(id);
                let kind = self
                    .common
                    .entities
                    .mobs
                    .iter()
                    .find(|m| m.core.id == id)
                    .map(|m| m.kind.id.clone());
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
                if let Some(k) = kind {
                    set_key(&mut tag, "id", Tag::String(k.as_str().into()));
                }
                let mut new = entity_nbt::mob_from_nbt(
                    &tag,
                    self.common.res.mob_types(),
                    id,
                    Some(self.common.pack.assets.registry),
                )
                .ok_or_else(stale)?;
                sunrise_sim::mobs::armor::prepare(&new, self.common.motion.attributes());
                self.resolve_loaded_profession(&mut new);
                entity_nbt::read_mob_variants(&mut new, &tag, self.world_variants());
                let unresolved = self
                    .stations()
                    .professions
                    .state_index(&new.extra.profession)
                    .is_none();
                if let Some(slot) = self
                    .common
                    .entities
                    .mobs
                    .iter_mut()
                    .find(|m| m.core.id == id)
                {
                    // LivingEntity.readAdditionalSaveData only replaces a decoded
                    // Brain. A missing or unreadable memory map is not an empty map.
                    let unreadable_brain = !matches!(
                        tag.get("Brain").and_then(|brain| brain.get("memories")),
                        Some(Tag::Compound(_))
                    );
                    let keep_liked_player =
                        unreadable_brain && slot.species() == sunrise_sim::mobs::Species::Allay;
                    // Runtime identity and lifetime stay on the resident owner.
                    new.core.join = slot.core.join;
                    new.random = slot.random.clone();
                    let old = sunrise_sim::join_seq::store_back(slot, new);
                    // Entity.load does not replace the live passenger graph or
                    // the runtime seating state, even for an off-level vehicle.
                    slot.extra.mount = old.extra.mount;
                    slot.extra.rider = old.extra.rider;
                    slot.extra.passenger = old.extra.passenger;
                    slot.extra.vehicle_order = old.extra.vehicle_order;
                    slot.extra.seat = old.extra.seat;
                    slot.extra.vehicle_body = old.extra.vehicle_body;
                    slot.extra.boarding_cooldown = old.extra.boarding_cooldown;
                    slot.rider = old.rider;
                    // Runtime-only state (AI, animation) carries over.
                    // Reset saved armadillo sensors from the resident random.
                    if slot.species() == sunrise_sim::mobs::Species::Armadillo
                        && tag.get("Brain").is_some()
                    {
                        sunrise_sim::mobs::armadillo::delay_sensors(slot);
                    }
                    // Entity.load keeps the unsaved Allay.jukeboxPos and
                    // DATA_DANCING of the entity it loads into.
                    if slot.species() == sunrise_sim::mobs::Species::Allay {
                        slot.extra.flag = old.extra.flag;
                        if let (Some(st), Some(was)) =
                            (slot.extra.allay.as_mut(), old.extra.allay.as_ref())
                        {
                            st.jukebox = was.jukebox;
                        }
                    }
                    if keep_liked_player {
                        slot.extra.tame = old.extra.tame;
                        slot.extra.owner = old.extra.owner;
                        if let (Some(st), Some(was)) =
                            (slot.extra.allay.as_mut(), old.extra.allay.as_ref())
                        {
                            st.liked_player_ttl = was.liked_player_ttl;
                        }
                    }
                    // LivingEntity's damage cooldown and previous-hit amount
                    // are runtime state. Entity's separate immunity window is
                    // loaded from the saved `invulnerable_time` key above.
                    slot.invulnerable = old.invulnerable;
                    slot.last_hurt = old.last_hurt;
                    // Entity.isInPowderSnow isn't saved data either: a skeleton in
                    // powder snow stays afflicted through a merge.
                    slot.in_powder_snow = old.in_powder_snow;
                    // Entity.load updates saved data on the existing entity;
                    // lastTradedPlayer is transient and survives a live NoAI edit.
                    if slot.species() == sunrise_sim::mobs::Species::Villager {
                        sunrise_sim::mobs::villager::ext_mut(slot).last_traded_player =
                            sunrise_sim::mobs::villager::ext(&old)
                                .and_then(|ext| ext.last_traded_player);
                    }
                    if slot.species() == sunrise_sim::mobs::Species::Shulker {
                        sunrise_sim::mobs::shulker::keep_eased_peek(slot, &old);
                    }
                    if unreadable_brain
                        && let (Some(st), Some(was)) =
                            (slot.extra.warden.as_mut(), old.extra.warden)
                    {
                        st.brain = was.brain;
                    }
                    slot.ai = old.ai;
                    // Mob.readAdditionalSaveData updates persistent home fields,
                    // while retaining the rest of the live AI/runtime state.
                    entity_nbt::read_mob_home(slot, &tag);
                    slot.extra.generic_attributes = old.extra.generic_attributes;
                    // LivingEntity.lastEquipmentItems is runtime state Entity.load
                    // keeps: the next tick swaps the archetype modifiers.
                    slot.extra.adopted_body = old.extra.adopted_body;
                    slot.age = old.age;
                    slot.previous = slot.core.position;
                    // Wolf.readAdditionalSaveData initializes persistent anger at
                    // the live level clock, just as load_mob does on admission.
                    if slot.species() == sunrise_sim::mobs::Species::Wolf {
                        sunrise_sim::mobs::adopt_anger_end(slot, self.common.world.game_time);
                    } else {
                        // `readPersistentAngerSaveData` set the end time as written.
                        slot.extra.anger_stamp = Some((slot.extra.anger, slot.age));
                    }
                }
                self.merge_portal_cooldown(id, &tag);
                if unresolved {
                    self.close_opaque_merchant(id);
                }
            }
            Target::Other(id) => {
                let i = self
                    .server
                    .others
                    .0
                    .iter()
                    .position(|o| o.id == id)
                    .ok_or_else(stale)?;
                let slot = &self.server.others.0[i];
                let mut new = self
                    .other_from_nbt(&mut tag, id, &slot.kind)
                    .ok_or_else(stale)?;
                new.join = slot.join;
                if let Some(display) = &new.display {
                    crate::game::persist::display::strip_display_nbt(display, &mut tag);
                    self.common.persist.force_meta(id, 8);
                }
                self.server.others.0.update(i, |slot| *slot = new);
                // `EntityDataAccessor.setData` keeps the entity's UUID.
                set_key(&mut tag, "UUID", Tag::IntArray(self.uuid_for(id).to_vec()));
            }
            Target::Item(id) => {
                let mut new = entity_nbt::item_entity_from_nbt(&tag, id, 0.0).ok_or_else(stale)?;
                if let Some(slot) = self
                    .common
                    .entities
                    .dropped
                    .iter_mut()
                    .find(|e| e.core.id == id)
                {
                    new.core.join = slot.core.join;
                    new.bob_offset = slot.bob_offset;
                    new.random = slot.random.clone();
                    new.synced_fire = slot.synced_fire;
                    sunrise_sim::join_seq::store_back(slot, new);
                }
            }
            Target::Fangs(id) => {
                let owner = self.loaded_fangs_owner(&tag);
                let at = entity_nbt::position(&tag).ok_or_else(stale)?;
                if let Some(i) = self
                    .common
                    .entities
                    .fangs
                    .list
                    .iter()
                    .position(|e| e.id == id)
                {
                    self.common.entities.fangs.list.update(i, |f| {
                        f.pos = [at.x, at.y, at.z];
                        f.motion = entity_nbt::loaded_motion(&tag);
                        f.fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                        f.has_visual_fire = entity_nbt::flag(&tag, "HasVisualFire");
                        f.yaw = entity_nbt::rotation(&tag)[0];
                        f.warmup = sunrise_sim::save::number(tag.get("Warmup")).unwrap_or(0) as i32;
                        f.owner = owner;
                    });
                }
            }
            Target::Stand(id) => {
                let mut new = entity_nbt::armor_stand_from_nbt(&tag, id).ok_or_else(stale)?;
                if let Some(slot) = self
                    .common
                    .entities
                    .armor_stands
                    .iter_mut()
                    .find(|a| a.core.id == id)
                {
                    // Entity.load keeps the existing entity's firstTick state
                    // and its place in the level's join order.
                    new.first_tick = slot.first_tick;
                    new.random = slot.random.clone();
                    new.body_yaw = slot.body_yaw;
                    new.core.join = slot.core.join;
                    sunrise_sim::join_seq::store_back(slot, new);
                }
                self.merge_portal_cooldown(id, &tag);
            }
            Target::Frame(id) => {
                let mut new = entity_nbt::item_frame_from_nbt(&tag, id).ok_or_else(stale)?;
                if let Some(i) = self
                    .common
                    .entities
                    .item_frames
                    .iter()
                    .position(|f| f.id == id)
                {
                    let old = &self.common.entities.item_frames[i];
                    // Entity.load cannot change the runtime type; saveWithoutId
                    // deliberately omitted the decoder's type discriminator.
                    new.glow = old.glow;
                    new.join = old.join;
                    // ItemFrame.readAdditionalSaveData: ItemStack.matches includes
                    // count, item and components, before adopting the new stack.
                    // It compares the stack as read; setItem keeps one of it
                    // only after, as `new.item` already does.
                    let read = tag.get("Item").and_then(save::item_from_nbt);
                    if old.item.as_ref().is_some_and(|a| {
                        read.as_ref()
                            .is_none_or(|b| a.count != b.count || !a.same_item_same_components(b))
                    }) {
                        let old = old.clone();
                        self.remove_framed_map(&old);
                    }
                    let item = new.item.take();
                    new.set_item(item);
                    sunrise_sim::join_seq::store_back(
                        &mut self.common.entities.item_frames[i],
                        new,
                    );
                }
            }
            Target::Boat(id) => {
                // AbstractBoat.readAdditionalSaveData over Entity.load: the
                // position, rotation, motion, ground and gravity flags, Fire and chest items.
                let (position, velocity, yaw) =
                    entity_nbt::boat_from_nbt(&tag).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                let i = self
                    .common
                    .entities
                    .boats
                    .iter()
                    .position(|b| b.core.id == id)
                    .ok_or_else(stale)?;
                self.common.entities.boats.update(i, |b| {
                    b.core.position = position;
                    b.previous = position;
                    b.core.velocity = velocity;
                    b.yaw = yaw;
                    b.previous_yaw = yaw;
                    b.pitch = entity_nbt::rotation(&tag)[1];
                    b.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                    b.ground.on_ground = entity_nbt::flag(&tag, "OnGround");
                    b.fire_ticks = crate::game::boats::saved_fire(&tag);
                    b.ticks_frozen =
                        sunrise_gameplay_common::game::boats_common::saved_ticks_frozen(&tag);
                    if b.chest {
                        b.items = save::decode_items(
                            tag.get("Items"),
                            sunrise_gameplay_common::game::boats_common::CHEST_SLOTS,
                        );
                    }
                });
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Falling(id) => {
                // Use load_falling's existing converters, but mutate the resident
                // instance: loading/spawning would allocate a new id and join.
                let (state, position, velocity, age, fall_distance) =
                    entity_nbt::falling_block_from_nbt(&tag).ok_or_else(stale)?;
                let state = self.state_from_nbt(&state).ok_or_else(stale)?;
                let (no_gravity, drop_item) = entity_nbt::falling_block_flags(&tag);
                let damage = sunrise_sim::falling_block::Damage::from_nbt(
                    &tag,
                    self.common.res.facts().get(state).name.ends_with("anvil"),
                );
                let uuid = self.uuid_for(id);
                let index = self
                    .common
                    .entities
                    .falling
                    .iter()
                    .position(|f| f.core.id == id)
                    .ok_or_else(stale)?;
                self.common.entities.falling.update(index, |falling| {
                    falling.state = state;
                    falling.core.position = position;
                    falling.previous = position;
                    falling.core.velocity = velocity;
                    falling.rotation = entity_nbt::loaded_rotation(&tag);
                    falling.age = age;
                    falling.no_gravity = no_gravity;
                    falling.drop_item = drop_item;
                    falling.fall_distance = fall_distance;
                    falling.ground.on_ground = entity_nbt::flag(&tag, "OnGround");
                    falling.fire_ticks = crate::game::boats::saved_fire(&tag);
                    falling.damage = damage;
                    // Keep id/join, start_pos, portal state and stuck multiplier.
                    set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
                    set_key(
                        &mut tag,
                        "id",
                        Tag::String("minecraft:falling_block".into()),
                    );
                    falling.saved = Some(Box::new((uuid, tag.clone())));
                });
            }
            Target::Tnt(id) => {
                // Entity.load and PrimedTnt.readAdditionalSaveData mutate the
                // resident instance; load_tnt would allocate another id/join.
                let position = entity_nbt::position(&tag).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                let default_tnt = self
                    .common
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:tnt");
                let block_state = tag
                    .get("block_state")
                    .and_then(|v| entity_nbt::state_from_nbt(self.common.pack.assets.registry, v));
                let fuse = super::super::persist::tnt_fuse(&tag);
                let effective = |state: Option<sunrise_world::registry::BlockStateId>| {
                    state.filter(|&s| Some(s) != default_tnt)
                };
                let tnt = self
                    .common
                    .entities
                    .tnts
                    .iter_mut()
                    .find(|tnt| tnt.core.id == id)
                    .ok_or_else(stale)?;
                let fuse_changed = tnt.fuse != fuse;
                let block_changed = effective(tnt.block_state) != effective(block_state);
                tnt.core.position = position;
                tnt.previous = position;
                tnt.core.velocity = entity_nbt::motion(&tag);
                tnt.rotation = entity_nbt::rotation(&tag);
                tnt.fuse = fuse;
                tnt.ground.on_ground = entity_nbt::flag(&tag, "OnGround");
                tnt.fall_distance =
                    sunrise_sim::save::float(tag.get("fall_distance")).unwrap_or(0.0);
                tnt.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                tnt.power = entity_nbt::tnt_power(&tag);
                tnt.block_state = block_state;
                if fuse_changed {
                    self.common.persist.force_meta(id, 8);
                }
                if block_changed {
                    self.common.persist.force_meta(id, 9);
                }
                // Runtime id/join, owner binding and guest attribution stay live.
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Orb(id) => {
                // Entity.load and ExperienceOrb.readAdditionalSaveData on the
                // resident orb: its runtime id, join and tick count stay.
                let new = entity_nbt::orbs_from_nbt(&tag)
                    .into_iter()
                    .next()
                    .ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                let orb = self
                    .common
                    .entities
                    .orbs
                    .iter_mut()
                    .find(|o| o.core.id == id)
                    .ok_or_else(stale)?;
                orb.rotation = new.rotation;
                orb.core.position = new.core.position;
                orb.previous = new.previous;
                orb.core.velocity = new.core.velocity;
                orb.value = new.value;
                orb.age = new.age;
                orb.ground.on_ground = new.ground.on_ground;
                orb.count = new.count;
                orb.health = new.health;
                orb.no_gravity = new.no_gravity;
                orb.fall_distance = new.fall_distance;
                orb.fire_ticks = new.fire_ticks;
                orb.air = new.air;
                // Entity.load reads portalCooldown and leaves the portal
                // process as it is.
                if let Some(portal) = self.server.portals.level.entities.get_mut(&id) {
                    portal.cooldown = match tag.get("PortalCooldown") {
                        Some(Tag::Int(cooldown)) => *cooldown,
                        _ => 0,
                    };
                } else {
                    self.restore_portal_cooldown(id, &tag);
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Trident(id) => {
                let loaded = entity_nbt::trident_from_nbt(&tag).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                self.common
                    .entities
                    .tridents
                    .iter_mut()
                    .find(|trident| trident.core.id == id)
                    .ok_or_else(stale)?
                    .load_nbt(loaded, &tag, self.common.pack.assets.registry);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Rocket(id) => {
                let player = self.saved_player_uuid();
                let loaded =
                    entity_nbt::firework_rocket_from_nbt(&tag, player).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                self.common
                    .entities
                    .rockets
                    .iter_mut()
                    .find(|r| r.core.id == id)
                    .ok_or_else(stale)?
                    .load_nbt(loaded);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Cart(id) => {
                let uuid = self.uuid_for(id);
                let i = self
                    .common
                    .entities
                    .carts
                    .iter()
                    .position(|c| c.core.id == id)
                    .ok_or_else(stale)?;
                let mut cart = self.common.entities.carts[i].clone();
                cart.load(&tag).ok_or_else(stale)?;
                sunrise_gameplay_common::game::minecarts::forget_unreadable_display(
                    &mut cart,
                    |t| self.state_from_nbt(t).is_some(),
                );
                if !self.common.store_cart_back(i, cart) {
                    return Err(stale());
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Painting(id) => {
                // Painting.readAdditionalSaveData over HangingEntity's: the
                // facing, the block it hangs on and a known variant
                // (`VariantUtils.readVariant(..).ifPresent`: an unknown or
                // unreadable one keeps the painting's).
                let uuid = self.uuid_for(id);
                let (pos, facing, variant) =
                    entity_nbt::painting_from_nbt(&tag).ok_or_else(stale)?;
                let known = variant.and_then(|key| world_paintings!(self).get(&key).cloned());
                let p = self
                    .common
                    .entities
                    .paintings
                    .iter_mut()
                    .find(|p| p.id == id)
                    .ok_or_else(stale)?;
                (p.pos, p.facing) = (pos, facing);
                if let Some(v) = known {
                    (p.variant, p.asset, p.width, p.height) = (Some(v.id), None, v.width, v.height);
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Projectile(id) => {
                let uuid = self.uuid_for(id);
                let index = self
                    .common
                    .entities
                    .projectiles
                    .iter()
                    .position(|p| p.core.id == id)
                    .ok_or_else(stale)?;
                if let Some(spectral) = self.common.entities.projectiles[index]
                    .arrow
                    .as_ref()
                    .map(|a| a.spectral)
                {
                    self.load_resident_arrow(index, spectral, &tag)
                        .ok_or_else(stale)?;
                    self.common.entities.projectiles.update(index, |p| {
                        p.fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                        p.has_visual_fire = entity_nbt::flag(&tag, "HasVisualFire");
                        if let Some(a) = p.arrow.as_mut() {
                            a.fire_ticks = p.fire_ticks;
                        }
                    });
                } else {
                    let thrown_item = self.common.entities.projectiles[index]
                        .kind
                        .is_throwable_item()
                        .then(|| {
                            entity_nbt::decode_throwable_item_field(&tag, self.common.res.items())
                        });
                    self.common.entities.projectiles.update(index, |p| {
                        if let Some(pos) = entity_nbt::position(&tag) {
                            p.core.position = pos;
                            p.previous = pos;
                        }
                        p.core.velocity = entity_nbt::motion(&tag);
                        let [yaw, pitch] = entity_nbt::rotation(&tag);
                        p.yaw = yaw;
                        p.pitch = pitch;
                        p.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                        p.ground.on_ground = entity_nbt::flag(&tag, "OnGround");
                        p.fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                        p.has_visual_fire = entity_nbt::flag(&tag, "HasVisualFire");
                        if let Some(item) = thrown_item {
                            p.set_thrown_item(item);
                        }
                    });
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Cloud(id) => {
                // `EntityDataAccessor.setData` calls `Entity.load` on a live cloud
                // too (`AreaEffectCloud.readAdditionalSaveData`). Identity, join
                // state and runtime-only fields stay on the resident cloud.
                let index = self
                    .common
                    .entities
                    .breath_clouds
                    .iter()
                    .position(|c| c.id == id)
                    .ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                // `Entity.load` keeps the current position when `Pos` is absent,
                // and clamps a saved one to the world's limits before `setPos`.
                let at = match tag.get("Pos") {
                    Some(_) => {
                        let p = entity_nbt::position(&tag).ok_or_else(stale)?;
                        let p = sunrise_core::geometry::Vec3::new(
                            p.x.clamp(-30_000_512.0, 30_000_512.0),
                            p.y.clamp(-20_000_000.0, 20_000_000.0),
                            p.z.clamp(-30_000_512.0, 30_000_512.0),
                        );
                        if !p.x.is_finite() || !p.y.is_finite() || !p.z.is_finite() {
                            return Err(stale());
                        }
                        p
                    }
                    None => {
                        let c = &self.common.entities.breath_clouds[index];
                        sunrise_core::geometry::Vec3::new(c.at[0], c.at[1], c.at[2])
                    }
                };
                // `potion_cloud_from_nbt` is the spawn decoder and insists on a
                // position; feed it the live-load position it must not invent.
                let mut load_tag = tag.clone();
                set_key(
                    &mut load_tag,
                    "Pos",
                    Tag::List(
                        [at.x, at.y, at.z]
                            .map(|v| Tag::Double(if v == 0.0 { 0 } else { v.to_bits() }))
                            .to_vec(),
                    ),
                );
                let (_, loaded) =
                    crate::game::server_side::potions_server::potion_cloud_from_nbt(&load_tag)
                        .ok_or_else(stale)?;
                // The command snapshot has no live potion contents for a cloud
                // that was never saved (a thrown lingering potion): an edit that
                // does not name them leaves the resident effects and particle.
                let has_contents = tag.get("potion_contents").is_some();
                let has_particle = tag.get("custom_particle").is_some();
                let keep_dragon =
                    self.common.entities.breath_clouds[index].potion.is_none() && !has_contents;
                self.common.entities.breath_clouds.update(index, |c| {
                    let old_victims = std::mem::take(&mut c.victims);
                    let old_from_dragon = c.from_dragon;
                    let old_first_tick = c.first_tick;
                    let old_potion = c.potion.take();
                    c.at = [at.x, at.y, at.z];
                    c.motion = loaded.motion;
                    c.fall_distance = loaded.fall_distance;
                    c.fire_ticks = loaded.fire_ticks;
                    c.radius = loaded.radius;
                    c.age = loaded.age;
                    c.duration = loaded.duration;
                    // A merge is `Entity.load` on the resident cloud, not a
                    // respawn: its first tick and dragon/potion tick family stay.
                    c.first_tick = old_first_tick;
                    if keep_dragon {
                        c.from_dragon = old_from_dragon;
                        c.victims = old_victims;
                        c.potion = None;
                    } else {
                        let mut potion = loaded
                            .potion
                            .expect("potion_cloud_from_nbt always reads potion contents");
                        if let Some(old) = old_potion {
                            if !has_contents {
                                potion.contents = old.contents;
                                potion.color = old.color;
                            }
                            if !has_particle {
                                potion.custom_particle = old.custom_particle;
                            }
                            // Owner, source and victim history are live state
                            // `AreaEffectCloud.readAdditionalSaveData` does not write.
                            potion.owner = old.owner;
                            potion.guest = old.guest;
                            potion.source = old.source;
                            potion.victims = old.victims;
                        }
                        c.potion = Some(potion);
                        c.victims = old_victims;
                    }
                });
                // Keep the raw compound the entity already had, apply only the
                // fields `Entity.load` reads, and drop arbitrary new keys a
                // command supplied. `Passengers` is never read by `Entity.load`.
                let old_raw = self
                    .common
                    .persist
                    .raw
                    .get(&id)
                    .and_then(|tag| match tag {
                        Tag::Compound(raw) => Some(raw.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                let old_keys: Vec<_> = old_raw.keys().cloned().collect();
                let mut raw = old_raw;
                if let Tag::Compound(fields) = &tag {
                    for key in old_keys {
                        if key.to_string_lossy().as_str() != "Passengers"
                            && !fields.contains_key(&key)
                        {
                            raw.remove(&key);
                        }
                    }
                    for (key, value) in fields {
                        let name = key.to_string_lossy();
                        if name.as_str() != "Passengers"
                            && (CLOUD_SAVED_KEYS.contains(&name.as_str()) || raw.contains_key(key))
                        {
                            raw.insert(key.clone(), value.clone());
                        }
                    }
                }
                raw.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
                // SaveWithoutId writes the live, clamped position, never the
                // out-of-bounds value a command supplied.
                raw.insert(
                    "Pos".into(),
                    Tag::List(
                        [at.x, at.y, at.z]
                            .map(|v| Tag::Double(if v == 0.0 { 0 } else { v.to_bits() }))
                            .to_vec(),
                    ),
                );
                tag = Tag::Compound(raw);
            }
            Target::Bolt(id) => {
                Self::normalize_loaded_mob_tags(&mut tag);
                let i = self
                    .common
                    .entities
                    .bolts
                    .iter()
                    .position(|b| b.id == id)
                    .ok_or_else(stale)?;
                self.common.entities.bolts.update(i, |b| b.apply_nbt(&tag));
                self.join_saved_team(id, &tag);
                let mut kept = Compound::new();
                if let Some(tags @ Tag::List(_)) = tag.get("Tags") {
                    kept.insert("Tags".into(), tags.clone());
                }
                if let Some(data @ Tag::Compound(d)) = tag.get("data")
                    && !d.is_empty()
                {
                    kept.insert("data".into(), data.clone());
                }
                tag = Tag::Compound(kept);
            }
            _ => return Err(stale()),
        }
        if let Target::Mob(id)
        | Target::Item(id)
        | Target::Stand(id)
        | Target::Frame(id)
        | Target::Painting(id)
        | Target::Boat(id)
        | Target::Cart(id)
        | Target::Tnt(id)
        | Target::Orb(id)
        | Target::Cushion(id)
        | Target::Trident(id)
        | Target::Rocket(id)
        | Target::Other(id)
        | Target::Fangs(id)
        | Target::Bolt(id)
        | Target::Cloud(id)
        | Target::Projectile(id) = t
        {
            if let Some(kept) = kept_passengers
                && let Tag::Compound(c) = &mut tag
            {
                match kept {
                    Some(passengers) => {
                        c.insert("Passengers".into(), passengers);
                    }
                    None => {
                        c.remove(&"Passengers".into());
                    }
                }
            }
            entity_nbt::sanitize_custom_name(&mut tag);
            self.common.persist.raw.insert(id, tag);
            if let (Some(from), Some(to)) = (before, self.target_position(t)) {
                self.entity_section_moved(id, Some(from), to);
            }
        }
        Ok(())
    }
    pub(in crate::game::server_side) fn entity_tag_in_level(
        &mut self,
        t: Target,
        include_id: bool,
    ) -> Option<Tag> {
        let player_uuid = self.saved_player_uuid();
        let mut tag = match t {
            // `FishingHook.shouldBeSaved` is false, and it keeps no compound here.
            // Neither is saved: `FishingHook.shouldBeSaved` and
            // `EnderDragonPart.shouldBeSaved` are false.
            Target::Hook(_) | Target::DragonPart(_) => return None,
            // Stage 3's save owns the general record; none is saved here.
            Target::General(_) => return None,
            Target::Guest(_) => {
                let mut tag = self.for_player(t, |g| g.player_nbt()).flatten()?;
                // A mob a mod seated on the guest rides it; the player file
                // holds no passenger list, so only this read adds one.
                if let Some(id) = self.player_vehicle_id(t) {
                    self.put_passengers(&mut tag, id);
                }
                tag
            }
            Target::Player => {
                let mut tag = self.player_nbt()?;
                // A mob a mod seated on the local player rides it; the player
                // file holds no passenger list, so only this read adds one.
                if let Some(id) = self.player_vehicle_id(t) {
                    self.put_passengers(&mut tag, id);
                }
                tag
            }
            Target::Mob(id) => {
                // `saveWithoutId` writes the entity as saved, riders under
                // `Passengers`: `/data get` reads the same tree persistence does (#1519).
                let i = self
                    .common
                    .entities
                    .mobs
                    .iter()
                    .position(|m| m.core.id == id)?;
                let mut tag = if include_id {
                    self.mob_tree_nbt(i)
                } else {
                    self.mob_tree_tag_without_id(i)
                };
                let session = self
                    .lan_trade_conn(id)
                    .and_then(|conn| self.lan_trade_session(conn))
                    .or_else(|| {
                        self.common
                            .station
                            .as_ref()
                            .and_then(|s| s.merchant.as_ref())
                            .filter(|m| m.mob == Some(id))
                            .map(|m| &*m.session)
                    });
                if let (Some(session), Tag::Compound(data)) = (session, &mut tag) {
                    data.insert(
                        "Offers".into(),
                        entity_nbt::offers_to_nbt(&session.offers, self.common.res.items()),
                    );
                    data.insert("Xp".into(), Tag::Int(session.xp));
                }
                tag
            }
            Target::Item(id) => {
                let uuid = self.uuid_for(id);
                let e = self
                    .common
                    .entities
                    .dropped
                    .iter()
                    .find(|e| e.core.id == id)?;
                let mut tag = entity_nbt::item_entity_to_nbt(
                    e,
                    uuid,
                    self.common.persist.raw.get(&id),
                    self.items(),
                );
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Stand(id) => {
                let uuid = self.uuid_for(id);
                let a = self
                    .common
                    .entities
                    .armor_stands
                    .iter()
                    .find(|a| a.core.id == id)?;
                let mut tag = entity_nbt::armor_stand_tag(
                    a,
                    uuid,
                    self.common.persist.raw.get(&id),
                    self.common.res.items(),
                    include_id,
                );
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Frame(id) => {
                let uuid = self.uuid_for(id);
                let f = self
                    .common
                    .entities
                    .item_frames
                    .iter()
                    .find(|f| f.id == id)?;
                entity_nbt::item_frame_to_nbt(
                    f,
                    uuid,
                    self.common.persist.raw.get(&id),
                    self.common.res.items(),
                )
            }
            Target::Painting(id) => {
                let uuid = self.uuid_for(id);
                let p = self.common.entities.paintings.iter().find(|p| p.id == id)?;
                entity_nbt::painting_to_nbt(p, uuid, self.common.persist.raw.get(&id))
            }
            Target::Boat(id) => {
                let uuid = self.uuid_for(id);
                let i = self
                    .common
                    .entities
                    .boats
                    .iter()
                    .position(|b| b.core.id == id)?;
                let b = &self.common.entities.boats[i];
                let mut tag = b.to_nbt(
                    uuid,
                    self.common.persist.raw.get(&id),
                    self.common.res.items(),
                );
                // Entity.saveWithoutId: the actual runtime passenger tree.
                self.put_passengers(&mut tag, id);
                // AbstractBoat.addAdditionalSaveData: the live or pending leash.
                self.write_boat_leash(&mut tag, i);
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Cart(id) => {
                let uuid = self.uuid_for(id);
                let c = self
                    .common
                    .entities
                    .carts
                    .iter()
                    .find(|c| c.core.id == id)?;
                let mut tag = c.to_nbt(
                    uuid,
                    self.common.persist.raw.get(&id),
                    self.common.res.items(),
                );
                self.put_passengers(&mut tag, id);
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Fangs(id) => {
                let uuid = self.uuid_for(id);
                let f = self
                    .common
                    .entities
                    .fangs
                    .list
                    .iter()
                    .find(|f| f.id == id)?;
                self.fangs_to_nbt(f, uuid)
            }
            Target::Other(id) => {
                let uuid = self.uuid_for(id);
                let o = self.server.others.0.iter().find(|o| o.id == id)?.clone();
                self.other_tag(&o, uuid, include_id)
            }
            Target::Orb(id) => {
                let uuid = self.uuid_for(id);
                let tag = entity_nbt::orb_to_nbt(
                    self.common.entities.orbs.iter().find(|o| o.core.id == id)?,
                    uuid,
                );
                // Entity.saveWithoutId: the live fire, air and portal cooldown.
                let mut tag = crate::game::persist::with_raw_over(
                    tag,
                    self.common.persist.raw.get(&id),
                    crate::game::persist::ORB_LIVE,
                );
                self.save_portal_cooldown(id, &mut tag);
                tag
            }
            Target::Projectile(id) => {
                let uuid = self.uuid_for(id);
                // A homing bullet's `Target` is the entity's, not the raw
                // compound's, as `save_projectile` writes it.
                let who = self
                    .common
                    .entities
                    .projectiles
                    .iter()
                    .find(|p| p.core.id == id)
                    .and_then(|p| match &p.kind {
                        sunrise_sim::projectiles::ProjectileKind::ShulkerBullet {
                            target: Some(who),
                            ..
                        } => Some(*who),
                        _ => None,
                    });
                let target = who.and_then(|who| self.save_who_uuid(who));
                let p = self
                    .common
                    .entities
                    .projectiles
                    .iter()
                    .find(|p| p.core.id == id)?;
                let owner = if p.owner == Some(sunrise_sim::mobs::Who::Player) {
                    player_uuid
                } else {
                    None
                };
                let in_block = p
                    .arrow
                    .as_ref()
                    .and_then(|a| a.last_state)
                    .map(|s| self.common.state_to_nbt(s));
                let raw = self.common.persist.raw.get(&id);
                // Projectile.addAdditionalSaveData stores the retained EntityReference,
                // including an owner that is not currently resolved to a live entity,
                // for every subclass, as chunk persistence already passes it (#6768).
                let owner = p.owner_uuid.or(owner);
                let mut tag = entity_nbt::arrow_to_nbt(
                    p,
                    uuid,
                    owner,
                    in_block,
                    raw,
                    self.common.res.items(),
                )
                .or_else(|| {
                    entity_nbt::fireball_to_nbt(p, uuid, owner, raw, self.common.res.items())
                })
                .or_else(|| {
                    entity_nbt::throwable_to_nbt(p, uuid, owner, raw, self.common.res.items())
                })
                .or_else(|| entity_nbt::spit_or_bullet_to_nbt(p, uuid, owner, target, raw))?;
                self.save_projectile_portal_cooldown(p, &mut tag);
                tag
            }
            Target::Crystal(id) => {
                let c = self.common.entities.crystals.iter().find(|c| c.id == id)?;
                self.crystal_nbt(c)
            }
            Target::Dragon(id) => {
                let d = self
                    .common
                    .entities
                    .dragon
                    .as_ref()
                    .filter(|d| d.id == id)?;
                let raw = self.persist_anon("minecraft:ender_dragon", d.position);
                let uuid = self.common.persist.uuids.get(&id).copied();
                let tag = d.to_nbt(
                    uuid.unwrap_or_else(random_uuid),
                    raw,
                    self.common.res.items(),
                );
                crate::game::persist::with_raw(tag, self.common.persist.raw.get(&id))
            }
            Target::Tnt(id) => {
                let i = self
                    .common
                    .entities
                    .tnts
                    .iter()
                    .position(|t| t.core.id == id)?;
                self.tnt_nbt(i)
            }
            Target::Cushion(id) => {
                let uuid = self.uuid_for(id);
                let c = self.common.entities.cushions.iter().find(|c| c.id == id)?;
                entity_nbt::cushion_to_nbt(c, uuid, self.common.persist.raw.get(&id))
            }
            Target::Falling(id) => {
                let f = self
                    .common
                    .entities
                    .falling
                    .iter()
                    .find(|f| f.core.id == id)?
                    .clone();
                let (uuid, raw) = match &f.saved {
                    Some(saved) => (saved.0, Some(&saved.1)),
                    None => (self.uuid_for(id), None),
                };
                let tag = entity_nbt::falling_block_to_nbt(
                    self.common.state_to_nbt(f.state),
                    f.core.position,
                    f.core.velocity,
                    f.age,
                    f.drop_item,
                    f.damage,
                    f.fall_distance,
                    f.ground.on_ground,
                    f.rotation,
                    uuid,
                );
                let mut tag = crate::game::persist::with_raw(tag, raw);
                if let Tag::Compound(fields) = &mut tag {
                    // Its simulated fire, not a saved copy's (`with_raw` keeps those).
                    fields.insert("Fire".into(), Tag::Short(f.fire_ticks as i16));
                }
                tag
            }
            Target::Rocket(id) => {
                let uuid = self.uuid_for(id);
                let r = self
                    .common
                    .entities
                    .rockets
                    .iter()
                    .find(|r| r.core.id == id)?;
                r.to_nbt(
                    uuid,
                    player_uuid,
                    self.common.persist.raw.get(&id),
                    self.common.res.items(),
                )
            }
            Target::Cloud(id) => {
                let uuid = self.uuid_for(id);
                let cloud = self
                    .common
                    .entities
                    .breath_clouds
                    .iter()
                    .find(|c| c.id == id)?;
                area_effect_cloud_to_nbt(cloud, uuid, self.common.persist.raw.get(&id))
            }
            Target::Trident(id) => {
                let uuid = self.uuid_for(id);
                let t = self
                    .common
                    .entities
                    .tridents
                    .iter()
                    .find(|t| t.core.id == id)?;
                t.to_nbt(
                    uuid,
                    self.common.pack.assets.registry,
                    self.common.persist.raw.get(&id),
                    self.common.res.items(),
                )
            }
            Target::Spawner(id) => {
                let s = self
                    .common
                    .entities
                    .ominous_spawners
                    .iter()
                    .find(|s| s.id == id)?;
                let [x, y, z] = s.position;
                entity_nbt::ominous_item_spawner_to_nbt(
                    &s.item,
                    sunrise_core::geometry::Vec3::new(x, y, z),
                    s.spawn_item_after,
                    s.fire_ticks,
                    s.uuid,
                    s.raw.as_deref(),
                    self.common.res.items(),
                )
            }
            Target::Bolt(id) => {
                let uuid = self.uuid_for(id);
                let b = self.common.entities.bolts.iter().find(|b| b.id == id)?;
                self.bolt_tag(b, uuid, include_id)
            }
            // LeashFenceKnotEntity saves nothing of its own: the common
            // entity fields, as an explicitly summoned knot's.
            Target::Knot(id) => {
                let fence = self.natural_knot(id)?;
                let base = self.read_entity_base(Target::Knot(id))?.base;
                let uuid = *self.common.persist.uuids.get(&id)?;
                let knot = super::OtherEntity {
                    size_answer: None,
                    attachment_lifetime: Default::default(),
                    // A serialization view, not a second resident entity.
                    join: sunrise_sim::join_seq::JoinSeq::UNJOINED,
                    id,
                    kind: "minecraft:leash_knot".into(),
                    position: sunrise_sim::mobs::leash::knot_state(fence).position,
                    yaw: 0.0,
                    pitch: 0.0,
                    display: None,
                    interaction: None,
                    knot_check: None,
                    eye: None,
                };
                let mut tag = self.other_to_nbt(&knot, uuid);
                // BlockAttachedEntity.tick has no baseTick, so only a mod changes the fire.
                if let Tag::Compound(map) = &mut tag {
                    base.write(map, owned::ALL);
                }
                tag
            }
        };
        // `Entity.saveWithoutId` writes `Passengers` when the entity is a vehicle,
        // whatever its family. The mob tree carries its riders already and the boat
        // and cart arms above write them; every other saved entity uses the same
        // runtime writer here (#6772).
        if let Some(id) = match t {
            Target::Mob(_)
            | Target::Boat(_)
            | Target::Cart(_)
            | Target::Player
            | Target::Guest(_)
            | Target::Hook(_)
            | Target::DragonPart(_)
            | Target::General(_) => None,
            Target::Item(id)
            | Target::Orb(id)
            | Target::Projectile(id)
            | Target::Stand(id)
            | Target::Frame(id)
            | Target::Painting(id)
            | Target::Other(id)
            | Target::Fangs(id)
            | Target::Crystal(id)
            | Target::Dragon(id)
            | Target::Tnt(id)
            | Target::Cushion(id)
            | Target::Falling(id)
            | Target::Rocket(id)
            | Target::Trident(id)
            | Target::Spawner(id)
            | Target::Cloud(id)
            | Target::Bolt(id)
            | Target::Knot(id) => Some(id),
        } {
            self.put_passengers(&mut tag, id);
        }
        if !include_id
            && !matches!(t, Target::Mob(_) | Target::Stand(_) | Target::Other(_))
            && let Tag::Compound(c) = &mut tag
        {
            c.remove(&"id".into());
        }
        Some(tag)
    }
    /// The block entity part of `BlockInput.place`: load the block entity
    /// from the argument's tag (read; `load_block_entity_nbt` reads SNBT); true when its saved data changed.
    pub(in crate::game) fn load_block_entity_tag(
        &mut self,
        pos: [i32; 3],
        mut tag: sunrise_core::nbt::Tag,
    ) -> bool {
        use sunrise_core::nbt::Tag;
        if self.common.pot_data(pos).is_some() {
            return self.set_pot_data(pos, &tag).unwrap_or(false);
        }
        if let Some(changed) = self.load_comparator_output(pos, &tag) {
            let changed = changed.unwrap_or(false);
            if changed {
                self.common
                    .world
                    .modified
                    .insert((pos[0] >> 4, pos[2] >> 4));
            }
            return changed;
        }
        let key = (pos[0], pos[1], pos[2]);
        let was_auto = self.command_block_auto(key);
        let Some(e) = self.common.world.block_entities.get(&key) else {
            return false;
        };
        let name = self.common.data_block_name(pos);
        let before =
            sunrise_sim::save::block_entity_encode::encode(key, e, &name, self.common.res.items());
        if let Tag::Compound(c) = &mut tag {
            for k in ["id", "x", "y", "z"] {
                if let Some(v) = before.get(k) {
                    c.insert(k.into(), v.clone());
                }
            }
        }
        let Some((_, mut new)) = self.decode_block_entity_at(key, &tag) else {
            return false;
        };
        let rolled = self.take_loot_table(key, &tag, &mut new);
        let after = sunrise_sim::save::block_entity_encode::encode(
            key,
            &new,
            &name,
            self.common.res.items(),
        );
        // The lock is outside the model: a tag that only changes it still
        // changes the block entity.
        let lock_changed = self.common.world.block_lock(key) != tag.get("lock");
        // So is the custom name.
        let name_changed = self.common.load_block_name(key, &new, &tag);
        let cooldown_changed = if name == "minecraft:hopper" {
            let state = super::super::machines::HopperState::load(&tag);
            let changed =
                self.server.hoppers.get(&key).map_or(-1, |s| s.cooldown) != state.cooldown;
            self.server.hoppers.insert(key, state);
            changed
        } else {
            false
        };
        if after == before && !rolled && !lock_changed && !name_changed && !cooldown_changed {
            // BlockInput.place calls loadWithComponents even when its before/after
            // saves are equal. DataCommands instead rejects a no-op before setData.
            self.notify_block_entity_load_additional(key);
            return false;
        }
        self.common.world.block_entities.insert(key, new);
        self.common.world.set_block_lock(key, &tag);
        self.notify_block_entity_load_additional(key);
        // Tag-only /setblock or /fill edits must still notify clients of spawner display changes.
        if matches!(
            self.world.block_entities.get(&key),
            Some(BlockEntity::Spawner(_) | BlockEntity::TrialSpawner(_))
        ) {
            self.mark_block_entity_updated(key);
        }
        self.command_block_loaded(key, was_auto);
        self.common
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
        true
    }
    /// The acting player's own UUID: a guest's turn (the window's player on
    /// the server thread) keeps the world owner's in `level`.
    pub(in crate::game::server_side) fn saved_player_uuid(&self) -> Option<[i32; 4]> {
        self.server
            .lan_acting_uuid
            .map(sunrise_sim::lan::playerdata::uuid_ints)
            .or(self.common.level.player_uuid)
    }
    pub fn set_data_of(&mut self, r: &DataRef, tag: Tag) -> R<()> {
        match r {
            DataRef::Entity(t) => self.apply_entity_nbt(*t, tag),
            DataRef::Block(p) => {
                // This view is read-only: never decode a live piston into a
                // second, detached entry in world.block_entities.
                if self.moving_piston_data(*p).is_some() {
                    return Err(err("commands.data.block.invalid", &[]));
                }
                if self.set_pot_data(*p, &tag).is_some() {
                    return Ok(());
                }
                let key = (p[0], p[1], p[2]);
                if let Some(changed) = self.load_comparator_output(*p, &tag) {
                    changed.ok_or_else(|| err("commands.data.block.invalid", &[]))?;
                    self.mark_block_entity_updated(key);
                    return Ok(());
                }
                if let Some((_, mut new)) = self.decode_block_entity_at(key, &tag) {
                    let was_auto = self.command_block_auto(key);
                    if self.common.data_block_name(*p) == "minecraft:hopper" {
                        self.server
                            .hoppers
                            .insert(key, super::super::machines::HopperState::load(&tag));
                    }
                    self.take_loot_table(key, &tag, &mut new);
                    self.common.load_block_name(key, &new, &tag);
                    if let (Some(BlockEntity::Mod(current)), BlockEntity::Mod(loaded)) =
                        (self.common.world.block_entities.get_mut(&key), &mut new)
                        && current.id() == loaded.id()
                    {
                        // BlockDataAccessor.setData loads the existing entity.
                        // Replace its saved fields, preserving runtime data and
                        // identity; DerefMut still invalidates content caches.
                        current.nbt = std::mem::take(&mut loaded.nbt);
                        current.items = std::mem::take(&mut loaded.items);
                    } else {
                        self.common.world.block_entities.insert(key, new);
                    }
                    self.common.world.set_block_lock(key, &tag);
                    self.notify_block_entity_load_additional(key);
                    self.command_block_loaded(key, was_auto);
                    // BlockDataAccessor.setData: setChanged and sendBlockUpdated(3),
                    // even when the block state itself stays the same.
                    self.mark_block_entity_updated(key);
                    let state = self.common.world.block(p[0], p[1], p[2]);
                    // Redraw what shows the block entity (signs, banners).
                    let _ = self.common.world.set(p[0], p[1], p[2], state);
                }
                Ok(())
            }
            DataRef::Storage(id) => {
                self.common.score.storage.set(id, tag);
                Ok(())
            }
        }
    }
    /// Spawn an entity from its compound (`EntityType.loadEntityRecursive`);
    /// returns what was created.
    pub fn spawn_entity_from_nbt(&mut self, tag: Tag) -> Option<Target> {
        self.spawn_staged_entity_from_nbt(self.stage_entity_tree(tag)?)
    }

    pub(in crate::game::server_side) fn spawn_staged_entity_from_nbt(
        &mut self,
        tree: crate::game::persist::StagedEntityTree,
    ) -> Option<Target> {
        self.spawn_staged_entity_from(tree, crate::game::persist::FreshTree::Command)
    }

    /// [`Self::spawn_staged_entity_from_nbt`] for what `origin` added, with only its
    /// notifications.
    pub(in crate::game::server_side) fn spawn_staged_entity_from(
        &mut self,
        tree: crate::game::persist::StagedEntityTree,
        origin: crate::game::persist::FreshTree,
    ) -> Option<Target> {
        let key = {
            let p = entity_nbt::position(tree.tag())?;
            ((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4)
        };
        let before = self.server.next_entity;
        self.spawn_fresh_entity_tree(key, tree, origin);
        if self.server.next_entity == before {
            return None;
        }
        // The root of the stack is the first entity spawned.
        let id = crate::game::server_side::lan_entities::candidate_entity_id(before);
        if self
            .common
            .entities
            .general
            .rows
            .iter()
            .any(|row| row.core.id == id)
        {
            Some(Target::General(id))
        } else if self.common.entities.mobs.iter().any(|m| m.core.id == id) {
            Some(Target::Mob(id))
        } else if self.common.entities.dropped.iter().any(|e| e.core.id == id) {
            Some(Target::Item(id))
        } else if self
            .common
            .entities
            .armor_stands
            .iter()
            .any(|a| a.core.id == id)
        {
            Some(Target::Stand(id))
        } else if self.common.entities.item_frames.iter().any(|f| f.id == id) {
            Some(Target::Frame(id))
        } else if self.common.entities.paintings.iter().any(|p| p.id == id) {
            Some(Target::Painting(id))
        } else if self.common.entities.boats.iter().any(|b| b.core.id == id) {
            Some(Target::Boat(id))
        } else if self.common.entities.carts.iter().any(|c| c.core.id == id) {
            Some(Target::Cart(id))
        } else if self.server.others.0.iter().any(|o| o.id == id) {
            Some(Target::Other(id))
        } else if self.common.entities.tnts.iter().any(|t| t.core.id == id) {
            Some(Target::Tnt(id))
        } else if self.common.entities.crystals.iter().any(|c| c.id == id) {
            Some(Target::Crystal(id))
        } else if self.common.entities.cushions.iter().any(|c| c.id == id) {
            Some(Target::Cushion(id))
        } else if self.common.entities.falling.iter().any(|f| f.core.id == id) {
            Some(Target::Falling(id))
        } else if self.common.entities.rockets.iter().any(|r| r.core.id == id) {
            Some(Target::Rocket(id))
        } else if self
            .common
            .entities
            .tridents
            .iter()
            .any(|t| t.core.id == id)
        {
            Some(Target::Trident(id))
        } else if self
            .common
            .entities
            .ominous_spawners
            .iter()
            .any(|s| s.id == id)
        {
            Some(Target::Spawner(id))
        } else if self.common.entities.bolts.iter().any(|b| b.id == id) {
            Some(Target::Bolt(id))
        } else if self
            .common
            .entities
            .projectiles
            .iter()
            .any(|p| p.core.id == id)
        {
            Some(Target::Projectile(id))
        } else if self.common.entities.orbs.iter().any(|o| o.core.id == id) {
            Some(Target::Orb(id))
        } else if self.common.entities.fangs.list.iter().any(|f| f.id == id) {
            Some(Target::Fangs(id))
        } else if self
            .common
            .entities
            .breath_clouds
            .iter()
            .any(|c| c.id == id)
        {
            Some(Target::Cloud(id))
        } else if self
            .common
            .entities
            .dragon
            .as_ref()
            .is_some_and(|d| d.id == id)
        {
            Some(Target::Dragon(id))
        } else {
            None
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "data/fire_tests_server.rs"]
pub mod fire_tests;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::block_entity_load_additional::BlockEntityLoadAdditionalGameExt1 as _;
