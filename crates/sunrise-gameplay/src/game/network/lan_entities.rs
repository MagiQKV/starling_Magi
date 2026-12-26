//! The entities beyond mobs and items that a server tracks to its clients
//! (`ChunkMap.TrackedEntity`, `ServerEntity`): boats, minecarts, armor
//! stands, item frames, paintings and the entities Sunrise keeps without
//! simulating them, each as vanilla pairs it (`getAddEntityPacket` and the
//! synched data that differs from the defaults), and who rides what.
use crate::game::ServerGame;
use sunrise_protocol::entity_data::{PaintingHolder, PaintingVariant, Value, serializer};
use sunrise_sim::lan::{
    entity::{DisplayTracking, EntityState, Riding, States},
    playerdata::ints_uuid,
};
use {sunrise_core::nbt::Tag, sunrise_world::registry::BlockStateId};

#[inline(always)]
pub(in crate::game::server_side) fn candidate_entity_id(next: u32) -> u32 {
    next + 1
}

#[inline(always)]
pub(in crate::game::server_side) fn advance_entity_id_counter(next: &mut u32) {
    *next += 1;
}

#[inline(always)]
pub(in crate::game::server_side) fn commit_next_entity_id(next: &mut u32) -> u32 {
    advance_entity_id_counter(next);
    *next
}

#[inline(always)]
pub(in crate::game::server_side) fn commit_decoded_entity_id(next: &mut u32, decoded_id: u32) {
    *next = decoded_id;
}

/// Allocate once: a native summon may need its id before the tracking tick.
pub(in crate::game::server_side) fn assign_entity_id(next: &mut u32, id: &mut u32) -> u32 {
    if *id == 0 {
        *id = commit_next_entity_id(next);
    }
    *id
}

#[inline(always)]
fn assign_thrown_potion_ids(
    next: &mut u32,
    potions: &mut sunrise_gameplay_common::game::potions_common::PotionState,
) {
    for id in crate::game::server_side::potions_server::thrown_ids(potions) {
        assign_entity_id(next, id);
    }
}

#[inline(always)]
fn assign_thrown_eye_ids(
    next: &mut u32,
    end: &mut sunrise_gameplay_common::game::end_state::EndState,
) {
    for id in end.eye_ids() {
        assign_entity_id(next, id);
    }
}

impl ServerGame<'_> {
    /// `Entity.nextEntityId`: the id a new entity takes from the one counter.
    pub fn take_entity_id(&mut self) -> u32 {
        commit_next_entity_id(&mut self.server.next_entity)
    }
    /// Whether the id counter is within [`ENTITY_ID_HEADROOM`] of the end: then a mod's spawn is
    /// refused and the tick spawns nothing of its own, named once in the log. Ids already handed
    /// out are never taken back, so a stale handle never names a later entity.
    pub(in crate::game) fn entity_ids_exhausted(&mut self) -> bool {
        let exhausted = self.server.next_entity >= u32::MAX - ENTITY_ID_HEADROOM;
        if exhausted && !self.common.native_lifecycle.ids_exhausted_told {
            self.common.native_lifecycle.ids_exhausted_told = true;
            log::error!(
                "entity ids exhausted: {} of {} handed out; no entity spawns until the world reopens",
                self.server.next_entity,
                u32::MAX
            );
        }
        exhausted
    }
}

/// The ids kept back below `u32::MAX`: far more than one tick hands out (a whole ender dragon
/// takes nine in a row) and the provisional ids a natural spawn pass counts down from the end.
pub(in crate::game) const ENTITY_ID_HEADROOM: u32 = 1 << 24;

fn add_state<'a>(
    out: &'a mut States,
    id: u32,
    kind: &str,
    position: [f64; 3],
    yaw: f32,
    on_ground: bool,
) -> &'a mut EntityState {
    let e = out.add(id as i32, super::lan::entity_uuid(id), kind);
    e.position = position;
    e.yaw = yaw;
    e.on_ground = on_ground;
    e
}

fn state(id: u32, kind: &str, position: [f64; 3], yaw: f32, on_ground: bool) -> EntityState {
    let mut e = EntityState::default();
    e.reset(id as i32, super::lan::entity_uuid(id), kind);
    e.position = position;
    e.yaw = yaw;
    e.on_ground = on_ground;
    e
}

/// `VehicleEntity`'s DATA_ID_HURT, DATA_ID_HURTDIR and DATA_ID_DAMAGE
/// (entries 8 to 10) when they differ from their defaults (0, 1, 0).
fn vehicle_meta(e: &mut EntityState, hurt_time: i32, hurt_dir: i32, damage: f32) {
    if hurt_time != 0 {
        e.meta.push((8, serializer::INT, Value::Int(hurt_time)));
    }
    if hurt_dir != 1 {
        e.meta.push((9, serializer::INT, Value::Int(hurt_dir)));
    }
    if damage != 0.0 {
        e.meta.push((10, serializer::FLOAT, Value::Float(damage)));
    }
    e.defaults.push((8, serializer::INT, Value::Int(0)));
    e.defaults.push((9, serializer::INT, Value::Int(1)));
    e.defaults.push((10, serializer::FLOAT, Value::Float(0.0)));
}

/// `Painting.DATA_PAINTING_VARIANT_ID`, a registry holder (id + 1). Its default is the
/// registry's first variant (`VariantUtils.getAny`), so id 0 is recorded as the default
/// the tracker resends when a painting goes back to it, and any other id is set.
fn painting_variant_meta(
    e: &mut EntityState,
    p: &sunrise_sim::entities::Painting,
    key: &str,
    id: i32,
) {
    let asset_id = p
        .asset
        .as_deref()
        .map(|a| {
            if a.contains(':') {
                a.to_owned()
            } else {
                format!("minecraft:{a}")
            }
        })
        .unwrap_or_else(|| key.to_owned());
    let entry = (
        9,
        serializer::PAINTING_VARIANT,
        Value::PaintingVariant(PaintingHolder::Reference {
            id,
            name: key.to_owned(),
            variant: PaintingVariant {
                width: p.width,
                height: p.height,
                asset_id,
                title: None,
                author: None,
            },
        }),
    );
    if id == 0 {
        e.defaults.push(entry)
    } else {
        e.meta.push(entry)
    }
}

/// `AbstractMinecart`'s DATA_ID_CUSTOM_DISPLAY_BLOCK (entry 11, an optional
/// block state, empty by default) and DATA_ID_DISPLAY_OFFSET (entry 12, the
/// kind's `getDefaultDisplayOffset` by default).
fn cart_display_data(
    e: &mut EntityState,
    shown: Option<BlockStateId>,
    offset: Option<i32>,
    default_offset: i32,
) {
    e.defaults
        .push((11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(0)));
    e.defaults
        .push((12, serializer::INT, Value::Int(default_offset)));
    if let Some(s) = shown {
        e.meta
            .push((11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(s.0 as i32)));
    }
    if let Some(o) = offset.filter(|&o| o != default_offset) {
        e.meta.push((12, serializer::INT, Value::Int(o)));
    }
}

/// `PrimedTnt`'s `DATA_FUSE_ID` (entry 8, default 80) and `DATA_BLOCK_STATE_ID`
/// (entry 9, default `Blocks.TNT.defaultBlockState()`).
fn tnt_meta(
    e: &mut EntityState,
    fuse: i32,
    block_state: Option<BlockStateId>,
    default_tnt: Option<BlockStateId>,
) {
    e.defaults.push((8, serializer::INT, Value::Int(80)));
    if let Some(default) = default_tnt {
        e.defaults
            .push((9, serializer::BLOCK_STATE, Value::Id(default.0 as i32)));
    }
    if fuse != 80 {
        e.meta.push((8, serializer::INT, Value::Int(fuse)));
    }
    if let Some(state) = block_state.filter(|&state| Some(state) != default_tnt) {
        e.meta
            .push((9, serializer::BLOCK_STATE, Value::Id(state.0 as i32)));
    }
}

/// An armor stand's pose (`ArmorStandPose`), each part that differs from the
/// default, as DATA_HEAD_POSE to DATA_RIGHT_LEG_POSE (entries 16 to 21).
fn push_stand_poses(meta: &mut Vec<(u8, i32, Value)>, a: &sunrise_sim::entities::ArmorStand) {
    for (i, (rotation, default)) in a
        .pose
        .iter()
        .zip(sunrise_sim::entities::ArmorStand::DEFAULT_POSE)
        .enumerate()
    {
        if *rotation != default {
            meta.push((
                16 + i as u8,
                serializer::ROTATIONS,
                Value::Floats(rotation.to_vec()),
            ));
        }
    }
}

#[cfg(test)]
fn stand_poses(a: &sunrise_sim::entities::ArmorStand) -> Vec<(u8, i32, Value)> {
    let mut meta = Vec::new();
    push_stand_poses(&mut meta, a);
    meta
}

