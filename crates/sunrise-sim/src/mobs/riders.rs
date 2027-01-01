//! Mobs riding mobs (`Entity.getPassengers`): where a rider sits on its
//! vehicle (`EntityAttachments`), the rider steering the vehicle toward its
//! target (`Mob.getControllingPassenger`, whose navigation and move control
//! the rider's goals use), and the saved jockey fields. The game links the
//! two (`game/entities/passengers.rs`) and spawns the jockeys.
use super::{
    LiveMobs, Mob, MobRead, MobRides, MobRows, MobSyncedRef, MobSyncedWork, MobWorld, Seen,
    Species,
    goals::{JUMP, LOOK, MOVE, TARGET},
};
use crate::store::{base::EntityBase, key::EntityKey, level_lifetime::LevelInstance};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::nbt::Tag;

/// The goal flags a controlling passenger takes from its vehicle.
const CONTROLLED: u8 = MOVE | JUMP | LOOK;
/// `Piglin.startRiding`: how many baby piglins stack on one hoglin.
pub const MAX_PASSENGERS_ON_ONE_HOGLIN: i32 = 3;

/// `LivingEntity.getScale`: the `minecraft:scale` the server sent on any
/// living entity, 1 when unset (`Mob::model_scale`).
pub fn scale(m: &Mob) -> f64 {
    f64::from(m.model_scale())
}
/// Players and mannequins (`Avatar`).
fn avatar(m: &Mob) -> bool {
    matches!(&*m.kind.id, "minecraft:player" | "minecraft:mannequin")
}
/// `EntityType` passenger attachment of a vehicle (before rotation): where a
/// rider's attachment point sits relative to the vehicle's feet, in its
/// scale (`getDimensions` scales the attachments with the box).
pub fn passenger_attachment(v: &Mob, base: &EntityBase) -> [f64; 3] {
    passenger_attachment_at(v, base, 0)
}
/// Passenger attachment for seat `index`, clamped to the vehicle's last seat.
pub fn passenger_attachment_at(v: &Mob, base: &EntityBase, index: usize) -> [f64; 3] {
    let [x, y, z] = scaled_attachment_at(v, base, index);
    // AbstractHorse.getPassengerAttachmentPoint: a rearing horse slides it,
    // after the scaled attachment (`rear_offset` scales with age itself).
    let rear = super::equine::rear_offset(v);
    [x + rear[0], y + rear[1] + strider_bob(v), z + rear[2]]
}
/// `Strider.getPassengerAttachmentPoint` on a client: the stride bobs the seat, in the strider's scale.
pub fn strider_bob(v: &Mob) -> f64 {
    if v.species() != Species::Strider || !v.extra.client_side {
        return 0.0;
    }
    let (position_scale, age_scale) = if v.is_baby() { (3.0, 0.5) } else { (1.0, 1.0) };
    let position = v.limb_position * position_scale;
    let speed = v.limb_speed.min(0.25);
    let offset =
        0.12_f32 * sunrise_core::geometry::trig::cos(f64::from(position * 1.5)) * 2.0 * speed;
    f64::from(offset * (v.model_scale() * age_scale))
}
/// A camel's or cube mob's own `getPassengerAttachmentPoint`, which reads the already scaled box.
fn dimension_attachment(v: &Mob, base: &EntityBase) -> Option<[f64; 3]> {
    if avatar(v) || !v.kind.passenger_attachments.is_empty() {
        return None;
    }
    match v.species() {
        Species::Camel | Species::CamelHusk => Some(super::camel::passenger_attachment(v, base)),
        Species::Slime | Species::MagmaCube | Species::SulfurCube => Some([
            0.0,
            f64::from(v.height()) - 0.015625 * f64::from(v.extra.size) * scale(v),
            0.0,
        ]),
        _ => None,
    }
}
/// The seat of `index` in the vehicle's scale, before its own rear and stride offsets.
fn scaled_attachment_at(v: &Mob, base: &EntityBase, index: usize) -> [f64; 3] {
    dimension_attachment(v, base).unwrap_or_else(|| {
        let [x, y, z] = base_attachment_at(v, index);
        let s = scale(v);
        [x * s, y * s, z * s]
    })
}
pub(crate) fn parse_passenger_attachments(value: &serde_json::Value) -> Vec<[f32; 3]> {
    value.as_array().map_or_else(Vec::new, |a| {
        a.iter()
            .filter_map(|p| match p {
                serde_json::Value::Array(c) if c.len() == 3 => Some([
                    c[0].as_f64()? as f32,
                    c[1].as_f64()? as f32,
                    c[2].as_f64()? as f32,
                ]),
                serde_json::Value::Number(y) => Some([0.0, y.as_f64()? as f32, 0.0]),
                _ => None,
            })
            .collect()
    })
}
/// The type's attachment alone, in its scale: what a vehicle's own
/// `getPassengerAttachmentPoint` adds its offset to (a rearing horse's slide).
pub fn type_attachment(v: &Mob, base: &EntityBase) -> [f64; 3] {
    scaled_attachment_at(v, base, 0)
}
/// An `EntityType` attachment point from `passengerAttachments(float... offsetYs)`:
/// the builder takes floats, so the double the position math sees is the
/// float's widening (`0.86875F` is `0.8687499761581421`).
fn up(y: f32) -> [f64; 3] {
    [0.0, f64::from(y), 0.0]
}
/// An attachment point the type attaches from `Vec3` doubles
/// (`passengerAttachments(new Vec3(0.0, 1.37, -0.3))` keeps them).
fn pt(x: f64, y: f64, z: f64) -> [f64; 3] {
    [x, y, z]
}
/// An attachment point from the builder's float form
/// (`attach(PASSENGER, 0.0F, 0.81F, -0.15F)`), widened like `up`.
fn pt32(x: f32, y: f32, z: f32) -> [f64; 3] {
    [f64::from(x), f64::from(y), f64::from(z)]
}
/// `EntityType.HAPPY_GHAST` `passengerAttachments`: four seats at the corners
/// of the back (front, left, back, right), picked by the rider's place in
/// `getPassengers` (`EntityAttachments.get` clamps the index to the last).
pub fn happy_ghast_attachment(index: usize) -> [f64; 3] {
    const SEATS: [[f64; 3]; 4] = [
        [0.0, 4.0, 1.7],
        [-1.7, 4.0, 0.0],
        [0.0, 4.0, -1.7],
        [1.7, 4.0, 0.0],
    ];
    let [x, y, z] = SEATS[index.min(SEATS.len() - 1)];
    pt(x, y, z)
}
/// `HappyGhast.BABY_DIMENSIONS` scale the seats by `0.2375F` before `getScale` does.
fn happy_ghast_seat(index: usize, baby: bool) -> [f64; 3] {
    let [x, y, z] = happy_ghast_attachment(index);
    if !baby {
        return [x, y, z];
    }
    let k = f64::from(0.2375_f32);
    [x * k, y * k, z * k]
}
/// `Pig.getDefaultDimensions` and other species' age-specific passenger attachments.
fn base_attachment_at(v: &Mob, index: usize) -> [f64; 3] {
    let baby = v.is_baby();
    // Players and mannequins have no `passengerAttachments`: their box top.
    if avatar(v) {
        return [0.0, f64::from(v.height()) / scale(v), 0.0];
    }
    if !v.kind.passenger_attachments.is_empty() {
        let i = index.min(v.kind.passenger_attachments.len() - 1);
        let [x, y, z] = v.kind.passenger_attachments[i];
        return pt32(x, y, z);
    }
    // The digging sniffer and warden swap in boxes with the default (box-top) attachment.
    let top = [0.0, f64::from(v.height()) / scale(v), 0.0];
    match v.species() {
        Species::Sniffer if super::sniffer::digging(v) => return top,
        Species::Warden if super::warden::digging_or_emerging(v) => return top,
        _ => {}
    }
    let [x, y, z] = species_attachment_at(v, index, baby, top);
    // Goat.getDefaultDimensions: a long jump scales the box and its attachments by 0.7.
    if v.species() == Species::Goat && v.pose() == mod_api::Pose::LongJumping {
        let k = f64::from(0.7_f32);
        return [x * k, y * k, z * k];
    }
    [x, y, z]
}
/// A passenger attachment scaled by `k` (`EntityAttachments.scale`): floats widen, then the double product.
fn scaled_up(y: f32, z: f32, k: f32) -> [f64; 3] {
    let k = f64::from(k);
    [0.0, f64::from(y) * k, f64::from(z) * k]
}
/// The `BABY_DIMENSIONS` passenger attachment of the babies that declare one.
fn baby_attachment(species: Species) -> Option<[f64; 3]> {
    Some(match species {
        Species::Chicken => up(0.375),
        Species::Cow | Species::Mooshroom => up(0.75),
        Species::Sheep => up(0.5625),
        Species::Goat => up(0.53125),
        Species::Horse => scaled_up(1.6_f32 - 0.125, 0.0, 0.7),
        Species::SkeletonHorse | Species::ZombieHorse => scaled_up(1.6_f32 - 0.25, 0.0, 0.7),
        Species::Donkey => scaled_up(1.5_f32 + 0.03125, -0.3125, 0.5),
        Species::Mule => scaled_up(1.6_f32 + 0.03125, -0.3125, 0.5),
        Species::Wolf => up(0.4375),
        Species::Strider => up(0.65625),
        Species::Zoglin => up(0.875),
        Species::Cat | Species::Ocelot => up(0.3125),
        Species::Axolotl => up(0.1875),
        Species::Panda => up(0.5625),
        Species::PolarBear => up(0.625),
        Species::Fox => up(0.375),
        Species::Dolphin => up(0.3125),
        Species::Nautilus => up(0.5),
        Species::Turtle => scaled_up(0.4, -0.25, 0.3),
        Species::Sniffer => scaled_up(2.09375, 0.0, 0.5),
        _ => return None,
    })
}
fn species_attachment_at(v: &Mob, index: usize, baby: bool, top: [f64; 3]) -> [f64; 3] {
    if baby && let Some(attachment) = baby_attachment(v.species()) {
        return attachment;
    }
    match v.species() {
        Species::Chicken => pt(0.0, 0.7, -0.1),
        Species::Spider => up(0.765),
        Species::Ravager => pt(0.0, 2.2625, -0.0625),
        Species::Horse => up(1.44375),
        Species::Donkey => up(1.1125),
        Species::Mule => up(1.2125),
        Species::SkeletonHorse | Species::ZombieHorse => up(1.31875),
        Species::Pig if baby => up(0.5),
        Species::Pig => up(0.86875),
        // `Hoglin.BABY_DIMENSIONS` and `EntityType.HOGLIN`.
        Species::Hoglin if baby => up(0.875),
        Species::Hoglin => up(1.49375),
        Species::Zoglin if !baby => up(1.49375),
        Species::Nautilus | Species::ZombieNautilus => up(1.1375),
        // The rest of the `passengerAttachments(...)` in `EntityTypes`. The
        // humanoids' babies carry their own dimensions (the default below).
        Species::Cat => up(0.5125),
        Species::Cow | Species::Mooshroom => up(1.36875),
        Species::Sheep => up(1.2375),
        Species::Goat => up(1.1125),
        Species::Ocelot => up(0.6375),
        Species::Parrot => up(0.4625),
        // Phantom.getDefaultDimensions: the box and its attachments scale by `1 + 0.15 * size`.
        Species::Phantom => {
            let k = f64::from(1.0_f32 + 0.15 * v.extra.size as f32);
            [0.0, f64::from(0.3375_f32) * k, 0.0]
        }
        Species::Vex => up(0.7375),
        Species::Guardian => up(0.975),
        Species::ElderGuardian => up(2.350625),
        Species::Endermite | Species::Silverfish => up(0.2375),
        Species::Enderman => up(2.80625),
        Species::Ghast => up(4.0625),
        Species::HappyGhast => happy_ghast_seat(index, baby),
        Species::Warden => up(3.15),
        Species::Sniffer => up(2.09375),
        Species::Fox => pt(0.0, 0.6375, -0.25),
        Species::Frog => pt(0.0, 0.375, -0.25),
        Species::Llama | Species::TraderLlama if baby => {
            // `Llama.BABY_DIMENSIONS`: `(1.87F - 0.25F) * 0.5F`, `-0.3F * 0.5F`.
            pt32(0.0, 0.81, -0.15)
        }
        Species::Llama | Species::TraderLlama => pt(0.0, 1.37, -0.3),
        Species::Turtle => pt(0.0, 0.55625, -0.25),
        Species::Wolf => pt(0.0, 0.81875, -0.0625),
        Species::Witch => up(2.2625),
        Species::Evoker | Species::Illusioner | Species::Pillager | Species::Vindicator => up(2.0),
        Species::ZombifiedPiglin if !baby => up(2.0),
        Species::Zombie | Species::Drowned | Species::Piglin | Species::PiglinBrute if !baby => {
            up(2.0125)
        }
        Species::Husk if !baby => up(2.075),
        Species::ZombieVillager if !baby => up(2.125),
        // The default attachments: the top of the bounding box, before
        // `passenger_attachment`'s scale — `height()` carries
        // `minecraft:scale` since `getDimensions` grew every living entity's
        // box, so the box's own height divides it out again.
        _ => top,
    }
}
/// The rider's own `VEHICLE` attachment height (`ridingOffset`): how far
/// below the vehicle's attachment point its feet hang, in its scale.
/// `vehicle_width` is the vehicle's `getBbWidth`, which a spider's own rule
/// reads.
pub fn vehicle_attachment(r: &Mob, vehicle_width: f32) -> f64 {
    unscaled_vehicle_attachment(r, vehicle_width) * scale(r)
}
fn unscaled_vehicle_attachment(r: &Mob, vehicle_width: f32) -> f64 {
    use Species as S;
    // Avatar.DEFAULT_VEHICLE_ATTACHMENT: a `Vec3(0.0, 0.6, 0.0)` of doubles.
    if avatar(r) {
        return 0.6;
    }
    // `Spider.getVehicleAttachmentPoint` and `CaveSpider.getVehicleAttachmentPoint`:
    // a vehicle no wider than the rider takes the spider's fixed seat, and a
    // wider one the type's default. A cave spider's super call reaches the
    // spider's rule, which then sees the same width and takes the default too.
    if vehicle_width <= r.width() {
        match r.species() {
            S::CaveSpider => return 0.21875,
            S::Spider => return 0.3125,
            _ => {}
        }
    }
    match r.species() {
        S::Zombie | S::Husk | S::Drowned if r.is_baby() => 0.1875,
        S::ZombieVillager if r.is_baby() => 0.125,
        // `Piglin.BABY_DIMENSIONS`' and `ZombifiedPiglin.BABY_DIMENSIONS`' vehicle attachment.
        S::Piglin | S::ZombifiedPiglin if r.is_baby() => 0.1875,
        // `HappyGhast.BABY_DIMENSIONS` scale the adult `ridingOffset(0.5F)` by `0.2375F`.
        S::HappyGhast if r.is_baby() => f64::from(-0.5_f32) * f64::from(0.2375_f32),
        S::Zombie
        | S::Husk
        | S::Drowned
        | S::ZombieVillager
        | S::ZombifiedPiglin
        | S::Piglin
        | S::PiglinBrute
        | S::Skeleton
        | S::Stray
        | S::Bogged
        | S::Parched => f64::from(0.7_f32),
        S::WitherSkeleton => f64::from(0.875_f32),
        // `ridingOffset(0.5F)` and kin: a negative seat offset lifts the rider.
        S::Ghast | S::HappyGhast => f64::from(-0.5_f32),
        S::Allay | S::Vex => f64::from(-0.04_f32),
        // Phantom.getDefaultDimensions scales the vehicle attachment by `1 + 0.15 * size`.
        S::Phantom => f64::from(0.125_f32) * f64::from(1.0_f32 + 0.15 * r.extra.size as f32),
        S::Giant => f64::from(3.75_f32),
        S::Pillager | S::Vindicator | S::Evoker | S::Illusioner => f64::from(0.6_f32),
        _ => 0.0,
    }
}
/// An attachment point turned with its vehicle: `Vec3.yRot(-yRot * (float)(PI / 180))`, through vanilla's sine
/// table (`Vec3::rotate_y`).
fn rotated([x, y, z]: [f64; 3], yaw: f32) -> [f64; 3] {
    let v = Vec3::new(x, y, z).rotate_y(-yaw * sunrise_core::geometry::trig::DEG_TO_RAD);
    [v.x, v.y, v.z]
}
/// `Entity.positionRider`: the vehicle's position plus its rotated passenger
/// attachment, less the rider's own vehicle attachment.
pub fn seat(attachment: [f64; 3], rider_offset: f64, at: Vec3, yaw: f32) -> Vec3 {
    let [x, y, z] = rotated(attachment, yaw);
    Vec3::new(at.x + x, at.y + y - rider_offset, at.z + z)
}

