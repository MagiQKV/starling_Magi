//! A mob's crossbow for native server mods, through a `MobRef`: `CrossbowItem.tryLoadProjectiles`
//! from a stack the mod holds, and `CrossbowItem.performShooting` along the mod's aim.
use super::native_living_flags::live_mob;
use super::native_living_refs::{Worn, equipment_writes};
use super::native_mob_refs::{mob_body_mut, mob_key, mob_row};
use crate::game::server_side::ServerTurn;
use crate::game::{ServerGame, commands::Target};
use glam::DVec3;
use mod_api::{EquipmentSlot, LivingRef, MobCrossbowError, MobRef, ProjectileRef};
use std::cell::RefCell;
use sunrise_core::{geometry::Vec3, random::RandomSource as _};
use sunrise_gameplay_common::game::crossbow_common::{CROSSBOW, FIREWORK_ROCKET};
use sunrise_gameplay_common::game::held_items::is_arrow;
use sunrise_gameplay_common::game::native_entity_refs_common::{
    NativeEntityRefsCommonGameExt1 as _, NativeEntityRefsCommonGameExt5 as _,
};
use sunrise_items::items::ItemStack;
use sunrise_sim::first_person_sim::Hand;
use sunrise_sim::mobs::Who;
use sunrise_sim::projectiles::{Projectile, ProjectileKind};

/// A live mob and the crossbow in one of its hands.
struct Armed {
    id: u32,
    slot: EquipmentSlot,
    kind: String,
    crossbow: ItemStack,
}

/// What a shot may ask: vanilla's mobs use power 1.6 and inaccuracy at most 14, a dispenser 6.
/// More would only send a rocket's collision walk along an arbitrarily long ray.
const MAX_POWER: f32 = 10.0;
const MAX_INACCURACY: f32 = 100.0;

