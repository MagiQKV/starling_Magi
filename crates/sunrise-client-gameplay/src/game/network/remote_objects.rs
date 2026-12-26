//! Boats, minecarts, armor stands, item frames, paintings and fence knots on a server's
//! client (`ClientPacketListener.handleAddEntity`, `handleSetEntityData`,
//! `handleSetEquipment`): the server simulates them, the client places them
//! where it says and interpolates their moves like a mob's.
use crate::game::ClientGame;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::random::RandomSource;
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_protocol::entity_data::{PaintingHolder, Value};
use sunrise_sim::entities::{ArmorStand, Cushion, ItemFrame, Painting};
use sunrise_sim::mobs::leash::Holder;

pub(in crate::game) fn apply_stand_data(a: &mut ArmorStand, index: u8, value: &Value) {
    match (index, value) {
        (0, Value::Byte(flags)) => a.invisible = flags & 0x20 != 0,
        (1, Value::Int(air)) => a.air = *air,
        // Entity.DATA_CUSTOM_NAME and DATA_CUSTOM_NAME_VISIBLE.
        (2, Value::OptText(name)) => {
            a.custom_name = name.as_ref().map(sunrise_sim::entity_nbt::name_text);
        }
        (2, Value::Text(name)) => {
            a.custom_name = Some(sunrise_sim::entity_nbt::name_text(name));
        }
        (3, Value::Bool(visible)) => a.name_visible = *visible,
        (5, Value::Bool(no_gravity)) => a.no_gravity = *no_gravity,
        (9, Value::Float(health)) => a.health = *health,
        // ArmorStand.DATA_HEAD_POSE to DATA_RIGHT_LEG_POSE.
        (16..=21, Value::Floats(r)) if r.len() == 3 => {
            a.pose[usize::from(index - 16)] = [r[0], r[1], r[2]];
        }
        // ArmorStand.DATA_CLIENT_FLAGS.
        (15, Value::Byte(flags)) => {
            a.small = flags & 1 != 0;
            a.show_arms = flags & 4 != 0;
            a.no_base_plate = flags & 8 != 0;
            a.marker = flags & 16 != 0;
        }
        _ => {}
    }
}

/// `Mth.rotLerp(alpha, from, to)`: `from` turned `alpha` of the way to `to` by
/// the shorter arc (`wrapDegrees` of the difference).
pub(in crate::game::client_side) fn rot_lerp(alpha: f32, from: f32, to: f32) -> f32 {
    let mut d = (to - from) % 360.0;
    if d >= 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    from + alpha * d
}

/// One `LinearInterpolationHandler` step of a yaw with `steps` ticks left:
/// a `1 / steps` share of the way to `target`, so the last step lands on it.
pub(in crate::game) fn lerp_yaw_step(yaw: f32, target: f32, steps: u32) -> f32 {
    if steps == 0 {
        yaw
    } else {
        rot_lerp(1.0 / steps as f32, yaw, target)
    }
}

