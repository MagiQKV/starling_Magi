//! A player's blow at a projectile in `#minecraft:redirectable_projectile` (by
//! default a ghast's fireball and both wind charges): `Player.attack` turns it
//! with `ProjectileDeflection.AIM_DEFLECT` instead of hurting anything. It flies
//! on along the player's view and is the player's now (`Projectile.deflect`
//! sets the owner), so a ghast it meets dies of it (`Ghast.isReflectedFireball`).
//! The tag is read as bound, so a data pack's change to it applies.
use crate::game::ServerGame;
use crate::game::server_side::creatures_server::borrowed_tick::drain_effect_latches;
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_sim::{
    mobs::Who,
    projectiles::{Projectile, ProjectileKind, Turn},
    store::{
        base::{BaseFlags, SHARED_FLAG_ON_FIRE, u128_to_uuid, uuid_to_u128},
        classes_generated::{
            AbstractArrowC, ArrowC, ClassId, EntityC, FireballC, ThrowableItemProjectileC,
            WitherSkullC, kind_spec,
        },
        key::EntityKey,
        occupant::ServerOccupant,
        owner::EntityOwner,
    },
};

/// `AbstractArrow.FLAG_CRIT` in `ID_FLAGS`.
pub(in crate::game) const ARROW_FLAG_CRIT: i8 = 1;
/// `AbstractArrow.FLAG_NOPHYSICS` in `ID_FLAGS`.
pub(in crate::game) const ARROW_FLAG_NO_PHYSICS: i8 = 2;

/// `flags` with `bit` set or cleared.
pub(in crate::game) fn with_flag(flags: i8, bit: i8, on: bool) -> i8 {
    if on { flags | bit } else { flags & !bit }
}

/// What an arrow syncs: the critical and no-physics flags, the pierce level and in-ground.
#[derive(Clone, Copy)]
struct ArrowSlots {
    critical: bool,
    no_physics: bool,
    pierce: i8,
    in_ground: bool,
}

/// `Projectile.onRedirectProjectile`: another projectile hit `p`, which turns
/// with `deflect(AIM_DEFLECT, hitter's owner, hitter's owner, true, 1.0)`.
/// It flies along the owner's look (`Entity.getLookAngle`; unchanged when the
/// owner is gone), is that owner's now, and its acceleration power is back
/// to 0.1 (`AbstractHurtingProjectile.onDeflection` by an attack). A wind
/// charge in its first five ticks refuses (`WindCharge.deflect`): false, and
/// nothing changes.
pub(in crate::game::server_side) fn aim_deflect(
    p: &mut Projectile,
    (vel, random): (&mut Vec3, &mut impl RandomSource),
    look: Option<Vec3>,
    owner: (Option<Who>, Option<EntityOwner>),
    guest: Option<u32>,
) -> bool {
    p.deflect(
        vel,
        random,
        Turn::Direction(look),
        [1.0; 3],
        (owner.0, owner.1, guest),
        true,
    )
}

