use super::super::{commands::Target, entity::Entity};
use super::ProjWorld;
use crate::game::server_side::minecarts_server::CartHit;
use sunrise_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
};
use sunrise_gameplay_common::game::creatures::projectile_targets::NonMobHit;
use sunrise_gameplay_common::game::creatures::projectile_targets::ProjectileHitInfo;
use sunrise_gameplay_common::game::creatures::projectile_targets::TargetQuery;
use sunrise_gameplay_common::game::creatures::projectile_targets::extents;
use sunrise_gameplay_common::game::creatures::projectile_targets::knot_bounds;
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_sim::entities::arrows::ArrowTargets;
use sunrise_sim::mobs::{MobWorld, Who};
use sunrise_sim::projectiles::{
    Projectile, ProjectileKind, ProjectileWorld, TargetCandidate, TargetOrder,
};
use sunrise_sim::store::{
    base::{BaseFlags, EntityBase},
    column::SlotColumn,
    key::EntityKey,
    occupant::ServerOccupant,
};

/// The store key of the body with wire id `id` in `column`, removed or not.
fn body_key<T>(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
    column: impl Fn(&LevelBodies) -> &SlotColumn<T>,
) -> Option<EntityKey> {
    let lv = &lp.common.lv;
    let key = lv.store.by_id(mod_api::EntityId::new(id)?)?.entity_key()?;
    column(&lv.bodies).contains(key).then_some(key)
}

/// The body with wire id `id` in `column`, removed or not.
fn body_of<T>(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
    column: impl Fn(&LevelBodies) -> &SlotColumn<T>,
) -> Option<&T> {
    let key = body_key(lp, id, &column)?;
    column(&lp.common.lv.bodies).get(key)
}

fn candidate(id: u32, bounds: Aabb, position: Vec3) -> TargetCandidate {
    TargetCandidate {
        who: Who::Mob(id),
        bounds,
        position,
        order: TargetOrder::entity(position, u64::from(id)),
    }
}

/// Every live body of `column` a projectile can hit, honouring `query.skip_no_physics`.
fn visit_hittable<T: Entity>(
    lp: &crate::game::server_side::ServerTurn,
    column: &SlotColumn<T>,
    query: TargetQuery,
    visit: &mut impl FnMut(TargetCandidate),
) {
    let lv = &lp.common.lv;
    for (key, body) in column.iter() {
        let (Some(base), Some(bounds)) = (lv.store.base(key), lv.store.bounds(key)) else {
            continue;
        };
        let id = base.id.get();
        if base.is_removed()
            || !body.can_be_hit_by_projectile()
            || (query.skip_no_physics
                && (base.flags.contains(BaseFlags::NO_PHYSICS) || body.no_physics()))
        {
            continue;
        }
        visit(candidate(id, bounds, base.position()));
    }
}

/// Wire ids and boxes of the live bodies of `column` a projectile can hit.
#[cfg(any(test, feature = "test-support"))]
fn hittable_boxes<'l, T: Entity>(
    lp: &'l crate::game::server_side::ServerTurn,
    column: &'l SlotColumn<T>,
) -> impl Iterator<Item = (u32, Aabb)> + 'l {
    let store = &lp.common.lv.store;
    column.iter().filter_map(move |(key, body)| {
        let base = store.base(key).filter(|b| !b.is_removed())?;
        body.can_be_hit_by_projectile()
            .then(|| store.bounds(key).map(|bounds| (base.id.get(), bounds)))?
    })
}

/// Zero-allocation live world view for `ProjectileWorld` and `ArrowTargets`.
pub(in crate::game) struct LiveProjWorld<'a, 'r> {
    pub game: &'a crate::game::ServerGame<'r>,
    pub w: MobWorld<'a>,
    pub border: Option<[f64; 4]>,
    pub query: TargetQuery,
    pub extra_projectiles: &'a [TargetCandidate],
    pub lp: &'a crate::game::server_side::ServerTurn,
}

impl<'a, 'r> LiveProjWorld<'a, 'r> {
    pub(in crate::game) fn base(&self) -> ProjWorld<'_, 'a> {
        ProjWorld {
            w: &self.w,
            targets: &[],
            border: self.border,
        }
    }
}