impl ServerGame<'_> {
    /// The entities players started and stopped tracking, told to the mods in
    /// each player's order with the hub in `self.lan` and no player's state
    /// swapped in (`ServerEntity.addPairing` and `removePairing`). Output a
    /// tracking pass kept back (`TrackingBatch::held`) is sent up to each
    /// start's bundle or stop's removal before the mods hear it, so what a
    /// listener sends the player follows that packet; the rest after the last.
    pub(in crate::game::server_side) fn run_native_tracking(&mut self) {
        let batches = match self.server.lan.as_mut() {
            Some(host) => std::mem::take(&mut host.hub.native_tracking),
            None => return,
        };
        let tell = self.common.is_logical_server();
        for mut batch in batches {
            // Packet order; the stops a respawn or a level change made without one come first.
            batch.events.sort_by_key(|e| e.at.unwrap_or(0));
            let mut held = std::mem::take(&mut batch.held).into_iter();
            let mut sent = 0;
            // Removals a captured sound still needs go out after it (`finish_captured_sounds`):
            // their stops are told then, from `lan_broadcast_effects`.
            let mut waiting = Vec::new();
            let mut after_sounds = Vec::new();
            for mut e in std::mem::take(&mut batch.events) {
                if let Some(at) = e.at.filter(|&at| at > sent) {
                    let part = held.by_ref().take(at - sent).collect();
                    waiting.extend(self.send_tracking_out(batch.conn, part));
                    sent = at;
                }
                if !e.start && waiting.contains(&e.entity) {
                    e.at = None;
                    after_sounds.push(e);
                } else if tell {
                    self.tell_tracking(batch.player, &batch.name, &e);
                }
            }
            let _ = self.send_tracking_out(batch.conn, held.collect());
            if !after_sounds.is_empty()
                && let Some(host) = self.server.lan.as_mut()
            {
                host.hub
                    .tracking_after_sounds
                    .push(sunrise_sim::lan::hub::TrackingBatch {
                        events: after_sounds,
                        held: Vec::new(),
                        ..batch
                    });
            }
        }
    }

    /// The stops whose removal waited for a captured sound, told once `finish_captured_sounds`
    /// has sent that removal.
    pub(in crate::game::server_side) fn run_tracking_after_sounds(&mut self) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        if host.hub.tracking_after_sounds.is_empty() {
            return;
        }
        let later = std::mem::take(&mut host.hub.tracking_after_sounds);
        host.hub.native_tracking.extend(later);
        self.run_native_tracking();
    }

    fn send_tracking_out(&self, conn: u32, part: Vec<sunrise_sim::lan::Body>) -> Vec<i32> {
        match self.server.lan.as_ref() {
            Some(host) => host.hub.send_tracking_out(conn, part),
            None => Vec::new(),
        }
    }

    /// One start or stop of tracking, told to the mods.
    pub(in crate::game::server_side) fn tell_tracking(
        &mut self,
        player: u128,
        name: &str,
        e: &sunrise_sim::lan::entity::TrackEvent,
    ) {
        let (id, kind) = (e.entity as u32, &*e.tracked.kind);
        if e.start {
            self.native_player_start_tracking(player, name, id, e.tracked.uuid, kind);
        } else {
            self.native_player_stop_tracking(player, name, id, e.tracked.uuid, kind);
        }
    }

    /// Who rides what (`Entity.getPassengers`): the players in their vehicles and
    /// mobs on mobs.
    pub fn lan_riding(&mut self, guests: &[(u32, i32)], riding: &mut Riding) {
        riding.clear();
        // Players arrive in boarding order; the first rider drives.
        for &(vehicle, guest) in guests {
            riding.add(vehicle as i32, guest);
        }
        for m in self.common.entities.mobs.iter().filter(|m| !m.removed) {
            if let Some(vehicle) = m.extra.mount {
                riding.add(vehicle as i32, m.core.id as i32);
            }
        }
        for (&vehicle, pass) in &mut riding.passengers {
            // Players occupy the leading seats, as in `position_riders`.
            // `extra.rider` orders mob passengers, not a player's driver seat.
            if guests.iter().any(|&(id, _)| id as i32 == vehicle) {
                continue;
            }
            if let Some(driver) = self
                .common
                .entities
                .mobs
                .iter()
                .find(|m| m.core.id == vehicle as u32)
                .and_then(|m| m.extra.rider)
                && let Some(pos) = pass.iter().position(|&p| p == driver as i32)
                && pos != 0
            {
                let d = pass.remove(pos);
                pass.insert(0, d);
            }
        }
        let mut mixed = sunrise_level::fast_hash::FxHashSet::default();
        for row in &self.common.entities.general.rows {
            if let Some(vehicle) = row.mount
                && !self
                    .common
                    .persist
                    .removals
                    .contains(&super::commands::Target::General(row.core.id))
            {
                riding.add(vehicle as i32, row.core.id as i32);
                mixed.insert(vehicle);
            }
        }
        for b in &self.common.entities.bolts {
            if let Some(vehicle) = b.mount
                && !self
                    .common
                    .persist
                    .removals
                    .contains(&super::commands::Target::Bolt(b.id))
            {
                riding.add(vehicle as i32, b.id as i32);
                mixed.insert(vehicle);
            }
        }
        for vehicle in mixed {
            let seats = self.seated_passengers(vehicle);
            if let Some(passengers) = riding.passengers.get_mut(&(vehicle as i32)) {
                passengers
                    .sort_by_key(|&id| seats.iter().position(|&(_, rider, _)| rider == id as u32));
            }
        }
        // Players carry passengers only when a mod seated a mob on one.
        self.tell_vehicle_players(riding);
    }

    /// Boats, minecarts, armor stands, item frames, paintings and the
    /// entities kept unsimulated, as guests track them.
    pub fn lan_object_states(&mut self, out: &mut States, drain_minecart_steps: bool, after: u32) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let hub = &host.hub;
        let guests: Vec<(u128, i32)> = hub
            .guests
            .iter()
            .filter(|g| hub.here(g))
            .map(|g| (g.uuid, g.entity_id))
            .collect();
        for b in self
            .common
            .entities
            .boats
            .iter()
            .filter(|b| b.core.id > after)
        {
            let p = b.core.position;
            let leash = self.boat_leash_link(b, &guests);
            let e = add_state(
                out,
                b.core.id,
                &b.entity_type(),
                [p.x, p.y, p.z],
                b.yaw,
                b.ground.on_ground,
            );
            // Leashable.setLeashedTo / dropLeash: who holds the boat's lead.
            e.leash = leash;
            e.velocity = [b.core.velocity.x, b.core.velocity.y, b.core.velocity.z];
            vehicle_meta(e, b.hurt_time, b.hurt_dir, b.damage);
            if b.fire_ticks > 0 {
                e.meta.push((0, serializer::BYTE, Value::Byte(1)));
            }

            // AbstractBoat.DATA_ID_PADDLE_LEFT and DATA_ID_PADDLE_RIGHT.
            // Omitted false values must reset clients that saw a true value,
            // including when the controlling passenger dismounts mid-stroke.
            for (k, paddling) in b.paddling.iter().enumerate() {
                e.defaults
                    .push((11 + k as u8, serializer::BOOLEAN, Value::Bool(false)));
                if *paddling {
                    e.meta
                        .push((11 + k as u8, serializer::BOOLEAN, Value::Bool(true)));
                }
            }
            // AbstractBoat.DATA_ID_BUBBLE_TIME, back to 0 once the boat is off
            // the column.
            if b.bubble_time != 0 {
                e.meta
                    .push((13, serializer::INT, Value::Int(b.bubble_time)));
            }
            e.defaults.push((13, serializer::INT, Value::Int(0)));
        }
        let improvements = self.minecart_improvements();
        self.common.entities.carts.for_each_mut(|c| {
            if c.core.id <= after {
                return;
            }
            let p = c.core.position;
            let shown = c.custom_display.as_ref().and_then(|t| {
                sunrise_sim::entity_nbt::state_from_nbt(self.common.pack.assets.registry, t)
            });
            let default = super::minecarts::default_display_offset(c.kind) as i32;
            let e = add_state(
                out,
                c.core.id,
                c.kind.id(),
                [p.x, p.y, p.z],
                c.yaw,
                c.on_ground(),
            );
            e.pitch = c.pitch;
            e.velocity = [c.core.velocity.x, c.core.velocity.y, c.core.velocity.z];
            if improvements {
                // Joining another dimension only takes a spawn snapshot; its
                // regular tracking tick still owns the unsent steps.
                e.minecart_steps = Some(if drain_minecart_steps {
                    std::mem::take(&mut c.lerp_steps)
                } else {
                    Vec::new()
                });
            }
            vehicle_meta(e, c.hurt_time, c.hurt_dir, c.damage);
            cart_display_data(e, shown, c.custom_offset, default);
            match c.kind {
                // MinecartFurnace.DATA_ID_FUEL.
                super::minecarts::CartKind::Furnace => {
                    e.defaults
                        .push((13, serializer::BOOLEAN, Value::Bool(false)));
                    if c.fuel > 0 {
                        e.meta.push((13, serializer::BOOLEAN, Value::Bool(true)));
                    }
                }
                // MinecartCommandBlock.DATA_ID_COMMAND_NAME.
                super::minecarts::CartKind::CommandBlock => {
                    // and DATA_ID_LAST_OUTPUT (a component, defaults empty).
                    let empty = Tag::String("".into());
                    e.defaults
                        .push((13, serializer::STRING, Value::String(String::new())));
                    if !c.synced_command.is_empty() {
                        e.meta.push((
                            13,
                            serializer::STRING,
                            Value::String(c.synced_command.clone()),
                        ));
                    }
                    if let Some(output) = &c.synced_output
                        && *output != empty
                    {
                        e.meta
                            .push((14, serializer::COMPONENT, Value::Text(output.clone())));
                    }
                    e.defaults
                        .push((14, serializer::COMPONENT, Value::Text(empty)));
                }
                _ => {}
            }
        });
        for a in self
            .common
            .entities
            .armor_stands
            .iter()
            .filter(|a| a.core.id > after)
        {
            let p = a.core.position;
            let e = add_state(
                out,
                a.core.id,
                "minecraft:armor_stand",
                [p.x, p.y, p.z],
                a.yaw,
                a.ground.on_ground,
            );
            e.head_yaw = a.head_yaw;
            e.velocity = [a.core.velocity.x, a.core.velocity.y, a.core.velocity.z];
            let mut flags = 0i8;
            if a.is_on_fire() {
                flags |= 1;
            }
            if a.invisible {
                flags |= 0x20;
            }
            if flags != 0 {
                e.meta.push((0, serializer::BYTE, Value::Byte(flags)));
            }
            // LivingEntity.DATA_HEALTH_ID: 1 until the stand's max health is set.
            e.meta.push((9, serializer::FLOAT, Value::Float(a.health)));
            // ArmorStand.DATA_CLIENT_FLAGS: small 1, arms 4, no base plate 8, marker 16.
            let flags = i8::from(a.small)
                | i8::from(a.show_arms) << 2
                | i8::from(a.no_base_plate) << 3
                | i8::from(a.marker) << 4;
            if flags != 0 {
                e.meta.push((15, serializer::BYTE, Value::Byte(flags)));
            }
            push_stand_poses(&mut e.meta, a);
            // Entity.DATA_CUSTOM_NAME and DATA_CUSTOM_NAME_VISIBLE: a hologram's text.
            if let Some(name) = &a.custom_name {
                e.meta.push((
                    2,
                    serializer::OPTIONAL_COMPONENT,
                    Value::OptText(Some(sunrise_game_data::scoreboard::json_to_tag(
                        &name.component(),
                    ))),
                ));
                if a.name_visible {
                    e.meta.push((3, serializer::BOOLEAN, Value::Bool(true)));
                }
            }
            // A name taken away or hidden again (`/data`) is sent as none / false.
            e.defaults
                .push((2, serializer::OPTIONAL_COMPONENT, Value::OptText(None)));
            e.defaults
                .push((3, serializer::BOOLEAN, Value::Bool(false)));
            // A pose put back to its default (`/data`) is sent as that default.
            e.defaults.push((15, serializer::BYTE, Value::Byte(0)));
            for (i, default) in sunrise_sim::entities::ArmorStand::DEFAULT_POSE
                .iter()
                .enumerate()
            {
                e.defaults.push((
                    16 + i as u8,
                    serializer::ROTATIONS,
                    Value::Floats(default.to_vec()),
                ));
            }
            // Every stored slot, by `EquipmentSlot` ordinal: the wire's slot numbers.
            for (slot, item) in a.equipment.iter().enumerate() {
                if item.is_some() {
                    let Some(host) = self.server.lan.as_mut() else {
                        return;
                    };
                    e.equipment.push((slot as u8, host.hub.stack(item)));
                }
            }
            self.stand_attributes(&a.live, &mut e.attributes);
        }
        for f in self
            .common
            .entities
            .item_frames
            .iter()
            .filter(|f| f.id > after)
        {
            // ItemFrame.getAddEntityPacket: the block it hangs in and its direction.
            let e = add_state(out, f.id, f.kind(), f.pos.map(f64::from), 0.0, false);
            e.pitch = match f.facing {
                0 => 90.0,
                1 => -90.0,
                _ => 0.0,
            };
            e.yaw = match f.facing {
                2 => 180.0,
                4 => 90.0,
                5 => 270.0,
                _ => 0.0,
            };
            e.data = i32::from(f.facing);
            if f.invisible {
                e.meta.push((0, serializer::BYTE, Value::Byte(0x20)));
            }
            // HangingEntity.DATA_DIRECTION, south by default: a frame turned back to south
            // (`entity_set_hanging_direction`) clears the clients' value.
            if f.facing != 3 {
                e.meta
                    .push((8, serializer::DIRECTION, Value::Id(i32::from(f.facing))));
            }
            e.defaults.push((8, serializer::DIRECTION, Value::Id(3)));
            if f.item.is_some() {
                let Some(host) = self.server.lan.as_mut() else {
                    return;
                };
                e.meta.push((
                    9,
                    serializer::ITEM_STACK,
                    Value::Item(host.hub.stack(&f.item)),
                ));
            }
            if f.rotation != 0 {
                e.meta
                    .push((10, serializer::INT, Value::Int(i32::from(f.rotation))));
            }
        }
        for (p, &id) in self
            .server
            .knot_state
            .knot_ids
            .iter()
            .filter(|&(_, &id)| id > after)
        {
            // LeashFenceKnotEntity.getAddEntityPacket: the fence's block.
            add_state(
                out,
                id,
                "minecraft:leash_knot",
                p.map(f64::from),
                0.0,
                false,
            );
        }
        for p in self
            .common
            .entities
            .paintings
            .iter()
            .filter(|p| p.id > after)
        {
            let e = add_state(
                out,
                p.id,
                "minecraft:painting",
                p.pos.map(f64::from),
                0.0,
                false,
            );
            // Direction.get2DDataValue (south 0, west 1, north 2, east 3) to its
            // 3D data value and yaw.
            let facing = [3, 4, 2, 5][usize::from(p.facing & 3)];
            e.yaw = f32::from(p.facing & 3) * 90.0;
            e.data = facing;
            if facing != 3 {
                e.meta.push((8, serializer::DIRECTION, Value::Id(facing)));
            }
            e.defaults.push((8, serializer::DIRECTION, Value::Id(3)));
            let Some(host) = self.server.lan.as_ref() else {
                return;
            };
            if let Some(key) = p.variant.as_deref()
                && let Some(id) = host.hub.registry_id("minecraft:painting_variant", key)
            {
                painting_variant_meta(e, p, key, id);
            }
        }
        for c in self
            .common
            .entities
            .cushions
            .iter()
            .filter(|c| c.id > after)
        {
            let p = c.position;
            let e = add_state(
                out,
                c.id,
                "minecraft:cushion",
                [p.x, p.y, p.z],
                c.yaw,
                false,
            );
            // Cushion.DATA_COLOR, set unless it is the default white.
            if c.color != 0 {
                e.meta
                    .push((8, serializer::DYE_COLOR, Value::Id(i32::from(c.color))));
            }
        }
        // DATA_ITEM, `ItemStack.EMPTY` by default.
        for o in self
            .common
            .entities
            .ominous_spawners
            .iter()
            .filter(|o| o.id > after)
        {
            let e = add_state(
                out,
                o.id,
                "minecraft:ominous_item_spawner",
                o.position,
                0.0,
                false,
            );
            if o.synced_fire {
                e.meta.push((0, serializer::BYTE, Value::Byte(1)));
            }
            e.meta.push((
                8,
                serializer::ITEM_STACK,
                Value::Item(self.server.lan.as_mut().and_then(|host| {
                    host.hub
                        .stack(&Some(o.item.clone()).filter(|i| &*i.item != "minecraft:air"))
                })),
            ));
        }
        self.lan_projectile_states(out, after);
        self.collect_lan_general_states(out, after);
        for o in self.server.others.0.iter().filter(|o| o.id > after) {
            let p = o.position;
            let e = add_state(out, o.id, &o.kind, [p.x, p.y, p.z], o.yaw, false);
            e.pitch = o.pitch;
            e.head_yaw = o.yaw;
            if o.eye.as_ref().is_some_and(|eye| eye.synced_fire) {
                e.meta.push((0, serializer::BYTE, Value::Byte(1)));
            }
            e.display = o.display.as_ref().map(|display| {
                DisplayTracking::new(display, self.server.lan.as_ref().map(|lan| &lan.hub))
            });
        }
    }
}