/// `canAddPassenger` with `aboard` passengers on `v`: a camel takes another
/// while it carries at most two (`Camel`: `getPassengers().size() <= 2`, a baby
/// too), a happy ghast up to four, anything else only when empty (`Entity`).
pub fn can_add_passenger(v: &Mob, aboard: usize) -> bool {
    match v.species() {
        s if super::camel::is_camel(s) => aboard <= 2,
        Species::HappyGhast => aboard < 4,
        _ => aboard == 0,
    }
}
/// `Animal.getDismountLocationForPassenger` for a standing passenger of
/// `width` by `height`: on the floor of the first block around the
/// vehicle's, going right, left, behind right, behind left, ahead right,
/// ahead left, behind and ahead of its facing, where the passenger's box
/// fits (`DismountHelper.canDismountTo`, without the world border); else on
/// top of the vehicle. A piglin is no `Animal`: it keeps
/// `Entity.getDismountLocationForPassenger`, on top of it.
pub fn dismount_location(w: &MobWorld, vehicle: &Seen, width: f32, height: f32) -> Vec3 {
    // `Entity.getDismountLocationForPassenger`.
    let on_top = Vec3::new(
        vehicle.position.x,
        vehicle.bounds.max_position().y,
        vehicle.position.z,
    );
    if vehicle.species == Species::Piglin {
        return on_top;
    }
    let (bx, by, bz) = (
        vehicle.position.x.floor() as i32,
        vehicle.position.y.floor() as i32,
        vehicle.position.z.floor() as i32,
    );
    // `Direction.fromYRot` of the vehicle's yaw: south, west, north, east.
    let facing = (f64::from(vehicle.yaw) / 90.0 + 0.5).floor() as i32;
    let (fx, fz) = [(0, 1), (-1, 0), (0, -1), (1, 0)][(facing & 3) as usize];
    // `DismountHelper.offsetsForDirection`; `right` is `Direction.getClockWise`.
    let (rx, rz) = (-fz, fx);
    let offsets = [
        (rx, rz),
        (-rx, -rz),
        (rx - fx, rz - fz),
        (-rx - fx, -rz - fz),
        (fx + rx, fz + rz),
        (fx - rx, fz - rz),
        (-fx, -fz),
        (fx, fz),
    ];
    // `EntityDimensions.makeBoundingBox`: the half width is a float.
    let half = f64::from(width / 2.0);
    for (dx, dz) in offsets {
        let (x, z) = (bx + dx, bz + dz);
        let floor = w.block_floor_height(x, by, z);
        // `DismountHelper.isBlockFloorValid`.
        if floor.is_infinite() || floor >= 1.0 {
            continue;
        }
        // `Vec3.upFromBottomCenterOf`.
        let at = Vec3::new(
            f64::from(x) + 0.5,
            f64::from(by) + floor,
            f64::from(z) + 0.5,
        );
        let bounds = Aabb::new(
            Vec3::new(at.x - half, at.y, at.z - half),
            Vec3::new(at.x + half, at.y + f64::from(height), at.z + half),
        );
        if w.no_collision(bounds) {
            return at;
        }
    }
    on_top
}