impl ServerGame<'_> {
    /// The pickable projectile under the crosshair within entity reach.
    pub(in crate::game::server_side) fn redirectable_hit(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<(EntityKey, f64)> {
        let (eye, dir) = self.aim(lp)?;
        let reach = lp.common.pl.entity_reach;
        let (from, to) = super::pick_ray::pick_ray_segment(eye, dir, reach);
        let mut pick = super::pick_ray::PickAccumulator::new(reach * reach);
        let mut best = None;
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .projectiles
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            let (Some(p), Some(base)) = (
                lp.common.lv.bodies.projectiles.get(key),
                lp.common.lv.store.base(key),
            ) else {
                continue;
            };
            if !self.projectile_is_pickable(p) {
                continue;
            }
            let radius = self.projectile_pick_radius(p);
            let bounds = p.bounds_at(base.position());
            let bb = if radius == 0.0 {
                bounds
            } else {
                bounds.inflate(Vec3::new(radius, radius, radius))
            };
            let id = base.id.get();
            if pick.consider_box(lp, self, id, from, to, bb) {
                best = Some((key, pick.hovered.unwrap().distance_sq.sqrt()));
            }
        }
        best
    }

    /// `Player.attack` on a redirectable projectile nearer than any mob or
    /// block in view: `AIM_DEFLECT` (its movement the unit view vector), the
    /// player its owner, its acceleration power back to 0.1
    /// (`onDeflection` by an attack), and the no-damage sound. True when a
    /// projectile was turned.
    pub(in crate::game::server_side) fn attack_redirectable(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        let Some((key, t)) = self.redirectable_hit(lp) else {
            return false;
        };
        if self.mob_hit(lp).is_some_and(|(_, d, _)| d < t) {
            return false;
        }
        if !self.before_block(lp, t) {
            return false;
        }
        // Player.attack tries `deflectProjectile` (the tag alone) before any damage, so a
        // shulker bullet a data pack adds to the tag is turned, not hurt.
        let Some(p) = lp.common.lv.bodies.projectiles.get(key) else {
            return false;
        };
        if !self.projectile_redirectable(p)
            && matches!(p.kind, ProjectileKind::ShulkerBullet { .. })
        {
            self.hit_shulker_bullet(lp, key);
        } else {
            self.deflect(lp, key);
        }
        true
    }

    /// `ShulkerBullet.hurtServer` from a player's blow: the hurt sound, fifteen crit
    /// particles (`sendParticles`, spread 0.2) and `destroy`. The blow is
    /// `Player.attack` on a target that is not a mob: its sounds, then the swing.
    pub(in crate::game) fn hit_shulker_bullet(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some((id, bounds)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| base.id.get())
            .zip(lp.common.lv.store.bounds(key))
        else {
            return;
        };
        let ((_, _, _, magic), admitted) =
            self.melee_damage_with_admission(lp, "minecraft:shulker_bullet", false, Some(id));
        let sweep = self.sweep_before_hit(lp, "minecraft:shulker_bullet", false);
        self.destroy_shulker_bullet(lp, key);
        self.vehicle_attack_sounds(lp, bounds, sweep, magic.then_some(id as i32));
        if admitted {
            self.remember_player_target(lp, None);
        }
        self.reset_attack_strength(lp);
        self.swing_arm(lp);
    }

    /// `ShulkerBullet.hurtServer`, whatever hurt it: the hurt sound, fifteen
    /// crit particles (`sendParticles`, spread 0.2), then `destroy`
    /// (`discard` and `gameEvent(ENTITY_DAMAGE)` from the bullet).
    pub fn destroy_shulker_bullet(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<Projectile> {
        let base = lp.common.lv.store.base(key)?;
        let (id, position) = (base.id.get(), base.position());
        let p = lp.common.lv.bodies.projectiles.get(key)?;
        let (owner, owner_uuid) = (p.owner, p.owner_ref.map(|owner| u128_to_uuid(owner.uuid())));
        let at = [position.x, position.y, position.z];
        let silent = self.entity_silent(lp, id);
        let ctx = sunrise_level::sculk::Context {
            owner,
            owner_uuid,
            ..self.entity_event_context(lp, id, None)
        };
        self.shulker_bullet_hurt(lp, at, silent);
        let mut edit = self.edit_server(lp);
        edit.remove(key, sunrise_sim::store::base::RemovalReason::Discarded);
        drop(edit);
        let p = lp.common.lv.bodies.projectiles.remove(key);
        self.post_game_event(lp, "minecraft:entity_damage", at, ctx);
        p
    }

    /// `Player.canInteractWithEntity(box, 3.0)` as the server checks an
    /// attack packet: the projectile's box within the reach plus 3 of the eyes.
    pub(in crate::game::server_side) fn within_interaction_range(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let (Some(eye), Some(b)) = (
            self.common.eye_position(&lp.common),
            lp.common.lv.store.bounds(key),
        ) else {
            return false;
        };
        let (lo, hi) = (b.min_position(), b.max_position());
        let (lo, hi) = ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
        let d2: f64 = (0..3)
            .map(|a| (eye[a] - eye[a].clamp(lo[a], hi[a])).powi(2))
            .sum();
        let range = lp.common.pl.entity_reach + 3.0;
        d2 < range * range
    }

    /// `Entity.getLookAngle` of a projectile's owner: the host, the guest who
    /// threw it, or a mob; none when the owner is not here.
    pub(in crate::game) fn owner_look(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> Option<Vec3> {
        let (pitch, yaw) = match (owner?, guest) {
            (Who::Player, Some(conn)) => {
                let lan = self.server.lan.as_ref()?;
                let records = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                let g = lan.hub.guest_read(conn, &records)?;
                (g.body.pitch, g.body.yaw)
            }
            (Who::Player, None) => {
                lp.common.pl.player.as_ref()?;
                (lp.common.pl.pitch, lp.common.pl.yaw)
            }
            (Who::Mob(id), _) => {
                let key = Self::live_key(lp, id)?;
                let base = lp.common.lv.store.base(key)?;
                (base.pitch, base.yaw)
            }
        };
        Some(sunrise_world::view_direction::view_vector(pitch, yaw))
    }

    /// The deflection itself: the view as the new movement, the player as
    /// owner. False, and nothing changes, when the projectile refuses.
    pub(in crate::game::server_side) fn turn_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let (pitch, yaw) = (lp.common.pl.pitch, lp.common.pl.yaw);
        let (guest, owner_uuid) = (
            self.server.players.actor_conn(),
            self.acting_player_uuid(lp),
        );
        let lv = &mut lp.common.lv;
        let Some(mut vel) = lv.store.base(key).map(|base| base.velocity) else {
            return false;
        };
        let (Some(random), Some(p)) =
            (lv.store.random_mut(key), lv.bodies.projectiles.get_mut(key))
        else {
            return false;
        };
        if !attack_deflect(p, (&mut vel, random), (pitch, yaw), owner_uuid, guest) {
            return false;
        }
        let rotation = (p.yaw, p.pitch);
        let mut edit = self.edit_server(lp);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(vel);
            actor.set_rotation(rotation.0, rotation.1);
        }
        drop(edit);
        self.sync_projectile_slots(lp, key);
        true
    }

    /// Writes the projectile `key`'s synced slots from its row, its item too (`setItem`: spawn, load, `/data`, deflect), then drains the latches they set.
    pub(in crate::game) fn sync_projectile_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        self.write_projectile_slots(lp, key, true);
    }

    /// [`Self::sync_projectile_slots`] after a turn: every slot but the item, which only `setItem` writes.
    pub(in crate::game) fn sync_projectile_tick_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        self.write_projectile_slots(lp, key, false);
    }

    fn write_projectile_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        with_item: bool,
    ) {
        let base = lp.common.lv.store.base(key);
        let holds_item = with_item
            && base
                .and_then(|base| kind_spec(base.kind))
                .is_some_and(|spec| {
                    spec.has_class(ClassId::Fireball)
                        || spec.has_class(ClassId::ThrowableItemProjectile)
                });
        let visual_fire = base.is_some_and(|b| b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
        let Some(p) = lp.common.lv.bodies.projectiles.get(key) else {
            return;
        };
        let arrow = p.arrow.as_deref().map(|a| ArrowSlots {
            critical: matches!(
                p.kind,
                ProjectileKind::Arrow { critical: true, .. }
                    | ProjectileKind::SpectralArrow { critical: true, .. }
            ),
            no_physics: a.no_physics,
            pierce: a.pierce as i8,
            in_ground: a.in_ground,
        });
        let color = p.arrow_effect_color();
        let dangerous = matches!(p.kind, ProjectileKind::WitherSkull { dangerous: true });
        let (no_gravity, air) = (p.no_gravity, p.air_supply);
        let on_fire = p
            .arrow
            .as_deref()
            .map_or(p.synced_fire || p.fire_ticks > 0, |a| a.on_fire())
            || p.has_visual_fire
            || visual_fire;
        let stack = holds_item.then(|| p.item.clone().or_else(|| p.thrown_item_stack()));
        let assign = stack.map(|stack| self.display_item_assign(&stack));
        let at = ServerOccupant::Entity(key);
        self.edit_server_with_bodies(lp, |edit, bodies| {
            if let Some(a) = arrow
                && let Some((mut actor, _)) = edit.turn_view(key)
            {
                actor.flags_mut().set(BaseFlags::NO_PHYSICS, a.no_physics);
            }
            if let Some(mut synced) = edit.synced(at) {
                if let Some(mut view) = synced.view::<EntityC>() {
                    let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
                    let fire = with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire);
                    let _ = view.set(EntityC::DATA_SHARED_FLAGS_ID, fire);
                    let _ = view.set(EntityC::DATA_AIR_SUPPLY_ID, air);
                    let _ = view.set(EntityC::DATA_NO_GRAVITY, no_gravity);
                }
                if let Some(a) = arrow
                    && let Some(mut view) = synced.view::<AbstractArrowC>()
                {
                    let flags = view.get(AbstractArrowC::ID_FLAGS);
                    let flags = with_flag(flags, ARROW_FLAG_CRIT, a.critical);
                    let flags = with_flag(flags, ARROW_FLAG_NO_PHYSICS, a.no_physics);
                    let _ = view.set(AbstractArrowC::ID_FLAGS, flags);
                    let _ = view.set(AbstractArrowC::PIERCE_LEVEL, a.pierce);
                    let _ = view.set(AbstractArrowC::IN_GROUND, a.in_ground);
                }
                if let Some(mut view) = synced.view::<ArrowC>() {
                    let _ = view.set(ArrowC::ID_EFFECT_COLOR, color);
                }
                if let Some(mut view) = synced.view::<WitherSkullC>() {
                    let _ = view.set(WitherSkullC::DATA_DANGEROUS, dangerous);
                }
                if let Some(assign) = assign {
                    if let Some(mut view) = synced.view::<FireballC>() {
                        let _ = view.assign(FireballC::DATA_ITEM_STACK, assign);
                    } else if let Some(mut view) = synced.view::<ThrowableItemProjectileC>() {
                        let _ = view.assign(ThrowableItemProjectileC::DATA_ITEM_STACK, assign);
                    }
                }
            }
            drain_effect_latches(edit, bodies, at);
        });
    }
}