#[cfg(feature = "client")]
impl ClientGame<'_> {
    /// `handleAddEntity` for an object type; false when `kind` isn't one.
    /// Hanging entities come at their block, with their direction as the
    /// spawn data (`Direction.from3DDataValue`).
    pub fn spawn_remote_object(
        &mut self,
        id: i32,
        kind: &str,
        position: [f64; 3],
        [yaw, pitch, head_yaw]: [f32; 3],
        data: i32,
    ) -> bool {
        let id = id as u32;
        let at = Vec3::new(position[0], position[1], position[2]);
        let block = position.map(|v| v.floor() as i32);
        self.remove_remote_object(id);
        if kind == "minecraft:leash_knot" {
            // A lead that came before its knot waits as a mob holder with the
            // knot's id (handleEntityLinkPacket's delayed holder); now it can
            // be tied to the fence.
            self.client.remote_knots.insert(id, block);
            for m in &mut self.common.entities.mobs {
                if m.extra.leash == Some(Holder::Mob(id)) {
                    m.extra.leash = Some(Holder::Knot(block));
                }
            }
            self.common.entities.boats.for_each_mut(|b| {
                if b.leash == Some(Holder::Mob(id)) {
                    b.leash = Some(Holder::Knot(block));
                }
            });
        } else if let Some(shows) = super::text_displays::Shows::from_kind(kind) {
            self.client.text_displays.0.insert(
                id as i32,
                super::text_displays::RemoteTextDisplay::new(shows, position, yaw)
                    .with_pitch(pitch),
            );
        } else if kind == "minecraft:ominous_item_spawner" {
            self.common.add_remote_ominous_item_spawner(id, position);
        } else if kind == "minecraft:interaction" {
            // The width, height and response follow in SetEntityData.
            self.client.interactions.insert(
                id as i32,
                sunrise_gameplay_common::game::interactions_common::RemoteInteraction::new_with_rotation(
                    position, yaw, pitch,
                ),
            );
        } else if let Some(cart) = super::minecarts::CartKind::from_id(kind) {
            let mut c = super::minecarts::Minecart::new(id, cart, at);
            c.yaw = yaw;
            c.previous_yaw = yaw;
            c.pitch = pitch;
            c.previous_pitch = pitch;
            self.common.entities.carts.push(c);
        } else if let Some((wood, chest)) =
            sunrise_gameplay_common::game::boats_common::any_boat_wood(kind)
            && self.client.boat_models.has(wood, chest)
        {
            let mut b = sunrise_gameplay_common::game::boats_common::Boat::new(
                id,
                Arc::from(wood),
                at,
                yaw,
            );
            if chest {
                b = b.with_chest();
            }
            self.common.entities.boats.push(b);
        } else if kind == "minecraft:armor_stand" {
            // LivingEntity.recreateFromPacket seeds the body and head from
            // the packet's head yaw, independently of the view yaw.
            let mut stand = ArmorStand::new(id, at, yaw);
            stand.body_yaw = head_yaw;
            stand.previous_body_yaw = head_yaw;
            stand.head_yaw = head_yaw;
            stand.previous_head_yaw = head_yaw;
            let clamped = (pitch % 360.0).clamp(-90.0, 90.0);
            stand.pitch = clamped;
            stand.previous_pitch = clamped;
            self.common.entities.armor_stands.push(stand);
        } else if kind == "minecraft:item_frame" || kind == "minecraft:glow_item_frame" {
            self.common.entities.item_frames.push(ItemFrame {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id,
                pos: block,
                facing: data.clamp(0, 5) as u8,
                glow: kind == "minecraft:glow_item_frame",
                item: None,
                rotation: 0,
                drop_chance: 1.0,
                fixed: false,
                invisible: false,
                check_interval: 0,
                ticks: 0,
                custom_name: None,
                random: sunrise_level::random_source::entity(),
            });
        } else if kind == "minecraft:cushion" {
            // BlockAttachedEntity.pos: `BlockPos.containing` of the spawn.
            self.common.entities.cushions.push(Cushion {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id,
                position: at,
                pos: block,
                yaw: sunrise_gameplay_common::game::cushions_common::snap_yaw(yaw),
                color: 0,
                check_interval: 0,
                custom_name: None,
            });
        } else if kind == "minecraft:lightning_bolt" {
            self.spawn_remote_bolt(id, position);
        } else if kind == "minecraft:painting" {
            // The variant comes with the entity data; until then the
            // registry's first one (VariantUtils.getAny).
            let (variant, asset, width, height) = self
                .remote_painting_variant(0)
                .map_or((Arc::from("minecraft:kebab"), None, 1, 1), |v| {
                    (v.id, Some(Arc::from(v.asset)), v.width, v.height)
                });
            // Direction 3D data value (north 2, south 3, west 4, east 5) to 2D.
            let facing = match data {
                2 => 2,
                4 => 1,
                5 => 3,
                _ => 0,
            };
            self.common.entities.paintings.push(Painting {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id,
                pos: block,
                facing,
                variant: Some(variant),
                asset,
                width,
                height,
                check_interval: 0,
                ticks: 0,
            });
        } else {
            return false;
        }
        true
    }

    /// A `painting_variant` by its network id, preferring the synced registry entry over local resources.
    fn remote_painting_variant(
        &self,
        id: i32,
    ) -> Option<sunrise_gameplay_common::painting_variants::Variant> {
        let r = self.client.remote.as_ref()?;
        let (name, tag) = r.registries.entry("minecraft:painting_variant", id)?;
        if let Some(tag) = tag {
            let json = sunrise_game_data::scoreboard::tag_to_json(tag);
            return sunrise_gameplay_common::painting_variants::Variant::decode(name, &json).ok();
        }
        world_paintings!(self).get(name).cloned()
    }

    /// `handleSetEntityData` for an object: what changes how it looks.
    pub fn remote_object_data(&mut self, id: i32, values: &[(u8, i32, Value)]) {
        if self.client.text_displays.0.contains_key(&id) {
            // ItemDisplay.DATA_ITEM_STACK, read with the server's registries.
            let item = values
                .iter()
                .find_map(|(index, _, value)| match (index, value) {
                    (23, Value::Item(stack)) => Some(self.to_stack(stack)),
                    _ => None,
                });
            if let Some(display) = self.client.text_displays.0.get_mut(&id) {
                display.show(values, item);
                display.metadata(values);
            }
            return;
        }
        if self.remote_interaction_data(id, values) {
            return;
        }
        let id = id as u32;
        for (index, _, value) in values {
            if let (8, Value::Item(stack)) = (index, value)
                && self
                    .common
                    .entities
                    .ominous_spawners
                    .iter()
                    .any(|s| s.id == id)
            {
                // OminousItemSpawner.DATA_ITEM.
                if let (Some(item), Some(i)) = (
                    self.to_stack(stack),
                    self.common
                        .entities
                        .ominous_spawners
                        .iter()
                        .position(|s| s.id == id),
                ) {
                    self.common
                        .entities
                        .ominous_spawners
                        .update(i, |s| s.item = item);
                }
            } else if self.common.entities.item_frames.iter().any(|f| f.id == id) {
                // HangingEntity.DATA_DIRECTION, ItemFrame.DATA_ITEM and DATA_ROTATION.
                let item = match (index, value) {
                    (9, Value::Item(stack)) => Some(self.to_stack(stack)),
                    _ => None,
                };
                let Some(f) = self
                    .common
                    .entities
                    .item_frames
                    .iter_mut()
                    .find(|f| f.id == id)
                else {
                    continue;
                };
                match (index, value) {
                    (0, Value::Byte(flags)) => f.invisible = (*flags as u8 & 0x20) != 0,
                    (8, Value::Id(d)) => f.facing = (*d).clamp(0, 5) as u8,
                    (10, Value::Int(r)) => f.rotation = r.rem_euclid(8) as i8,
                    _ => {}
                }
                if let Some(item) = item {
                    f.item = item;
                }
            } else if let Some(p) = self
                .common
                .entities
                .paintings
                .iter_mut()
                .find(|p| p.id == id)
            {
                match (index, value) {
                    // HangingEntity.DATA_DIRECTION, kept as the painting's 2D value.
                    (8, Value::Id(direction)) => {
                        if let Some(facing) = painting_facing(*direction) {
                            p.facing = facing;
                        }
                    }
                    // Painting.DATA_PAINTING_VARIANT_ID: the packet decoder resolved the holder.
                    (9, Value::PaintingVariant(holder)) => {
                        let (key, v) = match holder {
                            PaintingHolder::Reference { name, variant, .. } => {
                                (Some(Arc::from(name.as_str())), variant)
                            }
                            PaintingHolder::Direct(v) => (None, v),
                        };
                        p.variant = key;
                        p.asset = Some(Arc::from(
                            v.asset_id.strip_prefix("minecraft:").unwrap_or(&v.asset_id),
                        ));
                        (p.width, p.height) = (v.width, v.height);
                    }
                    _ => {}
                }
            } else if let Some(a) = self
                .common
                .entities
                .armor_stands
                .iter_mut()
                .find(|a| a.core.id == id)
            {
                apply_stand_data(a, *index, value);
            } else if let Some(i) = self.common.entities.bolts.iter().position(|b| b.id == id) {
                self.common
                    .entities
                    .bolts
                    .update(i, |b| match (index, value) {
                        (1, Value::Int(air)) => b.air = *air,
                        (2, Value::OptText(name)) => b.custom_name = name.clone(),
                        (2, Value::Text(name)) => b.custom_name = Some(name.clone()),
                        (3, Value::Bool(visible)) => b.custom_name_visible = *visible,
                        (4, Value::Bool(silent)) => b.silent = *silent,
                        (5, Value::Bool(no_gravity)) => b.no_gravity = *no_gravity,
                        (7, Value::Int(frozen)) => b.ticks_frozen = *frozen,
                        _ => {}
                    });
            } else if let Some(c) = self
                .common
                .entities
                .cushions
                .iter_mut()
                .find(|c| c.id == id)
            {
                // Cushion.DATA_COLOR (DyeColor, a byte-backed id).
                if let (8, Value::Id(color)) = (index, value) {
                    c.color = (*color).clamp(0, 15) as u8;
                }
            } else if let Some(i) = self
                .common
                .entities
                .boats
                .iter()
                .position(|b| b.core.id == id)
            {
                self.common.entities.boats.update(i, |b| {
                    // VehicleEntity's hurt, direction and damage; the paddles and
                    // the bubble time.
                    match (index, value) {
                        (5, Value::Bool(v)) => b.no_gravity = *v,
                        (7, Value::Int(v)) => b.ticks_frozen = *v,
                        (8, Value::Int(v)) => b.hurt_time = *v,
                        (9, Value::Int(v)) => b.hurt_dir = *v,
                        (10, Value::Float(v)) => b.damage = *v,
                        (11, Value::Bool(v)) => b.paddling[0] = *v,
                        (12, Value::Bool(v)) => b.paddling[1] = *v,
                        // AbstractBoat.DATA_ID_BUBBLE_TIME.
                        (13, Value::Int(v)) => b.bubble_time = *v,
                        _ => {}
                    }
                });
            } else if let Some(i) = self
                .common
                .entities
                .carts
                .iter()
                .position(|c| c.core.id == id)
            {
                self.common
                    .entities
                    .carts
                    .update(i, |c| match (index, value) {
                        (5, Value::Bool(v)) => c.no_gravity = *v,
                        (7, Value::Int(v)) => c.ticks_frozen = *v,
                        (8, Value::Int(v)) => c.hurt_time = *v,
                        (9, Value::Int(v)) => c.hurt_dir = *v,
                        (10, Value::Float(v)) => c.damage = *v,
                        // AbstractMinecart.DATA_ID_CUSTOM_DISPLAY_BLOCK (0, air,
                        // for none) and DATA_ID_DISPLAY_OFFSET.
                        (11, Value::Id(state)) => {
                            c.custom_display = (*state > 0).then(|| {
                                sunrise_sim::entity_nbt::state_to_nbt(
                                    self.common.pack.assets.registry,
                                    sunrise_world::registry::BlockStateId(*state as u32),
                                )
                            });
                        }
                        (12, Value::Int(offset)) => c.custom_offset = Some(*offset),
                        (13, Value::Bool(lit)) if c.kind == super::minecarts::CartKind::Furnace => {
                            c.fuel = i32::from(*lit);
                        }
                        // MinecartCommandBlock.onSyncedDataUpdated: setCommand
                        // (which resets the success count) and setLastOutput.
                        (13, Value::String(command))
                            if c.kind == super::minecarts::CartKind::CommandBlock =>
                        {
                            c.command.set_command(command);
                        }
                        (14, Value::Text(output))
                            if c.kind == super::minecarts::CartKind::CommandBlock =>
                        {
                            c.command.last_output = Some(sunrise_game_data::scoreboard::comp_text(
                                &sunrise_game_data::scoreboard::tag_to_json(output),
                            ));
                        }
                        _ => {}
                    });
            }
        }
    }

    /// `handleSetEquipment` for an armor stand (`EquipmentSlot` ordinals,
    /// its storage order).
    pub(in crate::game::client_side) fn remote_object_equipment(
        &mut self,
        id: i32,
        slots: &[(u8, Option<sunrise_protocol::item::Stack>)],
    ) {
        if !self
            .common
            .entities
            .armor_stands
            .iter()
            .any(|a| a.core.id == id as u32)
        {
            return;
        }
        let items: Vec<_> = slots
            .iter()
            .map(|(slot, stack)| (usize::from(*slot), self.to_stack(stack)))
            .collect();
        if let Some(a) = self
            .common
            .entities
            .armor_stands
            .iter_mut()
            .find(|a| a.core.id == id as u32)
        {
            for (slot, item) in items {
                a.equipment.set(slot, item);
            }
        }
    }

    /// A move's rotation and ground state for an object.
    pub(in crate::game) fn turn_remote_object(
        &mut self,
        id: i32,
        yaw: Option<f32>,
        on_ground: bool,
    ) {
        let id = id as u32;
        // The boat the player drives turns here (isLocalInstanceAuthoritative).
        let driven = self.common.riding.filter(|&id| self.controls_boat(id));
        if let Some(i) = self
            .common
            .entities
            .boats
            .iter()
            .position(|b| b.core.id == id)
        {
            self.common.entities.boats.update(i, |b| {
                if Some(id) == driven {
                    return;
                }
                // AbstractBoat keeps a LinearInterpolationHandler: a move's yaw is
                // the target of the three-tick lerp (`tick_remote_objects`), not
                // the boat's yaw at once, so only its ground state is taken here.
                b.ground.on_ground = on_ground;
            });
        } else if let Some(i) = self
            .common
            .entities
            .carts
            .iter()
            .position(|c| c.core.id == id)
            && let Some(yaw) = yaw
        {
            self.common.entities.carts.update(i, |c| c.yaw = yaw);
        }
    }

    /// `MinecartTNT.handleEntityEvent(70)`: the client's fuse starts at 80.
    pub(in crate::game::client_side) fn remote_cart_primed(&mut self, id: u32) {
        if let Some(i) = self
            .common
            .entities
            .carts
            .iter()
            .position(|c| c.core.id == id && c.kind == super::minecarts::CartKind::Tnt)
        {
            self.common.entities.carts.update(i, |c| c.fuse = 80);
        }
    }

    /// One tick of interpolation: `step` moves a position a step toward
    /// the entity's last sent one, if it has a move in progress. A minecart
    /// on `NewMinecartBehavior` is moved by `lerp_cart` (true when it did)
    /// instead.
    pub fn tick_remote_objects(
        &mut self,
        mut step: impl FnMut(u32, Vec3) -> Vec3,
        mut turn: impl FnMut(u32, f32) -> f32,
        mut lerp_cart: impl FnMut(&mut super::minecarts::Minecart) -> bool,
    ) {
        let improved = self.minecart_improvements();
        let mut cart = 0;
        while cart < self.common.entities.carts.len() {
            let (id, from, to, kind, fuse, fuel) = self.common.entities.carts.update(cart, |c| {
                let from = c.core.position;
                c.previous = c.core.position;
                c.previous_yaw = c.yaw;
                c.previous_pitch = c.pitch;
                if !lerp_cart(c) {
                    c.core.position = step(c.core.id, c.core.position);
                }
                crate::game::client_side::minecarts_client::accumulate_rotation(c);
                // MinecartTNT.tick on the client: the fuse counts down in smoke.
                let fuse = c.kind == super::minecarts::CartKind::Tnt && c.fuse > 0;
                if fuse {
                    c.fuse -= 1;
                }
                (c.core.id, from, c.core.position, c.kind, fuse, c.fuel)
            });
            // NewMinecartBehavior.tick: sample the rail at the interpolated position,
            // even when this tick has no new movement.
            if improved {
                let [x, y, z] = self.rail_block(to, true);
                let on_rails = self.is_rail(self.common.world.block(x, y, z));
                if self.common.entities.carts[cart].on_rails != on_rails {
                    self.common
                        .entities
                        .carts
                        .update(cart, |c| c.on_rails = on_rails);
                }
            }
            if kind == super::minecarts::CartKind::Furnace
                && fuel > 0
                && self.common.world.random.next_int_bound(4).unwrap_or(1) == 0
            {
                self.client.particles.0.add(
                    &ParticleOptions::simple(ParticleType::LargeSmoke),
                    [to.x, to.y + 0.8, to.z],
                    [0.0; 3],
                );
            }
            // MinecartTNT.tick: a primed cart counts its fuse down and sheds smoke.
            if kind == super::minecarts::CartKind::Tnt && fuse {
                self.client.particles.0.add(
                    &ParticleOptions::simple(ParticleType::Smoke),
                    [to.x, to.y + 0.5, to.z],
                    [0.0; 3],
                );
            }
            if from != to {
                self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
            cart += 1;
        }
        // The boat the player drives moves here, not where the server says.
        let driven = self.common.riding.filter(|&id| self.controls_boat(id));
        let mut boat = 0;
        while boat < self.common.entities.boats.len() {
            let (id, from, to) = self.common.entities.boats.update(boat, |b| {
                if Some(b.core.id) == driven {
                    return (b.core.id, b.core.position, b.core.position);
                }
                let from = b.core.position;
                b.previous = b.core.position;
                b.previous_yaw = b.yaw;
                // `LinearInterpolationHandler.interpolate`: the rotation moves a
                // step toward the server's with the position.
                b.yaw = turn(b.core.id, b.yaw);
                b.core.position = step(b.core.id, b.core.position);
                (b.core.id, from, b.core.position)
            });
            if from != to {
                self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
            boat += 1;
        }
        let mut stand = 0;
        while stand < self.common.entities.armor_stands.len() {
            let (id, from, to) = {
                let a = &mut self.common.entities.armor_stands[stand];
                let from = a.core.position;
                a.core.position = step(a.core.id, a.core.position);
                (a.core.id, from, a.core.position)
            };
            if from != to {
                self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
            stand += 1;
        }
        // `Entity.tickCount` on the client: a painting's and an item frame's lived ticks, which
        // their renderers read as the age.
        for painting in &mut self.common.entities.paintings {
            painting.ticks = painting.ticks.saturating_add(1);
        }
        for frame in &mut self.common.entities.item_frames {
            frame.ticks = frame.ticks.saturating_add(1);
        }
        self.tick_remote_boat_bubbles();
    }

    /// The boats, minecarts, armor stands, item frames and paintings in the
    /// level (a server's client: the ones it was sent), for `status`.
    pub(in crate::game::client_side) fn objects_status(&self) -> Vec<serde_json::Value> {
        use serde_json::json;
        let at = |p: Vec3| [p.x, p.y, p.z];
        let mut out = Vec::new();
        for b in &self.common.entities.boats {
            out.push(json!({"id": b.core.id, "kind": b.entity_type(), "position": at(b.core.position), "yaw": b.yaw}));
        }
        for c in &self.common.entities.carts {
            out.push(
                json!({"id": c.core.id, "kind": c.kind.id(), "position": at(c.core.position), "yaw": c.yaw}),
            );
        }
        for a in &self.common.entities.armor_stands {
            let items: Vec<_> = a
                .equipment
                .iter()
                .map(|i| i.as_ref().map(|i| &*i.item))
                .collect();
            out.push(json!({"id": a.core.id, "kind": "minecraft:armor_stand", "position": at(a.core.position), "yaw": a.yaw,
                "small": a.small, "arms": a.show_arms, "no_base_plate": a.no_base_plate, "equipment": items}));
        }
        for c in &self.common.entities.cushions {
            out.push(
                json!({"id": c.id, "kind": "minecraft:cushion", "position": at(c.position),
                "yaw": c.yaw, "color": c.color_name()}),
            );
        }
        for (&id, i) in &self.client.interactions {
            out.push(json!({"id": id, "kind": "minecraft:interaction",
                "position": at(i.position), "width": i.width, "height": i.height,
                "response": i.response}));
        }
        for f in &self.common.entities.item_frames {
            out.push(
                json!({"id": f.id, "kind": f.kind(), "position": f.pos, "facing": f.facing,
                "item": f.item.as_ref().map(|i| &*i.item), "rotation": f.rotation}),
            );
        }
        for p in &self.common.entities.paintings {
            out.push(json!({"id": p.id, "kind": "minecraft:painting", "position": p.pos, "facing": p.facing,
                "variant": p.variant.as_deref()}));
        }
        out
    }

    /// Every object a server sent (a new connection, level or dimension).
    /// Experience orbs too: `ClientPacketListener.handleRespawn` replaces the
    /// `ClientLevel` on a dimension change, and `Hub::change_level` does not
    /// remove the old level's entities one by one. An orb kept here follows
    /// the player (`ExperienceOrb.tick` on the client) and is never
    /// `playerTouch`ed.
    pub(in crate::game) fn clear_remote_objects(&mut self) {
        self.client.text_displays.0.clear();
        self.client.interactions.clear();
        self.common.entities.ominous_spawners.clear();
        self.client.remote_knots.clear();
        self.common.entities.carts.clear();
        self.common.entities.boats.clear();
        self.common.entities.armor_stands.clear();
        self.common.entities.cushions.clear();
        self.common.entities.item_frames.clear();
        self.common.entities.paintings.clear();
        self.common.entities.orbs.clear();
        self.pick_section_clear();
    }

    pub fn remove_remote_object(&mut self, id: u32) {
        self.client.text_displays.0.shift_remove(&(id as i32));
        self.client.interactions.remove(&(id as i32));
        self.common.entities.ominous_spawners.retain(|s| s.id != id);
        self.client.remote_knots.remove(&id);
        self.common.entities.carts.retain(|c| c.core.id != id);
        self.common.entities.boats.retain(|b| b.core.id != id);
        self.common
            .entities
            .armor_stands
            .retain(|a| a.core.id != id);
        // `Entity.setRemoved`: the cushion's rider gets off where it sat
        // (`LivingEntity.dismountVehicle`), not inside the block below.
        if self.common.riding == Some(id)
            && let Some(y) = self
                .common
                .entities
                .cushions
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.position.y)
        {
            self.common.dismount_removed_vehicle(y);
        }
        self.common.entities.cushions.retain(|c| c.id != id);
        self.common.entities.item_frames.retain(|f| f.id != id);
        self.common.entities.paintings.retain(|p| p.id != id);
        self.common.entities.bolts.retain(|b| b.id != id);
        self.pick_section_remove(id);
    }
}

/// `Direction.get2DDataValue` of a 3D data value (south 3 to 0, west 4 to 1, north 2 to 2, east 5 to 3), the
/// facing a painting keeps; None for up, down and anything else.
fn painting_facing(direction: i32) -> Option<u8> {
    match direction {
        3 => Some(0),
        4 => Some(1),
        2 => Some(2),
        5 => Some(3),
        _ => None,
    }
}

use sunrise_gameplay_common::game::cart_rails::CartRailsGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;

#[cfg(feature = "client")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn painting_metadata_saves_only_registry_keys() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game_role_client};
        use sunrise_core::{
            nbt::Tag,
            prepared_test_support::{SERVER_INPUTS, STREAMING_INPUTS, WORLDGEN_INPUTS},
        };
        use sunrise_gameplay_common::game::execution_role::ExecutionRole;
        use sunrise_protocol::{
            connection::Pipe,
            entity_data::{PaintingVariant, serializer},
            packets::play::{AddEntity, SetEntityData},
        };
        use sunrise_sim::entity_nbt::painting_to_nbt;

        if run_fresh_cases(
            "game::client_side::remote_objects::tests::painting_metadata_saves_only_registry_keys",
            "SUNRISE_PAINTING_METADATA_SAVE_CHILD",
            &["save"],
        ) {
            return;
        }
        let root = crate::prepared_test_root::prepared_root(&[
            SERVER_INPUTS,
            STREAMING_INPUTS,
            WORLDGEN_INPUTS,
        ]);
        with_game_role_client(root, ExecutionRole::Client, |game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "PaintingMetadata").unwrap();
            let remote = game.client.remote.as_mut().unwrap();
            remote.logged_in = true;
            let kind = remote
                .builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id("minecraft:painting")
                .unwrap();
            let id = 2001;
            game.apply_add_entity_packet(AddEntity {
                id,
                uuid: 2001,
                kind,
                position: [2.0, 65.0, 2.0],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 2,
            });

            let key = "test:registered_mural";
            let reference = PaintingHolder::Reference {
                id: 1,
                name: key.into(),
                variant: PaintingVariant {
                    width: 2,
                    height: 3,
                    asset_id: "test:mural_texture".into(),
                    title: None,
                    author: None,
                },
            };
            let direct = PaintingHolder::Direct(PaintingVariant {
                width: 4,
                height: 1,
                asset_id: "minecraft:inline_texture".into(),
                title: None,
                author: None,
            });
            let mut saved = None;
            for (holder, key, asset, size) in [
                (reference, Some(key), "test:mural_texture", (2, 3)),
                (direct, None, "inline_texture", (4, 1)),
            ] {
                game.apply_set_entity_data_packet(SetEntityData {
                    id,
                    values: vec![(
                        9,
                        serializer::PAINTING_VARIANT,
                        Value::PaintingVariant(holder),
                    )],
                })
                .unwrap();
                let p = &game.common.entities.paintings[0];
                assert_eq!(p.variant.as_deref(), key);
                assert_eq!(p.asset.as_deref(), Some(asset));
                assert_eq!((p.width, p.height), size);

                // Pass the keyed save as raw NBT for the inline save, too.
                let tag = painting_to_nbt(p, [0, 0, 0, 2001], saved.as_ref());
                assert_eq!(
                    tag.get("variant"),
                    key.map(|key| Tag::String(key.into())).as_ref()
                );
                saved = Some(tag);
            }
        });
    }

    /// `MinecartTNT.tick` on the client (#6011): a primed TNT minecart counts its fuse down
    /// and adds one smoke particle a tick, not two.
    #[test]
    #[ignore = "daily"]
    fn a_primed_tnt_minecart_adds_one_smoke_particle_a_tick() {
        use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart};
        use sunrise_sim::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let at = Vec3::new(0.5, 64.0, 0.5);
            game.common.player = Some(PlayerMotion::new(game.common.motion, at));
            let mut cart = Minecart::new(71, CartKind::Tnt, Vec3::new(2.5, 64.0, 0.5));
            cart.fuse = 3;
            game.common.entities.carts.push(cart);
            // Capture what the level is asked for, ahead of the camera-distance limiter.
            game.client.particles.0.requested = Some(Vec::new());
            let mut smoke = || {
                game.tick_remote_objects(|_, p| p, |_, yaw| yaw, |_| false);
                let asked = game
                    .client
                    .particles
                    .0
                    .requested
                    .replace(Vec::new())
                    .unwrap();
                asked
                    .iter()
                    .filter(|(options, ..)| options.ty == ParticleType::Smoke)
                    .count()
            };
            for tick in 0..3 {
                assert_eq!(smoke(), 1, "smoke on tick {tick}");
            }
            assert_eq!(smoke(), 0, "no smoke once the fuse is out");
        });
    }

    #[test]
    fn rot_lerp_takes_the_short_way_round() {
        // 350 to 10 is 20 degrees by the short arc, not -340.
        assert!((rot_lerp(0.5, 350.0, 10.0) - 360.0).abs() < 1e-4);
        assert!((rot_lerp(0.5, 10.0, 350.0) - 0.0).abs() < 1e-4);
        assert!((rot_lerp(0.25, -90.0, 80.0) - -47.5).abs() < 1e-4);
        assert_eq!(rot_lerp(0.0, 33.0, 200.0), 33.0);
    }

    #[test]
    fn a_boat_turns_a_third_of_the_way_each_of_three_ticks() {
        // The server says 120 degrees while the boat is at 0: 40, 80, 120.
        let mut yaw = 0.0;
        let mut seen = Vec::new();
        for steps in (1..=3).rev() {
            yaw = lerp_yaw_step(yaw, 120.0, steps);
            seen.push(yaw);
        }
        for (got, want) in seen.iter().zip([40.0, 80.0, 120.0]) {
            assert!((got - want).abs() < 1e-3, "{seen:?}");
        }
        // Across the wrap it still ends on the target, the short way.
        let mut yaw = 350.0;
        for steps in (1..=3).rev() {
            yaw = lerp_yaw_step(yaw, 10.0, steps);
        }
        assert!((yaw - 370.0).abs() < 1e-3, "{yaw}");
        // No steps left: the yaw is left alone.
        assert_eq!(lerp_yaw_step(5.0, 90.0, 0), 5.0);
    }
}