/// Ranged riders keep this far from their target instead of closing in.
const RANGED_DISTANCE: f64 = 8.0;
const RANGED_RIDERS: [Species; 7] = [
    Species::Skeleton,
    Species::Stray,
    Species::Bogged,
    Species::Parched,
    Species::Pillager,
    Species::Witch,
    Species::Piglin,
];
/// `AbstractSkeleton.rideTick` and `Drowned.rideTick` copy the vehicle's body.
const BODY_COPYING_RIDERS: [Species; 6] = [
    Species::Skeleton,
    Species::Stray,
    Species::Bogged,
    Species::Parched,
    Species::WitherSkeleton,
    Species::Drowned,
];
/// The `Mob`s that are not `PathfinderMob`s (the ender dragon is no `Mob` here).
const NON_PATHFINDERS: [Species; 3] = [Species::Bat, Species::Ghast, Species::Phantom];
fn ranged(s: Species) -> bool {
    RANGED_RIDERS.contains(&s)
}
/// `Mob.getControllingPassenger` of the mob `id`: NoAI belongs to the vehicle, not its rider.
fn controller<'a>(id: u32, synced: MobSyncedRef<'_>, w: &'a MobWorld) -> Option<&'a Seen> {
    if synced.no_ai() {
        return None;
    }
    w.rides
        .first_passenger(id)
        .and_then(|rider| w.passenger_object(rider))
        .filter(|r| {
            r.alive
                && !w.entity_tag_bit(&r.kind, crate::items::EntityTypeTags::NON_CONTROLLING_RIDER)
        })
}
/// Vehicle goal flags are independent of whether the rider has a combat target.
/// Ravager.updateControlFlags permits a rider in `#minecraft:raiders` (the resolved
/// tag, so a data pack's change applies), unlike Mob.updateControlFlags.
pub fn drive(m: &mut Mob, base: &EntityBase, synced: MobSyncedRef<'_>, w: &MobWorld) {
    let rider = controller(base.id.get(), synced, w);
    let disabled = rider.is_some_and(|r| {
        m.species() != Species::Ravager
            || !w.entity_tag_bit(&r.kind, crate::items::EntityTypeTags::RAIDERS)
    });
    let flags = CONTROLLED
        | if m.species() == Species::Ravager {
            TARGET
        } else {
            0
        };
    if disabled {
        m.ai.goals.disabled |= flags;
    } else {
        m.ai.goals.disabled &= !flags;
    }
    // Keep the existing combat steering and ranged stopping distance.
    let Some((seen, t)) = rider.and_then(|r| {
        r.target
            .and_then(|target| w.target_info(target))
            .filter(|t| t.alive && !(t.is_player && t.creative))
            .map(|t| (r, t))
    }) else {
        return;
    };
    m.look_at_speed([t.position.x, t.eye_y, t.position.z], 30.0, 30.0);
    let close = ranged(seen.species)
        && m.distance_sqr(base, t.position) < RANGED_DISTANCE * RANGED_DISTANCE;
    if close {
        m.nav_stop();
    } else if m.ai.nav.is_done() || (base.tick_count + base.id.get()).is_multiple_of(10) {
        m.nav_move_to_entity(
            base,
            synced,
            w,
            [t.position.x, t.position.y, t.position.z],
            0,
            1.0,
        );
    }
}
/// Whether a passenger steers the mob `id`.
pub fn mob_controlled(id: u32, synced: MobSyncedRef<'_>, w: &MobWorld) -> bool {
    controller(id, synced, w).is_some()
}
/// `Mob.getControllingPassenger` is `rider`: the vehicle's first passenger (a
/// player aboard sits first, `Entity.addPassenger`), the vehicle not NoAI,
/// and a rider able to steer (`Entity.canControlVehicle`: not tagged
/// `non_controlling_rider`). The overrides in `AbstractHorse`, `Pig`,
/// `Strider`, `HappyGhast` and `AbstractNautilus` fall back to it for a mob.
pub fn controls_vehicle(
    vehicle: MobSyncedRef<'_>,
    rider: &EntityBase,
    player_aboard: bool,
    non_controlling: bool,
    first_passenger: Option<u32>,
) -> bool {
    !vehicle.no_ai()
        && !player_aboard
        && !non_controlling
        && first_passenger == Some(rider.id.get())
}
/// Whether a mob rider takes its mob vehicle's `yBodyRot` each tick, as
/// 26.3 does in `AbstractHorse.positionRider` and `Chicken.positionRider`
/// (any living rider), and in `AbstractSkeleton.rideTick` and
/// `Drowned.rideTick` for a rider steering a `PathfinderMob`
/// (`getControlledVehicle`: the vehicle's `getControllingPassenger`, which
/// `controlling` says). Any other rider's body turns on its own
/// (`BodyRotationControl`).
pub fn takes_vehicle_body(vehicle: &Mob, rider: &Mob, controlling: bool) -> bool {
    let steers = BODY_COPYING_RIDERS.contains(&rider.species());
    let pathfinder = !NON_PATHFINDERS.contains(&vehicle.species());
    super::equine::is_equine(vehicle.species())
        || vehicle.species() == Species::Chicken
        || (steers && controlling && pathfinder)
}
/// `LivingEntityRenderer.solveBodyRot` for the rider of a living vehicle:
/// the body drawn from the vehicle's, at most 85 degrees off the head, and
/// past 50 degrees turned a fifth of the way back toward it.
pub fn solve_body_rot(head: f32, vehicle_body: f32) -> f32 {
    let diff = super::living::wrap(head - vehicle_body).clamp(-85.0, 85.0);
    let mut body = head - diff;
    if diff.abs() > 50.0 {
        body += diff * 0.2;
    }
    body
}

// The navigation loan must end even if passenger AI unwinds. Move the live
// navigation back, including any progress made before the unwind.
struct NavigationLoan<'a> {
    rider: &'a mut Mob,
    vehicle: &'a mut Mob,
}

impl<'a> NavigationLoan<'a> {
    fn new(
        rider: &'a mut Mob,
        vehicle: &'a mut Mob,
        vehicle_base: &EntityBase,
        vehicle_synced: MobSyncedRef<'_>,
        vehicle_passenger: bool,
    ) -> Self {
        let body = vehicle.path_mob(vehicle_base, vehicle_synced);
        std::mem::swap(&mut rider.ai.nav, &mut vehicle.ai.nav);
        rider.ai.navigation_redirect = Some(Box::new(super::nav::Redirect {
            own: std::mem::take(&mut vehicle.ai.nav),
            body,
            follow_range: vehicle.attrs.follow_range as f32,
            passenger: vehicle_passenger,
            in_liquid: vehicle.is_in_liquid(vehicle_base),
        }));
        Self { rider, vehicle }
    }
}

impl Drop for NavigationLoan<'_> {
    fn drop(&mut self) {
        let redirect = self
            .rider
            .ai
            .navigation_redirect
            .take()
            .expect("navigation loan lasts for the tick");
        self.vehicle.ai.nav = std::mem::replace(&mut self.rider.ai.nav, redirect.own);
    }
}

/// The mobs outside the tick loan, plus the vehicle the rider's navigation borrows.
struct LiveWithVehicle<'a> {
    rest: &'a dyn LiveMobs,
    vehicle: MobRead<'a>,
}