impl ServerGame<'_> {
    /// `ClientboundAddEntityPacket(Entity, ServerEntity, int)`: the entity's
    /// own UUID (`Entity.getUUID`), the one `/data`, saves and UUID
    /// selectors use, so a client can name it back (the crosshair UUID that
    /// `ClientSuggestionProvider.getSelectedEntities` suggests).
    pub fn lan_entity_uuids(&mut self, states: &mut States) {
        // A bare state is never paired: its UUID is never read.
        for e in states.as_mut_slice().iter_mut().filter(|e| !e.bare) {
            let id = e.id as u32;
            e.uuid = ints_uuid(self.uuid_for(id));
            if !self.common.persist.sync_body_position.is_empty() {
                e.sync_position |= self.common.persist.sync_body_position.contains(&id);
            }
            if !self.common.persist.needs_sync_entities.is_empty() {
                e.needs_sync |= self.common.persist.needs_sync_entities.contains(&id);
            }
            if !self.common.persist.sync_velocity_entities.is_empty() {
                e.sync_velocity |= self.common.persist.sync_velocity_entities.contains(&id);
            }
            if let Some(bits) = self.common.persist.forced_meta.get(&id) {
                e.forced_meta = *bits;
            }
        }
    }

    /// ServerEntity.sendChanges clears needsSync once it has looked, and
    /// SteppedInterpolationTracker.updateTracking clears syncPosition: once the states for the
    /// tracking pass are taken.
    pub(in crate::game::server_side) fn lan_syncs_looked(&mut self) {
        self.common.persist.sync_body_position.clear();
        self.common.persist.needs_sync_entities.clear();
        self.common.persist.sync_velocity_entities.clear();
        for m in &mut self.common.entities.mobs {
            m.needs_sync = false;
            m.sync_position = false;
        }
        self.common.entities.projectiles.for_each_mut(|p| {
            p.needs_sync = false;
            p.sync_velocity = false;
        });
        self.common
            .entities
            .falling
            .for_each_mut(|f| f.sync_velocity = false);
        for d in &mut self.common.entities.dropped {
            d.needs_sync = false;
        }
        self.common
            .entities
            .tridents
            .iter_mut()
            .for_each(|t| t.needs_sync = false);
    }

    /// Gives the entities Sunrise keeps without an id one (`Entity.id`, from
    /// the same counter as the rest) before they are first tracked.
    pub fn lan_assign_ids(&mut self) {
        // LeashFenceKnotEntity: the tie made the knot of a fence post
        // (game/leads.rs `tie_knot`); the tracker shows that same entity.
        // `notifyLeasheeRemoved` discards it once the last lead is gone.
        self.forget_untied_knots();
        let next = &mut self.server.next_entity;
        use super::entity_residency::{assign_resident_core_ids, assign_resident_ids};
        assign_resident_core_ids!(self.common.entities.tnts, t, next, None);
        assign_resident_core_ids!(
            self.common.entities.falling,
            f,
            next,
            Some(&f.attachment_lifetime)
        );
        assign_resident_core_ids!(
            self.common.entities.projectiles,
            p,
            next,
            Some(&p.attachment_lifetime)
        );
        assign_resident_core_ids!(self.common.entities.tridents, t, next, None);
        assign_resident_core_ids!(self.common.entities.rockets, r, next, None);
        assign_resident_ids!(self.common.entities.crystals, c, next, None);
        assign_resident_ids!(
            self.common.entities.bolts,
            b,
            next,
            Some(&b.attachment_lifetime)
        );
        assign_resident_ids!(self.common.entities.ominous_spawners, o, next, None);
        assign_thrown_potion_ids(next, &mut self.common.potions);
        assign_thrown_eye_ids(next, &mut self.common.end);
        assign_resident_ids!(self.common.entities.breath_clouds, b, next, None);
    }

    /// A mod's general entity rows (#792), as the tracker reads them. Their type key is no
    /// entity type a client knows, so pairing introduces them on `sunrise:general_entity`
    /// (`lan/entity.rs`), to Sunrise clients only; their own data are their synced attachments.
    /// Only these states are marked general: a quarantined record, which keeps its type's key,
    /// is no row and is tracked as an unknown kind (never paired).
    fn collect_lan_general_states(&self, out: &mut States, after: u32) {
        let catalog = super::general::general_type_catalog();
        let rows = self.common.entities.general.rows.iter();
        for row in rows.filter(|row| row.core.id > after) {
            let kind = catalog.key(row.type_slot);
            let e = out.add(
                row.core.id as i32,
                sunrise_sim::lan::playerdata::ints_uuid(row.uuid),
                kind,
            );
            let (p, v) = (row.core.position, row.core.velocity);
            e.position = [p.x, p.y, p.z];
            e.velocity = [v.x, v.y, v.z];
            e.sync_velocity = self
                .common
                .persist
                .sync_velocity_entities
                .contains(&row.core.id);
            [e.yaw, e.pitch] = row.rotation;
            e.head_yaw = row.rotation[0];
            e.general = Some(catalog.tracking(row.type_slot));
            if let Some(name) = &row.custom_name {
                e.meta.push((
                    2,
                    serializer::OPTIONAL_COMPONENT,
                    Value::OptText(Some(sunrise_game_data::scoreboard::json_to_tag(
                        &name.component(),
                    ))),
                ));
            }
            if row.custom_name_visible {
                e.meta.push((3, serializer::BOOLEAN, Value::Bool(true)));
            }
            // `Entity.DATA_SHARED_FLAGS_ID`: bit 0 is on fire (`Entity.isOnFire`), bit 6 glowing.
            let on_fire = row.base.fire_ticks > 0 && !catalog.fire_immune(row.type_slot);
            let flags = u8::from(on_fire) | (u8::from(row.base.glowing) << 6);
            if flags != 0 {
                e.meta.push((0, serializer::BYTE, Value::Byte(flags as i8)));
            }
            // `Entity.DATA_SILENT` (4) and `DATA_NO_GRAVITY` (5), sent while set.
            if row.base.silent {
                e.meta.push((4, serializer::BOOLEAN, Value::Bool(true)));
            }
            if row.base.no_gravity {
                e.meta.push((5, serializer::BOOLEAN, Value::Bool(true)));
            }
            e.defaults.push((0, serializer::BYTE, Value::Byte(0)));
            // A name taken away or hidden again is sent as none / false.
            e.defaults
                .push((2, serializer::OPTIONAL_COMPONENT, Value::OptText(None)));
            e.defaults
                .push((3, serializer::BOOLEAN, Value::Bool(false)));
            e.defaults
                .push((4, serializer::BOOLEAN, Value::Bool(false)));
            e.defaults
                .push((5, serializer::BOOLEAN, Value::Bool(false)));
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn lan_general_states(&self, out: &mut States, after: u32) {
        self.collect_lan_general_states(out, after);
    }

    /// Primed TNT, falling blocks, projectiles, tridents, firework rockets and
    /// end crystals, as guests track them.
    fn lan_projectile_states(&mut self, out: &mut States, after: u32) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let hub = &mut host.hub;
        let chunks = &self.common.world.chunks;
        let owner = |who: Option<sunrise_sim::mobs::Who>| match who {
            Some(sunrise_sim::mobs::Who::Mob(id)) => id as i32,
            Some(sunrise_sim::mobs::Who::Player) | None => 0,
        };
        let at = |p: sunrise_core::geometry::Vec3| [p.x, p.y, p.z];
        for f in self
            .common
            .entities
            .fangs
            .list
            .iter()
            .filter(|f| f.id > after)
        {
            let e = add_state(out, f.id, "minecraft:evoker_fangs", f.pos, f.yaw, false);
            if f.synced_fire {
                e.meta.push((0, serializer::BYTE, Value::Byte(1)));
            }
        }
        // LightningBolt: each client draws and flashes its own; sync inherited Entity data.
        for b in self.common.entities.bolts.iter().filter(|b| b.id > after) {
            let e = add_state(
                out,
                b.id,
                "minecraft:lightning_bolt",
                b.at,
                b.rotation[0],
                b.on_ground,
            );
            e.pitch = b.rotation[1];
            e.velocity = at(b.velocity);
            let flags =
                i8::from(b.fire_ticks > 0 || b.has_visual_fire) | (i8::from(b.glowing) << 6);
            if flags != 0 {
                e.meta.push((0, serializer::BYTE, Value::Byte(flags)));
            }
            if b.air != 300 {
                e.meta.push((1, serializer::INT, Value::Int(b.air)));
            }
            if let Some(name) = &b.custom_name {
                e.meta.push((
                    2,
                    serializer::OPTIONAL_COMPONENT,
                    Value::OptText(Some(name.clone())),
                ));
            }
            if b.custom_name_visible {
                e.meta.push((3, serializer::BOOLEAN, Value::Bool(true)));
            }
            if b.silent {
                e.meta.push((4, serializer::BOOLEAN, Value::Bool(true)));
            }
            if b.no_gravity {
                e.meta.push((5, serializer::BOOLEAN, Value::Bool(true)));
            }
            if b.ticks_frozen != 0 {
                e.meta
                    .push((7, serializer::INT, Value::Int(b.ticks_frozen)));
            }
            e.defaults.push((0, serializer::BYTE, Value::Byte(0)));
            e.defaults.push((1, serializer::INT, Value::Int(300)));
            e.defaults
                .push((2, serializer::OPTIONAL_COMPONENT, Value::OptText(None)));
            e.defaults
                .push((3, serializer::BOOLEAN, Value::Bool(false)));
            e.defaults
                .push((4, serializer::BOOLEAN, Value::Bool(false)));
            e.defaults
                .push((5, serializer::BOOLEAN, Value::Bool(false)));
            e.defaults.push((7, serializer::INT, Value::Int(0)));
        }
        let default_tnt = (!self.common.entities.tnts.is_empty())
            .then(|| {
                self.common
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:tnt")
            })
            .flatten();
        for t in self
            .common
            .entities
            .tnts
            .iter()
            .filter(|t| t.core.id > after)
        {
            let e = add_state(
                out,
                t.core.id,
                "minecraft:tnt",
                at(t.core.position),
                0.0,
                t.ground.on_ground,
            );
            e.velocity = at(t.core.velocity);
            // PrimedTnt.DATA_FUSE_ID (80) and DATA_BLOCK_STATE_ID (`minecraft:tnt`);
            // requiresPrecisePosition while it touches a block.
            tnt_meta(e, t.fuse, t.block_state, default_tnt);
            e.precise = t.ground.on_ground;
        }
        for f in self
            .common
            .entities
            .falling
            .iter()
            .filter(|f| f.core.id > after)
        {
            let e = add_state(
                out,
                f.core.id,
                "minecraft:falling_block",
                at(f.core.position),
                0.0,
                f.ground.on_ground,
            );
            e.velocity = at(f.core.velocity);
            e.sync_velocity = f.sync_velocity;
            // getAddEntityPacket: the block state; DATA_START_POS.
            e.data = f.state.0 as i32;
            if f.no_gravity {
                e.meta.push((5, serializer::BOOLEAN, Value::Bool(true)));
            }
            let start = [f.start_pos.x, f.start_pos.y, f.start_pos.z];
            if start != [0; 3] {
                e.meta.push((8, serializer::BLOCK_POS, Value::Pos(start)));
            }
        }
        for p in self
            .common
            .entities
            .projectiles
            .iter()
            .filter(|p| p.core.id > after)
        {
            use sunrise_sim::projectiles::ProjectileKind as K;
            // A spectral arrow is its own entity type.
            let kind = p.entity_type();
            let data = match p.guest.and_then(|conn| hub.guest(conn)) {
                Some(g) => g.entity_id,
                None => owner(p.owner),
            };
            let e = add_state(
                out,
                p.core.id,
                kind,
                at(p.core.position),
                p.yaw,
                p.ground.on_ground,
            );
            e.pitch = p.pitch;
            e.velocity = at(p.core.velocity);
            e.needs_sync = p.needs_sync;
            e.sync_velocity = p.sync_velocity;
            // Projectile.getAddEntityPacket: the owner's id.
            e.data = data;
            let uuid = e.uuid;
            // Entity.DATA_SHARED_FLAGS_ID's FLAG_ONFIRE: Entity.baseTick's
            // `setSharedFlagOnFire(remainingFireTicks > 0)`, which a client's
            // isOnFire reads to draw the flames (a Flame bow's arrow).
            let fire = p.arrow.as_ref().map_or(p.synced_fire, |a| a.on_fire());
            if fire {
                e.meta.push((0, serializer::BYTE, Value::Byte(1)));
            }
            if p.air_supply != 300 {
                e.meta.push((1, serializer::INT, Value::Int(p.air_supply)));
            }
            match &p.kind {
                K::Arrow { critical, .. } => {
                    let a = p.arrow.as_deref();
                    push_arrow_meta(
                        &mut e.meta,
                        *critical,
                        a.is_some_and(|a| a.no_physics),
                        a.map_or(0, |a| a.pierce),
                        a.is_some_and(|a| a.in_ground) || p.stuck,
                    );
                    // Arrow.ID_EFFECT_COLOR, -1 by default.
                    let color = p.arrow_effect_color();
                    if color != -1 {
                        e.meta.push((11, serializer::INT, Value::Int(color)));
                    }
                }
                // ThrownTrident.ID_LOYALTY (none for a mob's) and ID_FOIL, on
                // AbstractArrow's flags.
                K::Trident => {
                    let a = p.arrow.as_deref();
                    push_arrow_meta(
                        &mut e.meta,
                        false,
                        a.is_some_and(|a| a.no_physics),
                        0,
                        a.is_some_and(|a| a.in_ground) || p.stuck,
                    );
                    if a.is_some_and(|a| a.pickup_item.has_any_enchantments()) {
                        e.meta.push((12, serializer::BOOLEAN, Value::Bool(true)));
                    }
                }
                // WitherSkull.DATA_DANGEROUS.
                K::WitherSkull { dangerous: true } => {
                    e.meta.push((8, serializer::BOOLEAN, Value::Bool(true)));
                }
                // ThrowableItemProjectile.DATA_ITEM_STACK: the potion's
                // `potion_contents`, whose effects the guest's splash and
                // whose colour its drawing need. A plain splash potion is the
                // client's default and is not sent.
                K::Potion(stack, _) if stack.extra.is_some() || stack.count != 1 => {
                    e.meta.push((
                        8,
                        serializer::ITEM_STACK,
                        Value::Item(hub.stack(&Some((**stack).clone()))),
                    ));
                }
                // Fireball.DATA_ITEM_STACK: the item it is drawn as, which a
                // guest has no other way of learning. A plain fire charge is
                // the client's default and is not sent.
                K::SmallFireball | K::LargeFireball { .. }
                    if p.item.as_ref().is_some_and(|i| {
                        &*i.item != "minecraft:fire_charge" || i.count != 1 || i.extra.is_some()
                    }) =>
                {
                    e.meta
                        .push((8, serializer::ITEM_STACK, Value::Item(hub.stack(&p.item))));
                }
                _ => {}
            }
            // ChunkMap.addEntity (#7461): a fresh arrow joined before its first tick
            // is paired as it joined with IN_GROUND=false, and its first update is deferred
            // to the next tick's send_changes so impact updates (e.g. point-blank wall
            // collision) arrive after the client's first tick has completed.
            if !hub.tracks(p.core.id as i32)
                && crate::game::native_entity_refs::entity_section_accessible(
                    chunks,
                    at(p.core.position),
                )
                && let Some(joined) = fresh_projectile_pairing_state(p, kind, data, uuid)
            {
                hub.note_fresh_joined(&[joined]);
            }
        }
        // Thrown potions and bottles: ThrowableItemProjectile.DATA_ITEM_STACK
        // (the potion's colour), which a plain bottle's type already has.
        for (id, kind, stack, position, velocity) in self
            .common
            .potions
            .thrown_tracked()
            .filter(|(id, ..)| *id > after)
        {
            let e = add_state(out, id, kind, at(position), 0.0, false);
            e.velocity = at(velocity);
            if stack.extra.is_some() || stack.count != 1 {
                e.meta.push((
                    8,
                    serializer::ITEM_STACK,
                    Value::Item(hub.stack(&Some(stack.clone()))),
                ));
            }
        }
        // EyeOfEnder: its item is the plain eye (DATA_ITEM_STACK's default).
        for (id, position, velocity) in self
            .common
            .end
            .eyes_tracked()
            .filter(|(id, ..)| *id > after)
        {
            let e = add_state(out, id, "minecraft:eye_of_ender", position, 0.0, false);
            e.velocity = velocity;
        }
        for t in self
            .common
            .entities
            .tridents
            .iter()
            .filter(|t| t.core.id > after)
        {
            let data = match t.guest.and_then(|conn| hub.guest(conn)) {
                Some(g) => g.entity_id,
                None => owner(Some(sunrise_sim::mobs::Who::Player)),
            };
            let e = add_state(
                out,
                t.core.id,
                "minecraft:trident",
                at(t.core.position),
                t.yaw,
                t.ground.on_ground,
            );
            e.pitch = t.pitch;
            e.velocity = at(t.core.velocity);
            e.needs_sync = t.needs_sync;
            // Projectile.getAddEntityPacket: the owner's id, the guest's that
            // threw it.
            e.data = data;
            push_arrow_meta(&mut e.meta, false, t.no_physics, 0, t.in_ground);
            // Entity.DATA_SHARED_FLAGS_ID: FLAG_ONFIRE.
            if t.fire_ticks > 0 {
                e.meta.push((0, serializer::BYTE, Value::Byte(1)));
            }
            // ThrownTrident.ID_LOYALTY and ID_FOIL.
            if t.loyalty != 0 {
                e.meta
                    .push((11, serializer::BYTE, Value::Byte(t.loyalty as i8)));
            }
            if t.stack.has_any_enchantments() {
                e.meta.push((12, serializer::BOOLEAN, Value::Bool(true)));
            }
        }
        for r in self
            .common
            .entities
            .rockets
            .iter()
            .filter(|r| r.core.id > after)
        {
            let plain = &*r.item.item == "minecraft:firework_rocket"
                && r.item.count == 1
                && r.item.extra.is_none();
            let item = (!plain).then(|| hub.stack(&Some(r.item.as_ref().clone())));
            let boosted = match r.guest {
                Some(conn) => hub
                    .guests
                    .iter()
                    .find(|g| g.conn == conn)
                    .map(|g| g.entity_id),
                None => None,
            };
            let e = add_state(
                out,
                r.core.id,
                "minecraft:firework_rocket",
                at(r.core.position),
                0.0,
                r.ground.on_ground,
            );
            e.velocity = at(r.core.velocity);
            // Entity.DATA_SILENT (index 4): default listed so clearing Silent:1b syncs too.
            if r.silent {
                e.meta.push((4, serializer::BOOLEAN, Value::Bool(true)));
            }
            e.defaults
                .push((4, serializer::BOOLEAN, Value::Bool(false)));
            // DATA_ID_FIREWORKS_ITEM once set from a stack, DATA_ATTACHED_TO_TARGET,
            // DATA_SHOT_AT_ANGLE.
            if let Some(item) = item {
                e.meta.push((8, serializer::ITEM_STACK, Value::Item(item)));
            }
            if r.attached
                && let Some(player) = boosted
            {
                e.meta.push((
                    9,
                    serializer::OPTIONAL_UNSIGNED_INT,
                    Value::Id(player.wrapping_add(1)),
                ));
            }
            if r.angled {
                e.meta.push((10, serializer::BOOLEAN, Value::Bool(true)));
            }
        }
        for c in self
            .common
            .entities
            .crystals
            .iter()
            .filter(|c| c.id > after)
        {
            let e = add_state(
                out,
                c.id,
                "minecraft:end_crystal",
                at(c.position),
                0.0,
                false,
            );
            // EndCrystal.DATA_BEAM_TARGET and DATA_SHOW_BOTTOM (true by default).
            // The beam's default is listed so that clearing it (the respawn
            // sequence ending) is sent to the guests instead of leaving the old beam.
            e.defaults
                .push((8, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(None)));
            if c.beam.is_some() {
                e.meta
                    .push((8, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(c.beam)));
            }
            if !c.show_bottom {
                e.meta.push((9, serializer::BOOLEAN, Value::Bool(false)));
            }
        }
        // The dragon's breath and lingering potion clouds (AreaEffectCloud's DATA_RADIUS,
        // DATA_WAITING for its 20-tick wait, and DATA_PARTICLE): the
        // client draws them from these (`tick_remote_clouds`).
        let breath = hub.particle(
            &sunrise_level::particle_options::ParticleOptions::simple(
                sunrise_level::particle_options::ParticleType::DragonBreath,
            ),
            None,
        );
        for b in self
            .common
            .entities
            .breath_clouds
            .iter()
            .filter(|b| b.id > after)
        {
            // The hub is out of `self.lan` while these states are built, so
            // the particle must be encoded through the hub passed in: going
            // through `network_particle` would drop it and leave the client
            // on the default white particle.
            let particle = match &b.potion {
                Some(p) => hub.particle(&p.particle(), None),
                None => breath.clone(),
            };
            let e = add_state(out, b.id, "minecraft:area_effect_cloud", b.at, 0.0, false);
            e.meta.push((8, serializer::FLOAT, Value::Float(b.radius)));
            if b.waiting() {
                e.meta.push((9, serializer::BOOLEAN, Value::Bool(true)));
            }
            if let Some(p) = &particle {
                e.meta
                    .push((10, serializer::PARTICLE, Value::Particle(p.clone())));
            }
            e.defaults
                .push((9, serializer::BOOLEAN, Value::Bool(false)));
        }
        out.extend(self.lan_dragon_state());
    }
}