/// `Player.attack`'s `deflect(AIM_DEFLECT, player, player, true)`: [`aim_deflect`] along the
/// player's look at `pitch` and `yaw` (`Entity.getLookAngle`, vanilla's sine table), with `p`
/// turned to it. False, and nothing changes, when the projectile refuses.
pub(in crate::game::server_side) fn attack_deflect(
    p: &mut Projectile,
    motion: (&mut Vec3, &mut impl RandomSource),
    (pitch, yaw): (f32, f32),
    owner_uuid: [i32; 4],
    guest: Option<u32>,
) -> bool {
    let look = sunrise_world::view_direction::view_vector(pitch, yaw);
    let owner = EntityOwner::new(uuid_to_u128(owner_uuid));
    if !aim_deflect(
        p,
        motion,
        Some(look),
        (Some(Who::Player), Some(owner)),
        guest,
    ) {
        return false;
    }
    // As Projectile.updateRotation turns it: Mth.atan2 times the folded 180F / (float)PI.
    p.yaw = sunrise_core::geometry::trig::atan2_degrees(look.x, look.z);
    p.pitch = sunrise_core::geometry::trig::atan2_degrees(look.y, look.horizontal_distance());
    // Not into the one who turned it on its way out.
    p.left_owner = false;
    true
}