impl LiveMobs for LiveWithVehicle<'_> {
    fn find(&self, id: u32) -> Option<MobRead<'_>> {
        self.rest
            .find(id)
            .or_else(|| (self.vehicle.base.id.get() == id).then_some(self.vehicle))
    }

    fn for_each(&self, visitor: &mut dyn FnMut(MobRead<'_>)) {
        self.rest.for_each(visitor);
        visitor(self.vehicle);
    }
}

/// Tick a passenger with Mob.getNavigation's recursive vehicle redirection.
/// Navigation is lent, not copied: goal start/stop/path progress all address
/// the same object the vehicle ticks. The pathfinder sees the vehicle body.
pub fn tick(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
) -> bool {
    tick_with(mobs, key, w, level, events, Mob::tick)
}

/// Return an inline consumption pause only after restoring a rider's navigation loan.
pub fn tick_until_consumption(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
    movement: &mut Option<super::ai::MobMovement>,
) -> super::ai::TickProgress {
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            m.tick_until_consumption(base, synced, w, level, events, movement)
        },
    )
}

/// Resume after flushing staged `register_behaviors` with the current navigation owner.
pub fn resume_after_register_behaviors(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    stage: super::ai::BrainStage,
    events: &mut Vec<super::MobEvent>,
    movement: &mut Option<super::ai::MobMovement>,
) -> super::ai::TickProgress {
    if is_gone(mobs, key) {
        return super::ai::TickProgress::Complete(false);
    }
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            let progress = super::ai::resume_after_register_behaviors(
                m,
                base,
                synced,
                w,
                level,
                stage,
                events,
                Some(movement),
            );
            settle(m, base, synced.read(), w, progress)
        },
    )
}

/// Resume after equipment detection with the current navigation owner.
pub fn resume_after_equipment(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
    movement: &mut Option<super::ai::MobMovement>,
) -> super::ai::TickProgress {
    if is_gone(mobs, key) {
        return super::ai::TickProgress::Complete(false);
    }
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            let progress = super::ai::resume_after_equipment(
                m,
                base,
                synced,
                w,
                level,
                events,
                Some(movement),
            );
            settle(m, base, synced.read(), w, progress)
        },
    )
}

/// Resume the paused living AI step with the current vehicle/navigation owner.
pub fn resume_after_consumption(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
    movement: &mut Option<super::ai::MobMovement>,
) -> super::ai::TickProgress {
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            let progress = super::ai::resume_after_consumption(
                m,
                base,
                synced,
                w,
                level,
                events,
                Some(movement),
            );
            settle(m, base, synced.read(), w, progress)
        },
    )
}

/// Resume the tick after the owning level runs the drink's item effects.
pub fn resume_after_drink(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    resume: super::ai::DrinkResume,
    events: &mut Vec<super::MobEvent>,
    movement: &mut Option<super::ai::MobMovement>,
) -> super::ai::TickProgress {
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            let progress = super::ai::resume_after_drink(
                m,
                base,
                synced,
                w,
                level,
                events,
                resume,
                Some(movement),
            );
            settle(m, base, synced.read(), w, progress)
        },
    )
}

/// Resume after the owning game settled the tick's stabs ([`super::ai::Pause::Stab`]), unless
/// settling them removed the mob.
pub fn resume_after_stab(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
    movement: &mut Option<super::ai::MobMovement>,
) -> super::ai::TickProgress {
    if is_gone(mobs, key) {
        return super::ai::TickProgress::Complete(false);
    }
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            let progress =
                super::ai::resume_after_stab(m, base, synced, w, level, events, Some(movement));
            settle(m, base, synced.read(), w, progress)
        },
    )
}

/// Resume the paused tick after `living_breathe` with the current vehicle/navigation owner.
pub fn resume_after_breathing(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    air: super::ai::AirPause,
    known_speed: sunrise_core::geometry::Vec3,
    breath: Option<crate::breathing::Breath>,
    events: &mut Vec<super::MobEvent>,
    movement: &mut Option<super::ai::MobMovement>,
) -> super::ai::TickProgress {
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            let progress = super::ai::resume_after_breathing(
                m,
                base,
                synced,
                w,
                level,
                events,
                air,
                known_speed,
                breath,
                Some(movement),
            );
            settle(m, base, synced.read(), w, progress)
        },
    )
}

/// Resume the breeding goal or brain with the current vehicle/navigation owner.
pub fn resume_after_birth(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    resume: super::ai::BreedingResume,
    events: &mut Vec<super::MobEvent>,
    movement: &mut Option<super::ai::MobMovement>,
) -> super::ai::TickProgress {
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            let progress =
                super::ai::resume_after_birth(m, base, synced, w, level, events, resume, movement);
            settle(m, base, synced.read(), w, progress)
        },
    )
}

/// Resume the tick with its current navigation owner after settling a hit.
pub fn resume_after_damage(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    resume: super::ai::DamageResume,
    events: &mut Vec<super::MobEvent>,
    movement: &mut Option<super::ai::MobMovement>,
) -> super::ai::TickProgress {
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            let progress = super::ai::resume_after_damage(
                m,
                base,
                synced,
                w,
                level,
                events,
                resume,
                Some(movement),
            );
            settle(m, base, synced.read(), w, progress)
        },
    )
}

/// Resume after the level applied (or refused) the paused landing.
pub fn resume_movement(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    movement: &mut Option<super::ai::MobMovement>,
    events: &mut Vec<super::MobEvent>,
) -> super::ai::TickProgress {
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            let progress = super::ai::resume_movement(m, base, synced, w, level, movement, events);
            settle(m, base, synced.read(), w, progress)
        },
    )
}

pub fn resume_after_inside_effects(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    paused: super::ai::InsidePause,
    events: &mut Vec<super::MobEvent>,
) -> super::ai::TickProgress {
    tick_with(
        mobs,
        key,
        w,
        level,
        events,
        |m, base, synced, w, level, events| {
            let progress =
                super::ai::resume_after_inside_effects(m, base, synced, w, level, events, paused);
            settle(m, base, synced.read(), w, progress)
        },
    )
}

/// A resume asked for a row the owner has already removed from the level.
fn is_gone(mobs: &impl MobRows, key: EntityKey) -> bool {
    mobs.row(key)
        .is_none_or(|r| r.base.is_removed() || r.synced.pending_removal().is_some())
}

fn settle(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    progress: super::ai::TickProgress,
) -> super::ai::TickProgress {
    if matches!(progress, super::ai::TickProgress::Complete(_)) {
        super::neutral_anger::after_tick(m, base, synced, w.game_time);
    }
    progress
}

/// The mob whose navigation `key` borrows: the end of the chain of vehicles each steered by the mob below it.
fn navigation_owner(mobs: &impl MobRows, key: EntityKey, w: &MobWorld) -> EntityKey {
    let mut owner = key;
    if mobs.row(key).is_none_or(|r| r.synced.no_ai()) {
        return owner;
    }
    // Each hop is steered by the previous owner, so a mount cycle returns to `key` and stops.
    while let Some(rider) = mobs.row(owner)
        && let Some(vehicle_id) = w.rides.vehicle(rider.base.id.get())
        && let Some(vehicle_key) = mobs.key_of(vehicle_id)
        && vehicle_key != key
        && let Some(vehicle) = mobs.row(vehicle_key)
        && controller(vehicle_id, vehicle.synced, w).is_some_and(|r| r.id == rider.base.id.get())
    {
        owner = vehicle_key;
    }
    owner
}

fn tick_with<R>(
    mobs: &mut impl MobRows,
    key: EntityKey,
    w: &MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
    step: impl FnOnce(
        &mut Mob,
        &mut EntityBase,
        &mut MobSyncedWork,
        &MobWorld,
        &mut super::DamageLevel<'_>,
        &mut Vec<super::MobEvent>,
    ) -> R,
) -> R {
    let owner = navigation_owner(mobs, key, w);
    let species = mobs
        .row(key)
        .map(|r| r.mob.species())
        .expect("tick key is present");
    // The fast path has no live mob list, so resumed Creaking cramming would drop every pinned peer.
    if species != Species::Creaking
        && !mod_api::__private::listened(mod_api::HookId::LivingChangeTarget)
    {
        if owner == key {
            let t = mobs.row_mut(key).expect("tick key is present");
            return step(t.mob, t.base, t.synced, w, level, events);
        }
        let (rider, vehicle) = mobs
            .pair_mut(key, owner)
            .expect("rider and vehicle are distinct and present");
        let passenger = w.rides.vehicle(vehicle.base.id.get()).is_some();
        let loan = NavigationLoan::new(
            rider.mob,
            vehicle.mob,
            vehicle.base,
            vehicle.synced.read(),
            passenger,
        );
        return step(loan.rider, rider.base, rider.synced, w, level, events);
    }
    mobs.with_rest(
        key,
        (owner != key).then_some(owner),
        |rider, vehicle, live| {
            let Some(vehicle) = vehicle else {
                let mut scoped = w.clone();
                scoped.live_mobs = Some(live);
                return step(
                    &mut *rider.mob,
                    &mut *rider.base,
                    &mut *rider.synced,
                    &scoped,
                    level,
                    events,
                );
            };
            let passenger = w.rides.vehicle(vehicle.base.id.get()).is_some();
            let loan = NavigationLoan::new(
                &mut *rider.mob,
                &mut *vehicle.mob,
                &*vehicle.base,
                vehicle.synced.read(),
                passenger,
            );
            let live = LiveWithVehicle {
                rest: live,
                vehicle: MobRead {
                    mob: &*loan.vehicle,
                    base: &*vehicle.base,
                    synced: vehicle.synced.read(),
                },
            };
            let mut scoped = w.clone();
            scoped.live_mobs = Some(&live);
            step(
                loan.rider,
                &mut *rider.base,
                &mut *rider.synced,
                &scoped,
                level,
                events,
            )
        },
    )
    .expect("rider and vehicle are present")
}
/// `Mob.requiresCustomPersistence`: a passenger never despawns.
pub fn keeps_alive(id: u32, rides: &dyn MobRides) -> bool {
    rides.vehicle(id).is_some()
}
/// [`keeps_alive`] by store key where the riding graph answers keys, by wire id otherwise.
pub fn keeps_alive_key(
    instance: LevelInstance,
    key: EntityKey,
    wire_id: u32,
    rides: &dyn MobRides,
) -> bool {
    if rides.uses_key_lookup() {
        rides.vehicle_of_key(instance, key).is_some()
    } else {
        rides.vehicle(wire_id).is_some()
    }
}