impl ProjectileWorld for LiveProjWorld<'_, '_> {
    fn clip(&self, from: Vec3, to: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        self.base().clip(from, to)
    }
    fn in_water(&self, bounds: Aabb) -> bool {
        self.base().in_water(bounds)
    }
    fn in_lava_box(&self, bounds: Aabb) -> bool {
        self.base().in_lava_box(bounds)
    }
    fn pushed_by_currents(&self, bounds: Aabb, velocity: Vec3) -> Vec3 {
        self.base().pushed_by_currents(bounds, velocity)
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &[]
    }
    fn visit_targets(&self, visit: impl FnMut(TargetCandidate)) {
        self.game
            .visit_projectile_targets(self.lp, self.query, self.extra_projectiles, visit);
    }
    fn owner_tree_contains(&self, owner: Who, candidate: Who) -> bool {
        self.game.in_same_vehicle_tree(self.lp, owner, candidate)
    }
    fn outside_owner_collision_range(&self, owner: Who, swept: Aabb) -> bool {
        self.game
            .outside_owner_collision_range(self.lp, owner, swept)
    }
    fn target_bounds(&self, target: Who) -> Option<Aabb> {
        self.game.live_target_bounds(self.lp, target)
    }
    fn below_world_y(&self) -> f64 {
        self.base().below_world_y()
    }
    fn empty(&self, p: [i32; 3]) -> bool {
        self.base().empty(p)
    }
    fn can_stand_on(&self, p: [i32; 3], entity_y: f64) -> bool {
        self.base().can_stand_on(p, entity_y)
    }
    fn bubble_column(&self, p: [i32; 3]) -> Option<(bool, bool)> {
        self.base().bubble_column(p)
    }
    fn stuck_speed(&self, p: [i32; 3]) -> Option<Vec3> {
        self.base().stuck_speed(p)
    }
}

impl ArrowTargets for LiveProjWorld<'_, '_> {
    fn visit(&self, visit: impl FnMut(TargetCandidate)) {
        self.game
            .visit_projectile_targets(self.lp, self.query, self.extra_projectiles, visit);
    }
    fn owner_tree_contains(&self, owner: Who, candidate: Who) -> bool {
        self.game.in_same_vehicle_tree(self.lp, owner, candidate)
    }
    fn outside_owner_collision_range(&self, owner: Who, swept: Aabb) -> bool {
        self.game
            .outside_owner_collision_range(self.lp, owner, swept)
    }
}

impl<'x, 'r> crate::game::server_side::ServerAtRef<'x, 'r> {
    /// Construct a live zero-allocation world view for projectile sweeps.
    pub(in crate::game) fn live_proj_world<'a>(
        &'a self,
        query: TargetQuery,
        extra_projectiles: &'a [TargetCandidate],
    ) -> LiveProjWorld<'a, 'r>
    where
        'x: 'a,
    {
        LiveProjWorld {
            game: self.g,
            w: self.mob_world_base(&[]),
            border: Some(self.lp.common.lv.border.bounds()),
            query,
            extra_projectiles,
            lp: self.lp,
        }
    }
}

impl<'r> crate::game::ServerGame<'r> {
    /// Resolve a LAN guest connection id from their entity id.
    pub(in crate::game) fn lan_guest_conn_by_id(&self, id: u32) -> Option<u32> {
        self.server.lan.as_ref().and_then(|host| {
            host.hub
                .guests
                .iter()
                .find(|g| g.entity_id as u32 == id)
                .map(|g| g.conn)
        })
    }

