//! Projectile impacts for native mods (`native_projectile_impact`, NeoForge's
//! `ProjectileImpactEvent`). `tick_projectiles` flies every projectile first and
//! collects the impacts; once its worlds are let go, the mods hear each one, and a
//! projectile whose impact a mod canceled flies the tick again from where it was,
//! through whatever it hit.
use super::{
    commands::Target, dragon_common::SPECIAL, lan_pvp::meets_players, native_mob_refs::mob_body,
};
use crate::game::native_hooks::mob_kind;
use std::ops::Range;
use sunrise_core::random::EntityRandom;
use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_gameplay_common::game::creatures::TargetQuery;
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;
use sunrise_level::fast_hash::FxHashMap;
use sunrise_sim::{
    entities::arrows::{ArrowBody, ArrowEvent, ArrowSound},
    mobs::Who,
    projectiles::{Hit, Projectile},
    store::{base::RemovalReason, family::Family, key::EntityKey, occupant::ServerOccupant},
};

/// A projectile row as a tick saw it: its key, body, flight state and random.
#[derive(Clone)]
pub struct ProjectileSnapshot {
    pub key: EntityKey,
    pub id: u32,
    pub body: Projectile,
    pub position: Vec3,
    pub velocity: Vec3,
    pub random: EntityRandom,
}

/// The hit target state an independent projectile decided against before a hook.
#[derive(PartialEq)]
pub enum ImpactTarget {
    Block(sunrise_world::registry::BlockStateId),
    Entity(mod_api::EntityRef, [f64; 3]),
}

/// A projectile's impact in one tick of `tick_projectiles`.
pub struct Impact {
    /// Whether the projectile's row was live when the tick met it.
    pub live: bool,
    /// The original flight's keep decision, once section movement has been accounted for.
    pub keep: bool,
    /// The projectile before the tick.
    pub before: ProjectileSnapshot,
    pub hit: Hit,
    pub target: Option<ImpactTarget>,
    /// An earlier impact can break a wind charge's vehicle. Tell its real hit at apply.
    pub wind_vehicle: bool,
    /// Where its hit is in the tick's `hits`.
    pub hit_slot: usize,
    /// Where its arrow events are in the tick's `arrow_events`.
    pub events: Range<usize>,
}

pub struct ProjectileHit {
    pub projectile: ProjectileSnapshot,
    pub hit: Hit,
    /// An ordinary (not deferred) block arrow finished its first tick already;
    /// dispatch that shot after the landing, just as for a deferred arrow.
    pub shot_after_hit: bool,
}

pub type ProjectileShot = (Option<Who>, Option<u32>, [f64; 3]);

/// A notified hit still waiting to be applied after the intervening callbacks.
#[allow(dead_code)]
pub struct PendingImpact {
    keep: bool,
    canceled: bool,
    target: Option<ImpactTarget>,
}

/// The type the mods know a projectile by: a spectral arrow is its own.
fn projectile_type(p: &Projectile) -> &'static str {
    p.entity_type()
}

/// Events produced by applying the contact, not the arrow's earlier flight.
#[allow(dead_code)]
pub(in crate::game) fn projectile_impact_event(event: &ArrowEvent) -> bool {
    matches!(
        event,
        ArrowEvent::Block { .. }
            | ArrowEvent::Sound {
                sound: ArrowSound::HitGround
                    | ArrowSound::CrossbowHit
                    | ArrowSound::TridentHitGround
                    | ArrowSound::TridentHit,
                ..
            }
            | ArrowEvent::Drop
    )
}