/// `IsChickenJockey`, `SkeletonTrap` and `SkeletonTrapTime`.
pub fn write_nbt(m: &Mob, map: &mut crate::entity_nbt::EntityTagWriter) {
    match m.species() {
        Species::Chicken => {
            map.insert(
                "IsChickenJockey".into(),
                Tag::Byte(i8::from(m.extra.jockey)),
            );
        }
        Species::SkeletonHorse => {
            map.insert("SkeletonTrap".into(), Tag::Byte(i8::from(m.extra.trap)));
            map.insert("SkeletonTrapTime".into(), Tag::Int(m.extra.trap_time));
        }
        _ => {}
    }
}
pub fn read_nbt(m: &mut Mob, tag: &Tag) {
    let int = |key: &str| match tag.get(key) {
        Some(Tag::Int(v)) => *v,
        Some(Tag::Byte(v)) => i32::from(*v),
        Some(Tag::Short(v)) => i32::from(*v),
        _ => 0,
    };
    match m.species() {
        Species::Chicken => m.extra.jockey = int("IsChickenJockey") != 0,
        Species::SkeletonHorse => {
            m.extra.trap = int("SkeletonTrap") != 0;
            m.extra.trap_time = int("SkeletonTrapTime");
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::{EmptyRides, MobTurn, WireRides};
    use crate::store::base::BaseFlags;

    struct Rows(Vec<(Mob, EntityBase, MobSyncedWork)>);

    struct Others<'a>(Vec<MobRead<'a>>);

    impl LiveMobs for Others<'_> {
        fn find(&self, id: u32) -> Option<MobRead<'_>> {
            self.0.iter().copied().find(|r| r.base.id.get() == id)
        }

        fn for_each(&self, visitor: &mut dyn FnMut(MobRead<'_>)) {
            self.0.iter().for_each(|&r| visitor(r));
        }
    }

    impl MobRows for Rows {
        fn key_of(&self, id: u32) -> Option<EntityKey> {
            let slot = self.0.iter().position(|(_, base, _)| base.id.get() == id)?;
            Some(EntityKey::from_parts(slot as u32, 0))
        }

        fn row(&self, key: EntityKey) -> Option<MobRead<'_>> {
            self.0
                .get(key.slot() as usize)
                .map(|(mob, base, synced)| MobRead {
                    mob,
                    base,
                    synced: synced.read(),
                })
        }

        fn row_mut(&mut self, key: EntityKey) -> Option<MobTurn<'_>> {
            self.0
                .get_mut(key.slot() as usize)
                .map(|(mob, base, synced)| MobTurn { mob, base, synced })
        }

        fn pair_mut(&mut self, a: EntityKey, b: EntityKey) -> Option<(MobTurn<'_>, MobTurn<'_>)> {
            let [x, y] = self
                .0
                .get_disjoint_mut([a.slot() as usize, b.slot() as usize])
                .ok()?;
            Some((
                MobTurn {
                    mob: &mut x.0,
                    base: &mut x.1,
                    synced: &mut x.2,
                },
                MobTurn {
                    mob: &mut y.0,
                    base: &mut y.1,
                    synced: &mut y.2,
                },
            ))
        }

        fn for_each(&self, visitor: &mut dyn FnMut(MobRead<'_>)) {
            self.0.iter().for_each(|(mob, base, synced)| {
                visitor(MobRead {
                    mob,
                    base,
                    synced: synced.read(),
                })
            });
        }

        fn with_rest<R>(
            &mut self,
            a: EntityKey,
            b: Option<EntityKey>,
            f: impl FnOnce(&mut MobTurn<'_>, Option<&mut MobTurn<'_>>, &dyn LiveMobs) -> R,
        ) -> Option<R> {
            let (mut first, mut second, mut rest) = (None, None, Vec::new());
            for (slot, (mob, base, synced)) in self.0.iter_mut().enumerate() {
                if slot == a.slot() as usize {
                    first = Some(MobTurn { mob, base, synced });
                } else if b.is_some_and(|b| slot == b.slot() as usize) {
                    second = Some(MobTurn { mob, base, synced });
                } else {
                    rest.push(MobRead {
                        mob: &*mob,
                        base: &*base,
                        synced: synced.read(),
                    });
                }
            }
            let mut first = first?;
            if b.is_some() && second.is_none() {
                return None;
            }
            Some(f(&mut first, second.as_mut(), &Others(rest)))
        }
    }

    fn base_of(m: &Mob, id: u32, at: Vec3) -> EntityBase {
        crate::mobs::living::test_base(m, id, at)
    }

    fn attachment(v: &Mob) -> [f64; 3] {
        passenger_attachment(v, &base_of(v, 1, Vec3::ZERO))
    }

    #[test]
    #[ignore = "daily"]
    fn actual_tick_restores_navigation_after_goal_unwind() {
        use super::super::goals::{Cx, Goal};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        #[derive(Debug, Clone)]
        struct UnwindGoal(Arc<AtomicUsize>, Arc<i32>);
        impl Goal for UnwindGoal {
            #[inline]
            fn flags(&self) -> u8 {
                0
            }
            #[inline]
            fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
                true
            }
            #[inline]
            fn every_tick(&self) -> bool {
                true
            }
            #[inline]
            fn box_clone(&self) -> Box<dyn Goal> {
                Box::new(self.clone())
            }
            #[inline]
            fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
                self.0.fetch_add(1, Ordering::SeqCst);
                assert_eq!(
                    m.ai.nav.speed_modifier, 9.25,
                    "actual tick must loan vehicle navigation"
                );
                m.ai.nav.speed_modifier = 1.25;
                m.ai.nav.target_pos = Some([7, 8, 9]);
                m.ai.navigation_redirect.as_mut().unwrap().own.stuck = true;
                eprintln!("RIDER_SITE_GOAL_PROGRESS");
                std::panic::resume_unwind(Box::new(self.1.clone()));
            }
        }
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = Species::Zombie;
        kind.id = "minecraft:zombie".into();
        let mut rider = Mob::new(Arc::new(kind), 0.0);
        let mut rider_base = base_of(&rider, 72, Vec3::new(2.0, 80.0, 0.5));
        let rider_synced = MobSyncedWork::for_mob(&rider, None);
        let rides = WireRides(vec![(72, 71)]);
        rider_base.flags.insert(BaseFlags::ON_GROUND);
        rider.ai.nav.speed_modifier = 3.75;
        rider.ai.nav.target_pos = Some([1, 2, 3]);
        rider.ai.goals.clear();
        rider.ai.targets.clear();
        let calls = Arc::new(AtomicUsize::new(0));
        let payload = Arc::new(17);
        rider
            .ai
            .goals
            .add(0, UnwindGoal(calls.clone(), payload.clone()));
        let seen = [rider.seen(
            &rider_base,
            rider_synced.read(),
            &rides,
            None,
            &crate::items::Items::empty(),
        )];
        let mut vehicle = Mob::new(crate::mobs::sensor_scan_tests::kind(), 0.0);
        let vehicle_base = base_of(&vehicle, 71, Vec3::ZERO);
        let vehicle_synced = MobSyncedWork::for_mob(&vehicle, None);
        vehicle.ai.nav.speed_modifier = 9.25;
        let mut mobs = Rows(vec![
            (rider, rider_base, rider_synced),
            (vehicle, vehicle_base, vehicle_synced),
        ]);
        let root = std::env::var_os("SUNRISE_TEST_RESOURCES").expect("prepared resources required");
        assert!(crate::mobs::world::with_resource_test_world(
            std::path::Path::new(&root),
            &seen,
            true,
            true,
            |_, _| {},
            |w, _| {
                let w = &MobWorld {
                    rides: &rides,
                    ..w.clone()
                };
                assert!(mob_controlled(71, mobs.0[1].2.read(), w));
                let mut health = crate::health::TestLevel::new(0);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    tick(
                        &mut mobs,
                        EntityKey::from_parts(0, 0),
                        w,
                        &mut health.level(),
                        &mut Vec::new(),
                    );
                }));
                assert_eq!(
                    calls.load(Ordering::SeqCst),
                    1,
                    "real goal was not executed"
                );
                let caught = result.unwrap_err().downcast::<Arc<i32>>().unwrap();
                assert!(Arc::ptr_eq(&caught, &payload));
                assert_eq!(
                    mobs.0[1].0.ai.nav.speed_modifier, 1.25,
                    "vehicle navigation progress not returned"
                );
                assert_eq!(mobs.0[1].0.ai.nav.target_pos, Some([7, 8, 9]));
                assert_eq!(
                    mobs.0[0].0.ai.nav.speed_modifier, 3.75,
                    "private rider navigation not returned"
                );
                assert_eq!(mobs.0[0].0.ai.nav.target_pos, Some([1, 2, 3]));
                assert!(mobs.0[0].0.ai.nav.stuck, "private navigation progress lost");
                assert!(mobs.0[0].0.ai.navigation_redirect.is_none());
                eprintln!("RIDER_SITE_RESTORED");
            }
        ));
    }

    // Lower-layer loan test, not a native GoalContext integration test.
    #[test]
    #[ignore = "daily"]
    fn retained_controller_disables_goals_without_becoming_a_target() {
        let mut vehicle = of(Species::Spider);
        let vehicle_base = base_of(&vehicle, 71, Vec3::ZERO);
        let mut vehicle_synced = MobSyncedWork::for_mob(&vehicle, None);
        let mut rider = of(Species::Skeleton);
        let rider_base = base_of(&rider, 72, Vec3::ZERO);
        let rider_synced = MobSyncedWork::for_mob(&rider, None);
        let rides = WireRides(vec![(rider_base.id.get(), vehicle_base.id.get())]);
        let custom = std::sync::Arc::make_mut(&mut rider.kind);
        custom.id = "test:custom_rider".into();
        // Its place in the one-type registry the tags below bind, as a content type's is set
        // at load; in the resource world's registry that slot is a type outside the tag.
        custom.flags.entity_tag_slot = Some(0);
        let retained = [rider.seen(
            &rider_base,
            rider_synced.read(),
            &rides,
            None,
            &crate::items::Items::empty(),
        )];
        let root = std::env::var_os("SUNRISE_TEST_RESOURCES").expect("prepared resources required");
        assert!(crate::mobs::world::with_resource_test_world(
            std::path::Path::new(&root),
            &[],
            true,
            true,
            |_, _| {},
            |w, _| {
                let w = MobWorld {
                    side: crate::motion::dry_side(),
                    variant_tables: None,
                    passenger_objects: &retained,
                    rides: &rides,
                    ..w.clone()
                };
                drive(&mut vehicle, &vehicle_base, vehicle_synced.read(), &w);
                assert_eq!(vehicle.ai.goals.disabled & CONTROLLED, CONTROLLED);
                assert!(w.seen(rider_base.id.get()).is_none());
                assert!(
                    w.target_info(super::super::Who::Mob(rider_base.id.get()))
                        .is_none()
                );
                assert_eq!(w.others_near(vehicle.bounds(&vehicle_base)).count(), 0);

                let mut items = crate::items::Items::empty();
                items.set_entity_type_tags(crate::items::EntityTypeTags::from_ordered(
                    [(
                        "minecraft:non_controlling_rider".into(),
                        vec![rider.kind.id.clone()],
                    )]
                    .into(),
                    vec![rider.kind.id.clone()].into(),
                ));
                drive(
                    &mut vehicle,
                    &vehicle_base,
                    vehicle_synced.read(),
                    &MobWorld {
                        items: Some(&items),
                        ..w.clone()
                    },
                );
                assert_eq!(vehicle.ai.goals.disabled & CONTROLLED, 0);

                drive(
                    &mut vehicle,
                    &vehicle_base,
                    vehicle_synced.read(),
                    &MobWorld {
                        rides: &EmptyRides,
                        ..w.clone()
                    },
                );
                assert_eq!(vehicle.ai.goals.disabled & CONTROLLED, 0);
                vehicle_synced.set_no_ai(true);
                drive(&mut vehicle, &vehicle_base, vehicle_synced.read(), &w);
                assert_eq!(vehicle.ai.goals.disabled & CONTROLLED, 0);
            }
        ));
    }

    /// `Ravager.updateControlFlags`: a rider in `#minecraft:raiders` keeps the ravager's goals
    /// on, any other mob rider turns them off. The tag is read as resolved, so a data pack that
    /// adds a type to it, or takes one out, changes which riders steer.
    #[test]
    #[ignore = "daily"]
    fn a_ravagers_goals_follow_the_raiders_tag_of_its_rider() {
        let mut ravager = of(Species::Ravager);
        let ravager_base = base_of(&ravager, 81, Vec3::ZERO);
        let ravager_synced = MobSyncedWork::for_mob(&ravager, None);
        let mut riders = [of(Species::Pillager), of(Species::Zombie)];
        let rider_synceds = riders.each_ref().map(|r| MobSyncedWork::for_mob(r, None));
        let rider_bases = [
            base_of(&riders[0], 82, Vec3::ZERO),
            base_of(&riders[1], 83, Vec3::ZERO),
        ];
        // Each its own type, at its place in the two-type registry the tag tables below bind
        // (the test mobs share one type otherwise).
        for (slot, (rider, id)) in riders
            .iter_mut()
            .zip(["minecraft:pillager", "minecraft:zombie"])
            .enumerate()
        {
            let kind = std::sync::Arc::make_mut(&mut rider.kind);
            kind.id = id.into();
            kind.flags.entity_tag_slot = Some(slot);
        }
        let ids: Vec<String> = riders.iter().map(|r| r.kind.id.clone()).collect();
        let raiders = |members: &[&str]| {
            let mut items = crate::items::Items::empty();
            items.set_entity_type_tags(crate::items::EntityTypeTags::from_ordered(
                [(
                    "minecraft:raiders".into(),
                    members.iter().map(|m| m.to_string()).collect(),
                )]
                .into(),
                ids.clone().into(),
            ));
            items
        };
        let aboard = rider_bases
            .each_ref()
            .map(|b| (b.id.get(), ravager_base.id.get()));
        let all_aboard = WireRides(aboard.to_vec());
        let retained = [0, 1].map(|i| {
            riders[i].seen(
                &rider_bases[i],
                rider_synceds[i].read(),
                &all_aboard,
                None,
                &crate::items::Items::empty(),
            )
        });
        let (pillager, zombie) = (ids[0].as_str(), ids[1].as_str());
        let root = std::env::var_os("SUNRISE_TEST_RESOURCES").expect("prepared resources required");
        assert!(crate::mobs::world::with_resource_test_world(
            std::path::Path::new(&root),
            &[],
            true,
            true,
            |_, _| {},
            |w, _| {
                // (tag members, rider, whether the ravager's goals stay on)
                let cases = [
                    (&[pillager][..], 0, true),
                    (&[pillager][..], 1, false),
                    (&[pillager, zombie][..], 1, true),
                    (&[zombie][..], 0, false),
                ];
                for (members, rider, steers) in cases {
                    let items = raiders(members);
                    let first = WireRides(vec![aboard[rider]]);
                    let w = MobWorld {
                        side: crate::motion::dry_side(),
                        variant_tables: None,
                        passenger_objects: &retained,
                        items: Some(&items),
                        rides: &first,
                        ..w.clone()
                    };
                    drive(&mut ravager, &ravager_base, ravager_synced.read(), &w);
                    let off = ravager.ai.goals.disabled & CONTROLLED == CONTROLLED;
                    assert_eq!(!off, steers, "{members:?}, rider {}", ids[rider]);
                }
            }
        ));
    }

    #[test]
    fn navigation_loan_restores_both_owners_after_unwind() {
        for unwind in [false, true] {
            let kind = crate::mobs::sensor_scan_tests::kind();
            let mut rider = Mob::new(kind.clone(), 0.0);
            let mut vehicle = Mob::new(kind, 0.0);
            let vehicle_base = base_of(&vehicle, 2, Vec3::ZERO);
            let vehicle_synced = MobSyncedWork::for_mob(&vehicle, None);
            rider.ai.nav.target_pos = Some([1, 2, 3]);
            rider.ai.nav.speed_modifier = 1.25;
            vehicle.ai.nav.target_pos = Some([4, 5, 6]);
            vehicle.ai.nav.speed_modifier = 2.5;
            let payload = std::sync::Arc::new(17);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let loan = NavigationLoan::new(
                    &mut rider,
                    &mut vehicle,
                    &vehicle_base,
                    vehicle_synced.read(),
                    false,
                );
                assert_eq!(loan.rider.ai.nav.target_pos, Some([4, 5, 6]));
                loan.rider.ai.nav.target_pos = Some([7, 8, 9]);
                loan.rider.ai.nav.speed_modifier = 3.75;
                // The rider's private navigation can also progress during AI.
                loan.rider
                    .ai
                    .navigation_redirect
                    .as_mut()
                    .unwrap()
                    .own
                    .stuck = true;
                if unwind {
                    std::panic::resume_unwind(Box::new(payload.clone()));
                }
            }));
            if unwind {
                let caught = result
                    .unwrap_err()
                    .downcast::<std::sync::Arc<i32>>()
                    .unwrap();
                assert!(std::sync::Arc::ptr_eq(&caught, &payload));
            } else {
                assert!(result.is_ok());
            }
            assert!(rider.ai.navigation_redirect.is_none());
            assert_eq!(rider.ai.nav.target_pos, Some([1, 2, 3]));
            assert_eq!(rider.ai.nav.speed_modifier, 1.25);
            assert!(rider.ai.nav.stuck);
            assert_eq!(vehicle.ai.nav.target_pos, Some([7, 8, 9]));
            assert_eq!(vehicle.ai.nav.speed_modifier, 3.75);
        }
    }

    #[test]
    fn attachments_turn_with_the_vehicle() {
        // A ravager's seat sits a sixteenth behind its centre: vanilla's Vec3.yRot gives these exactly
        // (HotSpot 25.0.4.1, x86-64).
        let behind = [0.0, 2.2625, -0.0625];
        let bits = |v: [f64; 3]| v.map(f64::to_bits);
        assert_eq!(bits(rotated(behind, 0.0)), bits([0.0, 2.2625, -0.0625]));
        // Facing west (yaw 90), behind is to the east.
        assert_eq!(bits(rotated(behind, 90.0)), bits([0.0625, 2.2625, 0.0]));
        // A point the double-precision turn moved by a few bits.
        let point = [
            f64::from_bits(0xbff2_ffd6_a376_26f4),
            f64::from_bits(0x400f_4e32_6c3a_85f4),
            f64::from_bits(0xc005_dbf0_485d_806c),
        ];
        assert_eq!(
            bits(rotated(point, f32::from_bits(0x4377_00d0))),
            [
                0xc000_68df_242c_bc71,
                0x400f_4e32_6c3a_85f4,
                0x4001_4917_8633_8cb8
            ]
        );
    }
    fn of(species: Species) -> Mob {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = species;
        Mob::new(std::sync::Arc::new(kind), 0.0)
    }
    /// 26.3 bytecode (`javap -c`): `AbstractHorse.positionRider` and
    /// `Chicken.positionRider` set every living rider's `yBodyRot` to the
    /// vehicle's; `AbstractSkeleton.rideTick` and `Drowned.rideTick` take it
    /// from a `PathfinderMob` they control; no other vehicle or rider does.
    #[test]
    fn only_horses_chickens_and_steering_skeletons_take_the_vehicles_body() {
        let takes =
            |vehicle, rider, controlling| takes_vehicle_body(&of(vehicle), &of(rider), controlling);
        for vehicle in [
            Species::Horse,
            Species::SkeletonHorse,
            Species::Camel,
            Species::Llama,
            Species::Chicken,
        ] {
            assert!(takes(vehicle, Species::Zombie, false), "{vehicle:?}");
        }
        assert!(takes(Species::Spider, Species::Skeleton, true));
        assert!(takes(Species::Spider, Species::Drowned, true));
        assert!(!takes(Species::Spider, Species::Skeleton, false));
        // Not a PathfinderMob.
        assert!(!takes(Species::Ghast, Species::Skeleton, true));
        // Their own BodyRotationControl turns these.
        assert!(!takes(Species::Pig, Species::Zombie, true));
        assert!(!takes(Species::Ravager, Species::Pillager, true));
        assert!(!takes(Species::Hoglin, Species::Piglin, true));
        assert!(!takes(Species::Strider, Species::ZombifiedPiglin, true));
    }
    /// `Mob.getControllingPassenger` (26.3 bytecode): the first passenger,
    /// and only while no player is aboard, the vehicle has AI and the rider
    /// can steer.
    #[test]
    fn a_skeleton_steers_its_spider_only_as_its_first_passenger() {
        let spider = of(Species::Spider);
        let mut spider_synced = MobSyncedWork::for_mob(&spider, None);
        let skeleton = of(Species::Skeleton);
        let skeleton = base_of(&skeleton, 2, Vec3::ZERO);
        let steers = |synced: &MobSyncedWork, aboard, non_controlling, first| {
            controls_vehicle(synced.read(), &skeleton, aboard, non_controlling, first)
        };
        assert!(steers(&spider_synced, false, false, Some(2)));
        assert!(!steers(&spider_synced, true, false, Some(2)));
        assert!(!steers(&spider_synced, false, true, Some(2)));
        assert!(!steers(&spider_synced, false, false, Some(3)));
        assert!(!steers(&spider_synced, false, false, None));
        spider_synced.set_no_ai(true);
        assert!(!steers(&spider_synced, false, false, Some(2)));
    }
    /// `LivingEntityRenderer.extractRenderState` draws a rider of a living
    /// vehicle from `solveBodyRot` (the vehicle's body, interpolated with
    /// `rotLerp`), and anything else from its own body.
    #[test]
    fn a_rider_of_a_living_vehicle_is_drawn_from_the_vehicles_body() {
        let mut m = of(Species::Pillager);
        m.body_yaw = 0.0;
        m.previous_body_yaw = 0.0;
        m.head_yaw = 100.0;
        m.previous_head_yaw = 100.0;
        m.extra.vehicle_body = Some((7, 30.0, 50.0));
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        // Halfway, the vehicle's body is at 40: the head is 60 off, so the
        // body is 85-clamped to 40 and turned a fifth of 60 toward the head.
        assert!(close(
            super::super::anim::body_rot(&m, Some(7), 0.5, m.server_old()),
            52.0
        ));
        let base = base_of(&m, 1, Vec3::ZERO);
        assert!(close(
            super::super::anim::state(
                &m,
                &base,
                MobSyncedWork::for_mob(&m, None).read(),
                Some(7),
                false,
                0.5,
                m.server_old()
            )
            .y_rot,
            48.0
        ));
        // Off that vehicle (or onto a boat), its own body again.
        assert!(close(
            super::super::anim::body_rot(&m, Some(8), 0.5, m.server_old()),
            0.0
        ));
        assert!(close(
            super::super::anim::body_rot(&m, None, 0.5, m.server_old()),
            0.0
        ));
    }
    fn npc(scale: f32) -> Mob {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:player".into();
        let mut m = Mob::new(std::sync::Arc::new(kind), 0.0);
        m.extra.model_scale = scale;
        m
    }
    /// An NPC plugin's enlarged fake player: the name it carries sits on the
    /// top of its scaled box, and on a seat it hangs `Avatar`'s 0.6 lower, scaled too.
    #[test]
    fn a_scaled_player_carries_and_sits_in_its_scale() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(close(attachment(&npc(0.0))[1], 1.8));
        assert!(close(attachment(&npc(1.5))[1], 2.7));
        assert!(close(vehicle_attachment(&npc(0.0), 1.375), 0.6));
        assert!(close(vehicle_attachment(&npc(1.5), 1.375), 0.9));
        // On a seat at y 55 (a text display, whose attachment is its feet):
        // a 1.5 NPC's feet at 54.1, where the server puts it.
        let seat = seat(
            [0.0; 3],
            vehicle_attachment(&npc(1.5), 1.375),
            Vec3::new(0.0, 55.0, 0.0),
            0.0,
        );
        assert!(close(seat.y, 54.1));
    }
    /// A scaled vehicle that is not an avatar: `remote_mob_attributes` puts
    /// `minecraft:scale` on any living entity, so the seat rides at the scaled
    /// box height on a cow as on a fake player.
    #[test]
    fn a_scaled_vehicle_seat_stays_scaled() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let mut cow = Mob::new(crate::mobs::sensor_scan_tests::kind(), 0.0);
        // `EntityTypes.COW`: passengerAttachments(1.36875F).
        assert!(close(attachment(&cow)[1], 1.36875));
        cow.extra.model_scale = 2.0;
        assert!(close(attachment(&cow)[1], 2.7375));
    }
    /// The attachments are `EntityTypes` floats widened to double, and a
    /// zombie's seat (2.0125) is above its box (1.95).
    #[test]
    fn seats_are_the_entity_type_floats() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-12;
        assert!(close(up(0.86875)[1], 0.868_749_976_158_142_1));
        assert!(close(f64::from(0.7_f32), 0.699_999_988_079_071));
        assert!(close(
            up(2.0125)[1] - f64::from(0.7_f32),
            1.312_500_059_604_645
        ));
    }
    /// `Pig.getDefaultDimensions`: BABY_DIMENSIONS overrides PASSENGER.
    #[test]
    fn a_baby_pig_uses_its_own_passenger_attachment() {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:pig".into();
        kind.species = Species::Pig;
        let kind = std::sync::Arc::new(kind);
        let mut vehicle = Mob::new(kind.clone(), 0.0);
        let vehicle_base = base_of(&vehicle, 1, Vec3::new(4.5, 200.0, 4.5));
        let rider = Mob::new(kind, 0.0);
        for (scale, baby_y, adult_y) in [
            (0.0, 0.5, 0.868_749_976_158_142_1),
            (1.0, 0.5, 0.868_749_976_158_142_1),
            (2.0, 1.0, 1.737_499_952_316_284_2),
        ] {
            vehicle.extra.model_scale = scale;
            for (age, expected) in [(-24000, baby_y), (-1, baby_y), (0, adult_y), (42, adult_y)] {
                vehicle.extra.age = age;
                let attachment = passenger_attachment(&vehicle, &vehicle_base);
                assert_eq!(attachment, [0.0, expected, 0.0], "age={age}, scale={scale}");
                let offset = vehicle_attachment(&rider, vehicle.width());
                assert_eq!(offset, 0.0);
                assert_eq!(
                    seat(
                        attachment,
                        offset,
                        vehicle_base.position(),
                        vehicle_base.yaw
                    ),
                    Vec3::new(4.5, 200.0 + expected, 4.5)
                );
            }
        }
    }

    /// `Camel.canAddPassenger` takes a third rider, `HappyGhast` a fourth, any other mob one.
    #[test]
    fn a_camel_carries_three_and_other_mobs_one() {
        let camel = of(Species::CamelHusk);
        assert!((0..=2).all(|aboard| can_add_passenger(&camel, aboard)));
        assert!(!can_add_passenger(&camel, 3));
        let ghast = of(Species::HappyGhast);
        assert!(can_add_passenger(&ghast, 3) && !can_add_passenger(&ghast, 4));
        let chicken = of(Species::Chicken);
        assert!(can_add_passenger(&chicken, 0) && !can_add_passenger(&chicken, 1));
    }

    #[test]
    fn archers_keep_their_distance_and_brawlers_close_in() {
        assert!(ranged(Species::Skeleton) && ranged(Species::Pillager));
        assert!(!ranged(Species::Zombie) && !ranged(Species::Vindicator));
    }
    /// `Spider.getVehicleAttachmentPoint` and
    /// `CaveSpider.getVehicleAttachmentPoint`: a vehicle no wider than the
    /// spider takes the spider's fixed seat — 0.3125 of its scale, and a cave
    /// spider's 0.21875 — and a wider one the type's default.
    #[test]
    #[ignore = "daily"]
    fn a_spider_sits_by_its_own_rule_on_a_narrow_vehicle() {
        // World-gated: without the extracted data the body never runs.
        let _ = crate::mobs::world::with_test_world(&[], |_, types| {
            let new = |kind: &str| Mob::new(std::sync::Arc::new(types.types[kind].clone()), 0.0);
            let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
            let chicken = 0.4_f32;
            // Wider than either spider (the boat's 1.375 is not).
            let wide = 2.0_f32;
            let spider = new("minecraft:spider");
            let cave = new("minecraft:cave_spider");
            assert!(spider.width() > chicken && cave.width() > chicken);
            assert!(spider.width() < wide && cave.width() < wide);
            assert!(close(vehicle_attachment(&spider, chicken), 0.3125));
            assert!(close(vehicle_attachment(&cave, chicken), 0.21875));
            assert!(close(vehicle_attachment(&spider, wide), 0.0));
            assert!(close(vehicle_attachment(&cave, wide), 0.0));
            let mut big = new("minecraft:cave_spider");
            big.extra.model_scale = 2.0;
            assert!(close(vehicle_attachment(&big, chicken), 0.4375));
        });
    }
}