impl ServerGame<'_> {
    /// `Player.attack` on a redirectable projectile: `onAttack` resets the
    /// attack strength, then `Projectile.deflect(AIM_DEFLECT, player, player,
    /// true)`. When the projectile refuses (a wind charge in its first five
    /// ticks) the blow goes on as an ordinary attack, which a projectile does
    /// not take: `hurtOrSimulate` fails and `PLAYER_ATTACK_NODAMAGE` plays,
    /// the same sound. Either way the swing follows. True when it turned.
    pub fn deflect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        self.reset_attack_strength(lp);
        let turned = self.turn_projectile(lp, key);
        self.swing_arm(lp);
        let from = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        if let Some(at) = from {
            self.server_play_sound("minecraft:entity.player.attack.nodamage", at, 1.0, 1.0);
        }
        turned
    }
    /// `ShulkerBullet.hurtServer`'s sound (unless silent) and fifteen crit particles
    /// (`sendParticles`, spread 0.2) at the bullet, before it is discarded.
    pub(in crate::game) fn shulker_bullet_hurt(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        at: [f64; 3],
        silent: bool,
    ) {
        if !silent {
            self.server_play_sound("minecraft:entity.shulker_bullet.hurt", at, 1.0, 1.0);
        }
        if let Some(ty) = sunrise_level::particle_options::ParticleType::from_name("crit") {
            self.server_level_particles(
                &sunrise_sim::lan::server_effects::ServerParticle::simple(ty),
                at,
                [0.2, 0.2, 0.2],
                0.0,
                15,
                lp,
            );
        }
    }
}