    /// Exact vanilla damage type id for `shot`, using the live resolved owner.
    pub(in crate::game) fn projectile_damage_type(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        shot: &Projectile,
    ) -> &'static str {
        let has_owner = self
            .resolved_projectile_owner(lp, shot.owner, shot.guest)
            .is_some();
        match shot.kind {
            ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. } => {
                "minecraft:arrow"
            }
            ProjectileKind::SmallFireball | ProjectileKind::LargeFireball { .. } => {
                if has_owner {
                    "minecraft:fireball"
                } else {
                    "minecraft:unattributed_fireball"
                }
            }
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge => {
                "minecraft:wind_charge"
            }
            ProjectileKind::LlamaSpit => "minecraft:spit",
            ProjectileKind::ShulkerBullet { .. } => "minecraft:mob_projectile",
            ProjectileKind::WitherSkull { .. } => {
                if has_owner {
                    "minecraft:wither_skull"
                } else {
                    "minecraft:magic"
                }
            }
            _ => "minecraft:thrown",
        }
    }

    /// Immediate vehicle (`Entity.getVehicle`) of `who`, if any.
    pub(in crate::game) fn mount_of(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        who: Who,
    ) -> Option<Who> {
        match who {
            Who::Player => self.server_acting_vehicle_id(lp).map(Who::Mob),
            Who::Mob(id) => self
                .server
                .lan
                .as_ref()
                .and_then(|h| h.hub.guests.iter().find(|g| g.entity_id as u32 == id))
                .and_then(|g| self.server_player_vehicle_id(lp, g.player))
                .or_else(|| sunrise_sim::mobs::MobRides::vehicle(&self.mob_rides(lp), id))
                .or_else(|| {
                    let key = body_key(lp, id, |b| &b.armor_stands)
                        .or_else(|| body_key(lp, id, |b| &b.general))?;
                    let vehicle = lp
                        .common
                        .lv
                        .store
                        .riding()
                        .vehicle_of(ServerOccupant::Entity(key))?;
                    lp.common
                        .lv
                        .store
                        .base(vehicle.entity_key()?)
                        .map(|base| base.id.get())
                })
                .map(Who::Mob),
        }
    }

    /// `Entity.getRootVehicle`: climb vehicle pointers to the root entity.
    pub(in crate::game) fn root_vehicle_of(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mut who: Who,
    ) -> Who {
        for _ in 0..16 {
            let Some(next) = self.mount_of(lp, who) else {
                break;
            };
            if next == who {
                break;
            }
            who = next;
        }
        who
    }

    /// `Entity.isPassengerOfSameVehicle`: whether `a` and `b` share the same root vehicle tree.
    pub(in crate::game) fn in_same_vehicle_tree(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        a: Who,
        b: Who,
    ) -> bool {
        a == b || self.root_vehicle_of(lp, a) == self.root_vehicle_of(lp, b)
    }

    /// `Projectile.isOutsideOwnerCollisionRange`: true when `swept` touches no pickable entity
    /// in `owner.getRootVehicle().getSelfAndPassengers()`.
    pub(in crate::game) fn outside_owner_collision_range(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        owner: Who,
        swept: Aabb,
    ) -> bool {
        let root = self.root_vehicle_of(lp, owner);
        let mut outside = true;
        self.visit_projectile_targets(
            lp,
            TargetQuery {
                include_guests: true,
                ..TargetQuery::default()
            },
            &[],
            |c| {
                if outside && c.bounds.intersects(swept) && self.root_vehicle_of(lp, c.who) == root
                {
                    outside = false;
                }
            },
        );
        outside
    }

    /// Current bounding box of a live target (for `ShulkerBullet` homing).
    pub(in crate::game) fn live_target_bounds(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Who,
    ) -> Option<Aabb> {
        match target {
            Who::Player => self
                .player_view(lp)
                .filter(|p| p.alive && !self.common.spectator(&lp.common))
                .map(|p| p.bounds),
            Who::Mob(id) => {
                if let Some((key, m, base)) = self.mob_and_base(lp, id)
                    && !base.is_removed()
                    && sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                        .is_some_and(|s| s.alive())
                {
                    return Some(m.bounds(base));
                }
                let records = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                if let Some(host) = self.server.lan.as_ref() {
                    let level = lp.lv.hub_level();
                    if let Some(g) = host
                        .hub
                        .guests
                        .iter()
                        .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                        .find(|g| {
                            g.entity_id as u32 == id
                                && host.hub.here(level, g)
                                && g.loaded
                                && !g.body.death.dead
                                && !g.spectator()
                        })
                    {
                        return Some(g.bounds());
                    }
                }
                if let Some(c) = body_of(lp, id, |b| &b.crystals) {
                    return Some(c.bounds());
                }
                if id >= sunrise_gameplay_common::game::dragon_common::SPECIAL {
                    let part =
                        (id - sunrise_gameplay_common::game::dragon_common::SPECIAL) as usize;
                    return self
                        .common
                        .dragon_part_boxes(&lp.common)
                        .and_then(|boxes| boxes.get(part).copied());
                }
                let stored = |key: EntityKey| lp.common.lv.store.bounds(key);
                if let Some(key) = body_key(lp, id, |b| &b.armor_stands) {
                    return stored(key);
                }
                if let Some(key) = body_key(lp, id, |b| &b.boats) {
                    return stored(key);
                }
                if let Some(key) = body_key(lp, id, |b| &b.carts) {
                    return stored(key);
                }
                self.common
                    .general_row(&lp.common, id)
                    .filter(|row| row.is_pickable())
                    .and_then(|_| body_key(lp, id, |b| &b.general))
                    .and_then(stored)
            }
        }
    }

    /// `Projectile.onRedirectProjectile` (`AIM_DEFLECT`, or `MOMENTUM_DEFLECT` for `ShulkerBullet`).
    pub(in crate::game) fn redirect_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target_id: u32,
        hitter_owner: Option<Who>,
        hitter_owner_uuid: Option<[i32; 4]>,
        hitter_guest: Option<u32>,
        momentum: Option<Vec3>,
    ) {
        let Some(key) = self.projectile_key_by_id(lp, target_id).filter(|&key| {
            lp.common
                .lv
                .bodies
                .projectiles
                .get(key)
                .is_some_and(|q| self.projectile_redirectable(q))
        }) else {
            return;
        };
        let dir = match momentum {
            Some(v) => (v.length_squared() > 0.0).then(|| v.normalize()),
            None => self.owner_look(lp, hitter_owner, hitter_guest),
        };
        let owner_ref = hitter_owner_uuid.map(|uuid| {
            sunrise_sim::store::owner::EntityOwner::new(sunrise_sim::store::base::uuid_to_u128(
                uuid,
            ))
        });
        let lv = &mut lp.common.lv;
        let Some(mut velocity) = lv.store.base(key).map(|base| base.velocity) else {
            return;
        };
        let (Some(random), Some(target)) =
            (lv.store.random_mut(key), lv.bodies.projectiles.get_mut(key))
        else {
            return;
        };
        if !target.deflect(
            &mut velocity,
            random,
            sunrise_sim::projectiles::Turn::Direction(dir),
            [1.0; 3],
            (hitter_owner, owner_ref, hitter_guest),
            true,
        ) {
            return;
        }
        let rotation = (target.yaw, target.pitch);
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(velocity);
            actor.set_rotation(rotation.0, rotation.1);
        }
    }

    /// `AbstractArrow.canHitEntity`: player-on-player check (`owner.canHarmPlayer(target)`).
    pub fn can_arrow_harm_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        owner: Who,
        owner_guest: Option<u32>,
        target: Who,
    ) -> bool {
        // A player by entity id with their team; none when `who` is no player.
        let guest = |conn: u32| {
            self.server
                .lan
                .as_ref()
                .and_then(|h| h.hub.guest(conn))
                .map(|g| (g.entity_id, self.common.score.board.players_team(&g.name)))
        };
        let guest_by_id = |id: u32| {
            self.lan_guest_conn_by_id(id)
                .map(|conn| (id as i32, guest(conn).and_then(|(_, team)| team)))
        };
        let attacker = match owner {
            Who::Player => match owner_guest {
                Some(conn) if self.server.players.actor_conn() != Some(conn) => guest(conn),
                _ => Some((self.own_entity_id(lp), self.player_team(lp))),
            },
            Who::Mob(oid) => guest_by_id(oid),
        };
        let Some((attacker, attacker_team)) = attacker else {
            return true;
        };
        let victim = match target {
            Who::Player => Some((self.own_entity_id(lp), self.player_team(lp))),
            Who::Mob(tid) => guest_by_id(tid),
        };
        let Some((victim, victim_team)) = victim else {
            return true;
        };
        self.player_may_harm(attacker, victim, attacker_team, victim_team)
    }
    /// Whether `id` is a leash knot, natural or explicitly loaded.
    fn is_leash_knot(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> bool {
        self.natural_knot(lp, id).is_some()
            || body_of(lp, id, |b| &b.others).is_some_and(|o| o.kind == "minecraft:leash_knot")
    }
    /// Vanilla entity type id for any projectile-hittable `Who`.
    pub(in crate::game::server_side) fn entity_kind_for_who(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        who: Who,
    ) -> Option<String> {
        match who {
            Who::Player => Some("minecraft:player".to_owned()),
            Who::Mob(id) => {
                if id >= sunrise_gameplay_common::game::dragon_common::SPECIAL {
                    return Some("minecraft:ender_dragon".to_owned());
                }
                if self.common.is_crystal_id(&lp.common, id) {
                    return Some("minecraft:end_crystal".to_owned());
                }
                if let Some(m) = self.mob_object(lp, id) {
                    return Some(m.kind.id.clone());
                }
                if self.lan_guest_conn_by_id(id).is_some() {
                    return Some("minecraft:player".to_owned());
                }
                if body_key(lp, id, |b| &b.armor_stands).is_some() {
                    return Some("minecraft:armor_stand".to_owned());
                }
                if let Some(b) = body_of(lp, id, |b| &b.boats) {
                    return Some(b.entity_type());
                }
                if let Some(c) = body_of(lp, id, |b| &b.carts) {
                    return Some(c.kind.id().to_owned());
                }
                if let Some(f) = body_of(lp, id, |b| &b.item_frames) {
                    return Some(f.kind().to_owned());
                }
                if body_key(lp, id, |b| &b.paintings).is_some() {
                    return Some("minecraft:painting".to_owned());
                }
                if body_key(lp, id, |b| &b.cushions).is_some() {
                    return Some("minecraft:cushion".to_owned());
                }
                if self.is_leash_knot(lp, id) {
                    return Some("minecraft:leash_knot".to_owned());
                }
                if body_key(lp, id, |b| &b.falling).is_some() {
                    return Some("minecraft:falling_block".to_owned());
                }
                if body_key(lp, id, |b| &b.tnts).is_some() {
                    return Some("minecraft:tnt".to_owned());
                }
                if let Some(p) = body_of(lp, id, |b| &b.projectiles) {
                    return Some(p.entity_type().to_owned());
                }
                if body_key(lp, id, |b| &b.items).is_some() {
                    return Some("minecraft:item".to_owned());
                }
                self.common
                    .general_row(&lp.common, id)
                    .map(|row| row.native_type().into_owned())
            }
        }
    }
    /// Whether `Entity.isInvulnerableToBase` / native hook refuses a projectile hit on `id`.
    pub(in crate::game::server_side) fn object_refuses_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        info: &ProjectileHitInfo,
        id: u32,
        kind: &str,
        causing: i32,
        creative: bool,
    ) -> bool {
        let source = sunrise_sim::health::HurtSource {
            damage_type: info.damage_type,
            causing,
            direct: info.direct_id as i32,
            position: Some([info.position.x, info.position.y, info.position.z]),
            direct_type: None,
        };
        let vanilla = self.saved_refuses_damage(lp, id, info.damage_type, creative);
        crate::game::server_side::entity_server::damage_level_of!(lp;
            self,
            lp.pl.combat.0.attack(),
            no_push,
            None
        )
        .invulnerability_check(
            sunrise_sim::health::Hurting::Entity(id as i32, kind, source),
            vanilla,
        )
    }
    /// All non-mob pickable entities (`Entity::can_be_hit_by_projectile` plus `BlockAttachedEntity`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn pickable_object_targets(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<(Who, Aabb)> {
        let lv = &lp.common.lv;
        let bodies = &lv.bodies;
        let mut out = Vec::new();
        out.extend(
            hittable_boxes(lp, &bodies.boats)
                .chain(hittable_boxes(lp, &bodies.carts))
                .chain(hittable_boxes(lp, &bodies.armor_stands))
                .chain(hittable_boxes(lp, &bodies.tnts))
                .chain(hittable_boxes(lp, &bodies.falling))
                .map(|(id, bounds)| (Who::Mob(id), bounds)),
        );
        for (key, f) in bodies.item_frames.iter() {
            if let Some(base) = lv.store.base(key) {
                out.push((Who::Mob(base.id.get()), extents(f.bounds())));
            }
        }
        for (key, p) in bodies.paintings.iter() {
            if let Some(base) = lv.store.base(key) {
                out.push((Who::Mob(base.id.get()), extents(p.bounds())));
            }
        }
        for (key, c) in bodies.cushions.iter() {
            if let Some(base) = lv.store.base(key) {
                out.push((
                    Who::Mob(base.id.get()),
                    extents(c.bounds_at(base.position())),
                ));
            }
        }
        for (key, k) in bodies.knots.iter() {
            if let Some(base) = lv.store.base(key) {
                let pos = sunrise_sim::mobs::leash::knot_state(k.fence).position;
                out.push((Who::Mob(base.id.get()), knot_bounds(pos)));
            }
        }
        for (key, o) in bodies.others.iter() {
            if o.kind == "minecraft:leash_knot"
                && let Some(base) = lv.store.base(key)
            {
                out.push((Who::Mob(base.id.get()), knot_bounds(base.position())));
            }
        }
        out
    }
    /// Unified `hurtServer` dispatch for every non-mob pickable target.
    pub(in crate::game::server_side) fn projectile_hurts_non_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        info: &ProjectileHitInfo,
        id: u32,
    ) -> NonMobHit {
        let (causing_target, by_player, creative, causing_id) =
            self.projectile_source_info(lp, info);
        let mob_blocked = !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
            && matches!(causing_target, Some(Target::Mob(_)));

        // ArmorStand.hurtServer (igniteForSeconds clears freeze; refusal restores fire_ticks only).
        if let Some(key) = body_key(lp, id, |b| &b.armor_stands) {
            let prev_fire = lp
                .common
                .lv
                .store
                .base(key)
                .map_or(0, |base| base.fire_ticks);
            let fire_immune = lp
                .common
                .lv
                .bodies
                .armor_stands
                .get(key)
                .is_some_and(|a| a.mod_fire_immune);
            if let Some(secs) = info.ignite_seconds
                && !fire_immune
            {
                let ticks = (secs * 20.0) as i32;
                if let Some(mut base) = lp.common.lv.store.base(key).copied() {
                    base.fire_ticks = base.fire_ticks.max(ticks);
                    self.commit_base(lp, key, &base);
                }
                self.edit_server(lp).mutate_raw(key, |slot| {
                    if let Some(sunrise_core::nbt::Tag::Compound(map)) = slot {
                        map.remove(&"TicksFrozen".into());
                    }
                });
            }
            let hurt = self.hurt_armor_stand(
                lp,
                id,
                info.damage_type,
                causing_target,
                info.direct_id,
                Some([info.position.x, info.position.y, info.position.z]),
            );
            if !hurt
                && info.ignite_seconds.is_some()
                && let Some(mut base) = lp.common.lv.store.base(key).copied()
            {
                base.fire_ticks = prev_fire;
                self.commit_base(lp, key, &base);
            }
            return if hurt {
                NonMobHit::Hurt
            } else {
                NonMobHit::Refused
            };
        }

        // ItemFrame / GlowItemFrame (`ItemFrame.hurtServer`).
        if let Some(frame) = body_of(lp, id, |b| &b.item_frames) {
            let kind = frame.kind();
            if self.object_refuses_projectile(lp, info, id, kind, causing_id, creative) {
                return NonMobHit::Refused;
            }
            let hurt = self.projectile_hurts_frame_by(
                lp,
                id,
                by_player,
                creative,
                causing_target,
                info.damage_type,
            );
            return if hurt {
                NonMobHit::Hurt
            } else {
                NonMobHit::Refused
            };
        }

        // Painting (`BlockAttachedEntity.hurtServer`).
        if body_key(lp, id, |b| &b.paintings).is_some() {
            if mob_blocked
                || self.object_refuses_projectile(
                    lp,
                    info,
                    id,
                    "minecraft:painting",
                    causing_id,
                    creative,
                )
            {
                return NonMobHit::Refused;
            }
            let Some(key) = body_key(lp, id, |b| &b.paintings) else {
                return NonMobHit::Refused;
            };
            let broken = self.break_painting_by(lp, key, by_player, causing_target);
            return if broken {
                NonMobHit::Hurt
            } else {
                NonMobHit::Refused
            };
        }

        // Cushion (`Cushion.hurtServer`: checks `mayBuild` and `mayInteract` spawn protection).
        if let Some(pos) =
            body_of(lp, id, |b| &b.cushions).map(|c| BlockPos::new(c.pos[0], c.pos[1], c.pos[2]))
        {
            let (may_build, may_interact) = match causing_target {
                Some(Target::Player) => (self.may_build(lp), self.may_interact_at(lp, pos)),
                Some(Target::Guest(conn)) if self.server.players.actor_conn() == Some(conn) => {
                    (self.may_build(lp), self.may_interact_at(lp, pos))
                }
                Some(Target::Guest(conn)) => (
                    self.command_guest_read(lp, conn)
                        .is_none_or(|g| g.mode.abilities.may_build),
                    self.as_player(lp, conn, |g, lp| g.may_interact_at(lp, pos))
                        .unwrap_or(true),
                ),
                _ => (true, true),
            };
            if !may_build
                || !may_interact
                || mob_blocked
                || self.object_refuses_projectile(
                    lp,
                    info,
                    id,
                    "minecraft:cushion",
                    causing_id,
                    creative,
                )
            {
                return NonMobHit::Refused;
            }
            let Some(key) = body_key(lp, id, |b| &b.cushions) else {
                return NonMobHit::Refused;
            };
            let broken = self.break_cushion_by(lp, key, causing_target);
            return if broken {
                NonMobHit::Hurt
            } else {
                NonMobHit::Refused
            };
        }

        // LeashFenceKnotEntity (`BlockAttachedEntity.hurtServer`), natural or explicit.
        if self.is_leash_knot(lp, id) {
            if mob_blocked
                || self.object_refuses_projectile(
                    lp,
                    info,
                    id,
                    "minecraft:leash_knot",
                    causing_id,
                    creative,
                )
            {
                return NonMobHit::Refused;
            }
            let broken = self.break_leash_knot(lp, id, causing_target);
            return if broken {
                NonMobHit::Hurt
            } else {
                NonMobHit::Refused
            };
        }

        // Pickable projectiles (`ShulkerBullet.hurtServer` destroys; `#redirectable_projectile` refuses).
        if let Some(shot) = body_of(lp, id, |b| &b.projectiles) {
            if matches!(shot.kind, ProjectileKind::ShulkerBullet { .. }) {
                if self.object_refuses_projectile(
                    lp,
                    info,
                    id,
                    "minecraft:shulker_bullet",
                    causing_id,
                    creative,
                ) {
                    return NonMobHit::Refused;
                }
                let Some(key) = body_key(lp, id, |b| &b.projectiles) else {
                    return NonMobHit::Refused;
                };
                let _ = self.destroy_shulker_bullet(lp, key);
                return NonMobHit::Hurt;
            }
            if self.projectile_redirectable(shot) {
                return NonMobHit::Refused;
            }
        }

        // FallingBlockEntity (`Entity.hurtServer`: always returns false).
        if body_key(lp, id, |b| &b.falling).is_some() {
            return NonMobHit::Refused;
        }

        // PrimedTnt (`Entity.hurtServer`: always returns false).
        if body_key(lp, id, |b| &b.tnts).is_some() {
            return NonMobHit::Refused;
        }

        // Boat (`VehicleEntity.hurtServer`).
        if let Some(boat) = body_of(lp, id, |b| &b.boats) {
            let kind = boat.entity_type();
            if self.object_refuses_projectile(lp, info, id, &kind, causing_id, creative) {
                return NonMobHit::Refused;
            }
            let Some(key) = body_key(lp, id, |b| &b.boats) else {
                return NonMobHit::Refused;
            };
            self.hurt_boat(lp, key, info.amount, creative);
            return NonMobHit::Hurt;
        }

        // Minecart (`VehicleEntity.hurtServer`).
        if let Some(cart) = body_of(lp, id, |b| &b.carts) {
            let kind = cart.kind.id();
            if self.object_refuses_projectile(lp, info, id, kind, causing_id, creative) {
                return NonMobHit::Refused;
            }
            let Some(key) = body_key(lp, id, |b| &b.carts) else {
                return NonMobHit::Refused;
            };
            if info.is_arrow && info.damage_type == "minecraft:arrow" {
                self.arrow_hits_cart(
                    lp,
                    key,
                    info.amount,
                    info.velocity,
                    info.burning_arrow,
                    creative,
                    info.owner,
                    info.guest,
                );
            } else {
                let hit = if info.damage_type == "minecraft:trident" {
                    let by = match info.owner {
                        Some(Who::Player) => Some(info.guest.map_or(Target::Player, Target::Guest)),
                        Some(Who::Mob(m)) => Some(Target::Mob(m)),
                        None => None,
                    };
                    CartHit::attributed(by)
                } else {
                    CartHit::projectile(info.owner, info.guest)
                };
                self.hurt_cart(lp, key, info.amount, creative, false, hit);
            }
            return NonMobHit::Hurt;
        }

        // A flaming arrow ignites its target before asking `hurtServer`. On refusal it
        // restores the previous fire timer.
        if let Some(type_slot) = self
            .common
            .general_row(&lp.common, id)
            .map(|row| row.type_slot)
        {
            let fire_before = body_key(lp, id, |b| &b.general)
                .and_then(|key| lp.common.lv.store.base(key))
                .map_or(0, |base| base.fire_ticks);
            let fire_immune = sunrise_gameplay_common::game::general::general_type_catalog()
                .fire_immune(type_slot);
            let ignites = info.ignite_seconds.filter(|_| !fire_immune);
            if let Some(seconds) = ignites {
                let ticks = (seconds * 20.0) as i32;
                self.update_entity_base(lp, Target::General(id), |b| {
                    b.fire_ticks = b.fire_ticks.max(ticks)
                });
            }
            let source = sunrise_sim::health::HurtSource {
                damage_type: info.damage_type,
                causing: causing_id,
                direct: info.direct_id as i32,
                position: Some([info.position.x, info.position.y, info.position.z]),
                direct_type: None,
            };
            if self.hurt_general_row_by(lp, id, info.amount, source, creative) {
                return NonMobHit::Hurt;
            }
            if ignites.is_some() {
                self.update_entity_base(lp, Target::General(id), |b| b.fire_ticks = fire_before);
            }
            return NonMobHit::Refused;
        }

        NonMobHit::NotObject
    }
    /// Resolve a projectile's causing target, creative flag, and entity id.
    pub(in crate::game::server_side) fn projectile_source_info(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        info: &ProjectileHitInfo,
    ) -> (Option<Target>, bool, bool, i32) {
        let resolved = self.resolved_projectile_owner(lp, info.owner, info.guest);
        let causing_target = match resolved {
            Some(Who::Player) => Some(info.guest.map_or(Target::Player, Target::Guest)),
            Some(Who::Mob(id)) => Some(Target::Mob(id)),
            None => None,
        };
        let by_player = resolved == Some(Who::Player);
        let creative = match resolved {
            Some(Who::Player) => match info.guest {
                Some(conn) if self.server.players.actor_conn() == Some(conn) => {
                    lp.common.pl.creative
                }
                Some(conn) => self
                    .command_guest_read(lp, conn)
                    .is_some_and(|g| g.creative()),
                None => lp.common.pl.creative,
            },
            _ => false,
        };
        let causing_id = match resolved {
            Some(Who::Player) => match info.guest {
                Some(conn) => self.command_guest(conn).map_or(0, |g| g.entity_id),
                None => self.own_entity_id(lp),
            },
            Some(Who::Mob(id)) => id as i32,
            None => 0,
        };
        (causing_target, by_player, creative, causing_id)
    }
    /// `Projectile.getOwner()`: returns `None` when the recorded owner entity is no longer present.
    pub(in crate::game) fn resolved_projectile_owner(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> Option<Who> {
        match owner? {
            Who::Player => match guest {
                Some(conn) if self.server.players.actor_conn() != Some(conn) => {
                    self.command_guest(conn).map(|_| Who::Player)
                }
                _ => lp.common.pl.player.as_ref().map(|_| Who::Player),
            },
            Who::Mob(id) => {
                if self
                    .mob_and_base(lp, id)
                    .is_some_and(|(_, _, base)| !base.is_removed())
                    || self.lan_guest_conn_by_id(id).is_some()
                {
                    Some(Who::Mob(id))
                } else {
                    None
                }
            }
        }
    }
    /// Traverse every live pickable target matching `query`, carrying exact entity position and
    /// `EntitySectionStorage` encounter order (`TargetOrder`).
    pub(in crate::game) fn visit_projectile_targets(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        query: TargetQuery,
        extra_projectiles: &[TargetCandidate],
        mut visit: impl FnMut(TargetCandidate),
    ) {
        let lv = &lp.common.lv;
        let (store, bodies) = (&lv.store, &lv.bodies);
        let allows = |base: &EntityBase| {
            !query.skip_no_physics || !base.flags.contains(BaseFlags::NO_PHYSICS)
        };
        let extra_allows = |id: u32| {
            mod_api::EntityId::new(id)
                .and_then(|id| store.by_id(id))
                .and_then(|occupant| occupant.entity_key())
                .and_then(|key| store.base(key))
                .is_none_or(allows)
        };
        for (key, m) in bodies.mobs.iter() {
            let Some(base) = store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(store, key) else {
                continue;
            };
            let pickable =
                synced.alive() && !(&*m.kind.id == "minecraft:player" && m.extra.spectator);
            if pickable && allows(base) {
                visit(candidate(base.id.get(), m.bounds(base), base.position()));
            }
        }
        if let Some(p) = self.player_view(lp)
            && p.alive
            && !self.common.spectator(&lp.common)
            && query
                .arrow_friendly_fire
                .is_none_or(|(owner, og)| self.can_arrow_harm_player(lp, owner, og, Who::Player))
        {
            let pos = lp.common.pl.player.as_ref().map_or_else(
                || {
                    let c = p.bounds.center();
                    Vec3::new(c.x, p.bounds.min_position().y, c.z)
                },
                |pl| pl.position,
            );
            visit(TargetCandidate {
                who: Who::Player,
                bounds: p.bounds,
                position: pos,
                order: TargetOrder::entity(pos, 0),
            });
        }
        if query.include_guests
            && let Some(host) = self.server.lan.as_ref()
        {
            let records = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            let level = lp.lv.hub_level();
            for g in host
                .hub
                .guests
                .iter()
                .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
            {
                if host.hub.here(level, &g) && g.loaded && !g.body.death.dead && !g.spectator() {
                    let who = Who::Mob(g.entity_id as u32);
                    if query
                        .arrow_friendly_fire
                        .is_some_and(|(owner, og)| !self.can_arrow_harm_player(lp, owner, og, who))
                    {
                        continue;
                    }
                    let [x, y, z] = g.position();
                    let pos = Vec3::new(x, y, z);
                    visit(TargetCandidate {
                        who,
                        bounds: g.bounds(),
                        position: pos,
                        order: TargetOrder::entity(pos, g.entity_id as u64),
                    });
                }
            }
        }
        if !query.skip_crystals {
            for (key, _) in bodies.crystals.iter() {
                let (Some(base), Some(bounds)) = (store.base(key), store.bounds(key)) else {
                    continue;
                };
                if !base.is_removed() && allows(base) {
                    visit(candidate(base.id.get(), bounds, base.position()));
                }
            }
        }
        visit_hittable(lp, &bodies.boats, query, &mut visit);
        visit_hittable(lp, &bodies.carts, query, &mut visit);
        visit_hittable(lp, &bodies.armor_stands, query, &mut visit);
        visit_hittable(lp, &bodies.tnts, query, &mut visit);
        visit_hittable(lp, &bodies.falling, query, &mut visit);
        // HangingEntity.recalculateBoundingBox sets Entity.position() to the box center.
        for (key, f) in bodies.item_frames.iter() {
            let Some(base) = store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            if allows(base) {
                let bounds = extents(f.bounds());
                visit(candidate(base.id.get(), bounds, bounds.center()));
            }
        }
        for (key, p) in bodies.paintings.iter() {
            let Some(base) = store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            if allows(base) {
                let bounds = extents(p.bounds());
                visit(candidate(base.id.get(), bounds, bounds.center()));
            }
        }
        for (key, c) in bodies.cushions.iter() {
            let Some(base) = store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            if allows(base) {
                let bounds = extents(c.bounds_at(base.position()));
                visit(candidate(base.id.get(), bounds, base.position()));
            }
        }
        for (key, k) in bodies.knots.iter() {
            let Some(base) = store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            if allows(base) {
                let pos = sunrise_sim::mobs::leash::knot_state(k.fence).position;
                visit(candidate(base.id.get(), knot_bounds(pos), pos));
            }
        }
        for (key, o) in bodies.others.iter() {
            let Some(base) = store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            if o.kind == "minecraft:leash_knot" && allows(base) {
                let pos = base.position();
                visit(candidate(base.id.get(), knot_bounds(pos), pos));
            }
        }
        // `Entity.canBeHitByProjectile`: general rows must be live and pickable.
        for (key, row) in bodies.general.iter() {
            let (Some(base), Some(bounds)) = (store.base(key), store.bounds(key)) else {
                continue;
            };
            let id = base.id.get();
            if !base.is_removed()
                && row.is_pickable()
                && !lv.persist.contains_removal(&Target::General(id))
                && (!query.skip_no_physics || !row.no_physics())
            {
                visit(candidate(id, bounds, base.position()));
            }
        }
        // Pickable projectiles (`#redirectable_projectile` + `ShulkerBullet`).
        for (key, q) in bodies.projectiles.iter() {
            let Some(base) = store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            let id = base.id.get();
            if query.skip_self_id == Some(id) || !self.projectile_is_pickable(q) {
                continue;
            }
            if query.skip_wind_charges
                && matches!(
                    q.kind,
                    ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
                )
            {
                continue;
            }
            if !allows(base) {
                continue;
            }
            visit(candidate(id, q.bounds_at(base.position()), base.position()));
        }
        for &c in extra_projectiles {
            if let Who::Mob(id) = c.who
                && query.skip_self_id != Some(id)
                && extra_allows(id)
            {
                visit(c);
            }
        }
        if query.include_items {
            for (key, item) in bodies.items.iter() {
                let (Some(base), Some(bounds)) = (store.base(key), store.bounds(key)) else {
                    continue;
                };
                if !base.is_removed() && item.health > 0 && allows(base) {
                    visit(candidate(base.id.get(), bounds, base.position()));
                }
            }
        }
        // Level.getEntities visits dragon parts after all regular entities.
        if let Some(boxes) = self.common.dragon_part_boxes(&lp.common) {
            for (i, bounds) in boxes.into_iter().enumerate() {
                let c = bounds.center();
                let pos = Vec3::new(c.x, bounds.min_position().y, c.z);
                visit(TargetCandidate {
                    who: Who::Mob(sunrise_gameplay_common::game::dragon_common::SPECIAL + i as u32),
                    bounds,
                    position: pos,
                    order: TargetOrder::dragon_part(i as u32),
                });
            }
        }
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