thread_local! {
    /// The mobs whose crossbow is mid-volley: a hook the volley runs must not load or fire it.
    static VOLLEYS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

/// A mob's volley under way, until dropped, however the volley ends.
struct Volleying(u32);

impl Volleying {
    fn enter(id: u32) -> Self {
        VOLLEYS.with(|volleys| volleys.borrow_mut().push(id));
        Self(id)
    }

    fn running(id: u32) -> bool {
        VOLLEYS.with(|volleys| volleys.borrow().contains(&id))
    }
}

impl Drop for Volleying {
    fn drop(&mut self) {
        VOLLEYS.with(|volleys| {
            let mut volleys = volleys.borrow_mut();
            if let Some(at) = volleys.iter().rposition(|id| *id == self.0) {
                volleys.remove(at);
            }
        });
    }
}

/// A shot's direction, speed and spread.
#[derive(Clone, Copy)]
struct Volley {
    aim: DVec3,
    power: f32,
    inaccuracy: f32,
}

impl ServerGame<'_> {
    /// `tryLoadProjectiles` with `ammo` for the crossbow in `mob`'s hand: the items drawn from it.
    pub(in crate::game) fn mob_load_crossbow(
        &mut self,
        lp: &mut ServerTurn,
        mob: MobRef,
        hand: Hand,
        ammo: &ItemStack,
    ) -> Result<u32, MobCrossbowError> {
        let Armed {
            id,
            slot,
            kind,
            mut crossbow,
        } = self.armed_mob(lp, mob, hand)?;
        if crossbow.data().is_some_and(|d| !d.charged.is_empty()) {
            return Err(MobCrossbowError::AlreadyLoaded);
        }
        if ammo.count == 0
            || !(is_arrow(world_items!(self), ammo) || &*ammo.item == FIREWORK_ROCKET)
        {
            return Err(MobCrossbowError::InvalidAmmo);
        }
        let (drawn, debit) = self.draw_weapon_ammo(lp, &crossbow, ammo, id, &kind, false);
        if drawn.is_empty() {
            return Err(MobCrossbowError::NothingDrawn);
        }
        crossbow.data_mut().charged = drawn;
        self.write_mob_hand(lp, id, slot, crossbow)?;
        Ok(debit)
    }

    /// `performShooting` of the loaded crossbow in `mob`'s hand: the projectiles that joined.
    pub(in crate::game) fn mob_shoot_crossbow(
        &mut self,
        lp: &mut ServerTurn,
        mob: MobRef,
        hand: Hand,
        aim: [f64; 3],
        power: f32,
        inaccuracy: f32,
    ) -> Result<Vec<ProjectileRef>, MobCrossbowError> {
        let armed = self.armed_mob(lp, mob, hand)?;
        let aim = DVec3::from_array(aim);
        if !aim.is_finite()
            || aim.try_normalize().is_none()
            || !(0.0..=MAX_POWER).contains(&power)
            || !(0.0..=MAX_INACCURACY).contains(&inaccuracy)
        {
            return Err(MobCrossbowError::InvalidShot);
        }
        if armed.crossbow.data().is_none_or(|d| d.charged.is_empty()) {
            return Err(MobCrossbowError::NotLoaded);
        }
        if self.entity_ids_exhausted() {
            return Err(MobCrossbowError::Unavailable);
        }
        let volley = Volley {
            aim,
            power,
            inaccuracy,
        };
        let _volleying = Volleying::enter(armed.id);
        self.fire_mob_crossbow(lp, mob, armed, volley)
    }

    fn armed_mob(
        &mut self,
        lp: &mut ServerTurn,
        mob: MobRef,
        hand: Hand,
    ) -> Result<Armed, MobCrossbowError> {
        let entity = mob.entity();
        if !self.common.is_logical_server() {
            return Err(MobCrossbowError::Unavailable);
        }
        if self.common.native_lifecycle.epoch() != Some(entity.epoch()) {
            return Err(MobCrossbowError::Stale);
        }
        // The writes are final, so no open frame, parked ones included, may hold the caller's debit,
        // and a root commit telling its joins would queue the shot's join behind a listener.
        if self.common.transactions.open_frames().next().is_some()
            || self.common.transactions.is_committing()
            || self.server.held_out.contains(&entity.id().get())
        {
            return Err(MobCrossbowError::Busy);
        }
        let Some(Target::Mob(id)) = self.native_entity_target(lp, entity) else {
            return Err(MobCrossbowError::Stale);
        };
        if Volleying::running(id) {
            return Err(MobCrossbowError::Busy);
        }
        let kind = live_mob(lp, id)
            .ok_or(MobCrossbowError::Stale)?
            .kind
            .id
            .to_string();
        if !mob_alive(lp, id) {
            return Err(MobCrossbowError::Stale);
        }
        let slot = match hand {
            Hand::Main => EquipmentSlot::MainHand,
            Hand::Off => EquipmentSlot::OffHand,
        };
        let crossbow = self
            .mob_hand_crossbow(lp, id, slot)
            .ok_or(MobCrossbowError::NotCrossbow)?;
        Ok(Armed {
            id,
            slot,
            kind,
            crossbow,
        })
    }

    fn mob_hand_crossbow(
        &self,
        lp: &ServerTurn,
        id: u32,
        slot: EquipmentSlot,
    ) -> Option<ItemStack> {
        let stack = self.equipment_stack_for(lp, Target::Mob(id), slot)?;
        Some(stack.project().into_owned()).filter(|s| &*s.item == CROSSBOW && s.count > 0)
    }

    /// A component write on the held stack: no equip event, as vanilla's `ItemStack.set`.
    fn write_mob_hand(
        &mut self,
        lp: &mut ServerTurn,
        id: u32,
        slot: EquipmentSlot,
        stack: ItemStack,
    ) -> Result<(), MobCrossbowError> {
        mob_body_mut(lp, id)
            .is_some_and(|m| m.set_equipment_stack(slot as usize, Some(stack)))
            .then_some(())
            .ok_or(MobCrossbowError::Stale)
    }

    /// The shooter's eyes, view angles and feet as the next projectile leaves, none once a hook
    /// has removed or killed it.
    fn volley_shooter(
        &self,
        lp: &ServerTurn,
        entity: mod_api::EntityRef,
        id: u32,
    ) -> Option<([f64; 3], [f32; 2], [f64; 3])> {
        if !mob_alive(lp, id) {
            return None;
        }
        let eye = self.entity_eye_position(lp, entity)?;
        let angles = self.entity_rotation(lp, entity)?;
        let feet = mob_row(lp, id)?.1.position().components();
        Some((eye, angles, feet))
    }

    fn fire_mob_crossbow(
        &mut self,
        lp: &mut ServerTurn,
        mob: MobRef,
        armed: Armed,
        volley: Volley,
    ) -> Result<Vec<ProjectileRef>, MobCrossbowError> {
        let Armed {
            id,
            slot,
            kind,
            crossbow: mut weapon,
        } = armed;
        let entity = mob.entity();
        let source = self
            .target_sound_source(lp, Target::Mob(id))
            .ok_or(MobCrossbowError::Stale)?;
        // `ChargedProjectiles.EMPTY` is set before anything flies.
        let charged = std::mem::take(&mut weapon.data_mut().charged);
        weapon.tidy();
        self.write_mob_hand(lp, id, slot, weapon.clone())?;
        let spread = self
            .entity_enchantment_value(lp, &weapon, id, &kind, "minecraft:projectile_spread", 0.0)
            .max(0.0);
        // Every callback the volley runs may rewrite the hands, whatever it writes there: the
        // writes the hands have taken tell, and only this volley's own are expected.
        let mut expected = equipment_writes(lp, Target::Mob(id));
        let mut shots = Vec::new();
        for (index, ammo) in charged.iter().enumerate() {
            // Every projectile reads the shooter as it is now: a hook the last one ran may have
            // removed it, and the volley ends with it.
            let Some((eye, [yaw, pitch], feet)) = self.volley_shooter(lp, entity, id) else {
                break;
            };
            let up = DVec3::from_array(crate::game::server_side::view_vector(yaw, pitch - 90.0));
            let degrees =
                crate::game::server_side::crossbow::fan_angle(charged.len(), spread, index);
            let direction = turned(volley.aim, up, degrees);
            let rocket = &*ammo.item == FIREWORK_ROCKET;
            // `CrossbowItem.shootProjectile` plays the shot before `addFreshEntity` runs.
            let shot_pitch = crate::game::server_side::crossbow::shot_pitch(index, || {
                mob_body_mut(lp, id).map_or(0.5, |m| m.random.next_float())
            });
            self.server_play_sound_on(
                source as usize,
                "minecraft:item.crossbow.shoot",
                feet,
                1.0,
                shot_pitch,
            );
            let joined = if rocket {
                let at = Vec3::new(eye[0], eye[1] - f64::from(0.15_f32), eye[2]);
                self.store_angled_rocket(lp, at, ammo, Some(Who::Mob(id)), |random| {
                    let mut shot = Projectile::new(ProjectileKind::Snowball, at, None);
                    let mut velocity = Vec3::ZERO;
                    shot.shoot(
                        &mut velocity,
                        random,
                        direction,
                        volley.power,
                        volley.inaccuracy,
                    );
                    velocity
                })
                .and_then(|key| {
                    let rocket = lp.common.lv.store.base(key)?.id.get();
                    // `addFreshEntity`: a join listener may keep it out, and it then never flew.
                    self.add_fresh(lp, key, rocket).then_some(rocket)
                })
            } else {
                let at = Vec3::new(eye[0], eye[1] - f64::from(0.1_f32), eye[2]);
                let bolt = Volley {
                    aim: DVec3::from_array(direction),
                    ..volley
                };
                self.launch_mob_bolt(lp, id, &weapon, ammo, at, &bolt)
            };
            if let Some(shot) = joined
                .and_then(|joined| self.entity(lp, joined))
                .and_then(|joined| self.projectile(lp, joined))
            {
                shots.push(shot);
            }
            // A hook the join ran may have written the hand, even with the stack it held: that is
            // then not the crossbow that fired, and is neither worn nor fired again.
            if equipment_writes(lp, Target::Mob(id)) != expected
                || self.mob_hand_crossbow(lp, id, slot).as_ref() != Some(&weapon)
            {
                break;
            }
            let wear = if rocket { 3 } else { 1 };
            match self.worn_equipment(lp, LivingRef::new(entity), Target::Mob(id), slot, wear) {
                Worn::Skipped | Worn::Written(Some(_)) => break,
                Worn::Unchanged => {}
                Worn::Written(None) => {
                    let Some(worn) = self.mob_hand_crossbow(lp, id, slot) else {
                        break;
                    };
                    weapon = worn;
                    expected = equipment_writes(lp, Target::Mob(id));
                }
            }
        }
        Ok(shots)
    }

    /// `createProjectile` and `shootProjectile` of an arrow from a mob's crossbow.
    fn launch_mob_bolt(
        &mut self,
        lp: &mut ServerTurn,
        id: u32,
        weapon: &ItemStack,
        ammo: &ItemStack,
        at: Vec3,
        bolt: &Volley,
    ) -> Option<u32> {
        let kind = ProjectileKind::for_ammo(
            &ammo.item,
            2.0,
            false,
            crate::game::server_side::dispenser::tipped_effect(ammo),
        );
        let mut arrow = Projectile::new(kind, at, Some(Who::Mob(id)));
        let pierce = self.projectile_pierce(lp, weapon, ammo);
        arrow.set_arrow_item(ammo);
        if let Some(a) = arrow.arrow.as_mut() {
            a.set_owner(Some(Who::Mob(id)));
            a.fired_from_weapon = Some(weapon.clone());
            a.crossbow_hit_sound = true;
            a.pierce = pierce;
        }
        let mut own = sunrise_sim::save::Constructed::fresh();
        let mut velocity = Vec3::ZERO;
        arrow.shoot(
            &mut velocity,
            &mut own.random,
            bolt.aim.to_array(),
            bolt.power,
            bolt.inaccuracy,
        );
        let joined = self.spawn_projectile(lp, arrow, velocity, own, ammo)?;
        if let Some(key) = self.projectile_key_by_id(lp, joined) {
            self.sync_projectile_slots(lp, key);
        }
        Some(joined)
    }
}

