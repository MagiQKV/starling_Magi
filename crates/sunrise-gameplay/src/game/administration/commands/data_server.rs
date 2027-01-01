use super::{R, Target, err};
pub(in crate::game::server_side) use crate::game::commands::data::DataRef;
use crate::game::commands::data::entity_key;
use crate::game::commands::data::set_key;
use crate::game::commands::data::strip_finalize_tree;
pub(in crate::game::server_side) use crate::game::commands::data::summon_type_name;
use sunrise_core::nbt::{Compound, JavaString, Tag};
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
    store::{
        base::{BaseFlags, EntityBase, SHARED_FLAG_GLOWING, SHARED_FLAG_ON_FIRE},
        classes_generated::EntityC,
        codec::{BaseCodec as _, EntityBaseCodec},
        cold::ColdBase,
        occupant::ServerOccupant,
        synced::types::SlotComponent,
    },
};

fn key_is(key: &JavaString, name: &str) -> bool {
    key.0.iter().copied().eq(name.encode_utf16())
}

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
    fn write_loaded_base(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
        position: sunrise_core::geometry::Vec3,
        load: impl FnOnce(&mut EntityBase),
    ) {
        let _ = self
            .edit_server(lp)
            .set_position(ServerOccupant::Entity(key), position);
        let Some(mut base) = lp.common.lv.store.base(key).copied() else {
            return;
        };
        load(&mut base);
        self.commit_base(lp, key, &base);
    }

    /// Commits `EntityBase` flags, `SyncedBase` slots, and `ColdBase::custom_name` decoded by `EntityBaseCodec::read_base`.
    fn commit_loaded_base_synced_and_cold(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
        loaded_base: &EntityBase,
        loaded_cold: ColdBase,
    ) {
        let synced_in = *loaded_base.synced();
        let invulnerable = loaded_base.flags.contains(BaseFlags::INVULNERABLE);
        let visual_fire = loaded_base.flags.contains(BaseFlags::HAS_VISUAL_FIRE);
        let on_fire = loaded_base.fire_ticks > 0 || visual_fire;
        let glowing = synced_in.shared_flag(SHARED_FLAG_GLOWING);
        let custom_name = loaded_cold
            .custom_name
            .map(|name| SlotComponent(std::sync::Arc::unwrap_or_clone(name)));
        let at = ServerOccupant::Entity(key);
        let mut edit = self.edit_server(lp);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            let flags = actor.flags_mut();
            flags.set(BaseFlags::INVULNERABLE, invulnerable);
            flags.set(BaseFlags::HAS_VISUAL_FIRE, visual_fire);
            actor.set_fire_ticks(loaded_base.fire_ticks);
            actor.set_portal_cooldown(loaded_base.portal_cooldown);
        }
        if let Some(mut synced) = edit.synced(at)
            && let Some(mut view) = synced.view::<EntityC>()
        {
            let mut shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
            if on_fire {
                shared |= SHARED_FLAG_ON_FIRE as i8;
            } else {
                shared &= !(SHARED_FLAG_ON_FIRE as i8);
            }
            if glowing {
                shared |= SHARED_FLAG_GLOWING as i8;
            } else {
                shared &= !(SHARED_FLAG_GLOWING as i8);
            }
            let _ = view.set(EntityC::DATA_SHARED_FLAGS_ID, shared);
            let _ = view.set(EntityC::DATA_AIR_SUPPLY_ID, synced_in.air);
            let _ = view.set(EntityC::DATA_CUSTOM_NAME, custom_name);
            let _ = view.set(
                EntityC::DATA_CUSTOM_NAME_VISIBLE,
                synced_in.custom_name_visible(),
            );
            let _ = view.set(EntityC::DATA_SILENT, synced_in.silent());
            let _ = view.set(EntityC::DATA_NO_GRAVITY, synced_in.no_gravity());
            let _ = view.set(EntityC::DATA_TICKS_FROZEN, synced_in.ticks_frozen);
        }
    }

    /// Decodes `EntityBase` synced slots and `ColdBase::custom_name` from `tag` and commits them to `key`.
    fn commit_loaded_nbt_synced_and_cold(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
        tag: &Tag,
    ) {
        let Some(current) = lp.common.lv.store.base(key).copied() else {
            return;
        };
        let Tag::Compound(fields) = tag else {
            return;
        };
        let mut loaded = (current, ColdBase::new());
        let ok = if fields.get_str("Pos").is_some() {
            EntityBaseCodec.read_base(fields, &mut loaded).is_ok()
        } else {
            let at = current.position();
            let mut with_pos = fields.clone();
            with_pos.insert(
                "Pos".into(),
                Tag::List(
                    [at.x, at.y, at.z]
                        .map(|v| Tag::Double(if v == 0.0 { 0 } else { v.to_bits() }))
                        .to_vec(),
                ),
            );
            EntityBaseCodec.read_base(&with_pos, &mut loaded).is_ok()
        };
        if ok {
            self.commit_loaded_base_synced_and_cold(lp, key, &loaded.0, loaded.1);
        }
    }

    /// `Entity.load` of new data (`EntityDataAccessor.setData`): the entity is
    /// rebuilt from its compound, keeping its id and UUID. Also what
    /// `TypedEntityData.loadInto` is: a spawn egg's data on the mob it spawned.
    pub fn apply_entity_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        mut tag: Tag,
    ) -> R<()> {
        let stale = || err("commands.data.merge.failed", &[]);
        // `Entity.load` keeps only the fields it reads, so vanilla drops a key it
        // does not know on `EntityDataAccessor.setData` (and on
        // `TypedEntityData.loadInto`). `sunrise:finalize` is worldgen's, and
        // `Game::load_mob` would run the finalize it asks for on the next load.
        strip_finalize_tree(&mut tag);
        // `Entity.load`'s `setPos` moves the entity in its section storage like any other write.
        let before = self.target_position(lp, t);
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
            | Target::Knot(id)
            | Target::Eye(id) => Some(
                entity_key(lp, id)
                    .and_then(|key| lp.common.lv.store.raw(key))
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
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id);
                let kind = key
                    .and_then(|key| lp.common.lv.bodies.mobs.get(key))
                    .map(|m| m.kind.id.clone());
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
                if let Some(k) = kind {
                    set_key(&mut tag, "id", Tag::String(k.as_str().into()));
                }
                let (loaded_base, mut new, mut synced) = entity_nbt::mob_from_nbt_into(
                    &tag,
                    self.common.res.mob_types(),
                    id,
                    Some(self.common.pack.assets.registry),
                    key.and_then(|key| lp.common.lv.bodies.mobs.get(key)),
                )
                .ok_or_else(stale)?;
                sunrise_sim::mobs::armor::prepare(&new, self.common.motion.attributes());
                self.resolve_loaded_profession(&loaded_base, &mut new);
                entity_nbt::read_mob_variants(&new, &mut synced, &tag, self.world_variants());
                let unresolved = self
                    .stations()
                    .professions
                    .state_index(&new.extra.profession)
                    .is_none();
                if let Some(slot) = key.and_then(|key| lp.common.lv.bodies.mobs.get_mut(key)) {
                    // LivingEntity.readAdditionalSaveData only replaces a decoded
                    // Brain. A missing or unreadable memory map is not an empty map.
                    let unreadable_brain = !matches!(
                        tag.get("Brain").and_then(|brain| brain.get("memories")),
                        Some(Tag::Compound(_))
                    );
                    let keep_liked_player =
                        unreadable_brain && slot.species() == sunrise_sim::mobs::Species::Allay;
                    new.random = slot.random.clone();
                    let old = std::mem::replace(slot, new);
                    // Entity.load updates saved data on the existing entity; lastTradedPlayer survives a live NoAI edit.
                    if slot.species() == sunrise_sim::mobs::Species::Villager {
                        sunrise_sim::mobs::villager::ext_mut(slot).last_traded_player =
                            sunrise_sim::mobs::villager::ext(&old)
                                .and_then(|ext| ext.last_traded_player);
                    }
                    if slot.species() == sunrise_sim::mobs::Species::Shulker {
                        sunrise_sim::mobs::shulker::keep_eased_peek(slot, &old);
                    }
                    slot.attachment_lifetime = old.attachment_lifetime;
                    // Entity.load does not replace the live passenger graph or
                    // the runtime seating state, even for an off-level vehicle.
                    slot.extra.passenger = old.extra.passenger;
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
                    let old_age = key
                        .and_then(|k| lp.common.lv.store.base(k))
                        .map_or(0, |b| b.tick_count);
                    slot.set_server_old_pos(loaded_base.position());
                    // Wolf.readAdditionalSaveData initializes persistent anger at
                    // the live level clock, just as load_mob does on admission.
                    if slot.species() == sunrise_sim::mobs::Species::Wolf {
                        sunrise_sim::mobs::adopt_anger_end(
                            slot,
                            &loaded_base,
                            self.level_data.game_time,
                        );
                    } else {
                        // `readPersistentAngerSaveData` set the end time as written.
                        slot.extra.anger_stamp = Some((slot.extra.anger, old_age));
                    }
                }
                if let Some(key) = key {
                    self.write_loaded_base(lp, key, loaded_base.position(), |base| {
                        base.velocity = loaded_base.velocity;
                        (base.yaw, base.pitch) = (loaded_base.yaw, loaded_base.pitch);
                        base.fall_distance = loaded_base.fall_distance;
                        base.fire_ticks = loaded_base.fire_ticks;
                        base.flags = loaded_base.flags;
                    });
                    self.write_back_mob(lp, key, Some(&synced));
                }
                self.merge_portal_cooldown(lp, id, &tag);
                if unresolved {
                    self.close_opaque_merchant(lp, id);
                }
            }
            Target::Other(id) => {
                let key = entity_key(lp, id).ok_or_else(stale)?;
                let kind = lp
                    .common
                    .lv
                    .bodies
                    .others
                    .get(key)
                    .ok_or_else(stale)?
                    .kind
                    .clone();
                let mut new = self.other_from_nbt(&tag, id, &kind).ok_or_else(stale)?;
                let display = self.read_display_nbt(&kind, &tag);
                if let Some(display) = &display {
                    crate::game::persist::display::strip_display_nbt(display, &mut tag);
                }
                let (position, yaw, pitch) = (new.position, new.yaw, new.pitch);
                let slot = lp.common.lv.bodies.others.get_mut(key).ok_or_else(stale)?;
                new.attachment_lifetime = std::mem::take(&mut slot.attachment_lifetime);
                *slot = new;
                self.write_loaded_base(lp, key, position, |base| {
                    base.velocity = entity_nbt::loaded_motion(&tag);
                    (base.yaw, base.pitch) = (yaw, pitch);
                    base.fall_distance =
                        sunrise_sim::save::float(tag.get("fall_distance")).unwrap_or(0.0);
                    base.fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                    base.flags
                        .set(BaseFlags::ON_GROUND, entity_nbt::flag(&tag, "OnGround"));
                });
                if let Some(display) = &display {
                    self.apply_display_nbt(lp, key, display);
                }
                // `EntityDataAccessor.setData` keeps the entity's UUID.
                set_key(
                    &mut tag,
                    "UUID",
                    Tag::IntArray(self.uuid_for(lp, id).to_vec()),
                );
            }
            Target::Item(id) => {
                let at = entity_nbt::position(&tag).ok_or_else(stale)?;
                let mut new = entity_nbt::item_entity_from_nbt(&tag, at, 0.0).ok_or_else(stale)?;
                if let Some(key) = entity_key(lp, id)
                    && let Some(slot) = lp.common.lv.bodies.items.get_mut(key)
                {
                    let fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                    let visual_fire = entity_nbt::flag(&tag, "HasVisualFire");
                    new.bob_offset = slot.bob_offset;
                    new.synced_fire = fire_ticks > 0 || visual_fire;
                    new.attachment_lifetime = std::mem::take(&mut slot.attachment_lifetime);
                    let on_ground = new.ground.on_ground;
                    *slot = new;
                    self.write_loaded_base(lp, key, at, |base| {
                        base.velocity = entity_nbt::motion(&tag);
                        [base.yaw, base.pitch] = entity_nbt::rotation(&tag);
                        base.fall_distance =
                            sunrise_sim::save::float(tag.get("fall_distance")).unwrap_or(0.0);
                        base.fire_ticks = fire_ticks;
                        base.flags.set(BaseFlags::ON_GROUND, on_ground);
                    });
                }
            }
            Target::Fangs(id) => {
                let owner = self.loaded_fangs_owner(lp, &tag);
                let at = entity_nbt::position(&tag).ok_or_else(stale)?;
                if let Some(key) = entity_key(lp, id)
                    && let Some(f) = lp.common.lv.bodies.fangs.get_mut(key)
                {
                    f.warmup = sunrise_sim::save::number(tag.get("Warmup")).unwrap_or(0) as i32;
                    f.owner = owner;
                    self.write_loaded_base(lp, key, at, |base| {
                        base.velocity = entity_nbt::loaded_motion(&tag);
                        base.fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                        base.flags.set(
                            BaseFlags::HAS_VISUAL_FIRE,
                            entity_nbt::flag(&tag, "HasVisualFire"),
                        );
                        base.yaw = entity_nbt::rotation(&tag)[0];
                    });
                }
            }
            Target::Stand(id) => {
                let (mut new, at, velocity, [yaw, pitch], fall_distance) =
                    entity_nbt::armor_stand_from_nbt(&tag).ok_or_else(stale)?;
                if let Some(key) = entity_key(lp, id)
                    && let Some(slot) = lp.common.lv.bodies.armor_stands.get_mut(key)
                {
                    // Entity.load keeps the existing entity's firstTick state.
                    new.first_tick = slot.first_tick;
                    new.body_yaw = slot.body_yaw;
                    new.attachment_lifetime = std::mem::take(&mut slot.attachment_lifetime);
                    let on_ground = new.ground.on_ground;
                    let no_physics = new.no_physics.unwrap_or(new.marker || new.no_gravity);
                    *slot = new;
                    self.write_loaded_base(lp, key, at, |base| {
                        base.velocity = velocity;
                        (base.yaw, base.pitch) = (yaw, pitch);
                        base.fall_distance = fall_distance;
                        base.fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                        base.flags.set(BaseFlags::ON_GROUND, on_ground);
                        base.flags.set(BaseFlags::NO_PHYSICS, no_physics);
                    });
                }
                self.merge_portal_cooldown(lp, id, &tag);
            }
            Target::Frame(id) => {
                let mut new = entity_nbt::item_frame_from_nbt(&tag).ok_or_else(stale)?;
                if let Some((key, old)) = entity_key(lp, id).and_then(|key| {
                    lp.common
                        .lv
                        .bodies
                        .item_frames
                        .get(key)
                        .map(|old| (key, old))
                }) {
                    // Entity.load cannot change the runtime type; saveWithoutId
                    // deliberately omitted the decoder's type discriminator.
                    new.glow = old.glow;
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
                        self.remove_framed_map(&old, id);
                    }
                    let item = new.item.take();
                    new.set_item(item);
                    if let Some(slot) = lp.common.lv.bodies.item_frames.get_mut(key) {
                        new.attachment_lifetime = std::mem::take(&mut slot.attachment_lifetime);
                        *slot = new;
                    }
                    if let Some((at, [yaw, pitch])) =
                        lp.common.lv.bodies.item_frames.get(key).map(|f| {
                            (
                                sunrise_gameplay_common::game::frames_common::center(f),
                                f.entity_rotation(),
                            )
                        })
                    {
                        self.write_loaded_base(
                            lp,
                            key,
                            sunrise_core::geometry::Vec3::new(at[0], at[1], at[2]),
                            |base| {
                                (base.yaw, base.pitch) = (yaw, pitch);
                            },
                        );
                        self.edit_server_with_bodies(lp, |edit, bodies| {
                            crate::game::server_side::frames::item_frame_on_item_changed(
                                edit,
                                bodies,
                                ServerOccupant::Entity(key),
                            );
                        });
                    }
                }
            }
            Target::Boat(id) => {
                // AbstractBoat.readAdditionalSaveData over Entity.load: the
                // position, rotation, motion, ground and gravity flags, Fire and chest items.
                let (position, velocity, yaw) =
                    entity_nbt::boat_from_nbt(&tag).ok_or_else(stale)?;
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id).ok_or_else(stale)?;
                let b = lp.common.lv.bodies.boats.get_mut(key).ok_or_else(stale)?;
                b.previous = position;
                b.yaw = yaw;
                b.previous_yaw = yaw;
                b.pitch = entity_nbt::rotation(&tag)[1];
                b.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                b.ground.on_ground = entity_nbt::flag(&tag, "OnGround");
                b.ticks_frozen =
                    sunrise_gameplay_common::game::boats_common::saved_ticks_frozen(&tag);
                if b.chest {
                    b.items = save::decode_items(
                        tag.get("Items"),
                        sunrise_gameplay_common::game::boats_common::CHEST_SLOTS,
                    );
                }
                let fire_ticks = crate::game::boats::saved_fire(&tag);
                let (pitch, on_ground) = (b.pitch, b.ground.on_ground);
                self.write_loaded_base(lp, key, position, |base| {
                    base.velocity = velocity;
                    (base.yaw, base.pitch) = (yaw, pitch);
                    base.fire_ticks = fire_ticks;
                    base.flags.set(BaseFlags::ON_GROUND, on_ground);
                });
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Falling(id) => {
                // Use load_falling's existing converters, but mutate the resident
                // instance: loading/spawning would allocate a new id and join.
                let (state, position, velocity, age, fall_distance) =
                    entity_nbt::falling_block_from_nbt(&tag).ok_or_else(stale)?;
                let registry = self.common.pack.assets.registry;
                // `FallingBlockEntity.readAdditionalSaveData`: a state it cannot read is sand.
                let state =
                    entity_nbt::falling_state_from_nbt(registry, &state).ok_or_else(stale)?;
                let (no_gravity, drop_item) = entity_nbt::falling_block_flags(&tag);
                let damage = sunrise_sim::falling_block::Damage::from_nbt(
                    &tag,
                    self.common.res.facts().get(state).name.ends_with("anvil"),
                );
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id).ok_or_else(stale)?;
                let falling = lp.common.lv.bodies.falling.get_mut(key).ok_or_else(stale)?;
                falling.state = state;
                falling.previous = position;
                falling.rotation = entity_nbt::loaded_rotation(&tag);
                falling.age = age;
                falling.no_gravity = no_gravity;
                falling.drop_item = drop_item;
                falling.fall_distance = fall_distance;
                falling.ground.on_ground = entity_nbt::flag(&tag, "OnGround");
                falling.fire_ticks = crate::game::boats::saved_fire(&tag);
                falling.damage = damage;
                // Keep id, start_pos, portal state and stuck multiplier.
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
                set_key(
                    &mut tag,
                    "id",
                    Tag::String("minecraft:falling_block".into()),
                );
                falling.saved = Some(Box::new((uuid, tag.clone())));
                let (rotation, on_ground, fire_ticks) = (
                    falling.rotation,
                    falling.ground.on_ground,
                    falling.fire_ticks,
                );
                self.write_loaded_base(lp, key, position, |base| {
                    base.velocity = velocity;
                    [base.yaw, base.pitch] = rotation;
                    base.fall_distance = fall_distance;
                    base.fire_ticks = fire_ticks;
                    base.flags.set(BaseFlags::ON_GROUND, on_ground);
                });
            }
            Target::Tnt(id) => {
                // Entity.load and PrimedTnt.readAdditionalSaveData mutate the
                // resident instance; load_tnt would allocate another id/join.
                let position = entity_nbt::position(&tag).ok_or_else(stale)?;
                let uuid = self.uuid_for(lp, id);
                let block_state = tag
                    .get("block_state")
                    .and_then(|v| entity_nbt::state_from_nbt(self.common.pack.assets.registry, v));
                let fuse = super::super::persist::tnt_fuse(&tag);
                let key = entity_key(lp, id).ok_or_else(stale)?;
                let tnt = lp.common.lv.bodies.tnts.get_mut(key).ok_or_else(stale)?;
                tnt.previous = position;
                tnt.rotation = entity_nbt::rotation(&tag);
                tnt.fuse = fuse;
                tnt.ground.on_ground = entity_nbt::flag(&tag, "OnGround");
                tnt.fall_distance =
                    sunrise_sim::save::float(tag.get("fall_distance")).unwrap_or(0.0);
                tnt.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                tnt.power = entity_nbt::tnt_power(&tag);
                tnt.block_state = block_state;
                let (rotation, fall_distance, on_ground) =
                    (tnt.rotation, tnt.fall_distance, tnt.ground.on_ground);
                self.write_loaded_base(lp, key, position, |base| {
                    base.velocity = entity_nbt::motion(&tag);
                    [base.yaw, base.pitch] = rotation;
                    base.fall_distance = fall_distance;
                    base.fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                    base.flags.set(BaseFlags::ON_GROUND, on_ground);
                });
                // Runtime id/join, owner binding and guest attribution stay live.
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Orb(id) => {
                // Entity.load and ExperienceOrb.readAdditionalSaveData on the
                // resident orb: its runtime id, join and tick count stay.
                let position = entity_nbt::position(&tag).ok_or_else(stale)?;
                let new = entity_nbt::orb_from_nbt(&tag, position);
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id).ok_or_else(stale)?;
                let orb = lp.common.lv.bodies.orbs.get_mut(key).ok_or_else(stale)?;
                orb.previous = new.previous;
                orb.value = new.value;
                orb.age = new.age;
                orb.ground.on_ground = new.ground.on_ground;
                orb.count = new.count;
                orb.health = new.health;
                orb.no_gravity = new.no_gravity;
                orb.air = new.air;
                self.write_loaded_base(lp, key, position, |base| {
                    base.velocity = entity_nbt::motion(&tag);
                    [base.yaw, base.pitch] = entity_nbt::rotation(&tag);
                    base.fall_distance =
                        sunrise_sim::save::float(tag.get("fall_distance")).unwrap_or(0.0);
                    base.fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                    base.flags.set(BaseFlags::ON_GROUND, new.ground.on_ground);
                });
                // Entity.load reads portalCooldown and leaves the portal
                // process as it is.
                if let Some(portal) = lp.lv.portal_states.entities.get_mut(&id) {
                    portal.cooldown = match tag.get("PortalCooldown") {
                        Some(Tag::Int(cooldown)) => *cooldown,
                        _ => 0,
                    };
                } else {
                    self.restore_portal_cooldown(lp, id, &tag);
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Trident(id) => {
                let loaded = entity_nbt::trident_from_nbt(&tag).ok_or_else(stale)?;
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id).ok_or_else(stale)?;
                let mut base = (
                    *lp.common.lv.store.base(key).ok_or_else(stale)?,
                    ColdBase::new(),
                );
                let Tag::Compound(fields) = &tag else {
                    return Err(stale());
                };
                EntityBaseCodec
                    .read_base(fields, &mut base)
                    .map_err(|()| stale())?;
                lp.common
                    .lv
                    .bodies
                    .tridents
                    .get_mut(key)
                    .ok_or_else(stale)?
                    .load_nbt(loaded, &tag, self.common.pack.assets.registry);
                self.commit_base(lp, key, &base.0);
                self.commit_loaded_base_synced_and_cold(lp, key, &base.0, base.1);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Rocket(id) => {
                let player = self.saved_player_uuid(lp);
                let loaded =
                    entity_nbt::firework_rocket_from_nbt(&tag, player).ok_or_else(stale)?;
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id).ok_or_else(stale)?;
                let mut base = (
                    *lp.common.lv.store.base(key).ok_or_else(stale)?,
                    ColdBase::new(),
                );
                let Tag::Compound(fields) = &tag else {
                    return Err(stale());
                };
                EntityBaseCodec
                    .read_base(fields, &mut base)
                    .map_err(|()| stale())?;
                lp.common
                    .lv
                    .bodies
                    .rockets
                    .get_mut(key)
                    .ok_or_else(stale)?
                    .load_nbt(loaded);
                self.commit_base(lp, key, &base.0);
                self.commit_loaded_base_synced_and_cold(lp, key, &base.0, base.1);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Cart(id) => {
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id).ok_or_else(stale)?;
                let mut cart = lp
                    .common
                    .lv
                    .bodies
                    .carts
                    .get(key)
                    .ok_or_else(stale)?
                    .clone();
                let (position, velocity) = cart.load(&tag).ok_or_else(stale)?;
                let (yaw, pitch, fall_distance, fire_ticks, on_ground) = (
                    cart.yaw,
                    cart.pitch,
                    cart.fall_distance,
                    cart.fire_ticks,
                    cart.ground.on_ground,
                );
                sunrise_gameplay_common::game::minecarts::forget_unreadable_display(
                    &mut cart,
                    |t| self.state_from_nbt(t).is_some(),
                );
                if !self.common.store_cart_back(&mut lp.common, key, cart) {
                    return Err(stale());
                }
                self.write_loaded_base(lp, key, position, |base| {
                    base.velocity = velocity;
                    (base.yaw, base.pitch) = (yaw, pitch);
                    base.fall_distance = fall_distance;
                    base.fire_ticks = fire_ticks;
                    base.flags.set(BaseFlags::ON_GROUND, on_ground);
                });
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Painting(id) => {
                // Painting.readAdditionalSaveData over HangingEntity's: the
                // facing, the block it hangs on and a known variant
                // (`VariantUtils.readVariant(..).ifPresent`: an unknown or
                // unreadable one keeps the painting's).
                let uuid = self.uuid_for(lp, id);
                let (pos, facing, variant) =
                    entity_nbt::painting_from_nbt(&tag).ok_or_else(stale)?;
                let known = variant.and_then(|key| world_paintings!(self).get(&key).cloned());
                let key = entity_key(lp, id).ok_or_else(stale)?;
                let p = lp
                    .common
                    .lv
                    .bodies
                    .paintings
                    .get_mut(key)
                    .ok_or_else(stale)?;
                (p.pos, p.facing) = (pos, facing);
                if let Some(v) = known {
                    (p.variant, p.asset, p.width, p.height) = (Some(v.id), None, v.width, v.height);
                }
                let origin = crate::game::server_side::paintings::hanging_origin(p.pos, p.step());
                let yaw = f32::from(p.facing & 3) * 90.0;
                let area = crate::game::server_side::paintings::hanging_box(p.bounds());
                self.write_loaded_base(lp, key, origin, |base| {
                    (base.yaw, base.pitch) = (yaw, 0.0);
                });
                self.edit_server(lp)
                    .set_bounds(ServerOccupant::Entity(key), 0.0, 0.0, 0.0, area);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Projectile(id) => {
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id).ok_or_else(stale)?;
                let shot = lp.common.lv.bodies.projectiles.get(key).ok_or_else(stale)?;
                if shot.arrow.is_some() {
                    let kind = shot.entity_type();
                    self.load_resident_arrow(lp, key, kind, &tag)
                        .ok_or_else(stale)?;
                    let p = lp
                        .common
                        .lv
                        .bodies
                        .projectiles
                        .get_mut(key)
                        .ok_or_else(stale)?;
                    p.fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                    p.has_visual_fire = entity_nbt::flag(&tag, "HasVisualFire");
                    p.synced_fire = p.fire_ticks > 0 || p.has_visual_fire;
                    if let Some(a) = p.arrow.as_mut() {
                        a.fire_ticks = p.fire_ticks;
                        a.synced_fire = false;
                    }
                } else {
                    let thrown_item = shot.kind.is_throwable_item().then(|| {
                        entity_nbt::decode_throwable_item_field(&tag, self.common.res.items())
                    });
                    let p = lp
                        .common
                        .lv
                        .bodies
                        .projectiles
                        .get_mut(key)
                        .ok_or_else(stale)?;
                    let at = match entity_nbt::position(&tag) {
                        Some(pos) => {
                            p.previous = pos;
                            pos
                        }
                        None => lp.common.lv.store.base(key).ok_or_else(stale)?.position(),
                    };
                    let [yaw, pitch] = entity_nbt::rotation(&tag);
                    p.yaw = yaw;
                    p.pitch = pitch;
                    p.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                    p.ground.on_ground = entity_nbt::flag(&tag, "OnGround");
                    p.fire_ticks = entity_nbt::fire_ticks_from_nbt(&tag);
                    p.has_visual_fire = entity_nbt::flag(&tag, "HasVisualFire");
                    p.synced_fire = p.fire_ticks > 0 || p.has_visual_fire;
                    if let Some(item) = thrown_item {
                        p.set_thrown_item(item);
                    }
                    let (on_ground, fire_ticks) = (p.ground.on_ground, p.fire_ticks);
                    self.write_loaded_base(lp, key, at, |base| {
                        base.velocity = entity_nbt::motion(&tag);
                        (base.yaw, base.pitch) = (yaw, pitch);
                        base.fire_ticks = fire_ticks;
                        base.flags.set(BaseFlags::ON_GROUND, on_ground);
                        base.flags.set(
                            BaseFlags::HAS_VISUAL_FIRE,
                            entity_nbt::flag(&tag, "HasVisualFire"),
                        );
                    });
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Cloud(id) => {
                // `EntityDataAccessor.setData` calls `Entity.load` on a live cloud
                // too (`AreaEffectCloud.readAdditionalSaveData`). Identity, join
                // state and runtime-only fields stay on the resident cloud.
                let key = entity_key(lp, id)
                    .filter(|key| lp.common.lv.bodies.clouds.contains(*key))
                    .ok_or_else(stale)?;
                let uuid = self.uuid_for(lp, id);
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
                        let c = lp.common.lv.bodies.clouds.get(key).ok_or_else(stale)?;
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
                let c = lp.common.lv.bodies.clouds.get_mut(key).ok_or_else(stale)?;
                let keep_dragon = c.potion.is_none() && !has_contents;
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
                // A merge is `Entity.load` on the resident cloud, not a respawn: its first tick stays.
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
                        // Owner, source and victim history are live state the save does not write.
                        potion.owner = old.owner;
                        potion.guest = old.guest;
                        potion.source = old.source;
                        potion.victims = old.victims;
                    }
                    c.potion = Some(potion);
                    c.victims = old_victims;
                }
                let (motion, fall_distance, fire_ticks) = (c.motion, c.fall_distance, c.fire_ticks);
                self.write_loaded_base(lp, key, at, |base| {
                    base.velocity =
                        sunrise_core::geometry::Vec3::new(motion[0], motion[1], motion[2]);
                    [base.yaw, base.pitch] = entity_nbt::rotation(&tag);
                    base.fall_distance = fall_distance;
                    base.fire_ticks = fire_ticks;
                    base.flags
                        .set(BaseFlags::ON_GROUND, entity_nbt::flag(&tag, "OnGround"));
                });
                self.commit_loaded_nbt_synced_and_cold(lp, key, &load_tag);
                // Keep the raw compound the entity already had, apply only the
                // fields `Entity.load` reads, and drop arbitrary new keys a
                // command supplied. `Passengers` is never read by `Entity.load`.
                let old_raw = lp
                    .common
                    .lv
                    .store
                    .raw(key)
                    .and_then(|tag| match tag {
                        Tag::Compound(raw) => Some(raw.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                let old_keys: Vec<_> = old_raw.keys().cloned().collect();
                let mut raw = old_raw;
                if let Tag::Compound(fields) = &tag {
                    for key in old_keys {
                        if !key_is(&key, "Passengers") && !fields.contains_key(&key) {
                            raw.remove(&key);
                        }
                    }
                    for (key, value) in fields {
                        if !key_is(key, "Passengers")
                            && (CLOUD_SAVED_KEYS.iter().any(|name| key_is(key, name))
                                || raw.contains_key(key))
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
                let key = entity_key(lp, id)
                    .filter(|key| lp.common.lv.bodies.bolts.contains(*key))
                    .ok_or_else(stale)?;
                let mut loaded = (
                    *lp.common.lv.store.base(key).ok_or_else(stale)?,
                    ColdBase::new(),
                );
                let at = loaded.0.position();
                let mut fields = match &tag {
                    Tag::Compound(fields) => fields.clone(),
                    _ => Compound::new(),
                };
                if fields.get_str("Pos").is_none() {
                    fields.insert(
                        "Pos".into(),
                        Tag::List(
                            [at.x, at.y, at.z]
                                .map(|v| Tag::Double(if v == 0.0 { 0 } else { v.to_bits() }))
                                .to_vec(),
                        ),
                    );
                }
                EntityBaseCodec
                    .read_base(&fields, &mut loaded)
                    .map_err(|()| stale())?;
                self.commit_base(lp, key, &loaded.0);
                self.commit_loaded_base_synced_and_cold(lp, key, &loaded.0, loaded.1);
                self.join_saved_team(lp, id, &tag);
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
            Target::Eye(id) => {
                let key = entity_key(lp, id)
                    .filter(|key| lp.common.lv.bodies.eyes.contains(*key))
                    .ok_or_else(stale)?;
                let uuid = self.uuid_for(lp, id);
                let mut loaded = (
                    *lp.common.lv.store.base(key).ok_or_else(stale)?,
                    ColdBase::new(),
                );
                let at = loaded.0.position();
                let mut fields = match &tag {
                    Tag::Compound(fields) => fields.clone(),
                    _ => Compound::new(),
                };
                if fields.get_str("Pos").is_none() {
                    fields.insert(
                        "Pos".into(),
                        Tag::List(
                            [at.x, at.y, at.z]
                                .map(|v| Tag::Double(if v == 0.0 { 0 } else { v.to_bits() }))
                                .to_vec(),
                        ),
                    );
                }
                EntityBaseCodec
                    .read_base(&fields, &mut loaded)
                    .map_err(|()| stale())?;
                // `EyeOfEnder.readAdditionalSaveData`'s `setItem`; its slot is published below.
                let item = crate::game::persist::loaded_eye_item(&tag);
                lp.common
                    .lv
                    .bodies
                    .eyes
                    .get_mut(key)
                    .ok_or_else(stale)?
                    .item = std::sync::Arc::new(item);
                self.commit_base(lp, key, &loaded.0);
                self.commit_loaded_base_synced_and_cold(lp, key, &loaded.0, loaded.1);
                self.join_saved_team(lp, id, &tag);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            _ => return Err(stale()),
        }
        let nbt_tags: Vec<JavaString> = match tag.get("Tags") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|tag| match tag {
                    Tag::String(name) => Some(name.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        self.with_live_tags(lp, t, |live| live.reload_in_place(nbt_tags));
        // `Entity.load`'s setters (`setItem`, `setRadius`, `setVariant`, ...) publish what they read.
        if let Some(key) = super::target_id(t).and_then(|id| entity_key(lp, id)) {
            if !matches!(
                t,
                Target::Mob(_)
                    | Target::Trident(_)
                    | Target::Rocket(_)
                    | Target::Bolt(_)
                    | Target::Eye(_)
                    | Target::Cloud(_)
            ) {
                self.commit_loaded_nbt_synced_and_cold(lp, key, &tag);
            }
            self.sync_family_slots(lp, key);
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
        | Target::Eye(id)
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
                        c.remove_str("Passengers");
                    }
                }
            }
            entity_nbt::sanitize_custom_name(&mut tag);
            if let Some(key) = entity_key(lp, id) {
                self.edit_server(lp).replace_raw(key, Some(tag));
            }
            if let (Some(from), Some(to)) = (before, self.target_position(lp, t)) {
                self.entity_section_moved(lp, id, Some(from), to);
            }
        } else if let Target::Falling(id) = t
            && let (Some(from), Some(to)) = (before, self.target_position(lp, t))
        {
            self.entity_section_moved(lp, id, Some(from), to);
        }
        Ok(())
    }
    pub(in crate::game::server_side) fn entity_tag_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        include_id: bool,
    ) -> Option<Tag> {
        let player_uuid = self.saved_player_uuid(lp);
        let mut tag = match t {
            // `FishingHook.shouldBeSaved` is false, and it keeps no compound here.
            // Neither is saved: `FishingHook.shouldBeSaved` and
            // `EnderDragonPart.shouldBeSaved` are false.
            Target::Hook(_) | Target::DragonPart(_) => return None,
            // Stage 3's save owns the general record; none is saved here.
            Target::General(_) => return None,
            Target::Guest(_) => {
                let mut tag = self.for_player(lp, t, |g, lp| g.player_nbt(lp)).flatten()?;
                // A mob a mod seated on the guest rides it; the player file
                // holds no passenger list, so only this read adds one.
                if let Some(id) = self.player_vehicle_id(lp, t) {
                    self.put_passengers(lp, &mut tag, id);
                }
                tag
            }
            Target::Player => {
                let mut tag = self.player_nbt(lp)?;
                // A mob a mod seated on the local player rides it; the player
                // file holds no passenger list, so only this read adds one.
                if let Some(id) = self.player_vehicle_id(lp, t) {
                    self.put_passengers(lp, &mut tag, id);
                }
                tag
            }
            Target::Mob(id) => {
                // `saveWithoutId` writes the entity as saved, riders under
                // `Passengers`: `/data get` reads the same tree persistence does (#1519).
                let key =
                    entity_key(lp, id).filter(|key| lp.common.lv.bodies.mobs.contains(*key))?;
                let mut tag = if include_id {
                    self.mob_tree_nbt(lp, key)
                } else {
                    self.mob_tree_tag_without_id(lp, key)?
                };
                let session = self
                    .lan_trade_conn(lp, id)
                    .and_then(|conn| self.lan_trade_session(lp, conn))
                    .or_else(|| {
                        lp.common
                            .pl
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
                let key = entity_key(lp, id)?;
                let e = lp.common.lv.bodies.items.get(key)?;
                let mut tag = entity_nbt::item_entity_to_nbt(
                    e,
                    lp.common.lv.store.base(key)?,
                    lp.common.lv.store.raw(key),
                    self.items(),
                );
                self.save_portal_cooldown(lp, id, &mut tag);
                tag
            }
            Target::Stand(id) => {
                let key = entity_key(lp, id)?;
                let a = lp.common.lv.bodies.armor_stands.get(key)?;
                let mut tag = entity_nbt::armor_stand_tag(
                    a,
                    lp.common.lv.store.base(key)?,
                    lp.common.lv.store.raw(key),
                    self.common.res.items(),
                    include_id,
                );
                self.save_portal_cooldown(lp, id, &mut tag);
                tag
            }
            Target::Frame(id) => {
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id)?;
                let f = lp.common.lv.bodies.item_frames.get(key)?;
                entity_nbt::item_frame_to_nbt(
                    f,
                    uuid,
                    lp.common.lv.store.raw(key),
                    self.common.res.items(),
                )
            }
            Target::Painting(id) => {
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id)?;
                let p = lp.common.lv.bodies.paintings.get(key)?;
                entity_nbt::painting_to_nbt(p, uuid, lp.common.lv.store.raw(key))
            }
            Target::Boat(id) => {
                let key = entity_key(lp, id)?;
                let b = lp.common.lv.bodies.boats.get(key)?;
                let mut tag = b.to_nbt(
                    lp.common.lv.store.base(key)?,
                    lp.common.lv.store.raw(key),
                    self.common.res.items(),
                );
                // Entity.saveWithoutId: the actual runtime passenger tree.
                self.put_passengers(lp, &mut tag, id);
                // AbstractBoat.addAdditionalSaveData: the live or pending leash.
                self.write_boat_leash(lp, &mut tag, key);
                self.save_portal_cooldown(lp, id, &mut tag);
                tag
            }
            Target::Cart(id) => {
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id)?;
                let c = lp.common.lv.bodies.carts.get(key)?;
                let base = lp.common.lv.store.base(key)?;
                let mut tag = c.to_nbt(
                    (base.position(), base.velocity),
                    uuid,
                    lp.common.lv.store.raw(key),
                    self.common.res.items(),
                );
                self.put_passengers(lp, &mut tag, id);
                self.save_portal_cooldown(lp, id, &mut tag);
                tag
            }
            Target::Fangs(id) => {
                let uuid = self.uuid_for(lp, id);
                self.fangs_to_nbt(lp, entity_key(lp, id)?, uuid)?
            }
            Target::Other(id) => {
                let uuid = self.uuid_for(lp, id);
                let o = lp.common.lv.bodies.others.get(entity_key(lp, id)?)?.clone();
                self.other_tag(lp, &o, uuid, include_id)
            }
            Target::Orb(id) => {
                let key = entity_key(lp, id)?;
                let tag = entity_nbt::orb_to_nbt(
                    lp.common.lv.bodies.orbs.get(key)?,
                    lp.common.lv.store.base(key)?,
                );
                // Entity.saveWithoutId: the live fire, air and portal cooldown.
                let mut tag = crate::game::persist::with_raw_over(
                    tag,
                    lp.common.lv.store.raw(key),
                    crate::game::persist::ORB_LIVE,
                );
                self.save_portal_cooldown(lp, id, &mut tag);
                tag
            }
            Target::Projectile(id) => {
                // A homing bullet's `Target` is the entity's, not the raw
                // compound's, as `save_projectile` writes it.
                let key = entity_key(lp, id)?;
                let who = lp
                    .common
                    .lv
                    .bodies
                    .projectiles
                    .get(key)
                    .and_then(|p| match &p.kind {
                        sunrise_sim::projectiles::ProjectileKind::ShulkerBullet {
                            target: Some(who),
                            ..
                        } => Some(*who),
                        _ => None,
                    });
                let target = who.and_then(|who| self.save_who_uuid(lp, who));
                let p = lp.common.lv.bodies.projectiles.get(key)?;
                let base = lp.common.lv.store.base(key)?;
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
                let raw = lp.common.lv.store.raw(key);
                // Projectile.addAdditionalSaveData stores the retained EntityReference,
                // including an owner that is not currently resolved to a live entity,
                // for every subclass, as chunk persistence already passes it (#6768).
                let owner = p
                    .owner_ref
                    .map(|owner| sunrise_sim::store::base::u128_to_uuid(owner.uuid()))
                    .or(owner);
                let mut tag = entity_nbt::arrow_to_nbt(
                    p,
                    base,
                    owner,
                    in_block,
                    raw,
                    self.common.res.items(),
                )
                .or_else(|| {
                    entity_nbt::fireball_to_nbt(p, base, owner, raw, self.common.res.items())
                })
                .or_else(|| {
                    entity_nbt::throwable_to_nbt(p, base, owner, raw, self.common.res.items())
                })
                .or_else(|| entity_nbt::spit_or_bullet_to_nbt(p, base, owner, target, raw))?;
                self.save_projectile_portal_cooldown(lp, id, p, &mut tag);
                tag
            }
            Target::Crystal(id) => {
                let c = lp.common.lv.bodies.crystals.get(entity_key(lp, id)?)?;
                self.crystal_nbt(lp, c)
            }
            Target::Dragon(id) => {
                let key = entity_key(lp, id)?;
                let d = lp.common.lv.bodies.dragons.get(key)?;
                let raw = self.persist_anon(lp, "minecraft:ender_dragon", d.position);
                let uuid = self.entity_uuid_in_level(lp, id);
                let tag = d.to_nbt(
                    uuid.unwrap_or_else(random_uuid),
                    raw,
                    self.common.res.items(),
                );
                crate::game::persist::with_raw(tag, lp.common.lv.store.raw(key))
            }
            Target::Tnt(id) => {
                let key =
                    entity_key(lp, id).filter(|key| lp.common.lv.bodies.tnts.contains(*key))?;
                self.tnt_nbt(lp, key)
            }
            Target::Cushion(id) => {
                let key = entity_key(lp, id)?;
                let c = lp.common.lv.bodies.cushions.get(key)?;
                entity_nbt::cushion_to_nbt(
                    c,
                    lp.common.lv.store.base(key)?,
                    lp.common.lv.store.raw(key),
                )
            }
            Target::Falling(id) => {
                let key = entity_key(lp, id)?;
                let f = lp.common.lv.bodies.falling.get(key)?.clone();
                let base = *lp.common.lv.store.base(key)?;
                let no_gravity = f.no_gravity || base.synced().no_gravity();
                let (uuid, raw) = match &f.saved {
                    Some(saved) => (saved.0, Some(&saved.1)),
                    None => (self.uuid_for(lp, id), None),
                };
                let tag = entity_nbt::falling_block_to_nbt_with_no_gravity(
                    self.common.state_to_nbt(f.state),
                    base.position(),
                    base.velocity,
                    f.age,
                    f.drop_item,
                    f.damage,
                    f.fall_distance,
                    f.ground.on_ground,
                    f.rotation,
                    uuid,
                    no_gravity,
                );
                let mut tag = crate::game::persist::with_raw(tag, raw);
                entity_nbt::set_no_gravity_tag(&mut tag, no_gravity);
                if let Tag::Compound(fields) = &mut tag {
                    // Its simulated fire, not a saved copy's (`with_raw` keeps those).
                    fields.insert("Fire".into(), Tag::Short(f.fire_ticks as i16));
                }
                tag
            }
            Target::Rocket(id) => {
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id)?;
                let r = lp.common.lv.bodies.rockets.get(key)?;
                let base = lp.common.lv.store.base(key)?;
                let owner_uuid = match r.guest {
                    Some(conn) => self
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| {
                            host.hub
                                .guests
                                .iter()
                                .find(|g| g.conn == conn)
                                .map(|g| sunrise_sim::lan::playerdata::uuid_ints(g.uuid))
                        })
                        .or_else(|| {
                            r.owner_ref
                                .map(|o| sunrise_sim::store::base::u128_to_uuid(o.uuid()))
                        }),
                    None => player_uuid,
                };
                r.to_nbt(
                    uuid,
                    (base.position(), base.velocity),
                    owner_uuid,
                    lp.common.lv.store.raw(key),
                    self.common.res.items(),
                )
            }
            Target::Cloud(id) => {
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id)?;
                let cloud = lp.common.lv.bodies.clouds.get(key)?;
                area_effect_cloud_to_nbt(cloud, uuid, lp.common.lv.store.raw(key))
            }
            Target::Trident(id) => {
                let uuid = self.uuid_for(lp, id);
                let key = entity_key(lp, id)?;
                let t = lp.common.lv.bodies.tridents.get(key)?;
                let base = lp.common.lv.store.base(key)?;
                t.to_nbt(
                    uuid,
                    (base.position(), base.velocity),
                    self.common.pack.assets.registry,
                    lp.common.lv.store.raw(key),
                    self.common.res.items(),
                )
            }
            Target::Spawner(id) => {
                let key = entity_key(lp, id)?;
                let s = lp.common.lv.bodies.ominous_spawners.get(key)?;
                let base = lp.common.lv.store.base(key)?;
                entity_nbt::ominous_item_spawner_to_nbt(
                    &s.item,
                    base.position(),
                    s.spawn_item_after,
                    base.fire_ticks,
                    s.uuid,
                    s.raw.as_deref(),
                    self.common.res.items(),
                )
            }
            Target::Bolt(id) => {
                let key =
                    entity_key(lp, id).filter(|key| lp.common.lv.bodies.bolts.contains(*key))?;
                self.bolt_tag(lp, key, include_id)?
            }
            // LeashFenceKnotEntity saves nothing of its own: the common
            // entity fields, as an explicitly summoned knot's.
            Target::Knot(id) => {
                let fence = self.natural_knot(lp, id)?;
                let base = self.read_entity_base(lp, Target::Knot(id))?.base;
                let uuid = self.entity_uuid_in_level(lp, id)?;
                let knot = super::OtherEntity {
                    size_answer: None,
                    attachment_lifetime: Default::default(),
                    id,
                    kind: "minecraft:leash_knot".into(),
                    position: sunrise_sim::mobs::leash::knot_state(fence).position,
                    yaw: 0.0,
                    pitch: 0.0,
                    interaction: None,
                    knot_check: None,
                };
                let mut tag = self.other_to_nbt(lp, &knot, uuid);
                // BlockAttachedEntity.tick has no baseTick, so only a mod changes the fire.
                if let Tag::Compound(map) = &mut tag {
                    base.write(map, owned::ALL);
                }
                tag
            }
            Target::Eye(id) => {
                let key =
                    entity_key(lp, id).filter(|key| lp.common.lv.bodies.eyes.contains(*key))?;
                self.eye_to_nbt(lp, key, true)?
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
            | Target::Knot(id)
            | Target::Eye(id) => Some(id),
        } {
            self.put_passengers(lp, &mut tag, id);
        }
        // `Entity.saveWithoutId` writes `Tags` from the live set, only when nonempty.
        if let Tag::Compound(c) = &mut tag {
            match self.live_tag_set(lp, t).filter(|set| !set.is_empty()) {
                Some(set) => {
                    c.insert(
                        "Tags".into(),
                        Tag::List(set.iter().cloned().map(Tag::String).collect()),
                    );
                }
                None => {
                    c.remove_str("Tags");
                }
            }
        }
        if !include_id
            && !matches!(t, Target::Mob(_) | Target::Stand(_) | Target::Other(_))
            && let Tag::Compound(c) = &mut tag
        {
            c.remove_str("id");
        }
        Some(tag)
    }
    /// The block entity part of `BlockInput.place`: load the block entity
    /// from the argument's tag (read; `load_block_entity_nbt` reads SNBT); true when its saved data changed.
    pub(in crate::game) fn load_block_entity_tag(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        mut tag: sunrise_core::nbt::Tag,
    ) -> bool {
        use sunrise_core::nbt::Tag;
        if self.common.pot_data(&lp.common, pos).is_some() {
            return self.set_pot_data(lp, pos, &tag).unwrap_or(false);
        }
        if let Some(changed) = self.load_comparator_output(lp, pos, &tag) {
            let changed = changed.unwrap_or(false);
            if changed {
                lp.common
                    .lv
                    .world
                    .modified
                    .insert((pos[0] >> 4, pos[2] >> 4));
            }
            return changed;
        }
        let key = (pos[0], pos[1], pos[2]);
        let was_auto = self.command_block_auto(lp, key);
        let Some(e) = lp.common.lv.world.block_entities.get(&key) else {
            return false;
        };
        let name = self.common.data_block_name(&lp.common, pos);
        let before =
            sunrise_sim::save::block_entity_encode::encode(key, e, &name, self.common.res.items());
        if let Tag::Compound(c) = &mut tag {
            for k in ["id", "x", "y", "z"] {
                if let Some(v) = before.get(k) {
                    c.insert(k.into(), v.clone());
                }
            }
        }
        let Some((_, mut new)) = self.decode_block_entity_at(lp, key, &tag) else {
            return false;
        };
        let rolled = self.take_loot_table(lp, key, &tag, &mut new);
        let after = sunrise_sim::save::block_entity_encode::encode(
            key,
            &new,
            &name,
            self.common.res.items(),
        );
        // The lock is outside the model: a tag that only changes it still
        // changes the block entity.
        let lock_changed = lp.common.lv.world.block_lock(key) != tag.get("lock");
        // So is the custom name.
        let name_changed = self.common.load_block_name(&mut lp.common, key, &new, &tag);
        let cooldown_changed = if name == "minecraft:hopper" {
            let state = super::super::machines::HopperState::load(&tag);
            let changed = lp.lv.hoppers.get(&key).map_or(-1, |s| s.cooldown) != state.cooldown;
            lp.lv.hoppers.insert(key, state);
            changed
        } else {
            false
        };
        if after == before && !rolled && !lock_changed && !name_changed && !cooldown_changed {
            // BlockInput.place calls loadWithComponents even when its before/after
            // saves are equal. DataCommands instead rejects a no-op before setData.
            self.notify_block_entity_load_additional(lp, key);
            return false;
        }
        lp.common.lv.world.block_entities.insert(key, new);
        lp.common.lv.world.set_block_lock(key, &tag);
        self.notify_block_entity_load_additional(lp, key);
        // Tag-only /setblock or /fill edits must still notify clients of spawner display changes.
        if matches!(
            lp.common.lv.world.block_entities.get(&key),
            Some(BlockEntity::Spawner(_) | BlockEntity::TrialSpawner(_))
        ) {
            self.mark_block_entity_updated(lp, key);
        }
        self.command_block_loaded(lp, key, was_auto);
        lp.common
            .lv
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
        true
    }
    /// The acting player's own UUID: a guest's turn (the window's player on
    /// the server thread) keeps the world owner's in `level`.
    pub(in crate::game::server_side) fn saved_player_uuid(
        &self,
        _lp: &crate::game::server_side::ServerTurn,
    ) -> Option<[i32; 4]> {
        self.server
            .players
            .actor_uuid()
            .map(sunrise_sim::lan::playerdata::uuid_ints)
            .or(self.common.level.player_uuid)
    }
    pub fn set_data_of(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        r: &DataRef,
        tag: Tag,
    ) -> R<()> {
        match r {
            DataRef::Entity(t) => self.apply_entity_nbt(lp, *t, tag),
            DataRef::Block(p) => {
                // This view is read-only: never decode a live piston into a
                // second, detached entry in world.block_entities.
                if self.moving_piston_data(lp, *p).is_some() {
                    return Err(err("commands.data.block.invalid", &[]));
                }
                if self.set_pot_data(lp, *p, &tag).is_some() {
                    return Ok(());
                }
                let key = (p[0], p[1], p[2]);
                if let Some(changed) = self.load_comparator_output(lp, *p, &tag) {
                    changed.ok_or_else(|| err("commands.data.block.invalid", &[]))?;
                    self.mark_block_entity_updated(lp, key);
                    return Ok(());
                }
                if let Some((_, mut new)) = self.decode_block_entity_at(lp, key, &tag) {
                    let was_auto = self.command_block_auto(lp, key);
                    if self.common.data_block_name(&lp.common, *p) == "minecraft:hopper" {
                        lp.lv
                            .hoppers
                            .insert(key, super::super::machines::HopperState::load(&tag));
                    }
                    self.take_loot_table(lp, key, &tag, &mut new);
                    self.common.load_block_name(&mut lp.common, key, &new, &tag);
                    if let (Some(BlockEntity::Mod(current)), BlockEntity::Mod(loaded)) =
                        (lp.common.lv.world.block_entities.get_mut(&key), &mut new)
                        && current.id() == loaded.id()
                    {
                        // BlockDataAccessor.setData loads the existing entity.
                        // Replace its saved fields, preserving runtime data and
                        // identity; DerefMut still invalidates content caches.
                        current.nbt = std::mem::take(&mut loaded.nbt);
                        current.items = std::mem::take(&mut loaded.items);
                    } else {
                        lp.common.lv.world.block_entities.insert(key, new);
                    }
                    lp.common.lv.world.set_block_lock(key, &tag);
                    self.notify_block_entity_load_additional(lp, key);
                    self.command_block_loaded(lp, key, was_auto);
                    // BlockDataAccessor.setData: setChanged and sendBlockUpdated(3),
                    // even when the block state itself stays the same.
                    self.mark_block_entity_updated(lp, key);
                    let state = lp.common.lv.world.block(p[0], p[1], p[2]);
                    // Redraw what shows the block entity (signs, banners).
                    let _ = lp.common.lv.world.set(p[0], p[1], p[2], state);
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
    pub fn spawn_entity_from_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
    ) -> Option<Target> {
        self.spawn_staged_entity_from_nbt(lp, self.stage_entity_tree(tag)?)
    }

    pub(in crate::game::server_side) fn spawn_staged_entity_from_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tree: crate::game::persist::StagedEntityTree,
    ) -> Option<Target> {
        self.spawn_staged_entity_from(lp, tree, crate::game::persist::FreshTree::Command)
    }

    /// [`Self::spawn_staged_entity_from_nbt`] for what `origin` added, with only its
    /// notifications.
    pub(in crate::game::server_side) fn spawn_staged_entity_from(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tree: crate::game::persist::StagedEntityTree,
        origin: crate::game::persist::FreshTree,
    ) -> Option<Target> {
        let key = {
            let p = entity_nbt::position(tree.tag())?;
            ((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4)
        };
        let before = self.server.next_entity;
        self.spawn_fresh_entity_tree(lp, key, tree, origin);
        if self.server.next_entity == before {
            return None;
        }
        // The root of the stack is the first entity spawned.
        let id = crate::game::server_side::lan_entities::candidate_entity_id(before);
        let held = entity_key(lp, id)?;
        let bodies = &lp.common.lv.bodies;
        if bodies.general.contains(held) {
            Some(Target::General(id))
        } else if bodies.mobs.contains(held) {
            Some(Target::Mob(id))
        } else if bodies.items.contains(held) {
            Some(Target::Item(id))
        } else if bodies.armor_stands.contains(held) {
            Some(Target::Stand(id))
        } else if bodies.item_frames.contains(held) {
            Some(Target::Frame(id))
        } else if bodies.paintings.contains(held) {
            Some(Target::Painting(id))
        } else if bodies.boats.contains(held) {
            Some(Target::Boat(id))
        } else if bodies.carts.contains(held) {
            Some(Target::Cart(id))
        } else if bodies.others.contains(held) {
            Some(Target::Other(id))
        } else if bodies.tnts.contains(held) {
            Some(Target::Tnt(id))
        } else if bodies.crystals.contains(held) {
            Some(Target::Crystal(id))
        } else if bodies.cushions.contains(held) {
            Some(Target::Cushion(id))
        } else if bodies.falling.contains(held) {
            Some(Target::Falling(id))
        } else if bodies.rockets.contains(held) {
            Some(Target::Rocket(id))
        } else if bodies.tridents.contains(held) {
            Some(Target::Trident(id))
        } else if bodies.ominous_spawners.contains(held) {
            Some(Target::Spawner(id))
        } else if bodies.bolts.contains(held) {
            Some(Target::Bolt(id))
        } else if bodies.projectiles.contains(held) {
            Some(Target::Projectile(id))
        } else if bodies.orbs.contains(held) {
            Some(Target::Orb(id))
        } else if bodies.fangs.contains(held) {
            Some(Target::Fangs(id))
        } else if bodies.eyes.contains(held) {
            Some(Target::Eye(id))
        } else if bodies.clouds.contains(held) {
            Some(Target::Cloud(id))
        } else if bodies.dragons.contains(held) {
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