#[cfg(test)]
mod keeps_alive_key_tests {
    use super::{EntityKey, LevelInstance, MobRides, keeps_alive_key};
    use crate::mobs::WireRides;

    struct KeyRides {
        instance: LevelInstance,
        rider: EntityKey,
    }

    impl MobRides for KeyRides {
        fn vehicle(&self, _id: u32) -> Option<u32> {
            panic!("a key-answering graph is never asked by wire id")
        }
        fn first_passenger(&self, _id: u32) -> Option<u32> {
            panic!("a key-answering graph is never asked by wire id")
        }
        fn passenger_count(&self, _id: u32) -> usize {
            panic!("a key-answering graph is never asked by wire id")
        }
        fn uses_key_lookup(&self) -> bool {
            true
        }
        fn vehicle_of_key(&self, instance: LevelInstance, key: EntityKey) -> Option<u32> {
            (instance == self.instance && key == self.rider).then_some(7)
        }
    }

    #[test]
    fn only_a_mob_riding_something_is_kept_alive_by_key_or_wire_id() {
        let level_a = LevelInstance::new(1).unwrap();
        let level_b = LevelInstance::new(2).unwrap();
        let rider = EntityKey::from_parts(0, 1);
        let vehicle = EntityKey::from_parts(1, 1);
        let keyed = KeyRides {
            instance: level_a,
            rider,
        };
        assert!(keeps_alive_key(level_a, rider, 3, &keyed));
        assert!(!keeps_alive_key(level_b, rider, 3, &keyed));
        assert!(!keeps_alive_key(level_a, vehicle, 7, &keyed));
        let wired = WireRides(vec![(3, 7)]);
        assert!(keeps_alive_key(level_a, vehicle, 3, &wired));
        assert!(!keeps_alive_key(level_a, rider, 7, &wired));
    }
}

