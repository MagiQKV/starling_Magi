//! Nether portals for the player and the other entities:
//! `Entity.setAsInsidePortal` / `handlePortal` with `PortalProcessor`,
//! `NetherPortalBlock.getPortalTransitionTime` and `getPortalDestination`
//! (`PortalForcer` through `sunrise_world::level::portal_travel`), and
//! `LocalPlayer.handlePortalTransitionEffect`. Items and mobs also go through
//! End portals here (`EndPortalBlock.entityInside` / `getPortalDestination`);
//! the player's End portals are game/world/end.rs's.
//!
//! A server keeps one level per dimension. Entity portal processes and
//! cooldowns follow their level; shared `Arrival`s hold each traveller's
//! saved compound until its destination chunks are loaded.
use super::{Dim, Result};
use crate::game::entity_server::ServerEntity as _;
use std::collections::HashMap;
use sunrise_core::{
    geometry::{Aabb, Axis, Vec3},
    position::BlockPos,
};
use sunrise_gameplay_common::game::entity::{Entity as _, entity_lists_of, for_each_entity};
use sunrise_level::fast_hash::FxHashMap;
use sunrise_level::world::PendingEntity;
use sunrise_sim::mobs::{Species, spawn_rules};
use sunrise_sim::nether_portal::{ENTITY_DELAY, PLAYER_DELAY, PortalState};
use sunrise_world::level::flags as level_flags;
use {
    sunrise_core::nbt::Tag,
    sunrise_world::level::portal_travel::{
        BorderBounds, FoundRectangle, closest_portal, collision_free_position, exit_position,
        largest_rectangle_around, relative_position,
    },
};

/// `VehicleEntity.getDimensionChangingDelay`: boats and minecarts.
pub(in crate::game) const VEHICLE_DELAY: i32 = 10;
/// `Projectile.getDimensionChangingDelay`.
pub(in crate::game) const PROJECTILE_DELAY: i32 = 2;

/// One level's loaded state the portal search reads: the level in place or a parked one.
pub struct PortalSide<'a> {
    pub(in crate::game) dim: Dim,
    pub world: &'a sunrise_level::world::World,
    pub(in crate::game) border: &'a sunrise_level::worldborder::WorldBorder,
}

impl PortalSide<'_> {
    /// `PortalForcer`'s search radius in blocks: 16 into the Nether, 128 out of it.
    pub(in crate::game) fn search_radius(to_nether: bool) -> i32 {
        if to_nether { 16 } else { 128 }
    }
    /// The chunks the search of `radius` around chunk (`cx`, `cz`) reads.
    pub(in crate::game) fn search_chunks(
        cx: i32,
        cz: i32,
        radius: i32,
    ) -> impl Iterator<Item = (i32, i32)> {
        let reach = radius.div_euclid(16) + 1;
        (cz - reach..=cz + reach).flat_map(move |z| (cx - reach..=cx + reach).map(move |x| (x, z)))
    }
    pub(in crate::game::server_side) fn bounds_of(
        border: &sunrise_level::worldborder::WorldBorder,
    ) -> BorderBounds {
        let [min_x, min_z, max_x, max_z] = border.bounds();
        BorderBounds {
            min_x,
            min_z,
            max_x,
            max_z,
        }
    }
}

/// Where in its portal a traveller stood, and where its exit is to be found.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub dim: Dim,
    /// The border-clamped, scaled position (`approximateExitPos`).
    pub approximate: BlockPos,
    pub(in crate::game) entry_x_axis: bool,
    pub(in crate::game) offset: Vec3,
    pub(in crate::game) width: f32,
    pub(in crate::game) height: f32,
    /// Through an End portal: `approximate` is the End's spawn point, or the
    /// world spawn in its level.
    pub(in crate::game) end: bool,
    /// Through an End portal out of the End, to the world spawn's level, which may be the End
    /// itself: no platform is built there.
    pub(in crate::game) from_end: bool,
}

impl Plan {
    /// `EndPortalBlock.getPortalDestination` for an entity other than a
    /// player in `from`: the End's spawn point, or out of the End the
    /// world spawn `world_spawn` in its level `spawn_level` (`respawnData.dimension()`).
    pub fn end_portal(
        from: Dim,
        spawn_level: Dim,
        world_spawn: BlockPos,
        width: f32,
        height: f32,
    ) -> Self {
        let from_end = from == Dim::End;
        let (dim, approximate) = if from_end {
            (spawn_level, world_spawn)
        } else {
            let [x, y, z] = sunrise_gameplay_common::game::end_state::END_SPAWN;
            (Dim::End, BlockPos::new(x, y, z))
        };
        Self {
            dim,
            approximate,
            entry_x_axis: true,
            offset: Vec3::ZERO,
            width,
            height,
            end: true,
            from_end,
        }
    }
}

/// An entity on its way to a dimension that isn't loaded.
#[derive(Debug)]
pub enum TransferredArrivalState {
    Entity(super::entity_initialization::TransferredEntityState),
    VehicleTree(super::persist::TransferredVehicleTree),
}

#[derive(Debug)]
pub struct Arrival {
    /// Teleport-only state; deliberately absent from arrival_tag.
    pub(in crate::game) tnt_used_portal: bool,
    pub plan: Plan,
    pub tag: Tag,
    pub transferred: Option<TransferredArrivalState>,
}

/// Per-level entity portal processes and cooldowns exchanged on level swap.
#[derive(Default)]
pub struct PortalLevelState {
    /// Items and mobs, by entity id.
    pub entities: HashMap<u32, PortalState>,
}

/// The server's entity portal state.
#[derive(Default)]
pub struct Portals {
    pub level: PortalLevelState,
    /// Positions before this tick's moves, by entity id.
    pub(in crate::game) before: FxHashMap<u32, Vec3>,
    pub arrivals: Vec<Arrival>,
    /// The vehicles server players ride that went through a portal this
    /// tick, in their level, with their entry: they carry their riders
    /// (`tick_server_travel`).
    pub(in crate::game) carrying: Vec<(Dim, u32, BlockPos)>,
    /// What a carrying minecart moved by when its portal was handled, at the
    /// start of its tick: its motion is what crosses (`arrive_vehicle`).
    pub(in crate::game) carried_motion: HashMap<u32, Vec3>,
    /// The cooldown a carrying vehicle left with. Vanilla's copy arrives in
    /// the same tick (`Entity.restoreFrom`), so the source level ticking
    /// while the destination loads must not run it down.
    pub carried_cooldown: HashMap<u32, i32>,
    /// Where a carrying vehicle stood then: its plan is taken from there
    /// (`vehicle_plan`), as vanilla's is, not from where its rider's own tick
    /// has moved it on to since.
    pub(in crate::game) carried_at: HashMap<u32, Vec3>,
    pub(in crate::game) loaded: bool,
    pub(in crate::game) dirty: bool,
}

impl Portals {
    pub(in crate::game::server_side) fn swap_level(&mut self, other: &mut PortalLevelState) {
        std::mem::swap(&mut self.level, other);
    }
}

pub(in crate::game::server_side) fn rotate_y(v: Vec3, degrees: f32) -> Vec3 {
    // Vec3.yRot((float)Math.toRadians(degrees))
    let angle = f64::from(degrees.to_radians());
    let (cos, sin) = (
        f64::from(sunrise_core::geometry::trig::cos(angle)),
        f64::from(sunrise_core::geometry::trig::sin(angle)),
    );
    Vec3::new(v.x * cos + v.z * sin, v.y, v.z * cos - v.x * sin)
}
/// Whether a projectile is an arrow, which goes through a portal like the
/// other entities.
pub(in crate::game::server_side) fn is_arrow(p: &sunrise_sim::projectiles::Projectile) -> bool {
    matches!(
        p.kind,
        sunrise_sim::projectiles::ProjectileKind::Arrow { .. }
    )
}
/// The projectiles besides arrows that a portal sends on: the thrown items
/// and fireballs a chunk saves. A pearl has its own rules (it keeps its owner's
/// dimension) and a wind charge is not saved, so both stay.
pub(in crate::game::server_side) fn is_portal_projectile(
    p: &sunrise_sim::projectiles::Projectile,
) -> bool {
    use sunrise_sim::projectiles::ProjectileKind;
    !is_arrow(p)
        && !matches!(
            p.kind,
            ProjectileKind::EnderPearl
                | ProjectileKind::WindCharge
                | ProjectileKind::BreezeWindCharge
        )
        && sunrise_sim::entity_nbt::saved_with_chunk(p)
}
/// Width and height of a projectile that goes through a portal.
pub(in crate::game::server_side) fn projectile_box(
    p: &sunrise_sim::projectiles::Projectile,
) -> (f32, f32) {
    if is_arrow(p) {
        (
            sunrise_sim::entities::arrows::WIDTH,
            sunrise_sim::entities::arrows::HEIGHT,
        )
    } else {
        let size = p.kind.size() as f32;
        (size, size)
    }
}
/// `Entity.calculatePassengerTransition`: the riders under `tag`'s
/// `Passengers`, and theirs, keep their place on the vehicle: they move by
/// what it moved and turn by what it turned.
pub(in crate::game::server_side) fn move_passengers(tag: &mut Tag, by: Vec3, turn: f32) {
    let Tag::Compound(c) = tag else {
        return;
    };
    let Some(Tag::List(riders)) = c.get_mut(&"Passengers".into()) else {
        return;
    };
    for rider in riders {
        if let Some(at) = sunrise_sim::entity_nbt::position(rider)
            && let Tag::Compound(r) = rider
        {
            r.insert(
                "Pos".into(),
                doubles([at.x + by.x, at.y + by.y, at.z + by.z]),
            );
            let [yaw, pitch] = sunrise_sim::entity_nbt::rotation(rider);
            if let Tag::Compound(r) = rider {
                r.insert(
                    "Rotation".into(),
                    Tag::List(vec![
                        Tag::Float((yaw + turn).to_bits()),
                        Tag::Float(pitch.to_bits()),
                    ]),
                );
            }
        }
        move_passengers(rider, by, turn);
    }
}
pub fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(values.iter().map(|v| Tag::Double(v.to_bits())).collect())
}
/// Whether a `width` by `height` box moving from `from` to `to` meets the End
/// portal at `pos`: `Entity.collidedWithShapeMovingFrom` against its
/// entity-inside shape, y 6/16..12/16 of the block.
pub(in crate::game::server_side) fn touches_end_portal(
    from: Vec3,
    to: Vec3,
    width: f32,
    height: f32,
    pos: BlockPos,
) -> bool {
    let half = f64::from(width) / 2.0;
    let start = Aabb::new(
        Vec3::new(from.x - half, from.y, from.z - half),
        Vec3::new(from.x + half, from.y + f64::from(height), from.z + half),
    );
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let shape = Aabb::new(
        Vec3::new(x, y + 0.375, z),
        Vec3::new(x + 1.0, y + 0.75, z + 1.0),
    );
    start.collided_along_vector(to.subtract(from), &[shape])
}
/// `PositionMoveRotation.calculateAbsolute` for an End portal's transition
/// of an entity facing `[yaw, pitch]`: into the End it faces west and keeps
/// its pitch (`Relative.X_ROT`); out of it both turn by the world spawn's
/// angles (`Relative.ROTATION`). The pitch stays within ±90.
pub(in crate::game) fn end_portal_rotation(
    into_end: bool,
    [yaw, pitch]: [f32; 2],
    spawn: [f32; 2],
) -> [f32; 2] {
    let (yaw, pitch) = if into_end {
        // Direction.WEST.toYRot().
        (90.0, pitch)
    } else {
        (yaw + spawn[0], pitch + spawn[1])
    };
    [yaw, pitch.clamp(-90.0, 90.0)]
}
/// Apply a resolved destination to the entity tree without resetting its cooldown.
pub(in crate::game::server_side) fn set_arrival_pose(
    tag: &mut Tag,
    at: Vec3,
    motion: Vec3,
    [yaw, pitch]: [f32; 2],
    yaw_turn: f32,
) {
    if let Some(was) = sunrise_sim::entity_nbt::position(tag) {
        move_passengers(tag, at.subtract(was), yaw_turn);
    }
    if let Tag::Compound(c) = tag {
        c.insert("Pos".into(), doubles([at.x, at.y, at.z]));
        c.insert("Motion".into(), doubles([motion.x, motion.y, motion.z]));
        c.insert(
            "Rotation".into(),
            Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(pitch.to_bits())]),
        );
        // PortalCooldown keeps what setPortalCooldown gave it before
        // the teleport (`send_through_portal`), copied by restoreFrom.
    }
}