/// `AbstractArrow`'s ID_FLAGS (critical 1, no physics 2), PIERCE_LEVEL and
/// IN_GROUND, when they differ from the defaults.
fn push_arrow_meta(
    meta: &mut Vec<(u8, i32, Value)>,
    critical: bool,
    no_physics: bool,
    pierce: u8,
    in_ground: bool,
) {
    let flags = i8::from(critical) | i8::from(no_physics) << 1;
    if flags != 0 {
        meta.push((8, serializer::BYTE, Value::Byte(flags)));
    }
    if pierce != 0 {
        meta.push((9, serializer::BYTE, Value::Byte(pierce as i8)));
    }
    if in_ground {
        meta.push((10, serializer::BOOLEAN, Value::Bool(true)));
    }
}

#[inline(always)]
fn fresh_projectile_pairing_state(
    p: &sunrise_sim::projectiles::Projectile,
    kind: &str,
    data: i32,
    uuid: u128,
) -> Option<EntityState> {
    use sunrise_sim::projectiles::ProjectileKind as K;
    let a = p.arrow.as_deref()?;
    let (Some(spawn_pos), Some(spawn_vel), Some((pitch, yaw))) =
        (a.spawn_pos, a.spawn_velocity, a.spawn_rot)
    else {
        return None;
    };
    let at = |p: sunrise_core::geometry::Vec3| [p.x, p.y, p.z];
    let mut joined = state(p.core.id, kind, at(spawn_pos), yaw, false);
    joined.pitch = pitch;
    joined.velocity = at(spawn_vel);
    joined.needs_sync = p.needs_sync;
    joined.data = data;
    joined.uuid = uuid;
    if a.on_fire() {
        joined.meta.push((0, serializer::BYTE, Value::Byte(1)));
    }
    match &p.kind {
        K::Arrow { critical, .. } => {
            push_arrow_meta(&mut joined.meta, *critical, a.no_physics, a.pierce, false);
            let color = p.arrow_effect_color();
            if color != -1 {
                joined.meta.push((11, serializer::INT, Value::Int(color)));
            }
        }
        K::Trident => {
            push_arrow_meta(&mut joined.meta, false, a.no_physics, 0, false);
            if a.pickup_item.has_any_enchantments() {
                joined
                    .meta
                    .push((12, serializer::BOOLEAN, Value::Bool(true)));
            }
        }
        _ => {}
    }
    Some(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    // NBT constructors assign ids. Reinstall unbound owners to exercise delayed tracking.

    #[test]
    fn summoned_ids_are_unique_and_survive_the_tracking_pass() {
        let mut next = 40;
        let mut roots = [0; 3];
        let returned = roots.each_mut().map(|id| assign_entity_id(&mut next, id));
        assert_eq!(returned, [41, 42, 43]);
        // Tracking sees the same roots plus an unrelated deferred entity.
        for id in &mut roots {
            assign_entity_id(&mut next, id);
        }
        let mut later = 0;
        assert_eq!(assign_entity_id(&mut next, &mut later), 44);
        assert_eq!(roots, returned);
        assert_eq!(next, 44);
    }

    #[test]
    fn provisional_placement_and_decoded_id_commit_have_distinct_policies() {
        let mut next = 40;
        let candidate = candidate_entity_id(next);
        assert_eq!(next, 40);
        assert_eq!(candidate, 41);
        assert_eq!(commit_next_entity_id(&mut next), 41);
        assert_eq!(commit_next_entity_id(&mut next), 42);

        let mut next = 40;
        let decoded_id = candidate_entity_id(next);
        advance_entity_id_counter(&mut next);
        advance_entity_id_counter(&mut next);
        commit_decoded_entity_id(&mut next, decoded_id);
        assert_eq!(next, decoded_id);
    }

    #[test]
    fn pending_crystal_publishes_only_after_assignment_and_keeps_its_join() {
        use sunrise_core::geometry::Vec3;
        use sunrise_gameplay_common::game::dragon_common::Crystal;
        use sunrise_sim::join_seq::{
            JoinList,
            residency::{Change, Identity, Journal, Kind, Owner},
        };

        let journal = Journal::default();
        let owner = Owner {
            dimension: mod_api::DimensionKey::OVERWORLD,
            kind: Kind::Crystal,
        };
        let mut crystals = JoinList::<Crystal>::default();
        crystals.bind_residency(&journal, owner, |c| (c.id, c.join));
        crystals.push(Crystal::new(0, Vec3::ZERO, false, 0));
        let join = crystals[0].join;
        assert!(join.is_joined());
        let mut events = Vec::new();
        journal.drain_into(&mut events);
        assert!(events.is_empty());

        let mut next = 40;
        crate::game::entity_residency::assign_resident_ids!(crystals, c, &mut next, None);
        journal.drain_into(&mut events);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].owner, owner);
        assert_eq!(
            events[0].change,
            Change::Spawned(Identity::new(41, join).unwrap())
        );
        assert_eq!(crystals[0].join, join);

        let stamp = crystals.stamp();
        events.clear();
        crate::game::entity_residency::assign_resident_ids!(crystals, c, &mut next, None);
        journal.drain_into(&mut events);
        assert!(events.is_empty());
        assert_eq!(crystals.stamp(), stamp);
        assert_eq!(next, 41);
    }

    #[test]
    fn fresh_arrow_pairing_uses_launch_state_only_when_complete() {
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::projectiles::{Projectile, ProjectileKind};

        let mut p = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: true,
                effect: Some(("minecraft:poison", 0)),
            },
            Vec3::new(8.0, 9.0, 10.0),
            None,
        );
        p.core.id = 41;
        p.stuck = true;
        p.needs_sync = true;
        let a = p.arrow.as_deref_mut().unwrap();
        a.in_ground = true;
        a.fire_ticks = 10;
        a.spawn_pos = Some(Vec3::new(1.0, 2.0, 3.0));
        a.spawn_velocity = Some(Vec3::new(4.0, 5.0, 6.0));
        assert!(fresh_projectile_pairing_state(&p, "minecraft:arrow", 42, 43).is_none());

        p.arrow.as_deref_mut().unwrap().spawn_rot = Some((30.0, 60.0));
        let joined = fresh_projectile_pairing_state(&p, "minecraft:arrow", 42, 43).unwrap();
        assert_eq!(joined.position, [1.0, 2.0, 3.0]);
        assert_eq!(joined.velocity, [4.0, 5.0, 6.0]);
        assert_eq!((joined.pitch, joined.yaw), (30.0, 60.0));
        assert_eq!((joined.id, joined.data, joined.uuid), (41, 42, 43));
        assert!(joined.needs_sync);
        assert!(!joined.on_ground);
        assert!(joined.meta.contains(&(0, serializer::BYTE, Value::Byte(1))));
        assert!(joined.meta.contains(&(8, serializer::BYTE, Value::Byte(1))));
        assert!(joined.meta.iter().all(|(id, _, _)| *id != 10));
        assert!(joined.meta.iter().any(|(id, _, _)| *id == 11));

        p.kind = ProjectileKind::Trident;
        p.arrow
            .as_deref_mut()
            .unwrap()
            .pickup_item
            .enchant("minecraft:loyalty", 1);
        let joined = fresh_projectile_pairing_state(&p, "minecraft:trident", 42, 43).unwrap();
        assert!(
            joined
                .meta
                .contains(&(12, serializer::BOOLEAN, Value::Bool(true)))
        );
        assert!(
            joined
                .meta
                .iter()
                .all(|(id, _, _)| !matches!(*id, 8 | 10 | 11))
        );
    }

    #[test]
    #[ignore = "daily"]
    fn pending_dragon_and_parts_publish_before_crystals() {
        use sunrise_core::geometry::Vec3;
        use sunrise_gameplay_common::game::dragon_common::{Crystal, Dragon};
        use sunrise_sim::join_seq::residency::Change;

        crate::game::native_entity_refs::tests::with_game(|game| {
            let next = game.server.next_entity;
            let journal = game.common.resident_entities.table.borrow().producer();
            let mut events = Vec::new();
            journal.drain_into(&mut events);
            events.clear();
            game.common
                .entities
                .dragon
                .replace(Dragon::new(Vec3::ZERO, 0.0, 7));
            game.common
                .entities
                .crystals
                .push(Crystal::new(0, Vec3::ZERO, false, 0));
            let dragon_join = game.common.entities.dragon.as_ref().unwrap().join;
            let crystal_join = game.common.entities.crystals[0].join;
            game.assign_dragon_and_crystal_ids();
            assert_eq!(game.common.entities.dragon.as_ref().unwrap().id, next + 1);
            assert_eq!(game.common.entities.crystals[0].id, next + 10);
            assert_eq!(game.server.next_entity, next + 10);
            journal.drain_into(&mut events);
            let spawned: Vec<_> = events
                .iter()
                .filter_map(|event| match event.change {
                    Change::Spawned(identity) => Some((identity.id.get(), identity.join)),
                    _ => None,
                })
                .collect();
            let mut expected: Vec<_> = (next + 1..=next + 9).map(|id| (id, dragon_join)).collect();
            expected.push((next + 10, crystal_join));
            assert_eq!(spawned, expected);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn lan_ids_keep_family_and_unbound_vector_order() {
        use sunrise_core::{geometry::Vec3, random::LegacyRandom};
        use sunrise_gameplay_common::game::{
            FallingBlock,
            dragon_common::{Breath, Crystal},
            fireworks::Rocket,
            lightning_common::Bolt,
            potions_common::ThrownPotion,
            tnt_common::PrimedTnt,
        };
        use sunrise_items::items::ItemStack;
        use sunrise_sim::{
            projectiles::{Projectile, ProjectileKind},
            thrown_trident::ThrownTrident,
        };

        crate::game::native_entity_refs::tests::with_game(|game| {
            let journal = game.common.resident_entities.table.borrow().producer();
            let mut events = Vec::new();
            journal.drain_into(&mut events);
            events.clear();

            game.common.entities.tnts.push(PrimedTnt {
                size_answer: None,
                attachment_lifetime: Default::default(),
                rotation: [0.0; 2],
                core: sunrise_sim::entity_core::EntityCore::new(0, Vec3::ZERO, Vec3::ZERO),
                no_gravity: false,
                previous: Vec3::ZERO,
                fuse: 80,
                ticks: 0,
                ground: Default::default(),
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                in_water: false,
                owner: None,
                guest: None,
                power: 4.0,
                used_portal: false,
                block_state: None,
            });
            game.common.entities.falling.push(FallingBlock {
                size_answer: None,
                attachment_lifetime: Default::default(),
                rotation: [0.0; 2],
                core: sunrise_sim::entity_core::EntityCore::new(0, Vec3::ZERO, Vec3::ZERO),
                state: game.common.world.air,
                blocks_building: false,
                start_pos: Default::default(),
                previous: Vec3::ZERO,
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: false,
                fall_distance: 0.0,
                ground: Default::default(),
                fire_ticks: 0,
                sync_velocity: false,
                stuck: Vec3::ZERO,
                damage: Default::default(),
                saved: None,
            });
            game.common.entities.projectiles.push(Projectile::new(
                ProjectileKind::Snowball,
                Vec3::ZERO,
                None,
            ));
            game.common
                .entities
                .tridents
                .push(ThrownTrident::remote(0, Vec3::ZERO, 0.0, 0.0));
            game.common
                .entities
                .rockets
                .push(Rocket::remote(0, Vec3::ZERO, Vec3::ZERO));
            game.common
                .entities
                .crystals
                .push(Crystal::new(0, Vec3::ZERO, false, 0));
            game.common
                .entities
                .bolts
                .push(Bolt::new(0, [0.0; 3], false).0);
            game.common.add_remote_ominous_item_spawner(0, [0.0; 3]);
            game.common.potions.thrown.push(ThrownPotion {
                id: 0,
                stack: ItemStack::new("minecraft:splash_potion", 1),
                previous: Vec3::ZERO,
                position: Vec3::ZERO,
                velocity: Vec3::ZERO,
                age: 0,
                owner: None,
                thrower: None,
                guest: None,
                left_owner: false,
                last_deflected_by: None,
                random: LegacyRandom::new(0),
            });
            game.common.end.add_remote_eye(0, [0.0; 3], [0.0; 3]);
            game.common.entities.breath_clouds.push(Breath {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: 0,
                at: [0.0; 3],
                motion: [0.0; 3],
                fall_distance: 0.0,
                fire_ticks: 0,
                first_tick: true,
                radius: 3.0,
                age: 0,
                duration: 20,
                from_dragon: true,
                victims: Vec::new(),
                potion: None,
            });
            journal.drain_into(&mut events);
            assert!(events.is_empty());

            let next = game.server.next_entity;
            game.lan_assign_ids();
            let ids = [
                game.common.entities.tnts[0].core.id,
                game.common.entities.falling[0].core.id,
                game.common.entities.projectiles[0].core.id,
                game.common.entities.tridents[0].core.id,
                game.common.entities.rockets[0].core.id,
                game.common.entities.crystals[0].id,
                game.common.entities.bolts[0].id,
                game.common.entities.ominous_spawners[0].id,
                game.common.potions.thrown[0].id,
                game.common.end.eyes_tracked().next().unwrap().0,
                game.common.entities.breath_clouds[0].id,
            ];
            assert_eq!(ids, std::array::from_fn(|index| next + index as u32 + 1));
            assert_eq!(game.server.next_entity, next + 11);
            journal.drain_into(&mut events);
            let published: Vec<_> = events
                .iter()
                .map(|event| match event.change {
                    sunrise_sim::join_seq::residency::Change::Spawned(identity) => {
                        identity.id.get()
                    }
                    other => panic!("unexpected structural event {other:?}"),
                })
                .collect();
            assert_eq!(
                published,
                ids.into_iter().take(8).chain([ids[10]]).collect::<Vec<_>>()
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn hanging_veto_keeps_frame_id_but_consumes_painting_id() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_resident_game};
        use sunrise_gameplay_common::game::GameGameExt1 as _;
        use sunrise_items::items::ItemStack;

        struct Veto(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Veto {
            fn hanging_place(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::HangingPlaceEvent<'_>,
            ) -> mod_api::Flow {
                self.0.lock().unwrap().push(event.kind.to_owned());
                mod_api::Flow::Cancel
            }
        }

        if run_fresh_cases(
            "game::server_side::lan_entities::tests::hanging_veto_keeps_frame_id_but_consumes_painting_id",
            "SUNRISE_HANGING_ID_CHILD",
            &["veto"],
        ) {
            return;
        }
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let entry = mod_api::ModEntry::new("hanging-id", Box::new(Veto(heard.clone())));
        mod_platform::testing::with_mods(std::sync::Arc::from([entry]), || {
            with_resident_game(|game| {
                for y in 65..=75 {
                    for x in 2..=12 {
                        game.set_state_named([x, y, 5], "minecraft:stone", &[])
                            .unwrap();
                    }
                }
                game.server.lan_acting_uuid = Some(17);
                game.server.lan_acting_name = Some("guest".into());
                let hit = sunrise_gameplay_common::hit::Hit {
                    pos: [7, 70, 5],
                    face: [0, 0, 1],
                    point: [7.5, 70.5, 6.0],
                    inside: false,
                };
                let next = game.server.next_entity;
                assert!(game.place_item_frame(&hit, &ItemStack::new("minecraft:item_frame", 1)));
                assert_eq!(game.server.next_entity, next);
                assert!(game.common.entities.item_frames.is_empty());
                assert!(game.place_painting(&hit, &ItemStack::new("minecraft:painting", 1)));
                assert_eq!(game.server.next_entity, next + 1);
                assert!(game.common.entities.paintings.is_empty());
                assert_eq!(
                    &*heard.lock().unwrap(),
                    &["minecraft:item_frame", "minecraft:painting"]
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn saved_constructor_observes_its_family_install_boundary() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_resident_game};
        use mod_api::{
            EntityConstructingEvent, EntityRef, EntityResidency, Holder, HostSide, WorldEpoch,
        };
        use std::sync::{Arc, Mutex};
        use sunrise_core::nbt::parse_snbt;

        type Observations = (Option<WorldEpoch>, Vec<(String, EntityResidency)>);
        struct Observe(Arc<Mutex<Observations>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Observe {
            fn entity_constructing(
                &self,
                host: HostSide<'_>,
                event: &mut EntityConstructingEvent<'_>,
            ) {
                let (HostSide::Server(host), Holder::Entity(id)) = (host, event.holder) else {
                    return;
                };
                let Some(epoch) = self.0.lock().unwrap().0 else {
                    return;
                };
                let residency = EntityRef::new(epoch, id).residency(host);
                self.0
                    .lock()
                    .unwrap()
                    .1
                    .push((event.kind.to_owned(), residency));
            }
        }

        if run_fresh_cases(
            "game::server_side::lan_entities::tests::saved_constructor_observes_its_family_install_boundary",
            "SUNRISE_SAVED_ADMISSION_CHILD",
            &["order"],
        ) {
            return;
        }
        let seen = Arc::new(Mutex::new((None, Vec::new())));
        let entry = mod_api::ModEntry::new("saved-admission", Box::new(Observe(seen.clone())));
        mod_platform::testing::with_mods(Arc::from([entry]), || {
            with_resident_game(|game| {
                seen.lock().unwrap().0 = Some(game.common.native_lifecycle.epoch().unwrap());
                let tag = |kind, extra| {
                    parse_snbt(&format!("{{id:'minecraft:{kind}',Pos:[1d,70d,1d]{extra}}}"))
                        .unwrap()
                        .0
                };
                game.load_armor_stand(tag("armor_stand", ""), Some([1, 0, 0, 0]));
                game.load_arrow(tag("arrow", ""), Some([2, 0, 0, 0]), None);
                game.load_falling(
                    tag("falling_block", ",BlockState:{Name:'minecraft:sand'}"),
                    Some([3, 0, 0, 0]),
                );
                game.load_tnt(tag("tnt", ""), Some([4, 0, 0, 0]));
                game.load_unlisted(
                    (0, 0),
                    "minecraft:evoker_fangs",
                    Some([5, 0, 0, 0]),
                    tag("evoker_fangs", ""),
                )
                .unwrap();
                game.load_item_frame(tag("item_frame", ""), Some([6, 0, 0, 0]));
                game.load_item(
                    tag("item", ",Item:{id:'minecraft:stone',count:1}"),
                    Some([7, 0, 0, 0]),
                );
                game.load_spit_or_bullet(tag("llama_spit", ""), Some([8, 0, 0, 0]), None);
                game.load_fireball(tag("small_fireball", ""), Some([9, 0, 0, 0]), None);
                game.load_throwable(tag("snowball", ""), Some([10, 0, 0, 0]), None);
                game.load_trident(tag("trident", ""), Some([11, 0, 0, 0]));
                game.load_rocket(tag("firework_rocket", ""), Some([12, 0, 0, 0]), None);
                assert_eq!(
                    seen.lock()
                        .unwrap()
                        .1
                        .iter()
                        .map(|(kind, state)| (kind.as_str(), *state))
                        .collect::<Vec<_>>(),
                    [
                        ("minecraft:armor_stand", EntityResidency::Gone),
                        ("minecraft:arrow", EntityResidency::Gone),
                        ("minecraft:falling_block", EntityResidency::Gone),
                        ("minecraft:tnt", EntityResidency::InPlace),
                        ("minecraft:evoker_fangs", EntityResidency::InPlace),
                        ("minecraft:item_frame", EntityResidency::Gone),
                        ("minecraft:item", EntityResidency::Gone),
                        ("minecraft:llama_spit", EntityResidency::Gone),
                        ("minecraft:small_fireball", EntityResidency::Gone),
                        ("minecraft:snowball", EntityResidency::Gone),
                        ("minecraft:trident", EntityResidency::InPlace),
                        ("minecraft:firework_rocket", EntityResidency::InPlace),
                    ],
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn player_and_dispenser_install_configured_armor_stands() {
        use sunrise_core::{
            geometry::Direction,
            nbt::{Tag, parse_snbt},
        };
        use sunrise_gameplay_common::{game::GameGameExt1 as _, hit::Hit};
        use sunrise_items::items::ItemStack;

        crate::game::native_entity_refs::tests::with_resident_game(|game| {
            let mut stack = ItemStack::new("minecraft:armor_stand", 1);
            let (entity_data, _) = parse_snbt("{id:'minecraft:armor_stand',Small:1b}").unwrap();
            stack
                .data_mut()
                .set_other("minecraft:entity_data", Some(entity_data));
            stack.data_mut().custom_name = Some(Tag::String("Configured stand".into()));
            game.common.creative = true;
            game.set_state_named([5, 69, 5], "minecraft:stone", &[])
                .unwrap();
            let next = game.server.next_entity;
            let hit = Hit {
                pos: [5, 69, 5],
                face: [0, 1, 0],
                point: [5.5, 70.0, 5.5],
                inside: false,
            };
            assert!(game.place_armor_stand(&hit, &stack));
            assert_eq!(
                game.common
                    .persist
                    .raw
                    .get(&(next + 1))
                    .and_then(|tag| tag.get("Small")),
                Some(&Tag::Byte(1))
            );

            game.dispense_armor_stand((8, 70, 5), Direction::East, stack);
            assert_eq!(game.server.next_entity, next + 2);
            let [placed, dispensed] = [
                &game.common.entities.armor_stands[0],
                &game.common.entities.armor_stands[1],
            ];
            assert_eq!((placed.core.id, dispensed.core.id), (next + 1, next + 2));
            assert!(placed.core.join < dispensed.core.join);
            for stand in [placed, dispensed] {
                assert!(stand.small);
                assert_eq!(
                    stand.custom_name.as_ref().unwrap().plain(),
                    "Configured stand"
                );
                assert!(game.common.persist.uuids.contains_key(&stand.core.id));
            }
        });
    }

    #[test]
    fn armor_stand_poses_send_only_what_differs() {
        let mut stand = sunrise_sim::entities::ArmorStand::new(1, Default::default(), 0.0);
        stand.pose[0] = [10.0, 20.0, 0.0];
        let meta = stand_poses(&stand);
        assert_eq!(
            meta,
            vec![(
                16,
                serializer::ROTATIONS,
                Value::Floats(vec![10.0, 20.0, 0.0])
            )]
        );
        let plain = sunrise_sim::entities::ArmorStand::new(1, Default::default(), 0.0);
        assert!(stand_poses(&plain).is_empty());
    }

    #[test]
    #[ignore = "daily"]
    fn a_stands_add_entity_packet_keeps_head_yaw_separate_from_view_yaw() {
        use crate::game::native_entity_refs::tests::run_fresh_cases;
        use sunrise_core::geometry::Vec3;
        use sunrise_protocol::packets::play::Clientbound;
        use sunrise_sim::entities::ArmorStand;
        use sunrise_sim::lan::entity::{Entities, Tracker};

        if run_fresh_cases(
            "game::server_side::lan_entities::tests::a_stands_add_entity_packet_keeps_head_yaw_separate_from_view_yaw",
            "SUNRISE_STAND_PAIR_TEST",
            &["pair"],
        ) {
            return;
        }
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let at = [3.0, 64.0, 5.0];
            let mut stand = ArmorStand::new(40, Vec3::new(at[0], at[1], at[2]), 45.0);
            stand.head_yaw = 90.0;
            game.entities.armor_stands.push(stand);
            let packet = track_stands(game, &mut Entities::default(), &mut Tracker::default())
                .into_iter()
                .find_map(|packet| match packet {
                    Clientbound::AddEntity(p) if p.id == 40 => Some(p),
                    _ => None,
                })
                .expect("the tracker sent the stand's AddEntity");
            assert_eq!([packet.yaw, packet.head_yaw], [32, 64]);
        });
    }

    /// Track from a guest's chunk for one stand update interval. This lets the
    /// test observe both initial pairing and updates to that same viewer.
    fn track_stands(
        game: &mut crate::game::ServerGame<'_>,
        level: &mut sunrise_sim::lan::entity::Entities,
        tracker: &mut sunrise_sim::lan::entity::Tracker,
    ) -> Vec<sunrise_protocol::packets::play::Clientbound> {
        use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
        use sunrise_sim::lan::entity::Viewer;

        let mut rows = States::default();
        game.lan_object_states(&mut rows, false, 0);
        let rows: Vec<_> = rows.as_slice().iter().collect();
        let mut out = Vec::new();
        let chunks = [(0, 0)].into_iter().collect();
        let sync = game.server.lan.as_ref().unwrap().hub.sync_data();
        let mut viewers = [Viewer {
            entity_id: 12,
            spectator: false,
            permission: 0,
            sunrise: false,
            general_entity: false,
            moved: false,
            position: [3.0, 64.0, 5.0],
            view_distance: 2,
            chunks: &chunks,
            sources: None,
            far: &[],
            attachment_sender: None,
            tracker,
            out: &mut out,
        }];
        let riding = Riding::default();
        for _ in 0..sunrise_sim::lan::tracking::settings("minecraft:armor_stand").1 {
            level.tick(&rows, &riding, &mut viewers, None, |kind| {
                sync.id("minecraft:entity_type", kind)
            });
        }
        out.iter()
            .map(|body| {
                let mut reader = Reader::new(body);
                Clientbound::decode(reader.varint().unwrap(), reader.rest()).unwrap()
            })
            .collect()
    }

    #[test]
    #[ignore = "daily"]
    fn stand_rotation_commands_update_the_head_for_an_already_paired_viewer() {
        use crate::game::native_entity_refs::tests::run_fresh_cases;
        use sunrise_protocol::packets::play::Clientbound;
        use sunrise_sim::lan::entity::{Entities, Tracker};

        if run_fresh_cases(
            "game::server_side::lan_entities::tests::stand_rotation_commands_update_the_head_for_an_already_paired_viewer",
            "SUNRISE_STAND_COMMAND_YAW_TEST",
            &["rotate", "teleport", "teleport_without_rotation"],
        ) {
            return;
        }
        let case = std::env::var("SUNRISE_STAND_COMMAND_YAW_TEST").unwrap();
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            let run = |game: &mut crate::game::ServerGame<'_>, command| {
                game.server.chat_capture = Some(Vec::new());
                let ok = game.as_console_in_spawn_level(|g| g.run_command(command));
                let feedback = game.server.chat_capture.take().unwrap();
                assert!(
                    ok,
                    "{command}: {:?}",
                    feedback.iter().map(|m| m.plain()).collect::<Vec<_>>()
                );
            };
            let stand = game
                .summon_with_nbt(
                    "minecraft:armor_stand",
                    [3.0, 64.0, 5.0],
                    r#"{Tags:["turn_me"],Rotation:[45f,0f]}"#,
                )
                .unwrap();
            let Some(crate::game::commands::Target::Stand(id)) = stand else {
                panic!("the loaded entity was not an armor stand");
            };
            let id = id as i32;
            let (command, expected) = match case.as_str() {
                "rotate" => ("rotate @e[tag=turn_me,limit=1] 90 0", [64, 64]),
                "teleport" => ("teleport @e[tag=turn_me,limit=1] 4 64 5 135 0", [96, 96]),
                "teleport_without_rotation" => {
                    // The head can be turned independently of view before /tp.
                    game.entities
                        .armor_stands
                        .iter_mut()
                        .next()
                        .unwrap()
                        .head_yaw = 90.0;
                    ("teleport @e[tag=turn_me,limit=1] 4 64 5", [32, 32])
                }
                _ => unreachable!(),
            };
            let mut level = Entities::default();
            let mut tracker = Tracker::default();
            let paired = track_stands(game, &mut level, &mut tracker);
            assert!(
                paired
                    .iter()
                    .any(|p| matches!(p, Clientbound::AddEntity(a) if a.id == id))
            );
            run(game, command);
            let packets = track_stands(game, &mut level, &mut tracker);
            assert!(
                packets.iter().any(|p| {
                    matches!(p, Clientbound::RotateHead(r) if r.id == id && r.head_yaw == expected[1])
                }),
                "no RotateHead with yaw {} after {command}",
                expected[1]
            );
            let late = track_stands(game, &mut Entities::default(), &mut Tracker::default());
            assert!(
                late.iter().any(|p| {
                    matches!(p, Clientbound::AddEntity(a) if a.id == id && [a.yaw, a.head_yaw] == expected)
                }),
                "no AddEntity with yaw {expected:?} after {command}"
            );
        });
    }

    /// Issue #8050: a cart's custom display block and offset reach clients
    /// as entries 11 and 12, the offset only off the kind's default.
    #[test]
    fn cart_display_block_and_offset_are_synched() {
        let mut e = state(1, "minecraft:minecart", [0.0; 3], 0.0, false);
        cart_display_data(&mut e, Some(BlockStateId(42)), Some(14), 6);
        assert_eq!(
            e.meta,
            vec![
                (11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(42)),
                (12, serializer::INT, Value::Int(14)),
            ]
        );
        assert_eq!(
            e.defaults,
            vec![
                (11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(0)),
                (12, serializer::INT, Value::Int(6)),
            ]
        );
        let mut plain = state(2, "minecraft:hopper_minecart", [0.0; 3], 0.0, false);
        cart_display_data(&mut plain, None, Some(1), 1);
        assert!(plain.meta.is_empty());
        assert_eq!(plain.defaults[1], (12, serializer::INT, Value::Int(1)));
    }

    /// Issue #6870: `PrimedTnt`'s `DATA_FUSE_ID` (8) and `DATA_BLOCK_STATE_ID` (9)
    /// are emitted when non-default and carry defaults so reverting to default syncs.
    #[test]
    fn primed_tnt_block_state_and_fuse_are_synched() {
        use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
        use sunrise_sim::lan::entity::{Entities, Tracker, Viewer};

        let default_tnt = BlockStateId(17);
        let custom_stone = BlockStateId(42);

        let mut custom = state(10, "minecraft:tnt", [0.0; 3], 0.0, false);
        tnt_meta(&mut custom, 35, Some(custom_stone), Some(default_tnt));
        assert_eq!(
            custom.meta,
            vec![
                (8, serializer::INT, Value::Int(35)),
                (9, serializer::BLOCK_STATE, Value::Id(42)),
            ]
        );
        assert_eq!(
            custom.defaults,
            vec![
                (8, serializer::INT, Value::Int(80)),
                (9, serializer::BLOCK_STATE, Value::Id(17)),
            ]
        );

        let mut plain = state(11, "minecraft:tnt", [0.0; 3], 0.0, false);
        tnt_meta(&mut plain, 80, None, Some(default_tnt));
        assert!(plain.meta.is_empty());
        assert_eq!(plain.defaults, custom.defaults);

        // Explicit default TNT block state is omitted just like `None`.
        let mut explicit_default = state(12, "minecraft:tnt", [0.0; 3], 0.0, false);
        tnt_meta(
            &mut explicit_default,
            80,
            Some(default_tnt),
            Some(default_tnt),
        );
        assert!(explicit_default.meta.is_empty());

        // Ordered dirty transition: fuse resets from 81 -> 80 (default) while block_state changes
        // from stone -> air (0); vanilla `SynchedEntityData.packDirty` emits accessor order [8, 9].
        let mut level = Entities::default();
        let mut tracker = Tracker::default();
        let chunks = [(0, 0)].into_iter().collect();
        let riding = Riding::default();
        let mut tick_once = |s: EntityState| {
            let rows = [&s];
            let mut raw = Vec::new();
            let mut viewers = [Viewer {
                entity_id: 1,
                spectator: false,
                permission: 0,
                sunrise: false,
                general_entity: false,
                moved: false,
                position: [0.0; 3],
                view_distance: 2,
                chunks: &chunks,
                sources: None,
                far: &[],
                attachment_sender: None,
                tracker: &mut tracker,
                out: &mut raw,
            }];
            level.tick(&rows, &riding, &mut viewers, None, |kind| {
                (kind == "minecraft:tnt").then_some(1)
            });
            raw.iter()
                .map(|body| {
                    let mut reader = Reader::new(body);
                    Clientbound::decode(reader.varint().unwrap(), reader.rest()).unwrap()
                })
                .collect::<Vec<_>>()
        };

        let meta_packets = |packets: &[Clientbound], id: i32| {
            packets
                .iter()
                .filter_map(|p| match p {
                    Clientbound::SetEntityData(d) if d.id == id => Some(d.values.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        let mut initial = state(10, "minecraft:tnt", [0.0; 3], 0.0, false);
        tnt_meta(&mut initial, 81, Some(custom_stone), Some(default_tnt));
        initial.forced_meta[0] = (1 << 8) | (1 << 9);
        let spawned = tick_once(initial);
        assert_eq!(
            spawned
                .iter()
                .filter(|p| matches!(p, Clientbound::AddEntity(a) if a.id == 10))
                .count(),
            1
        );
        assert_eq!(
            meta_packets(&spawned, 10),
            vec![vec![
                (8, serializer::INT, Value::Int(81)),
                (9, serializer::BLOCK_STATE, Value::Id(42)),
            ]]
        );

        // First post-pairing update emits the preserved initial dirty bits once, then goes quiet.
        let mut same = state(10, "minecraft:tnt", [0.0; 3], 0.0, false);
        tnt_meta(&mut same, 81, Some(custom_stone), Some(default_tnt));
        let first_update = tick_once(same);
        assert_eq!(
            meta_packets(&first_update, 10),
            vec![vec![
                (8, serializer::INT, Value::Int(81)),
                (9, serializer::BLOCK_STATE, Value::Id(42)),
            ]]
        );
        let mut quiet = state(10, "minecraft:tnt", [0.0; 3], 0.0, false);
        tnt_meta(&mut quiet, 81, Some(custom_stone), Some(default_tnt));
        assert!(meta_packets(&tick_once(quiet), 10).is_empty());

        let mut next = state(10, "minecraft:tnt", [0.0; 3], 0.0, false);
        tnt_meta(&mut next, 80, Some(BlockStateId(0)), Some(default_tnt));
        let updated = tick_once(next);
        assert_eq!(
            meta_packets(&updated, 10),
            vec![vec![
                (8, serializer::INT, Value::Int(80)),
                (9, serializer::BLOCK_STATE, Value::Id(0)),
            ]]
        );

        let mut reverted = state(10, "minecraft:tnt", [0.0; 3], 0.0, false);
        tnt_meta(&mut reverted, 80, None, Some(default_tnt));
        let reset = tick_once(reverted);
        assert_eq!(
            meta_packets(&reset, 10),
            vec![vec![(9, serializer::BLOCK_STATE, Value::Id(17))]]
        );
    }

    /// Issue #6870: drive resident `PrimedTnt`s through `lan_object_states` (hitting the
    /// live `lan_projectile_states` loop), verifying exact `SetEntityData` packet sequences
    /// and field order across pairing, initial dirty update, quiet tick, ordered `[8, 9]`
    /// reset/change, same-tick `/data` roundtrip dirty marking, and revert to default TNT.
    #[test]
    #[ignore = "daily"]
    fn resident_primed_tnt_syncs_block_state_and_ordered_resets_through_lan_object_states() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            concat!(
                module_path!(),
                "::resident_primed_tnt_syncs_block_state_and_ordered_resets_through_lan_object_states"
            )
            .split_once("::")
            .unwrap()
            .1,
            "SUNRISE_TNT_BLOCK_STATE_SYNC_SERVER_CHILD",
            &["tnt-sync"],
        ) {
            return;
        }
        use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
        use sunrise_sim::lan::entity::{Entities, Tracker, Viewer};

        let root = crate::prepared_test_root::prepared_root(&[
            sunrise_core::prepared_test_support::SERVER_INPUTS,
            &["gameplay-facts.json"],
        ]);
        crate::game::native_guest_turn_tests::with_guests_at(root, |game| {
            game.options.dedicated = Some(Vec::new());
            game.common.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            let run = |game: &mut crate::game::ServerGame<'_>, command: &str| {
                game.server.chat_capture = Some(Vec::new());
                let ok = game.as_console_in_spawn_level(|g| g.run_command(command));
                let feedback = game.server.chat_capture.take().unwrap();
                assert!(
                    ok,
                    "{command}: {:?}",
                    feedback.iter().map(|m| m.plain()).collect::<Vec<_>>()
                );
            };

            let registry = game.common.pack.assets.registry;
            let default_tnt = registry.default_state("minecraft:tnt").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            let air = registry.default_state("minecraft:air").unwrap();

            let summoned = game
                .summon_with_nbt(
                    "minecraft:tnt",
                    [3.0, 64.0, 5.0],
                    r#"{Tags:["sync_tnt"],fuse:81s,block_state:"minecraft:stone"}"#,
                )
                .unwrap();
            let Some(crate::game::commands::Target::Tnt(id)) = summoned else {
                panic!("summoned entity was not a primed TNT");
            };
            let wire_id = id as i32;
            // Also spawn an explosion-primed TNT with a shortened fuse through `add_primed_tnt`,
            // and a default-state TNT to verify vanilla emits no metadata for default entries.
            game.add_primed_tnt(
                sunrise_core::position::BlockPos::new(4, 64, 5),
                0.0,
                25,
                None,
                None,
            );
            let blasted_wire_id = game.common.entities.tnts.last().unwrap().core.id as i32;
            let plain = game
                .summon_with_nbt("minecraft:tnt", [5.0, 64.0, 5.0], "{}")
                .unwrap();
            let Some(crate::game::commands::Target::Tnt(plain_id)) = plain else {
                panic!("summoned plain entity was not a primed TNT");
            };
            let plain_wire_id = plain_id as i32;

            let mut level = Entities::default();
            let mut tracker = Tracker::default();
            let chunks = [(0, 0)].into_iter().collect();
            let riding = Riding::default();
            let tick_once = |game: &mut crate::game::ServerGame<'_>,
                             level: &mut Entities,
                             tracker: &mut Tracker| {
                let mut rows = States::default();
                game.lan_object_states(&mut rows, false, 0);
                game.lan_entity_uuids(&mut rows);
                let rows: Vec<_> = rows.as_slice().iter().collect();
                let mut out = Vec::new();
                let sync = game.server.lan.as_ref().unwrap().hub.sync_data();
                let mut viewers = [Viewer {
                    entity_id: 12,
                    spectator: false,
                    permission: 0,
                    sunrise: false,
                    general_entity: false,
                    moved: false,
                    position: [3.0, 64.0, 5.0],
                    view_distance: 2,
                    chunks: &chunks,
                    sources: None,
                    far: &[],
                    attachment_sender: None,
                    tracker,
                    out: &mut out,
                }];
                level.tick(&rows, &riding, &mut viewers, None, |kind| {
                    sync.id("minecraft:entity_type", kind)
                });
                game.spend_forced_meta();
                out.iter()
                    .map(|body| {
                        let mut reader = Reader::new(body);
                        Clientbound::decode(reader.varint().unwrap(), reader.rest()).unwrap()
                    })
                    .collect::<Vec<_>>()
            };
            let all_meta_packets = |packets: &[Clientbound]| {
                packets
                    .iter()
                    .filter_map(|p| match p {
                        Clientbound::SetEntityData(d) => Some((d.id, d.values.clone())),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };

            // 1. Initial pairing tick emits AddEntity for all three TNTs and exact SetEntityData
            //    sequences in accessor order [8, 9] (and none for default TNT).
            let paired = tick_once(game, &mut level, &mut tracker);
            let added_ids: Vec<i32> = paired
                .iter()
                .filter_map(|p| match p {
                    Clientbound::AddEntity(a) => Some(a.id),
                    _ => None,
                })
                .collect();
            assert_eq!(added_ids, vec![wire_id, blasted_wire_id, plain_wire_id]);
            assert_eq!(
                all_meta_packets(&paired),
                vec![
                    (
                        wire_id,
                        vec![
                            (8, serializer::INT, Value::Int(81)),
                            (9, serializer::BLOCK_STATE, Value::Id(stone.0 as i32)),
                        ],
                    ),
                    (blasted_wire_id, vec![(8, serializer::INT, Value::Int(25))]),
                ]
            );

            // 2. First post-pairing update still emits the initial dirty notification from
            //    `PrimedTnt.readAdditionalSaveData` and `add_primed_tnt` (`setFuse`) before any
            //    `/data` command or fuse decrement; the next tick is completely quiet.
            let initial_dirty = tick_once(game, &mut level, &mut tracker);
            assert_eq!(
                all_meta_packets(&initial_dirty),
                vec![
                    (
                        wire_id,
                        vec![
                            (8, serializer::INT, Value::Int(81)),
                            (9, serializer::BLOCK_STATE, Value::Id(stone.0 as i32)),
                        ],
                    ),
                    (blasted_wire_id, vec![(8, serializer::INT, Value::Int(25))]),
                ]
            );
            let quiet = tick_once(game, &mut level, &mut tracker);
            assert!(all_meta_packets(&quiet).is_empty());

            // 3. Fuse resets to default (80) while block_state changes to air (0): exact order [8, 9].
            run(
                game,
                r#"data merge entity @e[tag=sync_tnt,limit=1] {fuse:80s,block_state:"minecraft:air"}"#,
            );
            let ordered = tick_once(game, &mut level, &mut tracker);
            assert_eq!(
                all_meta_packets(&ordered),
                vec![(
                    wire_id,
                    vec![
                        (8, serializer::INT, Value::Int(80)),
                        (9, serializer::BLOCK_STATE, Value::Id(air.0 as i32)),
                    ],
                )]
            );

            // 4. Two writes between snapshots (air -> stone -> air) keep accessor 9 dirty.
            run(
                game,
                r#"data merge entity @e[tag=sync_tnt,limit=1] {block_state:"minecraft:stone"}"#,
            );
            run(
                game,
                r#"data merge entity @e[tag=sync_tnt,limit=1] {block_state:"minecraft:air"}"#,
            );
            let roundtrip = tick_once(game, &mut level, &mut tracker);
            assert_eq!(
                all_meta_packets(&roundtrip),
                vec![(
                    wire_id,
                    vec![(9, serializer::BLOCK_STATE, Value::Id(air.0 as i32))],
                )]
            );

            // 5. Reverting back to default TNT emits default_tnt id once, then goes quiet.
            run(
                game,
                r#"data merge entity @e[tag=sync_tnt,limit=1] {block_state:"minecraft:tnt"}"#,
            );
            let reverted = tick_once(game, &mut level, &mut tracker);
            assert_eq!(
                all_meta_packets(&reverted),
                vec![(
                    wire_id,
                    vec![(9, serializer::BLOCK_STATE, Value::Id(default_tnt.0 as i32))],
                )]
            );
            let post_revert_quiet = tick_once(game, &mut level, &mut tracker);
            assert!(all_meta_packets(&post_revert_quiet).is_empty());
        });
    }

    #[test]
    fn add_state_and_meta_helpers_reuse_pooled_capacity() {
        let mut states = States::default();
        let (kind_ptr, meta_ptr, meta_cap) = {
            let e = add_state(
                &mut states,
                10,
                "minecraft:armor_stand",
                [1.0, 2.0, 3.0],
                45.0,
                true,
            );
            let mut s = sunrise_sim::entities::ArmorStand::new(10, Default::default(), 0.0);
            s.pose[0] = [5.0, 0.0, 0.0];
            push_stand_poses(&mut e.meta, &s);
            vehicle_meta(e, 2, 1, 3.5);
            (e.kind.as_ptr(), e.meta.as_ptr(), e.meta.capacity())
        };
        assert!(meta_cap >= 2);

        states.clear();
        let (kind_ptr2, meta_ptr2, meta_cap2) = {
            let e = add_state(
                &mut states,
                11,
                "minecraft:boat",
                [4.0, 5.0, 6.0],
                0.0,
                false,
            );
            vehicle_meta(e, 0, 1, 0.0);
            (e.kind.as_ptr(), e.meta.as_ptr(), e.meta.capacity())
        };
        assert_eq!(kind_ptr2, kind_ptr);
        assert_eq!(meta_ptr2, meta_ptr);
        assert_eq!(meta_cap2, meta_cap);
    }
}

#[cfg(test)]
mod vehicle_meta_tests {
    use super::*;

    #[test]
    fn a_paintings_first_variant_is_its_reset_default_and_others_are_set() {
        let key = "minecraft:kebab";
        let p = sunrise_sim::entities::Painting {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 14,
            pos: [0, 64, 0],
            facing: 0,
            variant: Some(key.into()),
            asset: None,
            width: 1,
            height: 1,
            check_interval: 0,
            ticks: 0,
        };
        let kebab = |id| {
            (
                9u8,
                serializer::PAINTING_VARIANT,
                Value::PaintingVariant(PaintingHolder::Reference {
                    id,
                    name: "minecraft:kebab".into(),
                    variant: PaintingVariant {
                        width: 1,
                        height: 1,
                        asset_id: "minecraft:kebab".into(),
                        title: None,
                        author: None,
                    },
                }),
            )
        };
        let mut first = EntityState::default();
        painting_variant_meta(&mut first, &p, key, 0);
        assert!(first.meta.is_empty());
        assert_eq!(first.defaults, vec![kebab(0)]);
        let mut other = EntityState::default();
        painting_variant_meta(&mut other, &p, key, 7);
        assert_eq!(other.meta, vec![kebab(7)]);
        assert!(other.defaults.is_empty());
    }

    #[test]
    fn vehicle_wobble_state_carries_its_defaults() {
        let mut e = state(5, "minecraft:minecart", [0.0; 3], 0.0, false);
        vehicle_meta(&mut e, 0, 1, 0.0);
        assert!(e.meta.is_empty());
        assert_eq!(
            e.defaults,
            vec![
                (8, serializer::INT, Value::Int(0)),
                (9, serializer::INT, Value::Int(1)),
                (10, serializer::FLOAT, Value::Float(0.0)),
            ]
        );
        vehicle_meta(&mut e, 4, -1, 3.0);
        assert_eq!(e.meta.len(), 3);
    }

    /// `Projectile.getAddEntityPacket` writes the boosted player's id plus one into an
    /// unsigned int, so a guest id above `i32::MAX` must wrap instead of overflowing:
    /// `0x7fff_ffff` plus one is `i32::MIN`, and `0x8000_0002` plus one is `i32::MIN + 3`.
    #[test]
    #[ignore = "daily"]
    fn attached_rocket_metadata_keeps_a_high_bit_guest_id() {
        // The platform's init array only installs under `deps/`; a test binary elsewhere in
        // the target tree (and `--exact` runs) needs it explicitly, as `install` is idempotent.
        mod_platform::__private::test_platform::install();
        use crate::game::native_guest_turn_tests::with_guests;
        with_guests(|game| {
            let ids = [(12, 0x7fff_ffff_i32), (13, i32::MIN + 2)];
            for (conn, id) in ids {
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(conn, |guest| guest.entity_id = id);
                let mut rocket = sunrise_gameplay_common::game::fireworks::Rocket::remote(
                    500 + conn,
                    sunrise_core::geometry::Vec3::new(3.0, 64.0, 5.0),
                    sunrise_core::geometry::Vec3::ZERO,
                );
                rocket.attached = true;
                rocket.guest = Some(conn);
                game.common.entities.rockets.push(rocket);
            }
            let mut states = States::default();
            game.lan_object_states(&mut states, false, 0);
            for (conn, id) in ids {
                let state = states
                    .as_slice()
                    .iter()
                    .find(|state| state.id == (500 + conn) as i32)
                    .unwrap();
                assert!(
                    state.meta.contains(&(
                        9,
                        serializer::OPTIONAL_UNSIGNED_INT,
                        Value::Id(id.wrapping_add(1))
                    )),
                    "guest {conn}'s id {id:#x} keeps its high bit"
                );
            }
        });
    }
}

use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;