impl crate::game::ServerGame<'_> {
    /// Snapshot the hit precondition so listener writes can invalidate its
    /// application without rerunning the collision decision.
    pub(in crate::game) fn native_impact_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        hit: Hit,
    ) -> Option<ImpactTarget> {
        let (entity, block, _, _) = self.pearl_hit(lp, hit);
        if let Some(id) = entity {
            let entity = self.entity(lp, id)?;
            Some(ImpactTarget::Entity(
                entity,
                self.entity_position(lp, entity)?,
            ))
        } else if matches!(hit, Hit::Block { .. }) {
            Some(ImpactTarget::Block(
                lp.common.lv.world.block(block[0], block[1], block[2]),
            ))
        } else {
            None
        }
    }

    /// Dispatch a hit for a projectile ticked outside the shared projectile list.
    /// The caller checks the server opt-in gate and exposes the live projectile
    /// before calling; misses never dispatch.
    pub(in crate::game::server_side) fn native_separate_projectile_impact(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        projectile: u32,
        kind: &str,
        owner: Option<Who>,
        hit: Hit,
    ) -> bool {
        if matches!(hit, Hit::None) {
            return false;
        }
        let owner = match owner {
            Some(Who::Mob(id)) => self.native_impact_entity_id(lp, id),
            Some(Who::Player) => self.own_entity_id(lp) as u32,
            None => 0,
        };
        let (entity, block, face, at) = self.pearl_hit(lp, hit);
        let entity_kind = entity
            .and_then(|id| self.entity(lp, id))
            .and_then(|entity| {
                self.entity_kind(lp, entity)?
                    .id(&crate::game::server_side::ServerAt {
                        g: &mut *self,
                        lp: &mut *lp,
                    })
            });
        let mut canceled = false;
        self.native_projectile_impact(
            lp,
            mod_api::__private::ProjectileImpactCall {
                dimension: lp.common.lv.dim().id(),
                projectile,
                kind,
                owner,
                entity,
                entity_kind: entity_kind.as_deref().unwrap_or_default(),
                block,
                face,
                at,
                canceled: &mut canceled,
            },
        );
        canceled
    }

    /// Whether this game is a server that flies projectiles for the mods (the
    /// server thread or a dedicated server, never a client) and a mod asked to hear their impacts
    /// (`native_hears_projectile_impacts`). Without one, the tick keeps no copy
    /// of its projectiles: it costs nothing.
    pub(in crate::game) fn native_hears_impacts(&self) -> bool {
        (self.server.serving.is_some() || self.common.options.dedicated.is_some())
            && mod_api::__private::enabled_listened(mod_api::HookId::ProjectileImpact)
    }

    /// The entity id of the one who shot `p`: a mob's, a player's, else 0.
    fn native_impact_owner(&self, p: &Projectile) -> u32 {
        match p.owner {
            Some(Who::Mob(id)) => id,
            Some(Who::Player) => self.native_thrower(p.guest),
            None => 0,
        }
    }

    /// The entity id of the player who threw something: the guest `guest`, or
    /// the host.
    fn native_thrower(&self, guest: Option<u32>) -> u32 {
        match guest {
            Some(conn) => self
                .lan_guest_entities()
                .into_iter()
                .find(|&(c, _)| c == conn)
                .map_or(0, |(_, id)| id),
            None => 0,
        }
    }

    /// `ProjectileImpactEvent` for a player's trident, once its tick has exposed the owner.
    pub(in crate::game::server_side) fn native_trident_impact(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        trident: u32,
        guest: Option<u32>,
        hit: Hit,
    ) -> bool {
        let owner = self.native_thrower(guest);
        let (entity, entity_kind, block, face, at) = match hit {
            Hit::Entity { who, at } => {
                let (entity, kind) = match who {
                    Who::Mob(id) => self.native_impact_entity(lp, id),
                    Who::Player => (self.own_entity_id(lp) as u32, "minecraft:player".into()),
                };
                (Some(entity), kind, [0; 3], [0; 3], at)
            }
            Hit::Block { pos, face, at } => (None, String::new(), pos, face, at),
            Hit::None => return false,
        };
        let dimension = lp.common.lv.dim().id();
        let mut canceled = false;
        self.native_projectile_impact(
            lp,
            mod_api::__private::ProjectileImpactCall {
                dimension,
                projectile: trident,
                kind: "minecraft:trident",
                owner,
                entity,
                entity_kind: &entity_kind,
                block,
                face,
                at: [at.x, at.y, at.z],
                canceled: &mut canceled,
            },
        );
        canceled
    }

    /// The entity id a projectile's hit on the reserved or ordinary `id` stands for: a dragon
    /// part is the dragon, every other entity (including End crystals) uses its own id.
    fn native_impact_entity_id(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> u32 {
        if id < SPECIAL {
            id
        } else {
            let lv = &lp.common.lv;
            let dragon = lv.bodies.dragons.iter().next().map(|(key, _)| key);
            dragon
                .and_then(|key| lv.store.base(key))
                .map_or(0, |base| base.id.get())
        }
    }

    /// The entity id and type a projectile's hit on the reserved or ordinary
    /// `id` stands for: a dragon part is the dragon, every other entity uses its own id.
    fn native_impact_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> (u32, String) {
        let entity = self.native_impact_entity_id(lp, id);
        if id >= SPECIAL {
            return (entity, "minecraft:ender_dragon".into());
        }
        if let Some(kind) = self.entity_kind_for_who(lp, Who::Mob(id)) {
            return (id, kind);
        }
        if let Some(mob) = mob_body(lp, id) {
            return (id, mob_kind(mob));
        }
        (id, String::new())
    }

    /// `EntityTeleportEvent.EnderPearl` for `owner`'s pearl that hit `hit`:
    /// the listeners' `(target, damage, cancel)`, starting from `to` and `damage`.
    pub fn native_pearl_teleport(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        owner: mod_api::EntityRef,
        pearl: u32,
        from: Vec3,
        to: Vec3,
        mut damage: f32,
        hit: Hit,
    ) -> ([f64; 3], f32, bool) {
        let mut target = [to.x, to.y, to.z];
        let mut cancel = false;
        if !mod_api::__private::listened(mod_api::HookId::EnderPearlTeleport) {
            return (target, damage, cancel);
        }
        let (hit_entity, hit_block, hit_face, hit_at) = self.pearl_hit(lp, hit);
        self.native_ender_pearl_teleport(
            lp,
            mod_api::__private::EnderPearlTeleportCall {
                owner,
                pearl,
                from: [from.x, from.y, from.z],
                target: &mut target,
                damage: &mut damage,
                cancel: &mut cancel,
                hit_entity,
                hit_block,
                hit_face,
                hit_at,
            },
        );
        (target, damage, cancel)
    }

    /// What a pearl hit (`getHitResult`), as `ender_pearl_teleport` tells it:
    /// `(hit_entity, hit_block, hit_face, hit_at)`. An entity's block is the
    /// cell of the hit point and its face `[0, 0, 0]`; a dragon part is the dragon.
    pub fn pearl_hit(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        hit: Hit,
    ) -> (Option<u32>, [i32; 3], [i32; 3], [f64; 3]) {
        match hit {
            Hit::Block { pos, at, face } => (None, pos, face, [at.x, at.y, at.z]),
            Hit::Entity { who, at } => {
                let entity = match who {
                    Who::Mob(id) => self.native_impact_entity_id(lp, id),
                    Who::Player => self.own_entity_id(lp) as u32,
                };
                let cell = [
                    at.x.floor() as i32,
                    at.y.floor() as i32,
                    at.z.floor() as i32,
                ];
                (Some(entity), cell, [0; 3], [at.x, at.y, at.z])
            }
            Hit::None => (None, [0; 3], [0; 3], [0.0; 3]),
        }
    }

    /// An explicitly removed owner is already gone to simulation, even while its row
    /// waits for the root transaction and the level's ordinary removal sweep.
    pub(in crate::game) fn projectile_removal_pending(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        let target = Target::Projectile(id);
        self.removal_pending(lp, &target)
            || sunrise_gameplay_common::game::resident_memory::is_removal_pending(
                &lp.common.lv.store,
                &lp.common.lv.persist,
                &target,
            )
    }

    pub(in crate::game::server_side) fn native_projectile_impact_canceled(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: &ProjectileSnapshot,
        hit: Hit,
    ) -> bool {
        if !self.native_hears_impacts() {
            return false;
        }
        let (entity, entity_kind, block, face, at) = match hit {
            Hit::Block { pos, at, face } => (None, String::new(), pos, face, at),
            Hit::Entity { who, at } => {
                let (entity, kind) = match who {
                    Who::Mob(id) => self.native_impact_entity(lp, id),
                    Who::Player => (self.own_entity_id(lp) as u32, "minecraft:player".into()),
                };
                (Some(entity), kind, [0; 3], [0; 3], at)
            }
            Hit::None => return false,
        };
        let mut canceled = false;
        self.native_projectile_impact(
            lp,
            mod_api::__private::ProjectileImpactCall {
                dimension: lp.common.lv.dim().id(),
                projectile: p.id,
                kind: projectile_type(&p.body),
                owner: self.native_impact_owner(&p.body),
                entity,
                entity_kind: &entity_kind,
                block,
                face,
                at: [at.x, at.y, at.z],
                canceled: &mut canceled,
            },
        );
        canceled
    }

    /// Settles projectile impacts with mod hooks; vetoes replay flight while other contacts hold rows.
    pub fn native_settle_impacts(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        impacts: Vec<Impact>,
        hits: &mut Vec<ProjectileHit>,
        arrow_events: &mut Vec<(u32, Vec3, ArrowEvent)>,
        shoots: &mut Vec<ProjectileShot>,
    ) -> FxHashMap<EntityKey, PendingImpact> {
        let mut canceled = Vec::with_capacity(impacts.len());
        for impact in &impacts {
            canceled.push(
                !impact.wind_vehicle
                    && impact.live
                    && self.entity(lp, impact.before.id).is_some()
                    && self.native_projectile_impact_canceled(lp, &impact.before, impact.hit),
            );
        }
        let mut drop_hits = vec![false; hits.len()];
        let mut drop_events = vec![false; arrow_events.len()];
        let mut flown = Vec::new();
        let mut pending = FxHashMap::default(); // LOOKUP
        for (impact, canceled) in impacts.into_iter().zip(canceled) {
            let mut before = impact.before;
            let key = before.key;
            let snapshot = &hits[impact.hit_slot].projectile;
            if canceled
                && !self.projectile_removal_pending(lp, before.id)
                && self.projectile_row_is(lp, snapshot)
                && impact.target.is_some()
                && impact.target == self.native_impact_target(lp, impact.hit)
            {
                drop_hits[impact.hit_slot] = true;
                for i in impact.events {
                    drop_events[i] = true;
                }
                // Preserve the first shot already queued by the original flight.
                before.body.has_been_shot = snapshot.body.has_been_shot;
                if let (Some(arrow), Some(snapshot)) =
                    (&mut before.body.arrow, &snapshot.body.arrow)
                {
                    arrow.has_been_shot = snapshot.has_been_shot;
                }
                let (p, keep, events) = self.native_projectile_through(lp, before);
                for (at, event) in events {
                    if event == ArrowEvent::ShootEvent && matches!(impact.hit, Hit::Block { .. }) {
                        shoots.push((p.body.owner, p.body.guest, at.components()));
                    } else {
                        flown.push((p.id, at, event));
                    }
                }
                if keep {
                    self.store_back_projectile(lp, &p);
                } else {
                    self.remove_projectile_row(lp, key);
                }
            } else {
                pending.insert(
                    key,
                    PendingImpact {
                        keep: impact.keep,
                        canceled,
                        target: impact.target,
                    },
                );
            }
        }
        let mut n = 0;
        hits.retain(|_| {
            n += 1;
            !drop_hits[n - 1]
        });
        let mut n = 0;
        arrow_events.retain(|_| {
            n += 1;
            !drop_events[n - 1]
        });
        arrow_events.extend(flown);
        pending
    }

    /// `key`'s row as a tick would capture it.
    pub(in crate::game) fn projectile_snapshot(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<ProjectileSnapshot> {
        let lv = &lp.common.lv;
        let base = lv.store.base(key)?;
        Some(ProjectileSnapshot {
            key,
            id: base.id.get(),
            body: lv.bodies.projectiles.get(key)?.clone(),
            position: base.position(),
            velocity: base.velocity,
            random: lv.store.cold(key)?.random.clone()?,
        })
    }

    /// The live row is exactly `p`.
    pub(in crate::game) fn projectile_row_is(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        p: &ProjectileSnapshot,
    ) -> bool {
        self.projectile_snapshot(lp, p.key).is_some_and(|live| {
            live.body == p.body
                && live.position == p.position
                && live.velocity == p.velocity
                && live.random.state() == p.random.state()
                && live.random.cached_gaussian() == p.random.cached_gaussian()
        })
    }

    /// The contact still belongs to the same projectile with the same motion.
    #[allow(dead_code)]
    fn captured_projectile_live(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        p: &ProjectileSnapshot,
    ) -> bool {
        let lv = &lp.common.lv;
        let (Some(live), Some(base)) = (lv.bodies.projectiles.get(p.key), lv.store.base(p.key))
        else {
            return false;
        };
        base.position() == p.position
            && base.velocity == p.velocity
            && live.owner == p.body.owner
            && live.guest == p.body.guest
            && live.owner_ref == p.body.owner_ref
            && live.kind == p.body.kind
            && live.stuck == p.body.stuck
            && live.arrow.as_ref().map(|a| a.no_physics)
                == p.body.arrow.as_ref().map(|a| a.no_physics)
    }

    /// Writes `p` over its live row: body, position, velocity and random.
    pub(in crate::game) fn store_back_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: &ProjectileSnapshot,
    ) {
        let key = p.key;
        let Some(slot) = lp.common.lv.bodies.projectiles.get_mut(key) else {
            return;
        };
        *slot = p.body.clone();
        if lp
            .common
            .lv
            .store
            .base(key)
            .is_some_and(|base| base.position() != p.position)
        {
            self.ensure_host_store_scope(lp);
            let Ok(pin) = self
                .server
                .levels
                .0
                .pin_lifetime(lp.common.lv.store.lifetime())
            else {
                return;
            };
            let mut edit = lp
                .common
                .lv
                .store
                .edit_server(self.server.levels.0.directory_mut(), pin);
            let _ = edit.set_position(ServerOccupant::Entity(key), p.position);
            edit.commit();
        }
        if lp.common.lv.store.base(key).is_some_and(|base| {
            base.velocity != p.velocity
                || base.yaw.to_bits() != p.body.yaw.to_bits()
                || base.pitch.to_bits() != p.body.pitch.to_bits()
        }) && let Some((mut actor, _)) = self.edit_server(lp).turn_view(key)
        {
            actor.set_velocity(p.velocity);
            actor.set_rotation(p.body.yaw, p.body.pitch);
        }
        if let Some(random) = lp.common.lv.store.random_mut(key) {
            *random = p.random.clone();
        }
    }

    /// Removes `key`'s projectile row as an ordinary discard.
    pub(in crate::game) fn remove_projectile_row(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        self.ensure_host_store_scope(lp);
        let Ok(pin) = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
        else {
            return;
        };
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server(self.server.levels.0.directory_mut(), pin);
        edit.remove(key, RemovalReason::Discarded);
        edit.commit();
        lp.common.lv.bodies.remove(Family::Projectile, key);
    }

    /// Tell the actual contact in tick order; a listener-invalidated contact never asks the world for another hit.
    #[allow(dead_code)]
    pub(in crate::game) fn apply_vehicle_wind_impact(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: ProjectileSnapshot,
        hit: Hit,
        pending: PendingImpact,
        mut before: ProjectileSnapshot,
    ) -> Option<(ProjectileSnapshot, Hit)> {
        if !self.captured_projectile_live(lp, &p) {
            return None;
        }
        if pending.target.is_none() || pending.target != self.native_impact_target(lp, hit) {
            return None;
        }
        let canceled = self.native_projectile_impact_canceled(lp, &p, hit);
        if self.projectile_removal_pending(lp, p.id) {
            return None;
        }
        if canceled {
            if !self.captured_projectile_live(lp, &p) {
                return None;
            }
            if pending.target != self.native_impact_target(lp, hit) {
                return None;
            }
            // A plain veto keeps the projectile's original owner, as other cancel-only replays do.
            before.body.has_been_shot = p.body.has_been_shot;
            let (through, keep, _) = self.native_projectile_through(lp, before);
            if keep {
                let to = through.position;
                self.store_back_projectile(lp, &through);
                self.entity_section_step(lp, p.id, p.position.components(), to.components());
            } else {
                self.remove_projectile_row(lp, p.key);
            }
            return None;
        }
        self.apply_captured_impact(lp, p, hit, pending)
            .map(|p| (p, hit))
    }

    /// Recheck and apply the captured response after the earlier callbacks.
    #[allow(dead_code)]
    pub(in crate::game) fn apply_captured_impact(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        snapshot: ProjectileSnapshot,
        hit: Hit,
        pending: PendingImpact,
    ) -> Option<ProjectileSnapshot> {
        if !self.captured_projectile_live(lp, &snapshot) {
            return None;
        }
        if pending.canceled
            || pending.target.is_none()
            || pending.target != self.native_impact_target(lp, hit)
        {
            return None;
        }
        let mut p = self.projectile_snapshot(lp, snapshot.key)?;
        if let (Some(_), Hit::Block { pos, .. }) = (&p.body.arrow, hit) {
            let from = p.position;
            {
                let rain = self.arrow_rain(lp);
                let view = crate::game::server_side::ServerAtRef {
                    g: &*self,
                    lp: &*lp,
                };
                sunrise_sim::entities::arrows::apply_block_contact(
                    &mut p.body,
                    ArrowBody {
                        id: p.id,
                        pos: &mut p.position,
                        vel: &mut p.velocity,
                        random: &mut p.random,
                    },
                    &view.arrow_scene(&rain),
                    BlockPos::new(pos[0], pos[1], pos[2]),
                );
            }
            let events = p
                .body
                .arrow
                .as_mut()
                .map(|a| std::mem::take(&mut a.events))
                .unwrap_or_default();
            if pending.keep {
                self.store_back_projectile(lp, &p);
                self.entity_section_step(lp, p.id, from.components(), p.position.components());
            } else {
                self.remove_projectile_row(lp, p.key);
            }
            for event in events {
                self.server_arrow_event(lp, p.position, event);
            }
        } else if !pending.keep {
            self.remove_projectile_row(lp, p.key);
        }
        Some(p)
    }

    /// `AbstractArrow.tick` resumes after a refused contact or after publishing
    /// the accepted hit and `PROJECTILE_LAND`. A discarded arrow is already done.
    #[allow(dead_code)]
    pub(in crate::game) fn finish_deferred_arrow_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(mut p) = self.projectile_snapshot(lp, key) else {
            return;
        };
        if self.projectile_removal_pending(lp, p.id) {
            return;
        }
        let keep = {
            let rain = self.arrow_rain(lp);
            let view = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            sunrise_sim::entities::arrows::finish_block_contact(
                &mut p.body,
                ArrowBody {
                    id: p.id,
                    pos: &mut p.position,
                    vel: &mut p.velocity,
                    random: &mut p.random,
                },
                &view.arrow_scene(&rain),
            )
        };
        let events = p
            .body
            .arrow
            .as_mut()
            .map(|a| std::mem::take(&mut a.events))
            .unwrap_or_default();
        let (owner, guest, at) = (p.body.owner, p.body.guest, p.position);
        if keep {
            self.store_back_projectile(lp, &p);
        } else {
            self.remove_projectile_row(lp, key);
        }
        for event in events {
            if event == ArrowEvent::ShootEvent {
                self.projectile_shoot_event(lp, owner, guest, at.components());
            } else {
                self.server_arrow_event(lp, at, event);
            }
        }
    }

    /// `p`, as it was before its tick, flown that tick through what it hit
    /// (`Projectile::tick_through`, `arrows::tick_through`): the projectile after
    /// it, whether it stays, and the arrow events it made.
    pub(super) fn native_projectile_through(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut p: ProjectileSnapshot,
    ) -> (ProjectileSnapshot, bool, Vec<(Vec3, ArrowEvent)>) {
        let mob_shot = !matches!(p.body.owner, Some(Who::Player));
        let pvp = !mob_shot && meets_players(&p.body.kind);
        // A guest's shot flies from that guest, as in `tick_projectiles`.
        let shooter = p
            .body
            .guest
            .filter(|_| pvp)
            .and_then(|c| self.lan_guest_entities().into_iter().find(|&(g, _)| g == c))
            .map(|(_, id)| Who::Mob(id));
        if shooter.is_some() {
            p.body.owner = shooter;
        }
        let include_guests = mob_shot || pvp;
        let query = TargetQuery::for_projectile(p.id, &p.body, include_guests);
        let view = crate::game::server_side::ServerAtRef { g: self, lp: &*lp };
        let live = view.live_proj_world(query, &[]);
        let rain = self.arrow_rain(lp);
        let scene = view.arrow_scene(&rain);
        let (keep, _) = if p.body.arrow.is_some() {
            let mut scratch = sunrise_sim::entities::arrows::ArrowHitScratch::new();
            sunrise_sim::entities::arrows::tick_through_live(
                &mut p.body,
                ArrowBody {
                    id: p.id,
                    pos: &mut p.position,
                    vel: &mut p.velocity,
                    random: &mut p.random,
                },
                &scene,
                &live,
                &mut scratch,
            )
        } else {
            p.body
                .tick_through(&live, &mut p.position, &mut p.velocity, &mut p.random)
        };
        if shooter.is_some() {
            p.body.owner = Some(Who::Player);
        }
        let at = p.position;
        let events = p
            .body
            .arrow
            .as_mut()
            .map(|a| a.events.drain(..).map(|e| (at, e)).collect())
            .unwrap_or_default();
        (p, keep, events)
    }
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
