//! Projectile handles for native server mods: owner, deflection, and an
//! arrow's pickup, damage and critical flag. They cover the projectile list
//! and the player-thrown tridents and firework rockets, which Sunrise keeps
//! in lists of their own.
use super::commands::{Target, entity_key_of};
use mod_api::{ArrowPickup, Deflection, EntityRef, PierceLevelError, ProjectileRef};
use sunrise_core::geometry::Vec3;
use sunrise_sim::{
    entities::arrows::Pickup,
    lan::playerdata::{ints_uuid, uuid_ints},
    mobs::Who,
    projectiles::{OwnerFields, Projectile, ProjectileKind, Turn},
    store::{key::EntityKey, owner::EntityOwner},
};

/// Where a projectile handle's entity lives.
#[derive(Clone, Copy)]
enum Backing {
    /// `bodies.projectiles`.
    List(EntityKey),
    /// `bodies.tridents`: a trident a player threw.
    Trident(EntityKey),
    /// `bodies.rockets`: a firework rocket.
    Rocket(EntityKey),
}

impl Backing {
    fn key(self) -> EntityKey {
        match self {
            Self::List(key) | Self::Trident(key) | Self::Rocket(key) => key,
        }
    }
}

impl crate::game::ServerGame<'_> {
    fn native_projectile_backing(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
    ) -> Option<Backing> {
        let lv = &lp.common.lv;
        match self.native_entity_target(lp, projectile.entity())? {
            Target::Projectile(id) => entity_key_of(&lv.store, id)
                .filter(|&key| lv.bodies.projectiles.contains(key))
                .map(Backing::List),
            Target::Trident(id) => entity_key_of(&lv.store, id)
                .filter(|&key| lv.bodies.tridents.contains(key))
                .map(Backing::Trident),
            Target::Rocket(id) => entity_key_of(&lv.store, id)
                .filter(|&key| lv.bodies.rockets.contains(key))
                .map(Backing::Rocket),
            _ => None,
        }
    }

    /// The key in the projectile column: None for a trident a player threw,
    /// a rocket or a stale handle, which have no arrow state, kind or acceleration.
    fn native_projectile_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
    ) -> Option<EntityKey> {
        match self.native_projectile_backing(lp, projectile)? {
            Backing::List(key) => Some(key),
            _ => None,
        }
    }

    fn native_projectile<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
    ) -> Option<&'a Projectile> {
        lp.common
            .lv
            .bodies
            .projectiles
            .get(self.native_projectile_key(lp, projectile)?)
    }

    /// Narrows an entity to a projectile: one in the projectile list, a trident
    /// a player threw or a firework rocket. None for another kind, a stale
    /// handle or a client.
    pub fn projectile(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<ProjectileRef> {
        let projectile = ProjectileRef::new(entity);
        self.native_projectile_backing(lp, projectile)
            .map(|_| projectile)
    }

    /// The owner a target names, as a resolved entity in the level in place.
    fn native_owner_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Target,
    ) -> Option<EntityRef> {
        if self.target_level(lp, target) != lp.common.lv.dim() {
            return None;
        }
        let id = sunrise_gameplay_common::game::entity_ids::entity_id_bits(
            self.network_entity_id(lp, target)?,
        );
        self.entity(lp, id)
    }

    /// `Projectile.getOwner`: the owner as a resolved entity. None for no
    /// owner, one that is gone or in another level, or a stale handle.
    pub fn projectile_owner(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
    ) -> Option<EntityRef> {
        self.native_projectile_backing(lp, projectile)?;
        self.entity_owner(lp, projectile.entity())
    }

    /// `TraceableEntity.getOwner`: a projectile's owner (`Projectile.getOwner`)
    /// or a general row's, as a resolved entity. None for no owner or a kind
    /// with none, one that is gone or in another level, or a stale handle.
    pub fn entity_owner(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<EntityRef> {
        let Some(backing) = self.native_projectile_backing(lp, ProjectileRef::new(entity)) else {
            let Target::General(id) = self.native_entity_target(lp, entity)? else {
                return None;
            };
            let lv = &lp.common.lv;
            let owner = lv
                .bodies
                .general
                .get(entity_key_of(&lv.store, id)?)?
                .owner?;
            return self.native_owner_entity(lp, self.target_by_uuid(lp, ints_uuid(owner))?);
        };
        let bodies = &lp.common.lv.bodies;
        let target = match backing {
            Backing::List(key) => {
                let owner = bodies.projectiles.get(key)?.owner_ref?;
                self.target_by_uuid(lp, owner.uuid())?
            }
            // A trident belongs to the guest who threw it, else the host.
            Backing::Trident(key) => bodies
                .tridents
                .get(key)?
                .guest
                .map_or(Target::Player, Target::Guest),
            Backing::Rocket(key) => {
                let r = bodies.rockets.get(key)?;
                match r.owner {
                    Some(Who::Player) => r.guest.map_or(Target::Player, Target::Guest),
                    Some(Who::Mob(id)) => Target::Mob(id),
                    None => self.target_by_uuid(lp, r.owner_ref?.uuid())?,
                }
            }
        };
        self.native_owner_entity(lp, target)
    }

    /// Resolves hit credit, persistent identity, and a separate non-living
    /// vehicle identity for collision exclusion. None for a stale owner or hook.
    pub(in crate::game::server_side) fn native_projectile_owner_fields(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        owner: Option<EntityRef>,
    ) -> Option<(OwnerFields, Option<u32>)> {
        let Some(owner) = owner else {
            return Some(((None, None, None), None));
        };
        let target = self.native_entity_target(lp, owner)?;
        let vehicle = match target {
            Target::Boat(id) | Target::Cart(id) => Some(id),
            _ => None,
        };
        let (who, guest) = match target {
            Target::Player => (Some(Who::Player), self.server.players.actor_conn()),
            Target::Guest(conn) => (Some(Who::Player), Some(conn)),
            Target::Mob(id) => (Some(Who::Mob(id)), None),
            Target::Hook(_) => return None,
            _ => (None, None),
        };
        let uuid = EntityOwner::new(self.entity_uuid(lp, owner)?);
        Some(((who, Some(uuid), guest), vehicle))
    }

    /// `Projectile.setOwner` on the thing a handle names. False when the
    /// owner does not fit: a trident a player threw always has a player owner.
    fn native_projectile_apply_owner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        backing: Backing,
        owner: (OwnerFields, Option<u32>),
    ) -> bool {
        let (fields, vehicle) = owner;
        let (who, uuid, guest) = fields;
        let bodies = &mut lp.common.lv.bodies;
        match backing {
            Backing::List(key) => {
                let Some(p) = bodies.projectiles.get_mut(key) else {
                    return false;
                };
                (p.owner, p.owner_ref, p.guest) = fields;
                p.owner_vehicle = vehicle;
                // `AbstractArrow.setOwner(Entity)`: a player's arrow may be picked up.
                if let Some(a) = &mut p.arrow {
                    a.set_owner(who);
                }
            }
            Backing::Trident(key) => {
                if who != Some(Who::Player) {
                    return false;
                }
                let Some(t) = bodies.tridents.get_mut(key) else {
                    return false;
                };
                t.guest = guest;
            }
            Backing::Rocket(key) => {
                let Some(r) = bodies.rockets.get_mut(key) else {
                    return false;
                };
                r.set_owner(who, uuid.map(|o| uuid_ints(o.uuid())), guest);
            }
        }
        true
    }

    /// `Projectile.setOwner`. False for a stale projectile or owner, or an
    /// owner that is a fishing hook (a trident a player threw takes a player
    /// only). Does not touch `leftOwner`.
    pub fn projectile_set_owner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
        owner: Option<EntityRef>,
    ) -> bool {
        let Some(backing) = self.native_projectile_backing(lp, projectile) else {
            return false;
        };
        let Some(fields) = self.native_projectile_owner_fields(lp, owner) else {
            return false;
        };
        self.native_projectile_apply_owner(lp, backing, fields)
    }

    /// `Projectile.deflect(deflection, by, newOwner, byAttack, power)`, with
    /// `power` per axis, through `Projectile::deflect` for the projectile list
    /// (the engine path gameplay uses). `REVERSE` draws one float from the
    /// projectile's own random; `AIM_DEFLECT` uses `by`'s look and
    /// `MOMENTUM_DEFLECT` its normalized known speed, and both change nothing
    /// without `by`. The new owner is set, then `onDeflection`: a hurting
    /// projectile's acceleration power is 0.1 by an attack, else halved. A
    /// wind charge refuses for its first five ticks, with no change and no
    /// draw. A trident a player threw and a rocket turn the same way (no
    /// acceleration power). False, and nothing changed, for a stale projectile,
    /// `by` or owner, a non-finite power or a refusal.
    pub(in crate::game) fn projectile_deflect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
        deflection: Deflection,
        by: Option<EntityRef>,
        new_owner: Option<EntityRef>,
        by_attack: bool,
        power: [f64; 3],
    ) -> bool {
        let Some(backing) = self.native_projectile_backing(lp, projectile) else {
            return false;
        };
        let Some((owner, vehicle)) = self.native_projectile_owner_fields(lp, new_owner) else {
            return false;
        };
        if !power.iter().all(|v| v.is_finite()) {
            return false;
        }
        let turn = match (deflection, by) {
            (Deflection::Reverse, _) => Turn::Reverse,
            (_, None) => Turn::Direction(None),
            (Deflection::AimDeflect, Some(by)) => {
                let Some([x, y, z]) = self.entity_view_vector(lp, by) else {
                    return false;
                };
                Turn::Direction(Some(Vec3::new(x, y, z)))
            }
            (Deflection::MomentumDeflect, Some(by)) => {
                let Some(speed) = self.native_entity_known_speed(lp, by) else {
                    return false;
                };
                Turn::Direction(Some(speed.normalize()))
            }
            _ => unreachable!("(Deflection, Option<EntityRef>): unhandled variant"),
        };
        let lv = &mut lp.common.lv;
        let key = backing.key();
        let Some(before) = lv.store.base(key).map(|base| base.velocity) else {
            return false;
        };
        let mut velocity = before;
        let Some(random) = lv.store.random_mut(key) else {
            return false;
        };
        let mut rotation = None;
        let applied = match backing {
            // `deflect` takes the `EntityReference` overload of `setOwner`: an
            // arrow's pickup does not change, unlike `set_owner`.
            Backing::List(key) => {
                let Some(p) = lv.bodies.projectiles.get_mut(key) else {
                    return false;
                };
                let applied = p.deflect(&mut velocity, random, turn, power, owner, by_attack);
                if applied {
                    p.owner_vehicle = vehicle;
                    rotation = Some((p.yaw, p.pitch));
                }
                applied
            }
            Backing::Trident(key) => {
                if owner.0 != Some(Who::Player) {
                    return false;
                }
                let Some(t) = lv.bodies.tridents.get_mut(key) else {
                    return false;
                };
                if let Some((turned, delta)) = turn.apply(velocity, power, random) {
                    velocity = turned;
                    t.yaw += delta;
                    rotation = Some((t.yaw, t.pitch));
                }
                t.guest = owner.2;
                true
            }
            Backing::Rocket(key) => {
                let Some(r) = lv.bodies.rockets.get_mut(key) else {
                    return false;
                };
                if let Some((turned, _)) = turn.apply(velocity, power, random) {
                    velocity = turned;
                }
                r.set_owner(owner.0, owner.1.map(|o| uuid_ints(o.uuid())), owner.2);
                true
            }
        };
        if velocity != before || rotation.is_some() {
            let mut edit = self.edit_server(lp);
            if let Some((mut actor, _)) = edit.turn_view(key) {
                if velocity != before {
                    actor.set_velocity(velocity);
                }
                if let Some((yaw, pitch)) = rotation {
                    actor.set_rotation(yaw, pitch);
                }
            }
        }
        if applied && matches!(backing, Backing::List(_)) {
            self.sync_projectile_slots(lp, key);
        }
        applied
    }

    /// `AbstractArrow.pickup`, for an arrow or a mob's trident.
    pub(in crate::game) fn projectile_pickup(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
    ) -> Option<ArrowPickup> {
        Some(
            match self
                .native_projectile(lp, projectile)?
                .arrow
                .as_ref()?
                .pickup
            {
                Pickup::Disallowed => ArrowPickup::Disallowed,
                Pickup::Allowed => ArrowPickup::Allowed,
                Pickup::CreativeOnly => ArrowPickup::CreativeOnly,
            },
        )
    }

    /// Sets `AbstractArrow.pickup`. False for a stale handle or a projectile
    /// that is not an arrow or a mob's trident.
    pub(in crate::game) fn projectile_set_pickup(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
        pickup: ArrowPickup,
    ) -> bool {
        let Some(key) = self.native_projectile_key(lp, projectile) else {
            return false;
        };
        let Some(arrow) = lp
            .common
            .lv
            .bodies
            .projectiles
            .get_mut(key)
            .and_then(|p| p.arrow.as_mut())
        else {
            return false;
        };
        arrow.pickup = match pickup {
            ArrowPickup::Disallowed => Pickup::Disallowed,
            ArrowPickup::Allowed => Pickup::Allowed,
            ArrowPickup::CreativeOnly => Pickup::CreativeOnly,
            _ => unreachable!("ArrowPickup: unhandled variant"),
        };
        true
    }

    fn native_arrow_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
    ) -> Result<EntityKey, PierceLevelError> {
        if !self.common.is_logical_server() {
            return Err(PierceLevelError::WrongSide);
        }
        let backing = self
            .native_projectile_backing(lp, projectile)
            .ok_or(PierceLevelError::Stale)?;
        match backing {
            Backing::List(key)
                if lp
                    .common
                    .lv
                    .bodies
                    .projectiles
                    .get(key)
                    .is_some_and(|p| p.arrow.is_some()) =>
            {
                Ok(key)
            }
            _ => Err(PierceLevelError::NotArrow),
        }
    }

    /// `AbstractArrow.getPierceLevel`: the signed byte stored by vanilla.
    pub(in crate::game) fn projectile_pierce_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
    ) -> Result<i8, PierceLevelError> {
        let key = self.native_arrow_key(lp, projectile)?;
        Ok(lp
            .common
            .lv
            .bodies
            .projectiles
            .get(key)
            .unwrap()
            .arrow
            .as_ref()
            .unwrap()
            .pierce as i8)
    }

    /// `AbstractArrow.setPierceLevel`: stores the signed byte without clamping.
    pub(in crate::game) fn projectile_set_pierce_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
        level: i8,
    ) -> Result<(), PierceLevelError> {
        let key = self.native_arrow_key(lp, projectile)?;
        let p = lp.common.lv.bodies.projectiles.get_mut(key).unwrap();
        p.arrow.as_mut().unwrap().pierce = level as u8;
        self.sync_projectile_slots(lp, key);
        Ok(())
    }

    /// `AbstractArrow.getBaseDamage`, for an arrow (a trident's is fixed).
    pub(in crate::game) fn projectile_base_damage(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
    ) -> Option<f64> {
        match self.native_projectile(lp, projectile)?.kind {
            ProjectileKind::Arrow { base_damage, .. }
            | ProjectileKind::SpectralArrow { base_damage, .. } => Some(base_damage),
            _ => None,
        }
    }

    /// `AbstractArrow.setBaseDamage`: stores `damage` as supplied. False for a stale
    /// handle or a projectile without an arrow's base damage.
    pub(in crate::game) fn projectile_set_base_damage(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
        damage: f64,
    ) -> bool {
        let Some(key) = self.native_projectile_key(lp, projectile) else {
            return false;
        };
        let Some(p) = lp.common.lv.bodies.projectiles.get_mut(key) else {
            return false;
        };
        let (ProjectileKind::Arrow { base_damage, .. }
        | ProjectileKind::SpectralArrow { base_damage, .. }) = &mut p.kind
        else {
            return false;
        };
        *base_damage = damage;
        true
    }

    /// `AbstractArrow.isCritArrow`, for an arrow.
    pub(in crate::game) fn projectile_critical(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
    ) -> Option<bool> {
        let p = self.native_projectile(lp, projectile)?;
        matches!(
            p.kind,
            ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. }
        )
        .then(|| p.critical())
    }

    /// `AbstractArrow.setCritArrow`; clients see the flag at once through the
    /// entity data. False for a stale handle or a projectile that is not an arrow.
    pub(in crate::game) fn projectile_set_critical(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        projectile: ProjectileRef,
        critical: bool,
    ) -> bool {
        let Some(key) = self.native_projectile_key(lp, projectile) else {
            return false;
        };
        let Some(p) = lp.common.lv.bodies.projectiles.get_mut(key) else {
            return false;
        };
        if !matches!(
            p.kind,
            ProjectileKind::Arrow { .. } | ProjectileKind::SpectralArrow { .. }
        ) {
            return false;
        }
        p.set_critical(critical);
        self.sync_projectile_slots(lp, key);
        true
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