#[cfg(test)]
mod happy_ghast_seat_tests {
    use super::happy_ghast_attachment;
    use sunrise_core::geometry::Vec3;

    #[test]
    fn passengers_take_separate_seats() {
        assert_eq!(happy_ghast_attachment(0), [0.0, 4.0, 1.7]);
        let seats: Vec<_> = (0..4).map(happy_ghast_attachment).collect();
        for (i, a) in seats.iter().enumerate() {
            assert!(seats[i + 1..].iter().all(|b| a != b));
        }
        assert_eq!(happy_ghast_attachment(9), seats[3]);
    }

    #[test]
    fn content_mod_mob_uses_configured_passenger_attachments() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "ruby:bird".into();
        kind.species = super::Species::Zombie;
        kind.passenger_attachments = vec![[0.0, 0.7, -0.1], [0.0, 0.9, 0.2]];
        let kind = std::sync::Arc::new(kind);

        let vehicle = super::Mob::new(kind.clone(), 0.0);
        let vehicle_base = crate::mobs::living::test_base(&vehicle, 1, Vec3::ZERO);
        let first = super::passenger_attachment(&vehicle, &vehicle_base);
        assert!(close(first[0], 0.0));
        assert!(close(first[1], 0.7));
        assert!(close(first[2], -0.1));