/// Whether the mob is still in the level with health left.
fn mob_alive(lp: &ServerTurn, id: u32) -> bool {
    live_mob(lp, id).is_some()
        && mob_key(lp, id)
            .and_then(|key| sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key))
            .is_some_and(|synced| synced.health() > 0.0)
}

/// `CrossbowItem.getProjectileShotVector` in floats, as the game computes it with JOML: `aim`
/// turned `degrees` about the axis `aim` turned a quarter about `aim x up` gives. JOML does not
/// normalise those axes, so an elevated aim turns by less than `degrees`.
fn turned(aim: DVec3, shooter_up: DVec3, degrees: f32) -> [f64; 3] {
    let aim = aim.normalize();
    let dir = normalized([aim.x as f32, aim.y as f32, aim.z as f32]);
    let mut axis = cross(dir, [0.0, 1.0, 0.0]);
    if dot(axis, axis) <= 1.0e-7 {
        axis = cross(
            dir,
            [
                shooter_up.x as f32,
                shooter_up.y as f32,
                shooter_up.z as f32,
            ],
        );
    }
    let up = rotate_axis(dir, 1.570_796_4, axis);
    // `angle * (float) (Math.PI / 180.0)`.
    let radians = degrees * sunrise_core::jmath::to_radians(1.0) as f32;
    let [x, y, z] = rotate_axis(dir, radians, up);
    [f64::from(x), f64::from(y), f64::from(z)]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// JOML `Vector3f.normalize`.
fn normalized(v: [f32; 3]) -> [f32; 3] {
    let inverse = 1.0 / dot(v, v).sqrt();
    [v[0] * inverse, v[1] * inverse, v[2] * inverse]
}

/// JOML `Math.sin` and `Math.cosFromSin` of a float angle.
fn sin_cos(angle: f32) -> (f32, f32) {
    let sin = f64::from(angle).sin() as f32;
    let cos = (1.0 - sin * sin).sqrt();
    let quarter = angle + std::f32::consts::FRAC_PI_2;
    let wrapped = quarter - (quarter / std::f32::consts::TAU).trunc() * std::f32::consts::TAU;
    let wrapped = if wrapped < 0.0 {
        std::f32::consts::TAU + wrapped
    } else {
        wrapped
    };
    (
        sin,
        if wrapped >= std::f32::consts::PI {
            -cos
        } else {
            cos
        },
    )
}

/// JOML `Vector3f.rotateAxis`: a turn about the axes `x`, `y` or `z` has its own formula, any other
/// axis, normalised or not, goes through the quaternion its half angle makes of it.
fn rotate_axis(v: [f32; 3], angle: f32, axis: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = v;
    let [ax, ay, az] = axis;
    let one = |f: f32| f.to_bits() & 0x7fff_ffff == 0x3f80_0000;
    if ay == 0.0 && az == 0.0 && one(ax) {
        let (sin, cos) = sin_cos(ax * angle);
        return [x, y * cos - z * sin, y * sin + z * cos];
    }
    if ax == 0.0 && az == 0.0 && one(ay) {
        let (sin, cos) = sin_cos(ay * angle);
        return [x * cos + z * sin, y, -x * sin + z * cos];
    }
    if ax == 0.0 && ay == 0.0 && one(az) {
        let (sin, cos) = sin_cos(az * angle);
        return [x * cos - y * sin, x * sin + y * cos, z];
    }
    let half = angle * 0.5;
    let (sin, cos) = sin_cos(half);
    let (qx, qy, qz, qw) = (ax * sin, ay * sin, az * sin, cos);
    let (w2, x2, y2, z2) = (qw * qw, qx * qx, qy * qy, qz * qz);
    let (zw, xy, xz, yw, yz, xw) = (qz * qw, qx * qy, qx * qz, qy * qw, qy * qz, qx * qw);
    let (dzw, dxy, dxz, dyw, dyz, dxw) = (zw + zw, xy + xy, xz + xz, yw + yw, yz + yz, xw + xw);
    [
        (w2 + x2 - z2 - y2) * x + (-dzw + dxy) * y + (dyw + dxz) * z,
        (dxy + dzw) * x + (y2 - z2 + w2 - x2) * y + (dyz - dxw) * z,
        (dxz - dyw) * x + (dyz + dxw) * y + (z2 - y2 - x2 + w2) * z,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::{
        prepare_entity_ticking_neighborhood, run_fresh_cases, with_game,
    };
    use mod_api::{
        DamageItemEvent, EntityId, EntityJoinLevelEvent, EntityRef, Flow, Hooks,
        HostTransaction as _, Incarnation, ItemPart, ModEntry, Registrar, RegistrationContext,
        TransactionError,
    };
    use std::sync::{Arc, Mutex};
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6 as _;
    use sunrise_sim::entities::arrows::Pickup;
    use sunrise_sim::store::{base::DEFAULT_MAX_AIR, base::EntityBase, cold::ColdBase};

    fn spawn(game: &mut ServerGame<'_>, lp: &mut ServerTurn, id: u32) -> (EntityRef, MobRef) {
        let kind = game.common.res.mob_types().get("minecraft:zombie");
        let mob = sunrise_sim::mobs::Mob::new(kind.unwrap().clone(), 0.0);
        let entity_id = EntityId::new(id).unwrap();
        let base = EntityBase::new(
            entity_id,
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::new(0.5, 64.0, 0.5),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
        let epoch = game.common.native_lifecycle.epoch().unwrap();
        let entity = EntityRef::new(epoch, entity_id, Incarnation::ENTITY);
        let mob = game.mob(lp, entity).unwrap();
        (entity, mob)
    }

    fn api(item: &str, count: u32) -> mod_api::ItemStack {
        let key = mod_api::__private::item_key(item).unwrap();
        mod_api::ItemStack::new(key, count).unwrap()
    }

    fn hold_in(lp: &mut ServerTurn, id: u32, slot: EquipmentSlot, stack: ItemStack) {
        let mob = mob_body_mut(lp, id).unwrap();
        assert!(mob.set_equipment_stack(slot as usize, Some(stack)));
    }

    fn hold(lp: &mut ServerTurn, id: u32, stack: ItemStack) {
        hold_in(lp, id, EquipmentSlot::MainHand, stack);
    }

    fn held_in(
        game: &ServerGame<'_>,
        lp: &ServerTurn,
        id: u32,
        slot: EquipmentSlot,
    ) -> (Vec<ItemStack>, u32) {
        let stack = game.mob_hand_crossbow(lp, id, slot).unwrap();
        let charged = stack.data().map(|d| d.charged.clone()).unwrap_or_default();
        (charged, stack.damage)
    }

    fn held(game: &ServerGame<'_>, lp: &ServerTurn, id: u32) -> (Vec<ItemStack>, u32) {
        held_in(game, lp, id, EquipmentSlot::MainHand)
    }

    fn loaded(charged: Vec<ItemStack>) -> ItemStack {
        let mut crossbow = ItemStack::new(CROSSBOW, 1);
        crossbow.data_mut().charged = charged;
        crossbow
    }

    fn projectile_of<'a>(
        game: &ServerGame<'_>,
        lp: &'a ServerTurn,
        shot: ProjectileRef,
    ) -> &'a Projectile {
        let key = game
            .projectile_key_by_id(lp, shot.entity().id().get())
            .unwrap();
        lp.common.lv.bodies.projectiles.get(key).unwrap()
    }

    fn owner_of(game: &ServerGame<'_>, lp: &ServerTurn, shot: ProjectileRef) -> Option<Who> {
        projectile_of(game, lp, shot).owner
    }

    /// A busy refusal while a frame is parked as `suspend` leaves it: the active stack is empty.
    fn while_parked<R>(game: &mut ServerGame<'_>, run: impl FnOnce(&mut ServerGame<'_>) -> R) -> R {
        game.common
            .transactions
            .suspended
            .push(vec![Box::default()]);
        let result = run(game);
        game.common.transactions.suspended.pop();
        result
    }

    #[test]
    #[ignore = "daily"]
    fn a_mod_loads_a_mobs_crossbow_without_losing_or_taking_extra_ammo() {
        if run_fresh_cases(
            "game::server_side::native_mob_crossbow::tests::a_mod_loads_a_mobs_crossbow_without_losing_or_taking_extra_ammo",
            "SUNRISE_MOB_CROSSBOW_LOAD_CASE",
            &["load"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (_, mob) = spawn(game, lp, 5000);
                let arrows = api("minecraft:arrow", 5);
                let load =
                    |game: &mut ServerGame<'_>,
                     lp: &mut ServerTurn,
                     ammo: &mod_api::ItemStack,
                     hand| { mob.load_crossbow(&mut game.at(lp), hand, ammo) };
                assert_eq!(
                    load(game, lp, &arrows, mod_api::Hand::Main),
                    Err(MobCrossbowError::NotCrossbow)
                );
                hold(lp, 5000, ItemStack::new(CROSSBOW, 1));
                let stick = api("minecraft:stick", 5);
                assert_eq!(
                    load(game, lp, &stick, mod_api::Hand::Main),
                    Err(MobCrossbowError::InvalidAmmo)
                );
                assert_eq!(held(game, lp, 5000), (vec![], 0));
                assert_eq!(load(game, lp, &arrows, mod_api::Hand::Main), Ok(1));
                assert_eq!(arrows.count(), 5);
                let (charged, _) = held(game, lp, 5000);
                assert_eq!(charged.len(), 1);
                assert_eq!(&*charged[0].item, "minecraft:arrow");
                assert_eq!(charged[0].count, 1);
                assert_eq!(
                    load(game, lp, &arrows, mod_api::Hand::Main),
                    Err(MobCrossbowError::AlreadyLoaded)
                );
                assert_eq!(
                    load(game, lp, &arrows, mod_api::Hand::Off),
                    Err(MobCrossbowError::NotCrossbow)
                );

                // The off hand loads on its own, and the main hand's crossbow is not touched.
                hold(lp, 5000, ItemStack::new(CROSSBOW, 1));
                hold_in(
                    lp,
                    5000,
                    EquipmentSlot::OffHand,
                    ItemStack::new(CROSSBOW, 1),
                );
                assert_eq!(load(game, lp, &arrows, mod_api::Hand::Off), Ok(1));
                assert_eq!(held(game, lp, 5000), (vec![], 0));
                assert_eq!(held_in(game, lp, 5000, EquipmentSlot::OffHand).0.len(), 1);

                hold(lp, 5000, ItemStack::new(CROSSBOW, 1));
                let host: &mut dyn mod_api::ServerHost = &mut game.at(lp);
                let inside = host.transaction(|host, _| {
                    Ok::<_, ()>(mob.load_crossbow(host, mod_api::Hand::Main, &arrows))
                });
                assert!(matches!(
                    inside,
                    Ok::<_, TransactionError<()>>(Err(MobCrossbowError::Busy))
                ));
                assert_eq!(held(game, lp, 5000), (vec![], 0));

                // A frame parked beside an empty active stack is as open as one on it.
                let parked = while_parked(game, |game| {
                    mob.load_crossbow(&mut game.at(lp), mod_api::Hand::Main, &arrows)
                });
                assert_eq!(parked, Err(MobCrossbowError::Busy));
                assert_eq!(held(game, lp, 5000), (vec![], 0));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mod_fires_a_mobs_crossbow_as_the_mob_with_multishot_and_wear() {
        if run_fresh_cases(
            "game::server_side::native_mob_crossbow::tests::a_mod_fires_a_mobs_crossbow_as_the_mob_with_multishot_and_wear",
            "SUNRISE_MOB_CROSSBOW_FIRE_CASE",
            &["fire"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                let (_, mob) = spawn(game, lp, 5000);
                let shoot_hand = |game: &mut ServerGame<'_>,
                                  lp: &mut ServerTurn,
                                  hand,
                                  aim,
                                  power,
                                  inaccuracy| {
                    mob.shoot_crossbow(&mut game.at(lp), hand, aim, power, inaccuracy)
                };
                let shoot = |game: &mut ServerGame<'_>, lp: &mut ServerTurn, aim| {
                    shoot_hand(game, lp, mod_api::Hand::Main, aim, 1.6, 0.0)
                };
                let load_hand = |game: &mut ServerGame<'_>, lp: &mut ServerTurn, hand, item| {
                    mob.load_crossbow(&mut game.at(lp), hand, &api(item, 1))
                };
                let load = |game: &mut ServerGame<'_>, lp: &mut ServerTurn, item| {
                    load_hand(game, lp, mod_api::Hand::Main, item)
                };
                let east = [1.0, 0.0, 0.0];
                hold(lp, 5000, ItemStack::new(CROSSBOW, 1));
                assert_eq!(shoot(game, lp, east), Err(MobCrossbowError::NotLoaded));
                assert_eq!(load(game, lp, "minecraft:arrow"), Ok(1));
                assert_eq!(
                    shoot(game, lp, [0.0; 3]),
                    Err(MobCrossbowError::InvalidShot)
                );
                // Nothing flies, wears or empties the crossbow on a refused shot.
                let bad = [
                    ([f64::NAN, 0.0, 0.0], 1.6, 0.0),
                    ([f64::INFINITY, 0.0, 0.0], 1.6, 0.0),
                    ([1.0e300, 0.0, 0.0], 1.6, 0.0),
                    (east, f32::NAN, 0.0),
                    (east, f32::INFINITY, 0.0),
                    (east, f32::NEG_INFINITY, 0.0),
                    (east, -0.1, 0.0),
                    (east, 10.5, 0.0),
                    (east, 1.0e30, 0.0),
                    (east, 1.6, f32::NAN),
                    (east, 1.6, f32::INFINITY),
                    (east, 1.6, -1.0),
                    (east, 1.6, 100.5),
                    (east, 1.6, 1.0e30),
                ];
                for (aim, power, inaccuracy) in bad {
                    assert_eq!(
                        shoot_hand(game, lp, mod_api::Hand::Main, aim, power, inaccuracy),
                        Err(MobCrossbowError::InvalidShot),
                        "{aim:?} {power} {inaccuracy}"
                    );
                    assert_eq!(held(game, lp, 5000), (vec![loaded_arrow()], 0));
                }
                // A shot with a frame parked would leave the volley outside its rollback.
                let parked = while_parked(game, |game| shoot(game, lp, east));
                assert_eq!(parked, Err(MobCrossbowError::Busy));
                assert_eq!(held(game, lp, 5000).0.len(), 1);

                // The limits themselves are allowed.
                let shots = shoot_hand(game, lp, mod_api::Hand::Main, east, 10.0, 100.0).unwrap();
                assert_eq!(shots.len(), 1);
                assert_eq!(owner_of(game, lp, shots[0]), Some(Who::Mob(5000)));
                assert_eq!(held(game, lp, 5000), (vec![], 1));
                assert_eq!(shoot(game, lp, east), Err(MobCrossbowError::NotLoaded));

                hold(lp, 5000, ItemStack::new(CROSSBOW, 1));
                assert_eq!(load(game, lp, "minecraft:arrow"), Ok(1));
                let shots = shoot(game, lp, east).unwrap();
                assert_eq!(shots.len(), 1);
                let arrow = projectile_of(game, lp, shots[0]);
                assert_eq!(arrow.owner, Some(Who::Mob(5000)));
                assert_eq!(arrow.arrow.as_ref().unwrap().pickup, Pickup::Disallowed);
                assert_eq!(held(game, lp, 5000), (vec![], 1));

                // Multishot: three arrows, the extra two cannot be picked up, three wear.
                let mut multishot = ItemStack::new(CROSSBOW, 1);
                multishot.enchant("minecraft:multishot", 1);
                hold(lp, 5000, multishot);
                assert_eq!(load(game, lp, "minecraft:arrow"), Ok(1));
                assert_eq!(held(game, lp, 5000).0.len(), 3);
                let shots = shoot(game, lp, east).unwrap();
                assert_eq!(shots.len(), 3);
                assert_eq!(held(game, lp, 5000), (vec![], 3));
                let pickups: Vec<_> = shots
                    .iter()
                    .map(|shot| {
                        let arrow = projectile_of(game, lp, *shot);
                        assert_eq!(arrow.owner, Some(Who::Mob(5000)));
                        arrow.arrow.as_ref().unwrap().pickup
                    })
                    .collect();
                assert_eq!(
                    pickups,
                    [
                        Pickup::Disallowed,
                        Pickup::CreativeOnly,
                        Pickup::CreativeOnly
                    ]
                );

                // Piercing reaches the arrow.
                let mut piercing = ItemStack::new(CROSSBOW, 1);
                piercing.enchant("minecraft:piercing", 2);
                hold(lp, 5000, piercing);
                assert_eq!(load(game, lp, "minecraft:arrow"), Ok(1));
                let shots = shoot(game, lp, east).unwrap();
                assert_eq!(
                    projectile_of(game, lp, shots[0])
                        .arrow
                        .as_ref()
                        .unwrap()
                        .pierce,
                    2
                );

                // Spectral and tipped arrows keep their kind and effect.
                hold(
                    lp,
                    5000,
                    loaded(vec![ItemStack::new("minecraft:spectral_arrow", 1)]),
                );
                let shots = shoot(game, lp, east).unwrap();
                assert!(matches!(
                    projectile_of(game, lp, shots[0]).kind,
                    ProjectileKind::SpectralArrow { .. }
                ));
                let tipped =
                    ItemStack::new("minecraft:tipped_arrow", 1).with_potion("minecraft:slowness");
                hold(lp, 5000, loaded(vec![tipped.clone()]));
                let shots = shoot(game, lp, east).unwrap();
                let shot = projectile_of(game, lp, shots[0]);
                assert!(matches!(
                    shot.kind,
                    ProjectileKind::Arrow {
                        effect: Some(("minecraft:slowness", _)),
                        ..
                    }
                ));
                assert_eq!(shot.arrow.as_ref().unwrap().pickup_item, tipped);

                // The off hand fires and wears its own crossbow.
                hold(lp, 5000, ItemStack::new(CROSSBOW, 1));
                hold_in(
                    lp,
                    5000,
                    EquipmentSlot::OffHand,
                    ItemStack::new(CROSSBOW, 1),
                );
                assert_eq!(
                    load_hand(game, lp, mod_api::Hand::Off, "minecraft:arrow"),
                    Ok(1)
                );
                let shots = shoot_hand(game, lp, mod_api::Hand::Off, east, 1.6, 0.0).unwrap();
                assert_eq!(shots.len(), 1);
                assert_eq!(held_in(game, lp, 5000, EquipmentSlot::OffHand), (vec![], 1));
                assert_eq!(held(game, lp, 5000), (vec![], 0));

                // A rocket takes three wear.
                hold(lp, 5000, ItemStack::new(CROSSBOW, 1));
                assert_eq!(load(game, lp, FIREWORK_ROCKET), Ok(1));
                let shots = shoot(game, lp, east).unwrap();
                assert_eq!(shots.len(), 1);
                assert_eq!(held(game, lp, 5000), (vec![], 3));
            });
        });
    }

    fn loaded_arrow() -> ItemStack {
        let mut arrow = ItemStack::new("minecraft:arrow", 1);
        arrow.count = 1;
        arrow
    }

    /// What the part and the hook of a probe mod do in a case.
    #[derive(Clone)]
    struct Probe {
        case: &'static str,
        mob: Arc<Mutex<Option<MobRef>>>,
        joins: Arc<Mutex<Vec<String>>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    #[mod_api::sunrise_part]
    impl ItemPart for Probe {
        fn damage_item(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut DamageItemEvent<'_>,
        ) -> Flow {
            if self.case == "replaced"
                && let Some(living) = event.entity
            {
                let plain = Some(api("minecraft:crossbow", 1));
                assert_eq!(
                    living.set_equipment(host, mod_api::EquipmentSlot::MainHand, plain),
                    Ok(true)
                );
            }
            if self.case == "damaged"
                && let Some(living) = event.entity
            {
                // The same crossbow, enchantments and all, but worn differently.
                let hand =
                    living.with_hand_item(&*host, mod_api::Hand::Main, |view| view.project());
                let mut worn = hand.flatten().unwrap();
                worn.set_damage(7);
                let written =
                    living.set_equipment(host, mod_api::EquipmentSlot::MainHand, Some(worn));
                assert_eq!(written, Ok(true));
            }
            Flow::Continue
        }
    }

    struct ProbeMod(Probe);

    #[mod_api::__subscriptions]
    impl Hooks for ProbeMod {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let key = r.item_key("minecraft:crossbow");
            r.item_part(key, self.0.clone());
        }

        fn entity_join_level(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            let probe = &self.0;
            probe.joins.lock().unwrap().push(event.kind.to_string());
            let mob = *probe.mob.lock().unwrap();
            match (probe.case, event.kind, mob) {
                ("vetoed", "minecraft:firework_rocket", _) => return Flow::Cancel,
                ("removed", "minecraft:arrow", Some(mob)) => {
                    assert!(mob.entity().discard(host));
                }
                ("equal", "minecraft:arrow", Some(mob)) => {
                    // An equal-valued stack written back is still a replacement.
                    let living = mob.living();
                    let hand =
                        living.with_hand_item(&*host, mod_api::Hand::Main, |view| view.project());
                    let slot = mod_api::EquipmentSlot::MainHand;
                    assert!(living.set_equipment(host, slot, hand.flatten()).is_ok());
                }
                ("committing_shoot", "minecraft:falling_block", Some(mob)) => {
                    let aim = [1.0, 0.0, 0.0];
                    let fired = mob.shoot_crossbow(host, mod_api::Hand::Main, aim, 1.6, 0.0);
                    probe.calls.lock().unwrap().push(format!("{fired:?}"));
                }
                ("committing_load", "minecraft:falling_block", Some(mob)) => {
                    let ammo = api("minecraft:arrow", 1);
                    let drawn = mob.load_crossbow(host, mod_api::Hand::Main, &ammo);
                    probe.calls.lock().unwrap().push(format!("{drawn:?}"));
                }
                ("reentered", "minecraft:arrow", Some(mob)) => {
                    let aim = [1.0, 0.0, 0.0];
                    let fired = mob.shoot_crossbow(host, mod_api::Hand::Main, aim, 1.6, 0.0);
                    let drawn =
                        mob.load_crossbow(host, mod_api::Hand::Main, &api("minecraft:arrow", 1));
                    probe
                        .calls
                        .lock()
                        .unwrap()
                        .push(format!("{fired:?} {drawn:?}"));
                }
                _ => {}
            }
            Flow::Continue
        }
    }

    /// Runs `test` on a game whose crossbow part and join hook follow `case`.
    fn with_probe(case: &'static str, test: impl FnOnce(&mut ServerGame<'_>, &Probe)) {
        let probe = Probe {
            case,
            mob: Arc::default(),
            joins: Arc::default(),
            calls: Arc::default(),
        };
        let mods: mod_api::Mods = vec![ModEntry::new(
            "mob-crossbow-probe",
            Box::new(ProbeMod(probe.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods.clone(), || {
            sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
            with_game(|game| test(game, &probe));
        });
    }

    /// A multishot crossbow in the main hand, loaded with arrows or with a rocket.
    fn volley_of(
        game: &mut ServerGame<'_>,
        lp: &mut ServerTurn,
        mob: MobRef,
        ammo: &str,
    ) -> Result<Vec<ProjectileRef>, MobCrossbowError> {
        let mut crossbow = ItemStack::new(CROSSBOW, 1);
        crossbow.enchant("minecraft:multishot", 1);
        hold(lp, 5000, crossbow);
        assert_eq!(
            mob.load_crossbow(&mut game.at(lp), mod_api::Hand::Main, &api(ammo, 1)),
            Ok(1)
        );
        mob.shoot_crossbow(
            &mut game.at(lp),
            mod_api::Hand::Main,
            [1.0, 0.0, 0.0],
            1.6,
            0.0,
        )
    }

    fn arrows_joined(probe: &Probe) -> usize {
        let joins = probe.joins.lock().unwrap();
        joins
            .iter()
            .filter(|kind| *kind == "minecraft:arrow")
            .count()
    }

    /// A join listener told at a root commit asks the mob to load or shoot: refused before it acts.
    fn committing_join(
        game: &mut ServerGame<'_>,
        lp: &mut ServerTurn,
        mob: MobRef,
        probe: &Probe,
        case: &str,
    ) {
        use sunrise_gameplay_common::game::api_values::TryIntoApi as _;
        hold(lp, 5000, ItemStack::new(CROSSBOW, 1));
        if case == "committing_shoot" {
            let arrow = api("minecraft:arrow", 1);
            assert_eq!(
                mob.load_crossbow(&mut game.at(lp), mod_api::Hand::Main, &arrow),
                Ok(1)
            );
        }
        let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        let sand: mod_api::BlockState = sand.try_into_api().unwrap();
        let spawned = game.at(lp).transaction(|host, _| {
            let at = [1.5, 70.0, 2.5];
            let fall = mod_api::Falling::default();
            level.spawn_falling_block(host, sand, at, [0.0; 3], fall)
        });
        assert!(spawned.is_ok());
        let joins = probe.joins.lock().unwrap();
        assert_eq!(*joins, ["minecraft:falling_block"]);
        assert_eq!(*probe.calls.lock().unwrap(), ["Err(Busy)"]);
        // The refused call changed nothing in the crossbow.
        let ammo = usize::from(case == "committing_shoot");
        assert_eq!(held(game, lp, 5000).0.len(), ammo);
    }

    #[test]
    #[ignore = "daily"]
    fn a_hook_in_a_volley_cannot_redirect_or_outlive_it() {
        if run_fresh_cases(
            "game::server_side::native_mob_crossbow::tests::a_hook_in_a_volley_cannot_redirect_or_outlive_it",
            "SUNRISE_MOB_CROSSBOW_HOOK_CASE",
            &[
                "replaced",
                "removed",
                "reentered",
                "equal",
                "damaged",
                "committing_shoot",
                "committing_load",
            ],
        ) {
            return;
        }
        let case: &'static str = match std::env::var("SUNRISE_MOB_CROSSBOW_HOOK_CASE")
            .unwrap()
            .as_str()
        {
            "replaced" => "replaced",
            "removed" => "removed",
            "equal" => "equal",
            "damaged" => "damaged",
            "committing_shoot" => "committing_shoot",
            "committing_load" => "committing_load",
            _ => "reentered",
        };
        with_probe(case, |game, probe| {
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                let (_, mob) = spawn(game, lp, 5000);
                *probe.mob.lock().unwrap() = Some(mob);
                if case.starts_with("committing") {
                    committing_join(game, lp, mob, probe, case);
                    return;
                }
                let shots = volley_of(game, lp, mob, "minecraft:arrow").unwrap();
                match case {
                    // A hook that wrote an equal stack, or the same crossbow with other wear,
                    // replaced the hand just as much: the volley stops there and wears nothing.
                    "equal" | "damaged" => {
                        assert_eq!(shots.len(), 1);
                        assert_eq!(arrows_joined(probe), 1);
                        let damage = if case == "equal" { 0 } else { 7 };
                        assert_eq!(held(game, lp, 5000), (vec![], damage));
                    }
                    // The wear hook put a plain crossbow in the hand: it is neither worn nor
                    // fired from, and the volley's other two arrows stay in the old one.
                    "replaced" => {
                        assert_eq!(shots.len(), 1);
                        assert_eq!(arrows_joined(probe), 1);
                        assert_eq!(held(game, lp, 5000), (vec![], 0));
                        let hand = game.mob_hand_crossbow(lp, 5000, EquipmentSlot::MainHand);
                        assert_eq!(hand, Some(ItemStack::new(CROSSBOW, 1)));
                    }
                    // The join hook removed the shooter: nothing more flies from it.
                    "removed" => {
                        assert_eq!(shots.len(), 1);
                        assert_eq!(arrows_joined(probe), 1);
                        assert!(!mob_alive(lp, 5000));
                    }
                    // The join hook asked for the same crossbow back mid-volley: both refused,
                    // and the volley ran to its end.
                    _ => {
                        assert_eq!(shots.len(), 3);
                        let calls = probe.calls.lock().unwrap();
                        assert_eq!(calls.len(), 3);
                        let busy = "Err(Busy) Err(Busy)".to_string();
                        assert!(calls.iter().all(|call| *call == busy), "{calls:?}");
                        assert_eq!(held(game, lp, 5000), (vec![], 3));
                    }
                }
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_rocket_a_join_hook_keeps_out_is_not_returned() {
        if run_fresh_cases(
            "game::server_side::native_mob_crossbow::tests::a_rocket_a_join_hook_keeps_out_is_not_returned",
            "SUNRISE_MOB_CROSSBOW_VETO_CASE",
            &["vetoed"],
        ) {
            return;
        }
        with_probe("vetoed", |game, probe| {
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                let (_, mob) = spawn(game, lp, 5000);
                *probe.mob.lock().unwrap() = Some(mob);
                hold(lp, 5000, ItemStack::new(CROSSBOW, 1));
                let load = mob.load_crossbow(
                    &mut game.at(lp),
                    mod_api::Hand::Main,
                    &api(FIREWORK_ROCKET, 1),
                );
                assert_eq!(load, Ok(1));
                let shots = mob
                    .shoot_crossbow(
                        &mut game.at(lp),
                        mod_api::Hand::Main,
                        [1.0, 0.0, 0.0],
                        1.6,
                        0.0,
                    )
                    .unwrap();
                // The rocket was asked about, kept out, spent and worn for, and is not listed.
                assert_eq!(*probe.joins.lock().unwrap(), ["minecraft:firework_rocket"]);
                assert!(shots.is_empty());
                assert_eq!(held(game, lp, 5000), (vec![], 3));
            });
        });
    }

    #[test]
    fn a_turned_aim_fans_about_its_own_up_axis() {
        let south = DVec3::Z;
        let at = |degrees| DVec3::from_array(turned(south, DVec3::Y, degrees));
        assert!(at(0.0).abs_diff_eq(south, 1.0e-5));
        let left = at(10.0);
        let angle = 10.0_f64.to_radians();
        assert!(left.abs_diff_eq(DVec3::new(angle.sin(), 0.0, angle.cos()), 1.0e-5));
        assert!(at(-10.0).abs_diff_eq(DVec3::new(-left.x, 0.0, left.z), 1.0e-5));
        assert!(DVec3::from_array(turned(DVec3::Y, DVec3::Y, 10.0)).is_finite());
        // Vanilla's JOML rotation leaves an aim off every axis shy of the nominal angle.
        let aim = DVec3::new(1.0, 1.0, 0.0);
        let fanned = DVec3::from_array(turned(aim, DVec3::Y, 10.0));
        let deflection = fanned.angle_between(aim).to_degrees();
        assert!((deflection - 7.08).abs() < 0.01, "{deflection}");
    }
}