/// A waiting entity as `sunrise_portal_arrivals.dat` keeps it.
pub fn arrival_tag(a: &Arrival) -> Tag {
    let p = &a.plan;
    Tag::compound([
        ("dimension", Tag::String(p.dim.id().into())),
        ("x", Tag::Int(p.approximate.x)),
        ("y", Tag::Int(p.approximate.y)),
        ("z", Tag::Int(p.approximate.z)),
        ("x_axis", Tag::Int(i32::from(p.entry_x_axis))),
        ("right", Tag::Double(p.offset.x.to_bits())),
        ("up", Tag::Double(p.offset.y.to_bits())),
        ("forward", Tag::Double(p.offset.z.to_bits())),
        ("width", Tag::Float(p.width.to_bits())),
        ("height", Tag::Float(p.height.to_bits())),
        ("end", Tag::Int(i32::from(p.end))),
        ("from_end", Tag::Int(i32::from(p.from_end))),
        ("entity", a.tag.clone()),
    ])
}
/// The waiting entity `arrival_tag` wrote.
pub fn arrival_from_tag(a: &Tag) -> Option<Arrival> {
    let int = |k: &str| match a.get(k) {
        Some(Tag::Int(v)) => Some(*v),
        _ => None,
    };
    let float = |k: &str| match a.get(k) {
        Some(Tag::Float(v)) => Some(f32::from_bits(*v)),
        _ => None,
    };
    let double = |k: &str| match a.get(k) {
        Some(Tag::Double(v)) => Some(f64::from_bits(*v)),
        _ => None,
    };
    let dim = Dim::from_id(&sunrise_sim::save::text(a.get("dimension"))?);
    let (Some(x), Some(y), Some(z), Some(tag)) = (int("x"), int("y"), int("z"), a.get("entity"))
    else {
        return None;
    };
    Some(Arrival {
        tnt_used_portal: false,
        transferred: None,
        plan: Plan {
            dim,
            approximate: BlockPos::new(x, y, z),
            entry_x_axis: int("x_axis").unwrap_or(1) != 0,
            offset: Vec3::new(
                double("right").unwrap_or(0.5),
                double("up").unwrap_or(0.0),
                double("forward").unwrap_or(0.0),
            ),
            width: float("width").unwrap_or(0.25),
            height: float("height").unwrap_or(0.25),
            end: int("end").unwrap_or(0) != 0,
            // An End portal's entry always leads into the End.
            from_end: int("from_end").map_or(dim != Dim::End, |v| v != 0),
        },
        tag: tag.clone(),
    })
}

/// Keep an explicitly captured counter. Old archives without a positive counter
/// retain the historical fallback; their migration needs separate evidence.
pub(in crate::game::server_side) fn preserve_arrival_cooldown(tag: &mut Tag) {
    if let Tag::Compound(fields) = tag
        && !matches!(fields.get(&"PortalCooldown".into()), Some(Tag::Int(delay)) if *delay > 0)
    {
        fields.insert("PortalCooldown".into(), Tag::Int(ENTITY_DELAY));
    }
}