        let second = super::passenger_attachment_at(&vehicle, &vehicle_base, 1);
        assert!(close(second[0], 0.0));
        assert!(close(second[1], 0.9));
        assert!(close(second[2], 0.2));

        // Clamps to last seat
        let clamped = super::passenger_attachment_at(&vehicle, &vehicle_base, 5);
        assert_eq!(clamped, second);

        // Scale scales the attachments
        let mut scaled = super::Mob::new(kind, 0.0);
        scaled.extra.model_scale = 2.0;
        let scaled_base = crate::mobs::living::test_base(&scaled, 1, Vec3::ZERO);
        let scaled_first = super::passenger_attachment(&scaled, &scaled_base);
        assert!(close(scaled_first[1], 1.4));
        assert!(close(scaled_first[2], -0.2));
    }
}

#[cfg(test)]
mod vehicle_attachment_tests {
    use super::{Mob, Species, passenger_attachment, vehicle_attachment};
    use sunrise_core::geometry::Vec3;

    fn attachment(v: &Mob) -> [f64; 3] {
        passenger_attachment(v, &crate::mobs::living::test_base(v, 1, Vec3::ZERO))
    }

    fn vehicle(id: &str, species: Species) -> Mob {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = id.into();
        kind.species = species;
        Mob::new(std::sync::Arc::new(kind), 0.0)
    }

    #[test]
    fn a_cube_mob_seats_its_rider_below_the_box_top() {
        let mut slime = vehicle("minecraft:slime", Species::Slime);
        slime.extra.size = 4;
        let top = f64::from(slime.height());
        assert!((attachment(&slime)[1] - (top - 0.0625)).abs() < 1e-9);
    }

    #[test]
    fn a_baby_declares_its_own_seat_and_a_scaled_camel_is_scaled_once() {
        let mut calf = vehicle("minecraft:cow", Species::Cow);
        calf.extra.age = -1;
        assert!((attachment(&calf)[1] - 0.75).abs() < 1e-9);
        let mut camel = vehicle("minecraft:camel", Species::Camel);
        camel.extra.model_scale = 2.0;
        assert_eq!(
            attachment(&camel),
            super::super::camel::passenger_attachment(
                &camel,
                &crate::mobs::living::test_base(&camel, 1, Vec3::ZERO)
            )
        );
    }

    #[test]
    fn a_size_scaled_phantom_and_a_baby_piglin_rider_follow_their_dimensions() {
        let mut phantom = vehicle("minecraft:phantom", Species::Phantom);
        phantom.extra.size = 10;
        assert!((attachment(&phantom)[1] - 0.3375 * 2.5).abs() < 1e-6);
        assert!((vehicle_attachment(&phantom, 1.0) - 0.125 * 2.5).abs() < 1e-6);
        let mut piglin = vehicle("minecraft:zombified_piglin", Species::ZombifiedPiglin);
        piglin.extra.age = -1;
        assert_eq!(vehicle_attachment(&piglin, 1.0), 0.1875);
    }
}