/// `AbstractArrow.onSyncedDataUpdated`: a newly set in-ground flag on a live, ticked arrow starts its seven-tick shake.
pub(crate) fn arrow_sync_in_ground_shake(
    edit: &mut sunrise_sim::store::entity_store::ServerEdit<'_>,
    bodies: &mut sunrise_gameplay_common::game::resident_state::LevelBodies,
    at: ServerOccupant,
) {
    let ServerOccupant::Entity(key) = at else {
        return;
    };
    let Some(base) = edit.store().base(key) else {
        return;
    };
    if base.tick_count == 0 {
        return;
    }
    if let Some(arrow) = bodies
        .projectiles
        .get_mut(key)
        .and_then(|p| p.arrow.as_mut())
    {
        if arrow.shake <= 0 && arrow.in_ground {
            arrow.shake = 7;
        }
    } else if let Some(trident) = bodies.tridents.get_mut(key)
        && trident.shake <= 0
        && trident.in_ground
    {
        trident.shake = 7;
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;
    use sunrise_core::geometry::Aabb;
    use sunrise_gameplay_common::game::deflect_common::PICK_RADIUS;
    use sunrise_gameplay_common::game::tables::GameItems as _;
    use sunrise_level::random_source::fresh_entity_random;

    /// Its box for the crosshair: the entity's box inflated by `Projectile.getPickRadius`
    /// (`isPickable() ? 1.0F : 0.0F`, which `ShulkerBullet` inherits).
    fn pick_box(p: &Projectile, at: Vec3, pickable: bool) -> Aabb {
        let radius = if pickable { PICK_RADIUS } else { 0.0 };
        p.bounds_at(at).inflate(Vec3::new(radius, radius, radius))
    }

    /// Which projectiles are pickable is the tag's answer (`projectile_is_pickable`); the
    /// box a pickable one is found in is its own box and a block round it.
    #[test]
    fn a_pickable_projectiles_box_grows_by_a_block() {
        let at = Vec3::new(0.0, 64.0, 0.0);
        let mut velocity = Vec3::ZERO;
        let large = Projectile::fireball(
            ProjectileKind::LargeFireball { power: 1 },
            at,
            None,
            [1.0, 0.0, 0.0],
            &mut velocity,
        );
        // A shulker bullet is pickable (`ShulkerBullet.isPickable`) and inherits `Projectile.getPickRadius` (1.0).
        let bullet = Projectile::new(
            ProjectileKind::ShulkerBullet {
                target: Some(Who::Player),
                dir: None,
                steps: 0,
                delta: [0.0; 3],
            },
            at,
            None,
        );
        let b = pick_box(&bullet, at, true);
        assert_eq!(b.min_position().y, 63.0);
        assert_eq!(b.max_position().y, 65.3125);
        // The pick box: a block round the fireball's 1 x 1 box.
        let b = pick_box(&large, at, true);
        assert_eq!(b.min_position().x, -1.5);
        assert_eq!(b.max_position().y, 66.0);
        // Not pickable: its own box.
        assert_eq!(pick_box(&large, at, false), large.bounds_at(at));
    }

    /// A wind charge past its first five ticks (`noDeflectTicks` run out), flying up at 1.5.
    fn wind_charge() -> (Projectile, Vec3) {
        let mut p = Projectile::new(
            ProjectileKind::WindCharge,
            Vec3::new(0.0, 70.0, 0.0),
            Some(Who::Mob(7)),
        );
        // Past `WindCharge.noDeflectTicks`.
        p.no_deflect_ticks = 0;
        (p, Vec3::new(0.0, 1.5, 0.0))
    }

    fn owner_of(uuid: [i32; 4]) -> EntityOwner {
        EntityOwner::new(uuid_to_u128(uuid))
    }

    #[test]
    fn a_new_wind_charge_refuses_a_redirect_for_five_ticks() {
        let (mut p, mut vel) = wind_charge();
        let mut random = fresh_entity_random();
        p.no_deflect_ticks = 5;
        let look = Vec3::new(0.0, -1.0, 0.0);
        let by = (Some(Who::Player), None);
        assert!(!aim_deflect(
            &mut p,
            (&mut vel, &mut random),
            Some(look),
            by,
            None
        ));
        assert_eq!(vel, Vec3::new(0.0, 1.5, 0.0));
        assert_eq!(p.owner, Some(Who::Mob(7)));
        assert!(
            !p.sync_delta()
                .contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
        );
        p.no_deflect_ticks = 0;
        assert!(aim_deflect(
            &mut p,
            (&mut vel, &mut random),
            Some(look),
            by,
            None
        ));
        assert_eq!(vel, look);
    }

    /// A player's blow sends it along `Entity.calculateViewVector(0, 0.001)`, on HotSpot 25.0.4.1
    /// (0.0, -0.0, 1.0) as double bits: `Mth.sin`'s table leaves no x at that yaw.
    #[test]
    fn a_blow_turns_it_along_vanillas_look() {
        let (mut p, mut vel) = wind_charge();
        let mut random = fresh_entity_random();
        assert!(attack_deflect(
            &mut p,
            (&mut vel, &mut random),
            (0.0, 0.001),
            [0; 4],
            None
        ));
        assert_eq!(
            [vel.x, vel.y, vel.z].map(f64::to_bits),
            [0, 0x8000_0000_0000_0000, 0x3ff0_0000_0000_0000]
        );
    }

    #[test]
    fn a_redirected_wind_charge_flies_along_the_new_owners_look() {
        let (mut p, mut vel) = wind_charge();
        let mut random = fresh_entity_random();
        let look = Vec3::new(0.0, -1.0, 0.0);
        let by = (Some(Who::Player), Some(owner_of([4; 4])));
        aim_deflect(&mut p, (&mut vel, &mut random), Some(look), by, Some(3));
        assert_eq!(vel, look);
        assert_eq!(
            (p.owner, p.owner_ref),
            (Some(Who::Player), Some(owner_of([4; 4])))
        );
        assert_eq!(p.guest, Some(3));
        assert_eq!(p.acceleration, 0.1);
        assert!(
            p.sync_delta()
                .contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
        );
    }

    /// Binds `#minecraft:redirectable_projectile` to `members` alone, as a data pack's
    /// tag would.
    fn bind_redirectable(game: &mut ServerGame<'_>, members: &[&str]) {
        let mut items = game.items().clone();
        items.set_entity_type_tags(sunrise_items::items::EntityTypeTags::from_ordered(
            [(
                "minecraft:redirectable_projectile".into(),
                members.iter().map(|m| m.to_string()).collect(),
            )]
            .into(),
            items.entity_type_tags.ids().clone(),
        ));
        game.server_items = Some(std::sync::Arc::new(items));
    }

    /// The bound tag decides what a blow or another projectile's hit turns
    /// (`Player.deflectProjectile`, `Projectile.onHit`) and what can be picked
    /// (`Projectile.isPickable`). A data pack that takes the wind charge out
    /// leaves it neither; one that adds the arrow makes a flying arrow both,
    /// while a stuck one stays neither (`AbstractArrow.isPickable`); one that
    /// adds the shulker bullet has a blow turn it.
    #[test]
    #[ignore = "daily"]
    fn the_bound_tag_decides_what_a_blow_turns_and_what_is_picked() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::deflect::tests::the_bound_tag_decides_what_a_blow_turns_and_what_is_picked",
            || {
                crate::game::native_entity_refs::tests::with_game(|game| {
                    let (wind, _) = wind_charge();
                    let arrow = Projectile::new(
                        ProjectileKind::Arrow {
                            base_damage: 2.0,
                            critical: false,
                            effect: None,
                        },
                        Vec3::new(0.0, 70.0, 0.0),
                        Some(Who::Player),
                    );
                    let mut stuck = arrow.clone();
                    stuck.stuck = true;
                    let bullet = Projectile::new(
                        ProjectileKind::ShulkerBullet {
                            target: Some(Who::Player),
                            dir: None,
                            steps: 0,
                            delta: [0.0; 3],
                        },
                        Vec3::new(0.0, 70.0, 0.0),
                        None,
                    );
                    let answers = |game: &ServerGame<'_>, p: &Projectile| {
                        (
                            game.projectile_redirectable(p),
                            game.projectile_is_pickable(p),
                        )
                    };
                    // Vanilla's own tag.
                    assert_eq!(answers(game, &wind), (true, true));
                    assert_eq!(answers(game, &arrow), (false, false));
                    // A shulker bullet is pickable (`ShulkerBullet.isPickable`), but a blow hurts it.
                    assert_eq!(answers(game, &bullet), (false, true));

                    bind_redirectable(
                        game,
                        &["minecraft:fireball", "minecraft:breeze_wind_charge"],
                    );
                    assert_eq!(answers(game, &wind), (false, false));

                    bind_redirectable(
                        game,
                        &[
                            "minecraft:fireball",
                            "minecraft:wind_charge",
                            "minecraft:breeze_wind_charge",
                            "minecraft:arrow",
                        ],
                    );
                    assert_eq!(answers(game, &wind), (true, true));
                    assert_eq!(answers(game, &arrow), (true, true));
                    assert_eq!(answers(game, &stuck), (false, false));

                    // `Player.attack` tries `deflectProjectile` first: a shulker bullet in the tag
                    // is turned (`attack_redirectable`, the LAN attack), not hurt.
                    bind_redirectable(game, &["minecraft:shulker_bullet"]);
                    assert_eq!(answers(game, &bullet), (true, true));
                });
            },
        );
    }

    /// A spectator's click reaches the camera through `handleSpectatorAction`, whose entity must have
    /// a box and be pickable. A trident in flight and a firework rocket are in neither the projectile
    /// list nor the object lookups, yet the bound tag makes them pickable.
    #[test]
    #[ignore = "daily"]
    fn a_spectators_click_reaches_a_tagged_trident_and_rocket() {
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::deflect::tests::a_spectators_click_reaches_a_tagged_trident_and_rocket",
            || {
                crate::game::native_guest_turn_tests::with_guests(|game| {
                    game.with_turn(|game, lp| {
                        use sunrise_protocol::packets::play::{Serverbound, SpectatorAction};
                        use sunrise_sim::store::{
                            base::{DEFAULT_MAX_AIR, EntityBase},
                            cold::ColdBase,
                            entity_store::FamilyBody,
                        };
                        let (trident, rocket) = (5001, 5002);
                        // Beside the guest at (3, 64, 5), inside entity interaction range.
                        let at = Vec3::new(3.0, 65.0, 6.5);
                        game.server.next_entity = game.server.next_entity.max(rocket);
                        let t = sunrise_sim::thrown_trident::ThrownTrident::remote(at, 0.0, 0.0);
                        let base = EntityBase::new(
                            mod_api::EntityId::new(trident).unwrap(),
                            mod_api::__private::entity_types::TRIDENT,
                            [1, 2, 3, 4],
                            at,
                            DEFAULT_MAX_AIR,
                        );
                        let (bounds, body) = (t.bounds_at(at), FamilyBody::for_kind(base.kind));
                        crate::game::server_side::entity_io::admit_loaded_body(
                            game,
                            lp,
                            base,
                            ColdBase::new(),
                            bounds,
                            body,
                            &[],
                            true,
                            |bodies, key| {
                                bodies.tridents.insert(key, t);
                            },
                        );
                        let r = sunrise_gameplay_common::game::fireworks::Rocket::remote(at);
                        let base = EntityBase::new(
                            mod_api::EntityId::new(rocket).unwrap(),
                            mod_api::__private::entity_types::FIREWORK_ROCKET,
                            [5, 6, 7, 8],
                            at,
                            DEFAULT_MAX_AIR,
                        );
                        let (bounds, body) = (r.bounds_of(at), FamilyBody::for_kind(base.kind));
                        crate::game::server_side::entity_io::admit_loaded_body(
                            game,
                            lp,
                            base,
                            ColdBase::new(),
                            bounds,
                            body,
                            &[],
                            true,
                            |bodies, key| {
                                bodies.rockets.insert(key, r);
                            },
                        );
                        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                            g.loaded = true;
                        });
                        let host = game.server.lan.as_ref().unwrap();
                        game.server
                            .players
                            .by_conn_mut(host, 12)
                            .unwrap()
                            .mode_parts()
                            .set_mode(sunrise_core::game_mode::GameMode::Spectator);
                        let camera = |game: &ServerGame<'_>| {
                            game.server.cmds.0.guest_cameras.get(&12).map(|c| c.id)
                        };
                        let click = |game: &mut ServerGame<'_>,
                                     lp: &mut crate::game::server_side::ServerTurn,
                                     id: i32| {
                            game.guest_set_camera(lp, 0, None);
                            game.lan_guest_packet(
                                lp,
                                12,
                                Serverbound::SpectatorAction(SpectatorAction { target: Some(id) }),
                            );
                            camera(game)
                        };
                        // Vanilla's tag has neither.
                        assert_eq!(click(game, lp, trident as i32), None);
                        assert_eq!(click(game, lp, rocket as i32), None);

                        bind_redirectable(
                            game,
                            &["minecraft:trident", "minecraft:firework_rocket"],
                        );
                        assert_eq!(click(game, lp, trident as i32), Some(trident as i32));
                        assert_eq!(click(game, lp, rocket as i32), Some(rocket as i32));
                    });
                });
            },
        );
    }

    #[test]
    fn with_no_owner_here_it_keeps_its_movement_but_changes_hands() {
        let (mut p, mut vel) = wind_charge();
        let mut random = fresh_entity_random();
        p.owner_ref = Some(owner_of([7; 4]));
        aim_deflect(&mut p, (&mut vel, &mut random), None, (None, None), None);
        assert_eq!(vel, Vec3::new(0.0, 1.5, 0.0));
        assert_eq!((p.owner, p.owner_ref), (None, None));
        assert_eq!(p.acceleration, 0.1);
        assert!(
            !p.sync_delta()
                .contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
        );
    }
}