impl crate::game::ServerGame<'_> {
    /// The world border's extent.
    pub(in crate::game::server_side) fn border_bounds(&self) -> BorderBounds {
        self.border_bounds_of(self.common.dim)
    }
    /// The extent of `dim`'s own border (`ServerLevel.getWorldBorder`), the level in place or a
    /// parked one.
    pub(in crate::game::server_side) fn border_bounds_of(&self, dim: Dim) -> BorderBounds {
        let border = if dim == self.common.dim {
            &self.common.border
        } else {
            self.server
                .levels
                .0
                .parked_border(dim)
                .unwrap_or(&self.common.border)
        };
        PortalSide::bounds_of(border)
    }
    /// The level in place as a side of the portal search.
    pub(in crate::game::server_side) fn in_place_side(&self) -> PortalSide<'_> {
        PortalSide {
            dim: self.common.dim,
            world: &self.common.world,
            border: &self.common.border,
        }
    }
    /// The loaded level of `dim` as a side of the portal search: the level in place or a
    /// parked one, None for a level that is not open. Reads no saved data.
    pub fn portal_side(&self, dim: Dim) -> Option<PortalSide<'_>> {
        if dim == self.common.dim {
            return Some(self.in_place_side());
        }
        Some(PortalSide {
            dim,
            world: self.server.levels.0.parked_world(dim)?,
            border: self.server.levels.0.parked_border(dim)?,
        })
    }
    /// `ServerLevel.isAllowedToEnterPortal`.
    pub(in crate::game) fn may_enter(&self, target: Dim) -> bool {
        target != Dim::Nether
            || self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::ALLOW_ENTERING_NETHER_USING_PORTALS)
    }
    /// The plan of an entity of `width` by `height` at `at` going through the
    /// portal at `entry` (`getDimensionTransitionFromExit` and the scaled,
    /// clamped exit of `getPortalDestination`).
    pub fn portal_plan(
        &self,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
    ) -> Plan {
        self.portal_plan_from(
            &self.in_place_side(),
            entry,
            at,
            width,
            height,
            reset_forward,
        )
    }
    /// [`Self::portal_plan`] for a portal in `side`'s level.
    pub(in crate::game) fn portal_plan_from(
        &self,
        side: &PortalSide<'_>,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
    ) -> Plan {
        let target = if side.dim == Dim::Nether {
            Dim::Overworld
        } else {
            Dim::Nether
        };
        let state = side.world.block(entry.x, entry.y, entry.z);
        let b = self.common.res.behaviours();
        let (entry_x_axis, offset) = match b.portal_axis(state) {
            Some(x_axis) => {
                let area = largest_rectangle_around(
                    entry,
                    if x_axis { Axis::X } else { Axis::Z },
                    21,
                    Axis::Y,
                    21,
                    |p| side.world.block(p.x, p.y, p.z) == state,
                );
                let mut offset = relative_position(area, x_axis, at, width, height);
                if reset_forward {
                    offset.z = 0.0;
                }
                (x_axis, offset)
            }
            None => (true, Vec3::new(0.5, 0.0, 0.0)),
        };
        // DimensionType.getTeleportationScale: the coordinate scales of the two levels.
        let scale = sunrise_world::dimension_type::DimensionFacts::teleportation_scale(
            self.common.dimension_type_of(side.dim),
            self.common.dimension_type_of(target),
        );
        Plan {
            dim: target,
            // getPortalDestination clamps to the border of the level it leads to.
            approximate: self
                .border_bounds_of(target)
                .clamp(at.x * scale, at.y, at.z * scale),
            entry_x_axis,
            offset,
            width,
            height,
            end: false,
            from_end: false,
        }
    }
    /// Whether entity `id` may take `plan`'s portal: the rule on entering its
    /// dimension, then the mods (`entity_travel_to_dimension`).
    pub(in crate::game::server_side) fn may_travel_through(
        &mut self,
        id: u32,
        plan: &Plan,
    ) -> bool {
        self.may_enter(plan.dim)
            && self.entity_may_travel(
                id,
                plan.dim,
                super::server_travel::TravelCause::of_plan(plan),
            )
            && !self.general_transfer_conflicts(id, plan.dim)
    }
    /// The plan of an item or mob going through the portal block at `entry`:
    /// an End portal's fixed destination, else the Nether portal's.
    pub(in crate::game::server_side) fn entity_plan(
        &self,
        entry: BlockPos,
        at: Vec3,
        width: f32,
        height: f32,
        reset_forward: bool,
    ) -> Plan {
        if !self.is_end_portal(self.common.world.block(entry.x, entry.y, entry.z)) {
            return self.portal_plan(entry, at, width, height, reset_forward);
        }
        let spawn = self.common.level.world_spawn.unwrap_or_else(|| {
            self.common.spawn.map_or([0, 64, 0], |s| {
                [s.x.floor() as i32, s.y.floor() as i32, s.z.floor() as i32]
            })
        });
        Plan::end_portal(
            self.common.dim,
            self.world_spawn_level(),
            BlockPos::new(spawn[0], spawn[1], spawn[2]),
            width,
            height,
        )
    }
    pub(in crate::game::server_side) fn is_end_portal(
        &self,
        state: sunrise_world::registry::BlockStateId,
    ) -> bool {
        &*self.common.res.facts().get(state).name == "minecraft:end_portal"
    }
    /// Where an item or mob through an End portal lands once `plan`'s level
    /// has loaded around it: the bottom centre of the End's spawn point,
    /// above the platform built below it (`EndPlatformFeature.createEndPlatform`);
    /// out of the End, the top of the world spawn's column in its level
    /// (`Entity.adjustSpawnLocation`).
    pub(in crate::game::server_side) fn end_portal_exit(&mut self, plan: &Plan) -> Vec3 {
        let p = plan.approximate;
        let centre = Vec3::new(f64::from(p.x) + 0.5, f64::from(p.y), f64::from(p.z) + 0.5);
        if !plan.from_end {
            // In the End the arrival only builds the platform: no spawn search.
            if let Err(e) = self.end_arrival(true, centre, &mut None) {
                log::error!("End platform: {e}");
            }
            return centre;
        }
        let y = self.common.motion_top(p.x, p.z);
        Vec3::new(centre.x, f64::from(y), centre.z)
    }
    /// The nether portal blocks of the chunks within `radius` of `center`
    /// in `side` (the points of interest `PortalForcer` searches): loaded
    /// chunks as they are; the others as saved in `save` (each read once until
    /// it is saved again), or none without one; chunks never generated have none.
    pub(in crate::game::server_side) fn portal_blocks(
        &self,
        side: &PortalSide<'_>,
        save: Option<&sunrise_sim::save::SaveDir>,
        center: BlockPos,
        radius: i32,
    ) -> Vec<BlockPos> {
        let b = self.common.res.behaviours();
        let is_portal = |state| b.portal_axis(state).is_some();
        let (cx, cz) = (center.x >> 4, center.z >> 4);
        let mut out = Vec::new();
        for (x, z) in PortalSide::search_chunks(cx, cz, radius) {
            match side.world.chunks.get(&(x, z)) {
                Some(c) => out.extend(c.blocks_where(is_portal)),
                None => {
                    if let Some(save) = save {
                        out.extend_from_slice(&save.saved_portal_blocks(
                            x,
                            z,
                            self.common.pack.assets.registry,
                            world_biomes!(self),
                            is_portal,
                        ));
                    }
                }
            }
        }
        out
    }
    /// `PortalForcer.findClosestPortalPosition` and the rectangle around it,
    /// for `plan` in the loaded dimension; builds nothing.
    pub(in crate::game::server_side) fn find_exit_portal(
        &self,
        plan: &Plan,
    ) -> Option<(BlockPos, FoundRectangle)> {
        self.find_portal_in(&self.in_place_side(), Some(&self.server.save.0), plan)
    }
    /// [`Self::find_exit_portal`] in `side`'s level, reading the chunks that are not
    /// loaded from `save` when it is given.
    pub(in crate::game) fn find_portal_in(
        &self,
        side: &PortalSide<'_>,
        save: Option<&sunrise_sim::save::SaveDir>,
        plan: &Plan,
    ) -> Option<(BlockPos, FoundRectangle)> {
        let to_nether = plan.dim == Dim::Nether;
        let radius = PortalSide::search_radius(to_nether);
        let border = PortalSide::bounds_of(side.border);
        let portals = self.portal_blocks(side, save, plan.approximate, radius);
        let (min_section, max_section) = if to_nether { (0, 15) } else { (-4, 19) };
        let found = closest_portal(
            &portals,
            plan.approximate,
            to_nether,
            &border,
            min_section,
            max_section,
        )?;
        let state = side.world.block(found.x, found.y, found.z);
        let x_axis = self
            .common
            .res
            .behaviours()
            .portal_axis(state)
            .unwrap_or(true);
        let rectangle = largest_rectangle_around(
            found,
            if x_axis { Axis::X } else { Axis::Z },
            21,
            Axis::Y,
            21,
            |p| side.world.block(p.x, p.y, p.z) == state,
        );
        Some((found, rectangle))
    }
    /// The exit portal of `plan` in the loaded dimension: the closest one
    /// within reach, else one built by `PortalForcer.createPortal`.
    pub fn nether_exit_portal(&mut self, plan: &Plan) -> Option<FoundRectangle> {
        if let Some((found, rectangle)) = self.find_exit_portal(plan) {
            // NetherPortalBlock.getExitPortal: the ticket goes on the chunk
            // of the portal found.
            self.place_portal_ticket((found.x >> 4, found.z >> 4));
            return Some(rectangle);
        }
        let created = self.create_exit_portal(plan);
        if let Some(exit) = created {
            // A portal built for the entity: the ticket goes on the chunk it
            // arrives in (`TeleportTransition.PLACE_PORTAL_TICKET`).
            let (at, _) = self.arrival(plan, exit);
            self.place_portal_ticket(Self::chunk_of(at));
        }
        created
    }
    /// `PortalForcer.createPortal` for `plan` in the loaded dimension, then the
    /// `portal_create` hook, which hears a portal whose blocks are in the world.
    pub(in crate::game) fn create_exit_portal(&mut self, plan: &Plan) -> Option<FoundRectangle> {
        let to_nether = plan.dim == Dim::Nether;
        let border = self.border_bounds();
        let logical = if to_nether { 128 } else { 384 };
        let (approximate, x_axis) = (plan.approximate, plan.entry_x_axis);
        let created = self.with_level(|b, level, ticks| {
            b.create_portal(level, ticks, approximate, x_axis, &border, logical)
        });
        let _ = self.server_process_level_events();
        if let Some(exit) = created {
            let dim = if to_nether {
                "minecraft:the_nether"
            } else {
                "minecraft:overworld"
            };
            let corner = exit.min_corner;
            self.native_portal_create(dim, [corner.x, corner.y, corner.z]);
        }
        created
    }
    /// `ChunkPos.containing`: the chunk a position is in.
    pub(in crate::game::server_side) fn chunk_of(at: Vec3) -> (i32, i32) {
        ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4)
    }
    /// `Entity.placePortalTicket`: a `TicketType.PORTAL` ticket of radius 3
    /// on `chunk` in the level in place, which keeps the area running for 300
    /// ticks with no player in it (the entity that just came through ticks
    /// there, and goes back through the portal when its cooldown ends).
    /// Only a server holds levels with tickets of their own.
    pub(in crate::game::server_side) fn place_portal_ticket(&mut self, chunk: (i32, i32)) {
        if !self.common.options.execution_role.is_client() {
            crate::game::state_seam::LevelWrite::active(self).add_portal(chunk);
        }
    }

    /// `NetherPortalBlock.createDimensionTransition`: the arrival position
    /// and the yaw turned by.
    pub fn arrival(&self, plan: &Plan, exit: FoundRectangle) -> (Vec3, f32) {
        self.arrival_in(&self.in_place_side(), plan, exit)
    }
    /// [`Self::arrival`] in `side`'s level.
    pub(in crate::game) fn arrival_in(
        &self,
        side: &PortalSide<'_>,
        plan: &Plan,
        exit: FoundRectangle,
    ) -> (Vec3, f32) {
        let b = self.common.res.behaviours();
        let corner = exit.min_corner;
        let exit_x_axis = b
            .portal_axis(side.world.block(corner.x, corner.y, corner.z))
            .unwrap_or(true);
        let (bottom, rotation) = exit_position(
            exit,
            exit_x_axis,
            plan.entry_x_axis,
            plan.offset,
            plan.width,
            plan.height,
        );
        let border = PortalSide::bounds_of(side.border);
        let at = collision_free_position(bottom, plan.width, plan.height, &border, |p| {
            b.collision_shape(side.world.block(p.x, p.y, p.z))
                .map(|s| s.moved(Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z))))
        });
        (at, rotation)
    }

    // ---- the player ----

    /// Where to wait for the destination of `plan` to load, once its level
    /// is open: the portal its points of interest lead to, or the
    /// approximate exit.
    pub(in crate::game::server_side) fn arrival_centre(&self, plan: &Plan) -> Vec3 {
        let to_nether = plan.dim == Dim::Nether;
        let portals = self.portal_blocks(
            &self.in_place_side(),
            Some(&self.server.save.0),
            plan.approximate,
            PortalSide::search_radius(to_nether),
        );
        let (min_section, max_section) = if to_nether { (0, 15) } else { (-4, 19) };
        let border = self.border_bounds();
        let found = closest_portal(
            &portals,
            plan.approximate,
            to_nether,
            &border,
            min_section,
            max_section,
        );
        let centre = found.unwrap_or(plan.approximate);
        Vec3::new(
            f64::from(centre.x) + 0.5,
            f64::from(centre.y),
            f64::from(centre.z) + 0.5,
        )
    }

    // ---- other entities ----

    /// Positions before the entities move this tick, and `Entity.handlePortal`
    /// at the start of their tick: an item or mob that stayed in a portal
    /// goes through (transition time 0) and waits for its dimension.
    pub fn handle_entity_portals(&mut self) {
        self.handle_portals(false, false);
    }
    /// `Entity.handlePortal` of the boats and minecarts, which `tick_boats`
    /// and `tick_carts` move: it runs before them, from the position they
    /// ended the last tick at, as the start of a vehicle's own tick does.
    pub fn handle_vehicle_portals(&mut self) {
        self.handle_portals(true, false);
    }
    pub fn handle_portals(&mut self, vehicles: bool, after_move: bool) {
        if !self.common.is_logical_server() {
            return;
        }
        self.load_portal_arrivals();
        let mut leaving: Vec<(u32, BlockPos)> = Vec::new();
        // Positions before the entities move, and (only for an entity in a
        // portal, or cooling down from one, which has a state here) whether it
        // can use one: asking every entity on every tick is not worth it. The
        // vehicles' pass opens the tick and the other kinds' pass follows, so
        // each walk takes only its own group.
        let mut before = std::mem::take(&mut self.server.portals.before);
        if vehicles {
            before.clear();
        }
        let mut ids: Vec<(u32, bool, i32)> = Vec::new();
        // Portal handling runs only in entity-ticking chunks; retain frozen
        // states while their entities are outside the simulation distance.
        let entity_ticking = self.entity_ticking_area();
        let frozen = self.mobs_below_off_level();
        let tracked = &self.server.portals.level.entities;
        let mut present = std::collections::HashSet::new();
        for_each_entity!(entity_lists_of!(self), entity => {
            let can_sweep = entity.sweeps_portals();
            let has_portal_state = tracked.contains_key(&entity.id());
            if has_portal_state {
                present.insert(entity.id());
            }
            // Entity.processPortalCooldown still runs for entities this
            // portal pass cannot send, such as an ender pearl.
            if entity.is_vehicle() == vehicles
                && entity.portal_after_move() == after_move
                && (can_sweep || has_portal_state)
            {
                let at = entity.position();
                if frozen.contains(&entity.id()) || !entity_ticking(at.x.floor() as i32, at.z.floor() as i32) {
                    continue;
                }
                if can_sweep && entity.portal_from().is_none() {
                    before.insert(entity.id(), entity.position());
                }
                if has_portal_state {
                    ids.push((
                        entity.id(),
                        can_sweep && entity.can_use_portal(self),
                        self.dimension_changing_delay(entity.id()),
                    ));
                }
            }
        });
        self.server.portals.before = before;
        self.server
            .portals
            .level
            .entities
            .retain(|id, _| present.contains(id));
        // SulfurCube.tickFuse runs before Entity.handlePortal. A cube removed
        // there must neither decrement its cooldown nor travel before its blast.
        let removed_before_portal: std::collections::HashSet<u32> = self
            .common
            .entities
            .mobs
            .iter()
            .filter(|_| !vehicles)
            .filter(|m| sunrise_sim::mobs::sulfur_cube::removes_before_portal_tick(m))
            .map(|m| m.core.id)
            .collect();
        for (id, allowed, delay) in ids {
            if removed_before_portal.contains(&id) {
                continue;
            }
            let Some(state) = self.server.portals.level.entities.get_mut(&id) else {
                continue;
            };
            if let Some(entry) = state.handle(allowed, 0, delay) {
                leaving.push((id, entry));
            }
            if state.cooldown == 0 && state.process.is_none() {
                self.server.portals.level.entities.remove(&id);
            }
        }
        for (id, entry) in leaving {
            // `Entity.teleportCrossDimension` carries the passengers: a
            // vehicle server players ride takes them along.
            if self.server.lan.as_ref().is_some_and(|host| {
                host.hub.guests.iter().any(|guest| {
                    guest
                        .vehicle
                        .is_some_and(|mount| self.vehicle_tree_contains_mount(id, mount))
                })
            }) {
                let cooldown = self
                    .server
                    .portals
                    .level
                    .entities
                    .get(&id)
                    .map_or(0, |s| s.cooldown);
                self.server.portals.carried_cooldown.insert(id, cooldown);
                if let Some(c) = self.common.entities.carts.iter().find(|c| c.core.id == id) {
                    self.server
                        .portals
                        .carried_motion
                        .insert(id, c.core.velocity);
                    self.server.portals.carried_at.insert(id, c.core.position);
                } else if let Some(b) = self.common.entities.boats.iter().find(|b| b.core.id == id)
                {
                    self.server.portals.carried_at.insert(id, b.core.position);
                } else if let Some(m) = self.common.entities.mobs.iter().find(|m| m.core.id == id) {
                    self.server.portals.carried_at.insert(id, m.core.position);
                }
                self.server
                    .portals
                    .carrying
                    .push((self.common.dim, id, entry));
            } else {
                self.send_through_portal(id, entry);
            }
        }
    }
    /// `Entity.load`: the saved `PortalCooldown` (an entity that just came
    /// through stands in its exit portal for 300 ticks without going back).
    pub(in crate::game::server_side) fn restore_portal_cooldown(&mut self, id: u32, tag: &Tag) {
        if let Some(cooldown) = tag
            .get("PortalCooldown")
            .and_then(sunrise_game_data::nbt_path::int_value)
            && cooldown != 0
        {
            self.server.portals.level.entities.insert(
                id,
                PortalState {
                    cooldown,
                    process: None,
                },
            );
        }
    }
    /// `Entity.load` on a live entity (`/data merge`): `portalCooldown` is the
    /// compound's (0 when it has none), and the portal process is kept.
    pub(in crate::game::server_side) fn merge_portal_cooldown(&mut self, id: u32, tag: &Tag) {
        if let Some(portal) = self.server.portals.level.entities.get_mut(&id) {
            portal.cooldown = tag
                .get("PortalCooldown")
                .and_then(sunrise_game_data::nbt_path::int_value)
                .unwrap_or(0);
        } else {
            self.restore_portal_cooldown(id, tag);
        }
    }
    /// `Entity.saveWithoutId` writes the live `PortalCooldown`: the countdown
    /// `Entity.processPortalCooldown` ticks down, not the value the entity was
    /// loaded with. Every entity that can stand in a portal takes it from the
    /// portal state, as the projectile writer does. An entity the portal
    /// state does not know is not on a cooldown, and writes 0.
    pub(in crate::game::server_side) fn save_portal_cooldown(&self, id: u32, tag: &mut Tag) {
        sunrise_sim::nether_portal::put_portal_cooldown(
            tag,
            sunrise_sim::nether_portal::portal_cooldown(&self.server.portals.level.entities, id),
        );
    }
    /// `Entity.saveWithoutId`: the modeled non-arrow projectile codecs
    /// share the live cooldown between command reads and chunk writes.
    pub(in crate::game::server_side) fn save_projectile_portal_cooldown(
        &self,
        projectile: &sunrise_sim::projectiles::Projectile,
        tag: &mut Tag,
    ) {
        if projectile.arrow.is_none()
            && let Tag::Compound(fields) = tag
        {
            let cooldown = self
                .server
                .portals
                .level
                .entities
                .get(&projectile.core.id)
                .map_or(0, |portal| portal.cooldown);
            fields.insert("PortalCooldown".into(), Tag::Int(cooldown));
        }
    }
    /// `Entity.getDimensionChangingDelay`, by class: boats and minecarts
    /// (`VehicleEntity`) always 10, projectiles (`Projectile`) 2; any other
    /// entity takes its first passenger's delay when that is a server player
    /// (`Player.getDimensionChangingDelay`), else 300.
    pub fn dimension_changing_delay(&self, id: u32) -> i32 {
        if self.common.entities.boats.iter().any(|b| b.core.id == id)
            || self.common.entities.carts.iter().any(|c| c.core.id == id)
            || self.server.lan_acting_entity == Some(id)
            || self
                .server
                .lan
                .iter()
                .flat_map(|h| &h.hub.guests)
                .any(|g| g.entity_id as u32 == id)
        {
            VEHICLE_DELAY
        } else if self
            .common
            .entities
            .projectiles
            .iter()
            .any(|p| p.core.id == id)
            || self
                .common
                .entities
                .tridents
                .iter()
                .any(|t| t.core.id == id)
            || self.common.entities.rockets.iter().any(|r| r.core.id == id)
        {
            PROJECTILE_DELAY
        } else if self
            .seated_passengers(id)
            .first()
            .is_some_and(|&(_, _, player)| player)
        {
            PLAYER_DELAY
        } else {
            ENTITY_DELAY
        }
    }
    /// `Entity.setAsInsidePortal` on an entity that is still on its portal
    /// cooldown, whatever the portal: the cooldown restarts and it stays.
    pub(in crate::game::server_side) fn restart_portal_cooldown(&mut self, id: u32) -> bool {
        if self
            .server
            .portals
            .level
            .entities
            .get(&id)
            .is_some_and(|state| state.cooldown > 0)
        {
            self.set_portal_cooldown(id);
            true
        } else {
            false
        }
    }
    /// `Entity.setPortalCooldown`: assign the passenger-dependent delay,
    /// leaving the existing portal process intact.
    pub fn set_portal_cooldown(&mut self, id: u32) {
        let delay = self.dimension_changing_delay(id);
        self.server
            .portals
            .level
            .entities
            .entry(id)
            .or_default()
            .cooldown = delay;
    }
    /// The rest of `NetherPortalBlock.randomTick` after a won roll: with a
    /// player close enough for spawning, a zombified piglin spawns on the block
    /// under the portal column when it is a valid spawn, plays its ambient
    /// sound (`EntityType.spawn`) and waits out a portal cooldown.
    pub fn portal_spawn(&mut self, pos: [i32; 3]) {
        // ChunkMap.anyPlayerCloseEnoughForSpawning: a non-spectator within 128
        // blocks of the chunk centre.
        let centre = [
            f64::from((pos[0] >> 4) * 16 + 8),
            f64::from((pos[2] >> 4) * 16 + 8),
        ];
        let close = self.level_players().iter().any(|p| {
            let (dx, dz) = (p.position.x - centre[0], p.position.z - centre[1]);
            !p.spectator && dx * dx + dz * dz < 16384.0
        });
        if !close {
            return;
        }
        let facts = self.common.res.facts();
        let mut y = pos[1];
        while &*facts.get(self.common.world.block(pos[0], y, pos[2])).name
            == "minecraft:nether_portal"
        {
            y -= 1;
        }
        // `BlockState.isValidSpawn(level, pos, ZOMBIFIED_PIGLIN)`: the same
        // per-state table the natural spawns read, so glowstone's 15 light and
        // bedrock's `isValidSpawn(never)` both refuse it.
        let w = self.mob_world_base(&[]);
        if !spawn_rules::is_valid_spawn(Species::ZombifiedPiglin, &w, pos[0], y, pos[2]) {
            return;
        }
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(y + 1),
            f64::from(pos[2]) + 0.5,
        ];
        if let Some(id) = self.spawn_mob(
            "minecraft:zombified_piglin",
            at,
            false,
            sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                sunrise_sim::mobs::spawn_rules::Reason::Structure,
            ),
        ) {
            // `EntityType.spawn` calls `Mob.playAmbientSound` once the mob is in
            // the level, before the cooldown below.
            let _ = self.mob_ambient(id);
            // setPortalCooldown: the new piglin does not travel at once.
            self.set_portal_cooldown(id);
        }
    }
    /// `Entity.canUsePortal(false)` for a primed TNT: it carries no mob.
    pub(in crate::game::server_side) fn tnt_can_use_portal(&self, id: u32) -> bool {
        // Id 0: not tracked yet, nothing to key its portal state by.
        id != 0
            && !self
                .common
                .entities
                .mobs
                .iter()
                .any(|m| m.extra.mount == Some(id))
    }
    /// `canUsePortal(false)` of a boat or minecart: it is nobody's passenger;
    /// the mobs riding it, and on a server the players, cross with it.
    pub(in crate::game::server_side) fn vehicle_can_use_portal(&self, id: u32) -> bool {
        // The window's player is moved by its own trip, not by the vehicle's.
        if self.common.riding == Some(id) {
            return false;
        }
        // Mob riders always go along; server players only on a server.
        !self.ridden_by_guest(id) || self.common.carries_riders()
    }
    /// The vehicles that went through a portal in `dim` with server players
    /// on them.
    pub(in crate::game::server_side) fn take_carrying(&mut self, dim: Dim) -> Vec<(u32, BlockPos)> {
        let (here, other) = std::mem::take(&mut self.server.portals.carrying)
            .into_iter()
            .partition(|(d, ..)| *d == dim);
        self.server.portals.carrying = other;
        here.into_iter().map(|(_, id, entry)| (id, entry)).collect()
    }
    /// The plan of vehicle `id` through the portal at `entry`: from its own
    /// position and size (`getPortalDestination(level, vehicle)`). A boat or
    /// minecart, like a mob, lands in the middle of the exit portal's depth
    /// (`AbstractBoat` and `AbstractMinecart.getRelativePortalPosition`).
    pub(in crate::game::server_side) fn vehicle_plan(
        &self,
        id: u32,
        entry: BlockPos,
    ) -> Option<Plan> {
        let at = |own: Vec3| {
            self.server
                .portals
                .carried_at
                .get(&id)
                .copied()
                .unwrap_or(own)
        };
        if let Some(m) = self.common.entities.mobs.iter().find(|m| m.core.id == id) {
            return Some(self.entity_plan(entry, at(m.core.position), m.width(), m.height(), true));
        }
        if let Some(b) = self.common.entities.boats.iter().find(|b| b.core.id == id) {
            let (width, height) = (
                sunrise_gameplay_common::game::boats_common::WIDTH as f32,
                sunrise_gameplay_common::game::boats_common::HEIGHT as f32,
            );
            return Some(self.entity_plan(entry, at(b.core.position), width, height, true));
        }
        let c = self
            .common
            .entities
            .carts
            .iter()
            .find(|c| c.core.id == id)?;
        let (width, height) = (
            super::minecarts::WIDTH as f32,
            super::minecarts::HEIGHT as f32,
        );
        Some(self.entity_plan(entry, at(c.core.position), width, height, true))
    }
    /// `NetherPortalBlock.entityInside` and `EndPortalBlock.entityInside`
    /// for the items, mobs, empty boats and minecarts, and arrows that moved
    /// this tick: the portal blocks their box swept through (an End portal's
    /// transition time is 0 too).
    pub fn find_entity_portals(&mut self) {
        self.find_portals(None);
        // AbstractArrow, ThrowableProjectile and AbstractHurtingProjectile apply
        // block effects before calling Entity.tick, so their refreshed cooldown
        // is decremented (or their new portal handled) in this same tick.
        self.handle_portals(false, true);
    }
    /// The same for the vehicles server players ride, once `tick_guests` has
    /// moved them: a ridden vehicle moves with its rider, after the other
    /// entities were swept, so without this pass its portal is found a tick
    /// late, from where it has already moved on to.
    pub fn find_ridden_vehicle_portals(&mut self, ridden: &[u32]) {
        if !ridden.is_empty() {
            self.find_portals(Some(ridden));
        }
    }
    pub(in crate::game::server_side) fn find_portals(&mut self, only: Option<&[u32]>) {
        if !self.common.is_logical_server() {
            return;
        }
        let ridden = if only.is_none() {
            self.guest_vehicles()
        } else {
            Vec::new()
        };
        // A trident or rocket in flight gets its id here, before the walk.
        if only.is_none() {
            for index in 0..self.common.entities.tridents.len() {
                let t = &self.common.entities.tridents[index];
                if !t.in_ground || t.previous != t.core.position {
                    super::entity_residency::assign_resident_core_id!(
                        self.common.entities.tridents,
                        index,
                        t,
                        &mut self.server.next_entity,
                        None
                    );
                }
            }
            for index in 0..self.common.entities.rockets.len() {
                let r = &self.common.entities.rockets[index];
                if r.attached_to.is_none() && !r.attached {
                    super::entity_residency::assign_resident_core_id!(
                        self.common.entities.rockets,
                        index,
                        r,
                        &mut self.server.next_entity,
                        None
                    );
                }
            }
        }
        let mut inside: Vec<(u32, BlockPos, i32)> = Vec::new();
        let mut portal_sections = std::mem::take(&mut self.common.portal_sections);
        // No loaded section has a portal state in its palette (nearly always): no
        // sweep below can meet a portal block, so the walk would find nothing.
        if !self.level_may_hold_portal(&mut portal_sections) {
            self.common.portal_sections = portal_sections;
            return;
        }
        // Only the entities that tick (in entity-ticking chunks) move, so only
        // they can have swept into a portal.
        let entity_ticking = self.entity_ticking_area();
        let frozen = self.mobs_below_off_level();
        // The first portal block each entity's box swept through since the
        // start of its tick (a stuck arrow that did not move enters none).
        for_each_entity!(entity_lists_of!(self), entity => {
            if !entity.sweeps_portals() {
                continue;
            }
            let (id, to) = (entity.id(), entity.position());
            if frozen.contains(&id) || !entity_ticking(to.x.floor() as i32, to.z.floor() as i32) {
                continue;
            }
            if !entity.portal_sweeps() || !entity.can_use_portal(self) {
                continue;
            }
            let swept_later = match only {
                Some(ids) => !ids.contains(&id),
                None => ridden.contains(&id),
            };
            if swept_later {
                continue;
            }
            let from = entity
                .portal_from()
                .unwrap_or_else(|| self.server.portals.before.get(&id).copied().unwrap_or(to));
            let Some((width, height)) = entity.portal_size() else {
                continue;
            };
            if let Some(pos) = self.swept_portal(from, to, width, height, &mut portal_sections) {
                inside.push((id, pos, self.dimension_changing_delay(id)));
            }
        });
        self.common.portal_sections = portal_sections;
        for (id, pos, delay) in inside {
            self.server
                .portals
                .level
                .entities
                .entry(id)
                .or_default()
                .set_inside(pos, delay);
        }
    }
    /// The first nether or End portal block an entity box swept through
    /// (`Entity.checkInsideBlocks`, whose first portal sets the entry).
    pub(in crate::game::server_side) fn swept_portal(
        &self,
        from: Vec3,
        to: Vec3,
        width: f32,
        height: f32,
        portal_sections: &mut sunrise_sim::portal_sections::PortalSections,
    ) -> Option<BlockPos> {
        let half = f64::from(width) / 2.0;
        let bounds = sunrise_core::geometry::Aabb::new(
            Vec3::new(to.x - half, to.y, to.z - half),
            Vec3::new(to.x + half, to.y + f64::from(height), to.z + half),
        )
        .deflate(Vec3::new(
            f64::from(1.0e-5_f32),
            f64::from(1.0e-5_f32),
            f64::from(1.0e-5_f32),
        ));
        // Every block the sweep visits lies in the box covering both ends.
        let reach = bounds
            .union_bounds(bounds.move_by(from.subtract(to)))
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        if !self.may_hold_portal(reach, portal_sections) {
            return None;
        }
        let mut found = None;
        let _ = sunrise_core::geometry::sweep_intersected_blocks(
            from,
            to,
            bounds,
            1_000_000,
            |p, _| {
                let state = self.common.world.block(p.x, p.y, p.z);
                if self.common.res.behaviours().portal_axis(state).is_some()
                    || (self.is_end_portal(state) && touches_end_portal(from, to, width, height, p))
                {
                    found = Some(p);
                    return false;
                }
                true
            },
        );
        found
    }
    /// Whether a section `reach` touches has a nether or End portal state in
    /// its palette: without one, no block there is a portal. Palette answers are
    /// kept per chunk across ticks (`portal_sections`); a box over many
    /// sections is not checked.
    pub(in crate::game::server_side) fn may_hold_portal(
        &self,
        reach: sunrise_core::geometry::Aabb,
        sections: &mut sunrise_sim::portal_sections::PortalSections,
    ) -> bool {
        use sunrise_level::section_mask::SectionMask;
        let (min, max) = (reach.min_position(), reach.max_position());
        if !min.is_finite() || !max.is_finite() {
            return true;
        }
        let (min, max) = (BlockPos::containing(min), BlockPos::containing(max));
        let top = self.common.world.layout().sections() as i32 - 1;
        let (x0, x1) = (min.x >> 4, max.x >> 4);
        let (z0, z1) = (min.z >> 4, max.z >> 4);
        let (y0, y1) = (
            ((min.y - self.common.world.bottom_y()) >> 4).clamp(0, top),
            ((max.y - self.common.world.bottom_y()) >> 4).clamp(0, top),
        );
        let count = (i64::from(x1) - i64::from(x0) + 1)
            * (i64::from(y1) - i64::from(y0) + 1)
            * (i64::from(z1) - i64::from(z0) + 1);
        if count > 64 {
            return true;
        }
        let y_mask = SectionMask::below(y1 as usize + 1).from(y0 as usize);
        let chunks = &self.common.world.chunks;
        (x0..=x1).any(|cx| {
            (z0..=z1).any(|cz| {
                chunks.get(&(cx, cz)).is_some_and(|chunk| {
                    let portals = sections.get((cx, cz), chunk, |v| self.is_portal_state(v));
                    !(portals & y_mask).is_empty()
                })
            })
        })
    }
    /// [`Self::may_hold_portal`] for the whole level: whether any loaded section has
    /// a nether or End portal state in its palette.
    pub(in crate::game::server_side) fn level_may_hold_portal(
        &self,
        sections: &mut sunrise_sim::portal_sections::PortalSections,
    ) -> bool {
        self.common.world.chunks.iter().any(|(&key, chunk)| {
            !sections
                .get(key, chunk, |v| self.is_portal_state(v))
                .is_empty()
        })
    }
    /// A nether or End portal state, by its id in a palette.
    pub(in crate::game::server_side) fn is_portal_state(&self, v: u32) -> bool {
        let state = sunrise_world::registry::BlockStateId(v);
        self.common.res.behaviours().portal_axis(state).is_some() || self.is_end_portal(state)
    }
    /// `Entity.teleportCrossDimension` away from the loaded dimension: the
    /// entity is saved and removed, and waits for its dimension to load.
    pub(in crate::game::server_side) fn remove_portal_vehicle_tree(&mut self, root: u32) {
        let tree = self.vehicle_tree_ids(root);
        #[cfg(feature = "state-digest")]
        crate::game::state_transcript::record_vehicle_tree_departures(
            self,
            &tree,
            Some("changed_dimension"),
        );
        self.extract_vehicle_rows_for_reconstruction(tree);
    }
    /// Where an entity that changes level alone stands, and the width and
    /// height of its box: an item, a primed TNT, a trident, a firework, an
    /// experience orb, or an arrow or other projectile a chunk saves
    /// (`is_portal_projectile`). None for every other entity: a mob, a boat or
    /// a minecart crosses as a vehicle tree with its riders.
    pub(in crate::game::server_side) fn lone_traveller_box(
        &self,
        id: u32,
    ) -> Option<(Vec3, f32, f32)> {
        if let Some(e) = self
            .common
            .entities
            .dropped
            .iter()
            .find(|e| e.core.id == id)
        {
            return Some((e.core.position, 0.25, 0.25));
        }
        if let Some(t) = self.common.entities.tnts.iter().find(|t| t.core.id == id) {
            return Some((t.core.position, 0.98, 0.98));
        }
        if let Some(t) = self
            .common
            .entities
            .tridents
            .iter()
            .find(|t| t.core.id == id)
        {
            return Some((t.core.position, 0.5, 0.5));
        }
        if let Some(r) = self
            .common
            .entities
            .rockets
            .iter()
            .find(|r| r.core.id == id)
        {
            return Some((r.core.position, 0.25, 0.25));
        }
        if let Some(o) = self.common.entities.orbs.iter().find(|o| o.core.id == id) {
            return Some((o.core.position, 0.5, 0.5));
        }
        let entity = self.entity(id)?;
        let target = self.native_entity_target(entity)?;
        if matches!(
            target,
            super::commands::Target::Stand(_)
                | super::commands::Target::Frame(_)
                | super::commands::Target::Painting(_)
                | super::commands::Target::Falling(_)
                | super::commands::Target::Cushion(_)
                | super::commands::Target::Other(_)
                | super::commands::Target::Fangs(_)
                | super::commands::Target::Crystal(_)
                | super::commands::Target::Dragon(_)
                | super::commands::Target::Spawner(_)
                | super::commands::Target::Cloud(_)
                | super::commands::Target::Bolt(_)
        ) {
            let at = self.target_position(target)?;
            let [width, height] = self.entity_dimensions(entity)?;
            return Some((Vec3::new(at[0], at[1], at[2]), width as f32, height as f32));
        }
        let p = self
            .common
            .entities
            .projectiles
            .iter()
            .find(|p| p.core.id == id && (is_arrow(p) || is_portal_projectile(p)))?;
        let (width, height) = projectile_box(p);
        Some((p.core.position, width, height))
    }
    /// `Entity.teleportCrossDimension` for an entity that changes level alone
    /// (`lone_traveller_box`): its saved compound, with its attachments, and
    /// the live state its copy takes over (`restoreFrom`), as it leaves the
    /// level in place (`removeAfterChangingDimensions`). None, with the entity
    /// left where it is, for any other entity or a projectile with no saved
    /// form.
    pub(in crate::game::server_side) fn take_lone_traveller(
        &mut self,
        id: u32,
    ) -> Option<(Tag, super::entity_initialization::TransferredEntityState)> {
        use super::commands::Target;
        let entity = self.entity(id)?;
        let target = self.native_entity_target(entity)?;
        if matches!(
            target,
            Target::Stand(_)
                | Target::Frame(_)
                | Target::Painting(_)
                | Target::Falling(_)
                | Target::Cushion(_)
                | Target::Other(_)
                | Target::Fangs(_)
                | Target::Crystal(_)
                | Target::Dragon(_)
                | Target::Spawner(_)
                | Target::Cloud(_)
                | Target::Bolt(_)
        ) {
            let mut tag = self.command_target_nbt(target)?;
            // This path moves the body alone: its riders stay in the level, as
            // `removeAfterChangingDimensions` leaves them, and only the vehicle
            // tree path (`send_through_portal`) carries riders with a vehicle.
            // A read now builds the live `Passengers` tree, so drop it here: the
            // destination would otherwise recreate a rider that never moved.
            if let Tag::Compound(c) = &mut tag {
                c.remove(&"Passengers".into());
            }
            let encode_context = self.attachment_codec_context();
            super::persist::write_attachments(
                &mut tag,
                id,
                &self.common.entity_attachments,
                encode_context.as_ref(),
            );
            let state = self.take_transferred_entity_state(id);
            #[cfg(feature = "state-digest")]
            if crate::game::state_transcript::is_recording() {
                let kind: Option<String> = match target {
                    Target::Stand(_) => self
                        .common
                        .entities
                        .armor_stands
                        .iter()
                        .any(|e| e.core.id == id)
                        .then(|| "minecraft:armor_stand".to_owned()),
                    Target::Frame(_) => self
                        .common
                        .entities
                        .item_frames
                        .iter()
                        .find(|e| e.id == id)
                        .map(|e| e.kind().to_owned()),
                    Target::Painting(_) => self
                        .common
                        .entities
                        .paintings
                        .iter()
                        .any(|e| e.id == id)
                        .then(|| "minecraft:painting".to_owned()),
                    Target::Falling(_) => self
                        .common
                        .entities
                        .falling
                        .iter()
                        .any(|e| e.core.id == id)
                        .then(|| "minecraft:falling_block".to_owned()),
                    Target::Cushion(_) => self
                        .common
                        .entities
                        .cushions
                        .iter()
                        .any(|e| e.id == id)
                        .then(|| "minecraft:cushion".to_owned()),
                    Target::Other(_) => self
                        .server
                        .others
                        .0
                        .iter()
                        .find(|e| e.id == id)
                        .map(|e| e.kind.clone()),
                    Target::Fangs(_) => self
                        .common
                        .entities
                        .fangs
                        .list
                        .iter()
                        .any(|e| e.id == id)
                        .then(|| "minecraft:evoker_fangs".to_owned()),
                    Target::Crystal(_) => self
                        .common
                        .entities
                        .crystals
                        .iter()
                        .any(|e| e.id == id)
                        .then(|| "minecraft:end_crystal".to_owned()),
                    Target::Dragon(_) => self
                        .common
                        .entities
                        .dragon
                        .as_ref()
                        .filter(|d| d.id == id)
                        .map(|_| "minecraft:ender_dragon".to_owned()),
                    Target::Spawner(_) => self
                        .common
                        .entities
                        .ominous_spawners
                        .iter()
                        .any(|e| e.id == id)
                        .then(|| "minecraft:ominous_item_spawner".to_owned()),
                    Target::Cloud(_) => self
                        .common
                        .entities
                        .breath_clouds
                        .iter()
                        .any(|e| e.id == id)
                        .then(|| "minecraft:area_effect_cloud".to_owned()),
                    Target::Bolt(_) => self
                        .common
                        .entities
                        .bolts
                        .iter()
                        .any(|e| e.id == id)
                        .then(|| "minecraft:lightning_bolt".to_owned()),
                    _ => None,
                };
                if let Some(kind) = kind {
                    crate::game::state_transcript::record_departure(
                        self.common.dim,
                        id,
                        kind,
                        Some("changed_dimension"),
                    );
                }
            }
            // Remove only the resident body: no death, drops, or discard effects.
            match target {
                Target::Stand(_) => self
                    .common
                    .entities
                    .armor_stands
                    .retain(|e| e.core.id != id),
                Target::Frame(_) => self.common.entities.item_frames.retain(|e| e.id != id),
                Target::Painting(_) => self.common.entities.paintings.retain(|e| e.id != id),
                Target::Falling(_) => self.common.entities.falling.retain(|e| e.core.id != id),
                Target::Cushion(_) => self.common.entities.cushions.retain(|e| e.id != id),
                Target::Other(_) => self.server.others.0.retain(|e| e.id != id),
                Target::Fangs(_) => self.common.entities.fangs.list.retain(|e| e.id != id),
                Target::Crystal(_) => self.common.entities.crystals.retain(|e| e.id != id),
                Target::Dragon(_) => self.discard_resident_dragon(),
                Target::Spawner(_) => self.common.entities.ominous_spawners.retain(|e| e.id != id),
                Target::Cloud(_) => self.common.entities.breath_clouds.retain(|e| e.id != id),
                Target::Bolt(_) => self.common.entities.bolts.retain(|e| e.id != id),
                _ => unreachable!("lone traveller kind selected above"),
            }
            self.forget_entity(id);
            return Some((tag, state));
        }
        enum List {
            Item,
            Tnt,
            Trident,
            Rocket,
            Orb,
            Projectile,
        }
        let (mut tag, list, i) =
            if let Some(i) = self
                .common
                .entities
                .dropped
                .iter()
                .position(|e| e.core.id == id)
            {
                let uuid = self.uuid_for(id);
                let tag = sunrise_sim::entity_nbt::item_entity_to_nbt(
                    &self.common.entities.dropped[i],
                    uuid,
                    self.common.persist_raw(id),
                    self.items(),
                );
                (tag, List::Item, i)
            } else if let Some(i) = self
                .common
                .entities
                .tnts
                .iter()
                .position(|t| t.core.id == id)
            {
                (self.tnt_nbt(i), List::Tnt, i)
            } else if let Some(i) = self
                .common
                .entities
                .tridents
                .iter()
                .position(|t| t.core.id == id)
            {
                let uuid = self.uuid_for(id);
                let tag = self.common.entities.tridents[i].to_nbt(
                    uuid,
                    self.common.pack.assets.registry,
                    self.common.persist_raw(id),
                    self.common.res.items(),
                );
                (tag, List::Trident, i)
            } else if let Some(i) = self
                .common
                .entities
                .rockets
                .iter()
                .position(|r| r.core.id == id)
            {
                let uuid = self.uuid_for(id);
                let tag = self.common.entities.rockets[i].to_nbt(
                    uuid,
                    self.common.level.player_uuid,
                    self.common.persist_raw(id),
                    self.common.res.items(),
                );
                (tag, List::Rocket, i)
            } else if let Some(i) = self
                .common
                .entities
                .orbs
                .iter()
                .position(|o| o.core.id == id)
            {
                let uuid = self.uuid_for(id);
                let tag = sunrise_sim::entity_nbt::orb_to_nbt(&self.common.entities.orbs[i], uuid);
                (tag, List::Orb, i)
            } else {
                let i =
                    self.common.entities.projectiles.iter().position(|p| {
                        p.core.id == id && (is_arrow(p) || is_portal_projectile(p))
                    })?;
                let uuid = self.uuid_for(id);
                let p = &self.common.entities.projectiles[i];
                let in_block = p
                    .arrow
                    .as_ref()
                    .and_then(|a| a.last_state)
                    .map(|s| self.common.state_to_nbt(s));
                let raw = self.common.persist_raw(id);
                let tag = sunrise_sim::entity_nbt::arrow_to_nbt(
                    p,
                    uuid,
                    p.owner_uuid,
                    in_block,
                    raw,
                    self.common.res.items(),
                )
                .or_else(|| {
                    sunrise_sim::entity_nbt::fireball_to_nbt(
                        p,
                        uuid,
                        p.owner_uuid,
                        raw,
                        self.common.res.items(),
                    )
                })
                .or_else(|| {
                    sunrise_sim::entity_nbt::throwable_to_nbt(
                        p,
                        uuid,
                        p.owner_uuid,
                        raw,
                        self.common.res.items(),
                    )
                })?;
                (tag, List::Projectile, i)
            };
        let encode_context = self.attachment_codec_context();
        super::persist::write_attachments(
            &mut tag,
            id,
            &self.common.entity_attachments,
            encode_context.as_ref(),
        );
        let state = self.take_transferred_entity_state(id);
        match list {
            List::Item => {
                #[cfg(feature = "state-digest")]
                let _reason =
                    crate::game::state_transcript::override_departure_reason("changed_dimension");
                self.remove_dropped(i);
                self.detach_entity(id);
            }
            List::Tnt => {
                self.common.entities.tnts.remove(i);
                crate::game::record_departure!(
                    self.common.dim,
                    id,
                    "minecraft:tnt",
                    Some("changed_dimension")
                );
                self.forget_entity(id);
            }
            List::Trident => {
                self.common.entities.tridents.remove(i);
                crate::game::record_departure!(
                    self.common.dim,
                    id,
                    "minecraft:trident",
                    Some("changed_dimension")
                );
                self.forget_entity(id);
            }
            List::Rocket => {
                self.common.entities.rockets.remove(i);
                crate::game::record_departure!(
                    self.common.dim,
                    id,
                    "minecraft:firework_rocket",
                    Some("changed_dimension")
                );
                self.forget_entity(id);
            }
            List::Orb => {
                self.common.entities.orbs.remove(i);
                crate::game::record_departure!(
                    self.common.dim,
                    id,
                    "minecraft:experience_orb",
                    Some("changed_dimension")
                );
                self.forget_entity(id);
            }
            List::Projectile => {
                #[cfg(feature = "state-digest")]
                let kind = self.common.entities.projectiles[i].entity_type();
                self.common.entities.projectiles.remove(i);
                crate::game::record_departure!(
                    self.common.dim,
                    id,
                    kind,
                    Some("changed_dimension")
                );
                self.forget_entity(id);
            }
        }
        Some((tag, state))
    }

    pub fn send_through_portal(&mut self, id: u32, entry: BlockPos) {
        let arrivals = self.server.portals.arrivals.len();
        // `Entity.handlePortal`: setPortalCooldown before the teleport, which
        // restoreFrom copies to the arriving entity.
        let cooldown = self.dimension_changing_delay(id);
        if let Some((at, width, height)) = self.lone_traveller_box(id) {
            let living = self
                .common
                .entities
                .armor_stands
                .iter()
                .any(|stand| stand.core.id == id);
            let plan = self.entity_plan(entry, at, width, height, living);
            if !self.may_travel_through(id, &plan) {
                return;
            }
            let tnt_used_portal = self.common.entities.tnts.iter().any(|t| t.core.id == id);
            let Some((tag, state)) = self.take_lone_traveller(id) else {
                return;
            };
            self.server.portals.arrivals.push(Arrival {
                tnt_used_portal,
                plan,
                tag,
                transferred: Some(TransferredArrivalState::Entity(state)),
            });
            self.server.portals.dirty = true;
        } else if let Some(i) = self
            .common
            .entities
            .mobs
            .iter()
            .position(|m| m.core.id == id)
        {
            let m = &self.common.entities.mobs[i];
            let plan = self.entity_plan(entry, m.core.position, m.width(), m.height(), true);
            if !self.may_travel_through(id, &plan) {
                return;
            }
            let Some(mut tag) = self.vehicle_tree_nbt_for(id, true) else {
                return;
            };
            // Entity.removeAfterChangingDimensions drops the leash.
            if let Tag::Compound(c) = &mut tag {
                c.remove(&"leash".into());
            }
            let Some(state) = self.capture_vehicle_tree_state(id) else {
                return;
            };
            self.remove_portal_vehicle_tree(id);
            self.server.portals.arrivals.push(Arrival {
                tnt_used_portal: false,
                plan,
                tag,
                transferred: Some(TransferredArrivalState::VehicleTree(state)),
            });
            self.server.portals.dirty = true;
        } else if let Some(i) = self
            .common
            .entities
            .boats
            .iter()
            .position(|b| b.core.id == id)
        {
            let b = &self.common.entities.boats[i];
            let (width, height) = (
                sunrise_gameplay_common::game::boats_common::WIDTH as f32,
                sunrise_gameplay_common::game::boats_common::HEIGHT as f32,
            );
            let plan = self.entity_plan(entry, b.core.position, width, height, true);
            if !self.may_travel_through(id, &plan) {
                return;
            }
            self.common.release_vehicle_container(id);
            let Some(tag) = self.vehicle_tree_nbt_for(id, true) else {
                return;
            };
            let Some(state) = self.capture_vehicle_tree_state(id) else {
                return;
            };
            self.remove_portal_vehicle_tree(id);
            self.server.portals.arrivals.push(Arrival {
                tnt_used_portal: false,
                plan,
                tag,
                transferred: Some(TransferredArrivalState::VehicleTree(state)),
            });
            self.server.portals.dirty = true;
        } else if let Some(i) = self
            .common
            .entities
            .carts
            .iter()
            .position(|c| c.core.id == id)
        {
            let c = &self.common.entities.carts[i];
            let (width, height) = (
                super::minecarts::WIDTH as f32,
                super::minecarts::HEIGHT as f32,
            );
            let plan = self.entity_plan(entry, c.core.position, width, height, true);
            if !self.may_travel_through(id, &plan) {
                return;
            }
            self.common.release_vehicle_container(id);
            let Some(mut tag) = self.vehicle_tree_nbt_for(id, true) else {
                return;
            };
            // `PositionMoveRotation.of(this)` takes the cart's `getKnownMovement`.
            let m =
                super::vehicle_teleport::cart_known_movement(sunrise_sim::entity_nbt::motion(&tag));
            if let Tag::Compound(c) = &mut tag {
                c.insert("Motion".into(), doubles([m.x, m.y, m.z]));
            }
            let Some(state) = self.capture_vehicle_tree_state(id) else {
                return;
            };
            self.remove_portal_vehicle_tree(id);
            self.server.portals.arrivals.push(Arrival {
                tnt_used_portal: false,
                plan,
                tag,
                transferred: Some(TransferredArrivalState::VehicleTree(state)),
            });
            self.server.portals.dirty = true;
        }
        if self.server.portals.arrivals.len() > arrivals {
            if let Some(Arrival {
                tag: Tag::Compound(c),
                ..
            }) = self.server.portals.arrivals.last_mut()
            {
                c.insert("PortalCooldown".into(), Tag::Int(cooldown));
            }
            self.native_entity_portal(self.common.dim.id(), id, [entry.x, entry.y, entry.z]);
        }
    }

    /// Whether a portal arrival still needs this level, without collecting its chunks.
    pub(in crate::game) fn has_portal_arrivals(&self, dim: Dim) -> bool {
        self.server
            .portals
            .arrivals
            .iter()
            .any(|a| a.plan.dim == dim)
    }
    /// The chunks of the arrivals still waiting to land in `dim`, for the
    /// streaming `extra` areas that light them: vanilla's portal ticket
    /// (`Entity.teleport` adds `TicketType.PORTAL` at the destination) keeps
    /// the area loaded without a player.
    pub(in crate::game::server_side) fn arrival_chunks(&self, dim: Dim) -> Vec<(i32, i32)> {
        self.server
            .portals
            .arrivals
            .iter()
            .filter(|a| a.plan.dim == dim)
            .map(|a| (a.plan.approximate.x >> 4, a.plan.approximate.z >> 4))
            .collect()
    }
    /// `ServerLevel.addDuringTeleport`: the entities that arrive in the level in
    /// place join it now, before its entities tick, so a vehicle that crossed
    /// from an earlier level this server tick moves in its new level the same
    /// tick, and one that crossed from a later level stands there until the
    /// next. Only the portal arrivals join; the chunks' entities wait.
    pub(in crate::game::server_side) fn land_portal_arrivals(&mut self) {
        if !self.common.is_logical_server() || self.server.portals.arrivals.is_empty() {
            return;
        }
        let _save_lease = sunrise_sim::join_seq::visibility::PassLease::enter();
        let waiting = std::mem::take(&mut self.common.world.loaded_entities);
        sunrise_level::spans::time("resolve_arrivals", || self.resolve_arrivals());
        sunrise_level::spans::time("spawn_arrivals", || self.spawn_loaded_entities());
        self.common.world.loaded_entities.extend(waiting);
    }
    /// Entities waiting for the loaded dimension whose exit area is loaded:
    /// their exit portal (found or built) or End destination, position,
    /// turned yaw and motion, and portal cooldown; they join the world with the chunk entities.
    pub fn resolve_arrivals(&mut self) {
        if !self.common.is_logical_server() {
            return;
        }
        let mut i = 0;
        while i < self.server.portals.arrivals.len() {
            let plan = self.server.portals.arrivals[i].plan;
            let (cx, cz) = (plan.approximate.x >> 4, plan.approximate.z >> 4);
            let ready = plan.dim == self.common.dim
                && (-1..=1)
                    .all(|dz| (-1..=1).all(|dx| self.server.streaming.is_lit(cx + dx, cz + dz)));
            if !ready {
                i += 1;
                continue;
            }
            let Arrival {
                plan,
                mut tag,
                transferred,
                tnt_used_portal,
            } = self.server.portals.arrivals.remove(i);
            self.server.portals.dirty = true;
            let motion = sunrise_sim::entity_nbt::motion(&tag);
            let [yaw, pitch] = sunrise_sim::entity_nbt::rotation(&tag);
            let was_yaw = yaw;
            let (at, motion, [yaw, pitch]) = if plan.end {
                // Relative.DELTA: the motion is kept.
                let at = self.end_portal_exit(&plan);
                // EndPortalBlock.getPortalDestination: PLACE_PORTAL_TICKET.
                self.place_portal_ticket(Self::chunk_of(at));
                let turn = end_portal_rotation(
                    !plan.from_end,
                    [yaw, pitch],
                    self.common.level.world_spawn_angle,
                );
                (at, motion, turn)
            } else {
                let exit =
                    sunrise_level::spans::time("exit_portal", || self.nether_exit_portal(&plan));
                let Some(exit) = exit else {
                    continue;
                };
                let (at, rotation) = self.arrival(&plan, exit);
                (at, rotate_y(motion, -rotation), [yaw + rotation, pitch])
            };
            set_arrival_pose(&mut tag, at, motion, [yaw, pitch], yaw - was_yaw);
            preserve_arrival_cooldown(&mut tag);
            // ServerLevel.addDuringTeleport: a fresh add, not loaded from disk.
            if let Some(TransferredArrivalState::VehicleTree(state)) = transferred {
                let key = Self::chunk_of(at);
                if self.restore_vehicle_tree_state(tag, state).is_some() {
                    self.native_joins_flush(false, 0);
                    self.native_entities_load(self.common.dim.id(), [key.0, key.1], 1);
                }
                continue;
            }
            super::persist::mark_fresh(&mut tag);
            let immediate = matches!(
                sunrise_sim::entity_nbt::kind(&tag).as_deref(),
                Some("minecraft:item" | "minecraft:tnt")
            );
            let tag = if tnt_used_portal {
                PendingEntity::after_tnt_portal(tag)
            } else {
                tag.into()
            };
            let key = ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4);
            if let Some(TransferredArrivalState::Entity(state)) = transferred {
                self.spawn_teleported_entity(key, tag, Some(state));
                self.native_entities_load(self.common.dim.id(), [key.0, key.1], 1);
                continue;
            }
            if immediate {
                self.spawn_teleported_entity(key, tag, None);
                self.native_entities_load(self.common.dim.id(), [key.0, key.1], 1);
                continue;
            }
            match self
                .common
                .world
                .loaded_entities
                .iter_mut()
                .find(|(k, _)| *k == key)
            {
                Some((_, tags)) => tags.push(tag),
                None => self.common.world.loaded_entities.push((key, vec![tag])),
            }
        }
    }

    /// `ItemEntity.teleport` / `PrimedTnt.teleport`: after the recreated server
    /// entity joins, merge its stack now or select the portal-safe blast calculator.
    pub fn spawn_teleported_entity(
        &mut self,
        key: (i32, i32),
        pending: PendingEntity,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        // The portal's runtime reason must reach admission before join callbacks;
        // saved NBT alone cannot request TNT's transient blast immunity.
        let (tag, reason) = pending.into_parts();
        let uuid = sunrise_sim::entity_nbt::uuid(&tag);
        let is_item = matches!(tag.get("id"), Some(Tag::String(kind))
            if kind.0.iter().copied().eq("minecraft:item".encode_utf16()));
        let is_tnt = matches!(tag.get("id"), Some(Tag::String(kind))
            if kind.0.iter().copied().eq("minecraft:tnt".encode_utf16()));
        self.spawn_loaded_entity_reason(key, tag, transferred, reason);
        if !is_item && !is_tnt {
            return;
        }
        // Construction and join callbacks can insert, cancel, or remove rows.
        // Resolve the surviving arrival by the resident UUID index after them.
        let Some(entity) = uuid.and_then(|uuid| {
            self.level_entity_by_uuid(
                self.native_current_level()?,
                mod_api::EntityUuid(sunrise_sim::lan::playerdata::ints_uuid(uuid)),
            )
        }) else {
            return;
        };
        let id = entity.id();
        if is_tnt {
            let location = self
                .common
                .resident_entities
                .table
                .borrow_mut()
                .server_admitted_identity(id, |at| self.locate_resident_owner(at))
                .map(|(at, _, _)| at);
            if let Some(i) = location.and_then(|at| self.common.entities.tnts.locate(at.join)) {
                self.common.entities.tnts[i].used_portal = true;
            }
        } else {
            self.with_lifted_dropped(|game, items| {
                let mut arrival = None;
                let mut removed: Vec<_> = items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        if item.core.id == id {
                            arrival = Some(i);
                        }
                        game.common
                            .persist
                            .removals
                            .contains(&super::commands::Target::Item(item.core.id))
                    })
                    .collect();
                if let Some(item) = arrival {
                    let mut cells = sunrise_sim::entities::ItemCells::new(items);
                    sunrise_sim::entities::merge_with_neighbours(
                        items,
                        &mut removed,
                        &mut cells,
                        item,
                        false,
                        &|stack| game.stack_max_size(stack).max(1),
                    );
                }
                let mut removed = removed.into_iter();
                // A logically removed row belongs to the native removal sweep, not
                // this merge's structural retirement.
                items.retain(|item| {
                    !removed.next().unwrap()
                        || game
                            .common
                            .persist
                            .removals
                            .contains(&super::commands::Target::Item(item.core.id))
                });
            });
        }
    }

    /// `FallingBlockEntity.tick`: block effects mark its portal, then
    /// `Entity.handlePortal` transfers it before the landing branch runs.
    pub(in crate::game::server_side) fn falling_through_portal(
        &mut self,
        f: &mut super::FallingBlock,
    ) -> Option<Dim> {
        if !self.common.is_logical_server() {
            return None;
        }
        let mut sections = std::mem::take(&mut self.common.portal_sections);
        let entry = self.swept_portal(f.previous, f.core.position, 0.98, 0.98, &mut sections);
        self.common.portal_sections = sections;
        let delay = self.dimension_changing_delay(f.core.id);
        if let Some(entry) = entry {
            f.portal.set_inside(entry, delay);
        }
        let entry = f.portal.handle(true, 0, delay)?;
        let plan = self.entity_plan(entry, f.core.position, 0.98, 0.98, false);
        // An untracked block (id 0) has no handle to ask about.
        let allowed = if f.core.id == 0 {
            self.may_enter(plan.dim)
        } else {
            self.with_entity_held_out(f.core.id, |game| game.may_travel_through(f.core.id, &plan))
        };
        if !allowed {
            return None;
        }
        let uuid = f.saved.as_ref().map_or_else(
            || {
                if f.core.id == 0 {
                    sunrise_sim::save::random_uuid()
                } else {
                    self.uuid_for(f.core.id)
                }
            },
            |saved| saved.0,
        );
        let modelled = sunrise_sim::entity_nbt::falling_block_to_nbt(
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
        let mut tag = super::persist::with_raw(modelled, f.saved.as_ref().map(|s| &s.1));
        if let Tag::Compound(fields) = &mut tag {
            fields.insert("PortalCooldown".into(), Tag::Int(f.portal.cooldown));
            // Its simulated fire, not a saved copy's (`with_raw` keeps those).
            fields.insert("Fire".into(), Tag::Short(f.fire_ticks as i16));
            if f.no_gravity {
                fields.insert("NoGravity".into(), Tag::Byte(1));
            } else {
                fields.remove(&"NoGravity".into());
            }
        }
        let transferred = if f.core.id != 0 {
            let encode_context = self.attachment_codec_context();
            super::persist::write_attachments(
                &mut tag,
                f.core.id,
                &self.common.entity_attachments,
                encode_context.as_ref(),
            );
            let state = self.take_transferred_entity_state(f.core.id);
            self.forget_entity(f.core.id);
            Some(TransferredArrivalState::Entity(state))
        } else {
            None
        };
        self.server.portals.arrivals.push(Arrival {
            tnt_used_portal: false,
            plan,
            tag,
            transferred,
        });
        self.server.portals.dirty = true;
        Some(plan.dim)
    }

    // ---- persistence ----

    pub fn arrivals_path(&self) -> std::path::PathBuf {
        self.server
            .world_root
            .join("data")
            .join("sunrise_portal_arrivals.dat")
    }
    /// The waiting entities of the open world (read once).
    pub(in crate::game::server_side) fn load_portal_arrivals(&mut self) {
        if self.server.portals.loaded || !self.common.is_logical_server() {
            return;
        }
        self.server.portals.loaded = true;
        let Some(root) = sunrise_sim::save::read_dat(&self.arrivals_path()) else {
            return;
        };
        let Some(Tag::List(list)) = root.get("arrivals") else {
            return;
        };
        self.server
            .portals
            .arrivals
            .extend(list.iter().filter_map(arrival_from_tag));
    }
    /// Write the waiting entities when they changed.
    pub fn save_portal_arrivals(&mut self) {
        if !self.server.portals.dirty || !self.common.is_logical_server() {
            return;
        }
        let list = self
            .server
            .portals
            .arrivals
            .iter()
            .filter(|arrival| match &arrival.transferred {
                Some(TransferredArrivalState::Entity(state)) => !state.transient,
                Some(TransferredArrivalState::VehicleTree(tree)) => !tree.is_transient(),
                None => true,
            })
            .map(arrival_tag)
            .collect();
        let root = Tag::compound([("arrivals", Tag::List(list))]);
        if sunrise_sim::save::write_dat(&self.arrivals_path(), root).is_ok() {
            self.server.portals.dirty = false;
        }
    }
}

impl crate::game::ServerGame<'_> {}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use super::*;

    /// `Entity.setPortalCooldown` sets only the cooldown; the restart and
    /// the portal process use the same delay.
    pub fn portal_cooldown_keeps_the_process(
        game: &mut crate::game::ServerGame<'_>,
        id: u32,
        entry: BlockPos,
        expected: i32,
    ) {
        game.server.portals.level.entities.insert(
            id,
            PortalState {
                cooldown: 0,
                process: Some(sunrise_sim::nether_portal::Process {
                    entry,
                    time: 7,
                    inside: true,
                }),
            },
        );
        game.set_portal_cooldown(id);
        let state = game.server.portals.level.entities.get_mut(&id).unwrap();
        assert_eq!(state.cooldown, expected);
        let process = state.process.unwrap();
        assert_eq!(process.entry, entry);
        assert_eq!(process.time, 7);
        assert!(process.inside);
        state.cooldown = 1;
        assert!(game.restart_portal_cooldown(id));
        assert_eq!(game.server.portals.level.entities[&id].cooldown, expected);
        let delay = game.dimension_changing_delay(id);
        let state = game.server.portals.level.entities.get_mut(&id).unwrap();
        assert_eq!(state.handle(true, 0, delay), Some(entry));
        assert_eq!(state.cooldown, expected);
        assert_eq!(state.handle(true, 0, delay), None);
        assert_eq!(state.cooldown, expected - 1);
    }

    #[cfg(test)]
    #[test]
    fn swap_level_exchanges_per_level_fields_only() {
        let mut portals = Portals {
            level: PortalLevelState {
                entities: [(
                    10,
                    PortalState {
                        cooldown: 300,
                        process: Some(sunrise_sim::nether_portal::Process {
                            entry: BlockPos::new(1, 64, 2),
                            time: 4,
                            inside: true,
                        }),
                    },
                )]
                .into_iter()
                .collect(),
            },
            before: [(11, Vec3::new(1.0, 2.0, 3.0))].into_iter().collect(),
            arrivals: vec![Arrival {
                tnt_used_portal: true,
                plan: Plan::end_portal(
                    Dim::Overworld,
                    Dim::Overworld,
                    BlockPos::new(0, 64, 0),
                    0.6,
                    1.8,
                ),
                tag: Tag::Int(9),
                transferred: Some(TransferredArrivalState::Entity(
                    super::super::entity_initialization::TransferredEntityState {
                        attachments: None,
                        initialized: true,
                        accepted_hit: None,
                        died: false,
                        transient: true,
                        journaled: Some(41),
                        rollback: None,
                        source: 88,
                    },
                )),
            }],
            carrying: vec![(Dim::Overworld, 12, BlockPos::new(3, 65, 4))],
            carried_motion: [(12, Vec3::new(0.25, 0.5, 0.75))].into_iter().collect(),
            carried_cooldown: [(12, 7)].into_iter().collect(),
            carried_at: [(12, Vec3::new(10.0, 20.0, 30.0))].into_iter().collect(),
            loaded: true,
            dirty: true,
        };
        let mut parked = PortalLevelState {
            entities: [(
                20,
                PortalState {
                    cooldown: 15,
                    process: None,
                },
            )]
            .into_iter()
            .collect(),
        };

        let check_global = |p: &Portals| {
            assert_eq!(p.before.len(), 1);
            assert_eq!(p.before.get(&11), Some(&Vec3::new(1.0, 2.0, 3.0)));
            assert_eq!(p.arrivals.len(), 1);
            let arrival = &p.arrivals[0];
            assert!(arrival.tnt_used_portal);
            assert_eq!(arrival.plan.dim, Dim::End);
            assert_eq!(
                arrival.plan.approximate,
                BlockPos::new(
                    sunrise_gameplay_common::game::end_state::END_SPAWN[0],
                    sunrise_gameplay_common::game::end_state::END_SPAWN[1],
                    sunrise_gameplay_common::game::end_state::END_SPAWN[2],
                )
            );
            assert!(arrival.plan.entry_x_axis);
            assert_eq!(arrival.plan.offset, Vec3::ZERO);
            assert_eq!((arrival.plan.width, arrival.plan.height), (0.6, 1.8));
            assert!(arrival.plan.end && !arrival.plan.from_end);
            assert_eq!(arrival.tag, Tag::Int(9));
            match arrival.transferred.as_ref() {
                Some(TransferredArrivalState::Entity(t)) => {
                    assert!(t.attachments.is_none());
                    assert!(t.initialized && !t.died && t.transient);
                    assert!(t.accepted_hit.is_none() && t.rollback.is_none());
                    assert_eq!(t.journaled, Some(41));
                    assert_eq!(t.source, 88);
                }
                other => panic!("unexpected transferred payload: {other:?}"),
            }
            assert_eq!(
                p.carrying,
                vec![(Dim::Overworld, 12, BlockPos::new(3, 65, 4))]
            );
            assert_eq!(p.carried_motion.len(), 1);
            assert_eq!(p.carried_motion.get(&12), Some(&Vec3::new(0.25, 0.5, 0.75)));
            assert_eq!(p.carried_cooldown.len(), 1);
            assert_eq!(p.carried_cooldown.get(&12), Some(&7));
            assert_eq!(p.carried_at.len(), 1);
            assert_eq!(p.carried_at.get(&12), Some(&Vec3::new(10.0, 20.0, 30.0)));
            assert!(p.loaded);
            assert!(p.dirty);
        };

        portals.swap_level(&mut parked);
        check_global(&portals);
        assert_eq!(portals.level.entities.len(), 1);
        assert_eq!(portals.level.entities[&20].cooldown, 15);
        assert!(portals.level.entities[&20].process.is_none());
        assert_eq!(parked.entities.len(), 1);
        assert_eq!(parked.entities[&10].cooldown, 300);
        let proc10 = parked.entities[&10].process.unwrap();
        assert_eq!(
            (proc10.entry, proc10.time, proc10.inside),
            (BlockPos::new(1, 64, 2), 4, true)
        );

        portals.swap_level(&mut parked);
        check_global(&portals);
        assert_eq!(portals.level.entities.len(), 1);
        assert_eq!(portals.level.entities[&10].cooldown, 300);
        let proc10 = portals.level.entities[&10].process.unwrap();
        assert_eq!(
            (proc10.entry, proc10.time, proc10.inside),
            (BlockPos::new(1, 64, 2), 4, true)
        );
        assert_eq!(parked.entities.len(), 1);
        assert_eq!(parked.entities[&20].cooldown, 15);
        assert!(parked.entities[&20].process.is_none());
    }

    #[cfg(test)]
    #[test]
    fn resolved_arrival_keeps_source_cooldown() {
        for cooldown in [2, 10, 300] {
            let mut tag = Tag::compound([("PortalCooldown", Tag::Int(cooldown))]);
            set_arrival_pose(&mut tag, Vec3::ZERO, Vec3::ZERO, [90.0, 0.0], 90.0);
            assert_eq!(tag.get("PortalCooldown"), Some(&Tag::Int(cooldown)));
            assert_eq!(sunrise_sim::entity_nbt::position(&tag), Some(Vec3::ZERO));
        }
    }

    #[cfg(test)]
    #[test]
    fn portal_transfer_pending_arrival_does_not_save_transient_tnt_immunity() {
        run_portal_transfer_pending_arrival_does_not_save_transient_tnt_immunity();
    }

    #[cfg(any(test, feature = "parity-fixtures"))]
    pub(in crate::game::server_side) fn run_portal_transfer_pending_arrival_does_not_save_transient_tnt_immunity()
     {
        let arrival = Arrival {
            plan: Plan::end_portal(
                Dim::End,
                Dim::Overworld,
                BlockPos::new(0, 64, 0),
                0.98,
                0.98,
            ),
            tag: Tag::compound([("id", Tag::String("minecraft:tnt".into()))]),
            tnt_used_portal: true,
            transferred: None,
        };
        assert!(
            !arrival_from_tag(&arrival_tag(&arrival))
                .unwrap()
                .tnt_used_portal
        );
    }

    #[cfg(test)]
    #[test]
    fn end_portals_lead_to_the_end_spawn_and_back_to_the_world_spawn() {
        let spawn = BlockPos::new(-7, 70, 12);
        for from in [Dim::Overworld, Dim::Nether] {
            let plan = Plan::end_portal(from, Dim::Nether, spawn, 0.9, 1.4);
            assert_eq!(plan.dim, Dim::End);
            assert_eq!(plan.approximate, BlockPos::new(100, 50, 0));
            assert!(plan.end && !plan.from_end);
        }
        // Out of the End: to the world spawn, in the level it was set in, the End's own too.
        for level in [Dim::Overworld, Dim::Nether, Dim::End] {
            let plan = Plan::end_portal(Dim::End, level, spawn, 0.25, 0.25);
            assert_eq!(plan.dim, level);
            assert_eq!(plan.approximate, spawn);
            assert!(plan.from_end);
        }
    }

    #[cfg(test)]
    #[test]
    fn the_end_portal_shape_takes_falling_items_and_standing_mobs() {
        let portal = BlockPos::new(0, 100, 3);
        let at = |y| Vec3::new(0.5, y, 3.5);
        // A dropped item falling through the slab, or in it.
        assert!(touches_end_portal(
            at(100.6),
            at(100.56),
            0.25,
            0.25,
            portal
        ));
        // One tick's fall across the whole slab, in it at neither end.
        assert!(touches_end_portal(at(101.0), at(99.9), 0.25, 0.25, portal));
        // Resting below the slab (on the floor) or above it.
        assert!(!touches_end_portal(
            at(100.0),
            at(100.0),
            0.25,
            0.25,
            portal
        ));
        assert!(!touches_end_portal(
            at(100.8),
            at(100.8),
            0.25,
            0.25,
            portal
        ));
        // A cow standing in the portal block.
        assert!(touches_end_portal(at(100.0), at(100.0), 0.9, 1.4, portal));
        // Beside it.
        let beside = Vec3::new(2.0, 100.0, 3.5);
        assert!(!touches_end_portal(beside, beside, 0.9, 1.4, portal));
    }

    #[cfg(test)]
    #[test]
    fn end_portals_turn_entities_like_their_teleport_transition() {
        // Into the End: facing west, pitch kept.
        assert_eq!(
            end_portal_rotation(true, [-30.0, 20.0], [45.0, 10.0]),
            [90.0, 20.0]
        );
        // Out of it: turned by the world spawn's yaw and pitch, pitch clamped.
        assert_eq!(
            end_portal_rotation(false, [-30.0, 20.0], [45.0, 10.0]),
            [15.0, 30.0]
        );
        assert_eq!(
            end_portal_rotation(false, [0.0, 80.0], [0.0, 30.0]),
            [0.0, 90.0]
        );
    }

    #[cfg(test)]
    #[test]
    fn legacy_arrivals_keep_explicit_positive_counters_without_type_migration() {
        for old in [None, Some(0), Some(-1), Some(5)] {
            let mut tag = Tag::compound([("id", Tag::String("minecraft:oak_boat".into()))]);
            if let (Some(old), Tag::Compound(fields)) = (old, &mut tag) {
                fields.insert("PortalCooldown".into(), Tag::Int(old));
            }
            preserve_arrival_cooldown(&mut tag);
            let arrival = Arrival {
                transferred: None,
                plan: Plan::end_portal(
                    Dim::Overworld,
                    Dim::Overworld,
                    BlockPos::new(0, 64, 0),
                    1.375,
                    0.5625,
                ),
                tag,
                tnt_used_portal: false,
            };
            let restored = arrival_from_tag(&arrival_tag(&arrival)).unwrap();
            let expected = old.filter(|n| *n > 0).unwrap_or(ENTITY_DELAY);
            assert_eq!(
                restored.tag.get("PortalCooldown"),
                Some(&Tag::Int(expected))
            );
        }
    }

    #[cfg(test)]
    #[test]
    fn waiting_arrivals_keep_their_end_destination_when_saved() {
        let tag = Tag::compound([("id", Tag::String("minecraft:cow".into()))]);
        // An exit to a world spawn set in the End stays an exit: no platform there.
        for (from, level) in [
            (Dim::Overworld, Dim::Overworld),
            (Dim::End, Dim::Overworld),
            (Dim::End, Dim::End),
        ] {
            let arrival = Arrival {
                tnt_used_portal: false,
                transferred: None,
                plan: Plan::end_portal(from, level, BlockPos::new(3, 64, -5), 0.9, 1.4),
                tag: tag.clone(),
            };
            let back = arrival_from_tag(&arrival_tag(&arrival)).unwrap();
            assert_eq!(back.plan.dim, arrival.plan.dim);
            assert_eq!(back.plan.from_end, from == Dim::End);
            assert_eq!(back.plan.approximate, arrival.plan.approximate);
            assert!(back.plan.end);
            assert_eq!(back.tag, tag);
        }
        // Arrivals saved before End portals were Nether portal plans.
        let mut old = arrival_tag(&Arrival {
            tnt_used_portal: false,
            transferred: None,
            plan: Plan::end_portal(
                Dim::End,
                Dim::Overworld,
                BlockPos::new(0, 64, 0),
                0.25,
                0.25,
            ),
            tag,
        });
        if let Tag::Compound(c) = &mut old {
            c.remove(&"end".into());
        }
        assert!(!arrival_from_tag(&old).unwrap().plan.end);
    }
}

impl crate::game::ServerGame<'_> {
    /// PortalShape: an obsidian frame around 2..=21 by 3..=21 empty blocks.
    pub(in crate::game::server_side) fn portal_shape(
        &self,
        start: [i32; 3],
        x_axis: bool,
    ) -> Option<([i32; 3], i32, i32)> {
        let name = |p: [i32; 3]| {
            self.common
                .res
                .facts()
                .get(self.common.world.block(p[0], p[1], p[2]))
                .name
                .clone()
        };
        let empty = |p: [i32; 3]| {
            let n = name(p);
            matches!(
                &*n,
                "minecraft:air"
                    | "minecraft:cave_air"
                    | "minecraft:fire"
                    | "minecraft:soul_fire"
                    | "minecraft:nether_portal"
            )
        };
        let frame = |p: [i32; 3]| &*name(p) == "minecraft:obsidian";
        let d = if x_axis { [1, 0, 0] } else { [0, 0, 1] };
        let mut bottom = start;
        let mut n = 0;
        while empty([bottom[0], bottom[1] - 1, bottom[2]]) && n < 21 {
            bottom[1] -= 1;
            n += 1;
        }
        if !frame([bottom[0], bottom[1] - 1, bottom[2]]) {
            return None;
        }
        let mut left = bottom;
        n = 0;
        while empty([left[0] - d[0], left[1], left[2] - d[2]]) && n < 21 {
            left = [left[0] - d[0], left[1], left[2] - d[2]];
            n += 1;
        }
        if !frame([left[0] - d[0], left[1], left[2] - d[2]]) {
            return None;
        }
        let mut width = 0;
        while width <= 21 {
            let p = [left[0] + d[0] * width, left[1], left[2] + d[2] * width];
            if !empty(p) || !frame([p[0], p[1] - 1, p[2]]) {
                break;
            }
            width += 1;
        }
        if !(2..=21).contains(&width)
            || !frame([left[0] + d[0] * width, left[1], left[2] + d[2] * width])
        {
            return None;
        }
        let mut height = 0;
        'rows: while height <= 21 {
            let y = left[1] + height;
            if !frame([left[0] - d[0], y, left[2] - d[2]])
                || !frame([left[0] + d[0] * width, y, left[2] + d[2] * width])
            {
                break;
            }
            for i in 0..width {
                if !empty([left[0] + d[0] * i, y, left[2] + d[2] * i]) {
                    break 'rows;
                }
            }
            height += 1;
        }
        let top_ok =
            (0..width).all(|i| frame([left[0] + d[0] * i, left[1] + height, left[2] + d[2] * i]));
        ((3..=21).contains(&height) && top_ok).then_some((left, width, height))
    }
    /// BaseFireBlock.onPlace: lighting fire inside a frame creates a portal,
    /// only in the Overworld and the Nether (`inPortalDimension`).
    pub(in crate::game::server_side) fn try_light_portal(&mut self, at: [i32; 3]) -> Result<bool> {
        if !matches!(self.dim, Dim::Overworld | Dim::Nether) {
            return Ok(false);
        }
        for x_axis in [true, false] {
            if let Some((origin, width, height)) = self.portal_shape(at, x_axis) {
                let d = if x_axis { [1, 0, 0] } else { [0, 0, 1] };
                let registry = &self.common.pack.assets.registry;
                let Some(default) = registry.default_state("minecraft:nether_portal") else {
                    return Ok(false);
                };
                let mut portal = registry.state(default).cloned().ok_or("portal state")?;
                portal
                    .properties
                    .insert("axis".into(), if x_axis { "x" } else { "z" }.into());
                let id = registry.resolve(&portal).unwrap_or(default);
                // PortalShape.createPortalBlocks uses BlockPos.betweenClosed:
                // X varies fastest, then Y, then Z.
                let first = BlockPos::new(origin[0], origin[1], origin[2]);
                let last = BlockPos::new(
                    origin[0] + d[0] * (width - 1),
                    origin[1] + height - 1,
                    origin[2] + d[2] * (width - 1),
                );
                for pos in BlockPos::between_closed(first, last).expect("portal size is bounded") {
                    self.level_set_with_flags(
                        [pos.x, pos.y, pos.z],
                        id,
                        level_flags::UPDATE_CLIENTS | level_flags::UPDATE_KNOWN_SHAPE,
                    )?;
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
