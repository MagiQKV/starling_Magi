use super::{Hit, dragon_common::FightWho};
use mod_api::EntityId;
use std::sync::Arc;
use sunrise_core::{
    geometry::Vec3,
    random::{EntityRandom, RandomSource},
};
use sunrise_gameplay_common::game::fireworks::FIREWORK_EXPLODE_EVENT;
use sunrise_gameplay_common::game::fireworks::Rocket;
use sunrise_gameplay_common::game::fireworks::blast_damage;
use sunrise_gameplay_common::game::fireworks::fireworks_of;
use sunrise_gameplay_common::game::fireworks::rocket_draws;
use sunrise_gameplay_common::game::fireworks::use_on_passes;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
#[allow(unused_imports)]
use {
    sunrise_game_data::text::Text,
    sunrise_items::firework::FireworkExplosion,
    sunrise_items::items::ItemStack,
    sunrise_level::collisions::SceneCollisions,
    sunrise_level::random_source,
    sunrise_sim::mobs::Damage,
    sunrise_sim::mobs::Species,
    sunrise_sim::mobs::Who,
    sunrise_sim::projectiles::Hit as ProjectileHit,
    sunrise_sim::projectiles::ProjectileWorld,
    sunrise_sim::store::{
        base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase, RemovalReason},
        classes_generated::{EntityC, FireworkRocketEntityC},
        cold::ColdBase,
        entity_store::FamilyBody,
        key::EntityKey,
        occupant::ServerOccupant,
    },
};

#[path = "fireworks/impact_server.rs"]
pub(in crate::game) mod impact;

impl crate::game::ServerGame<'_> {
    /// The live entity key for wire id `id`.
    pub(in crate::game::server_side) fn live_key(
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        match lp.common.lv.store.by_id(EntityId::new(id)?)? {
            ServerOccupant::Entity(key) => Some(key),
            ServerOccupant::Player(_) => None,
        }
    }
    /// Publish the rocket's position and motion to the store before a hook reads them.
    pub(in crate::game::server_side) fn sync_rocket_pose(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        pos: Vec3,
        vel: Vec3,
    ) {
        let mut edit = self.edit_server(lp);
        let _ = edit.set_position(ServerOccupant::Entity(key), pos);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(vel);
        }
    }
    /// Takes the rocket out of the level.
    pub(in crate::game::server_side) fn discard_rocket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(base) = lp.common.lv.store.base(key) else {
            return;
        };
        let _id = base.id.wire() as u32;
        let mut edit = self.edit_server(lp);
        edit.remove(key, RemovalReason::Discarded);
        drop(edit);
        lp.common.lv.bodies.rockets.remove(key);
        crate::game::record_departure!(
            lp.common.lv.dim(),
            _id,
            "minecraft:firework_rocket",
            Some("discarded")
        );
    }
    pub(in crate::game::server_side) fn advance_rocket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        (id, r): (u32, &mut Rocket),
        (pos, vel): (&mut Vec3, &mut Vec3),
    ) -> ProjectileHit {
        // Entity.commonTick's setOldPosAndRot: where updateRotation eases from.
        r.previous = *pos;
        r.previous_rotation = r.rotation;
        // Projectile.tick: the first tick posts the shot, with its owner.
        if !r.has_been_shot {
            let at = [pos.x, pos.y, pos.z];
            self.projectile_shoot_event(lp, r.owner, r.guest, at);
            r.has_been_shot = true;
        }
        // Projectile.tick: whether it has left its owner's vehicle tree, before it moves.
        let owner = self.rocket_owner(r);
        if !r.left_owner {
            let reach = r
                .bounds_of(*pos)
                .expand_towards(*vel)
                .inflate(Vec3::new(1.0, 1.0, 1.0));
            r.left_owner = owner.is_none_or(|o| self.outside_owner_collision_range(lp, o, reach));
        }
        // Entity.baseTick fluid check: currents push, water resets fall and splashes, lava halves fall.
        let before = *vel;
        let (water_height, lava_height, _) = sunrise_sim::entities::update_entity_fluids(
            r.bounds_of(*pos),
            *pos,
            pos.y + f64::from(0.2125_f32),
            vel,
            &lp.common.lv.world,
            &self.common.res.motion().fluids,
            &self.common.loop_context,
        );
        let water = water_height > 0.0;
        let lava = lava_height > 0.0;
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            let flags = actor.flags_mut();
            flags.set(BaseFlags::IN_WATER, water);
            flags.set(BaseFlags::IN_LAVA, lava);
        }
        if water {
            r.fall_distance = 0.0;
            if !r.was_touching_water && !r.first_tick {
                self.rocket_splash(lp, key, r, *pos, before);
            }
        }
        // Entity.isInLava is false on the first tick (firstTick).
        if lava && !r.first_tick {
            r.fall_distance *= 0.5;
        }
        r.was_touching_water = water;
        r.first_tick = false;
        let hit;
        if r.attached
            && let Some(conn) = r.guest
        {
            // A guest's rocket follows them and sweeps their motion (`FireworkRocketEntity.tick`).
            let players = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            let guest = self
                .server
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest_read(conn, &players))
                .map(|g| {
                    let [x, y, z] = g.position();
                    (
                        Vec3::new(x, y, z),
                        g.body.body.motion().map_or(Vec3::ZERO, |m| m.velocity),
                    )
                });
            if let Some((p, v)) = guest {
                (*pos, *vel) = (p, v);
            }
            hit = self.rocket_struck(lp, r, *pos, *vel, owner);
        } else if r.attached {
            self.follow_own_player(lp, pos, vel);
            hit = self.rocket_struck(lp, r, *pos, *vel, owner);
        } else {
            // getHitResultOnMoveVector before the move.
            hit = self.rocket_struck(lp, r, *pos, r.next_motion(*vel), owner);
            let mut scene = SceneCollisions {
                world: &lp.common.lv.world,
                binding: self.common.collision,
                subject: None,
            };
            if let Some(flight) = r.free_flight(id, pos, vel, &mut scene, &self.common.loop_context)
            {
                self.rocket_moved(lp, (id, r), (pos, vel), flight, water);
            }
        }
        self.entity_powder_snow_particles(lp, r.previous, *pos, r.bounds_of(*pos), *vel, false);
        hit
    }
    /// A rocket's id, base and body for a launch from `own`: the UUID, the motion and the lifetime draw from it in that order.
    pub fn new_rocket(
        &mut self,
        at: Vec3,
        stack: &ItemStack,
        attached: bool,
        own: &mut sunrise_core::random::LegacyRandom,
    ) -> (EntityBase, Rocket) {
        let (flight, explosions) = fireworks_of(stack);
        let id = EntityId::new(self.take_entity_id()).expect("take_entity_id mints non-zero ids");
        let uuid = sunrise_sim::save::insecure_uuid(own);
        let (velocity, lifetime) = rocket_draws(own, flight);
        let mut base = EntityBase::new(
            id,
            mod_api::__private::entity_types::FIREWORK_ROCKET,
            uuid,
            at,
            DEFAULT_MAX_AIR,
        );
        base.velocity = velocity;
        let rocket = Rocket {
            size_answer: None,
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            previous_rotation: [0.0, 0.0],
            previous: at,
            life: 0,
            lifetime,
            explosions: explosions.into(),
            attached,
            guest: None,
            owner: None,
            owner_ref: None,
            left_owner: false,
            last_deflected_by: None,
            attached_to: None,
            angled: false,
            item: Arc::new(stack.clone()),
            ground: Default::default(),
            has_been_shot: false,
            silent: false,
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            was_touching_water: false,
            first_tick: true,
        };
        (base, rocket)
    }
    /// Admits a launched rocket to the level with the random its constructor and shot drew from.
    pub(in crate::game) fn spawn_rocket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        base: EntityBase,
        rocket: Rocket,
        random: sunrise_core::random::LegacyRandom,
    ) -> Option<EntityKey> {
        let bounds = rocket.bounds_of(base.position());
        let body = FamilyBody::for_kind(base.kind);
        let cold = ColdBase::with_random(EntityRandom::own(random));
        let key = crate::game::server_side::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            bounds,
            body,
            &[],
            true,
            |bodies, key| {
                bodies.rockets.insert(key, rocket);
            },
        )?;
        self.sync_rocket_slots(lp, key);
        Some(key)
    }
    /// Writes the rocket `key`'s item (through the paired identity assignment), shot-at-angle and silent slots from its row.
    pub(in crate::game) fn sync_rocket_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(r) = lp.common.lv.bodies.rockets.get(key) else {
            return;
        };
        let (angled, silent) = (r.angled, r.silent);
        let assign = self.display_item_assign(&Some((*r.item).clone()));
        let at = ServerOccupant::Entity(key);
        self.edit_server_with_bodies(lp, |edit, _| {
            if let Some(mut synced) = edit.synced(at)
                && let Some(mut view) = synced.view::<FireworkRocketEntityC>()
            {
                let _ = view.assign(FireworkRocketEntityC::DATA_ID_FIREWORKS_ITEM, assign);
                let _ = view.set(FireworkRocketEntityC::DATA_SHOT_AT_ANGLE, angled);
                let _ = view.set(EntityC::DATA_SILENT, silent);
            }
        });
    }
    /// Writes `FireworkRocketEntity.DATA_ATTACHED_TO_TARGET`: the entity id the rocket boosts, or none.
    pub(in crate::game) fn sync_rocket_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        target: Option<u32>,
    ) {
        let at = ServerOccupant::Entity(key);
        self.edit_server_with_bodies(lp, |edit, _| {
            if let Some(mut synced) = edit.synced(at)
                && let Some(mut view) = synced.view::<FireworkRocketEntityC>()
            {
                let _ = view.set(FireworkRocketEntityC::DATA_ATTACHED_TO_TARGET, target);
            }
        });
    }
    /// `FireworkRocketItem.use` while gliding: drop the player's leads, then a
    /// rocket attached to the player.
    pub fn boost_firework(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) -> bool {
        if &*stack.item != "minecraft:firework_rocket"
            || !lp.common.pl.player.as_ref().is_some_and(|p| p.fall_flying)
        {
            return false;
        }
        // Server path of `use`: `dropAllLeashConnections(null)`, and when that
        // drops anything `playSound(null, player, LEAD_BREAK, NEUTRAL, 1, 1)`.
        // The entity overload follows the player and excludes nobody, including
        // the guest whose action is running while its hub is swapped out.
        if self.drop_all_leash_connections(lp) {
            self.play_player_bound_sound(lp, "minecraft:item.lead.break", 6, 1.0, 1.0, false);
        }
        let at = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or(Vec3::ZERO, |p| p.position);
        let mut own = random_source::entity();
        let (base, mut rocket) = self.new_rocket(at, stack, true, &mut own);
        rocket.owner = Some(Who::Player);
        rocket.guest = self.server.players.actor_conn();
        if let Some(key) = self.spawn_rocket(lp, base, rocket, own) {
            let target = self.own_entity_id(lp) as u32;
            self.sync_rocket_target(lp, key, Some(target));
            self.lan_add_joined(lp, key);
        }
        if !lp.common.pl.creative {
            self.consume_held(lp);
        }
        self.award_stat(lp, "used", "minecraft:firework_rocket", 1);
        self.swing_arm(lp);
        if let (Some(player), Some(name)) = (
            self.server.players.actor_uuid(),
            self.server.players.actor_name().map(str::to_owned),
        ) {
            self.native_player_elytra_boost(lp, player, &name);
        }
        true
    }
    /// `FireworkRocketEntity.explode` and `dealExplosionDamage` for rocket `id` at `pos`.
    pub fn explode_rocket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        (id, pos): (u32, Vec3),
        r: &Rocket,
    ) {
        let at = [pos.x, pos.y, pos.z];
        // `FireworkRocketEntity.explode` broadcasts before the discard, so the event rides the stream ahead of its Unpair.
        self.route_tracked_entity_event(lp, id as i32, FIREWORK_EXPLODE_EVENT);
        // `this.gameEvent(GameEvent.EXPLODE, this.getOwner())`, before the blast.
        self.rocket_explode_event(lp, r.owner, r.guest, at);
        if !r.explosions.is_empty() {
            let damage = 5.0 + r.explosions.len() as f32 * 2.0;
            let from = pos;
            // `attachedToEntity` takes the full damage first, before the AABB LivingEntity sweep.
            let boosted = r.guest.filter(|_| r.attached);
            if r.attached && boosted.is_none() {
                self.rocket_hurt_player(lp, from, damage);
            }
            if let Some(conn) = boosted {
                self.as_player(lp, conn, |g, lp| g.rocket_hurt_player(lp, from, damage));
            }
            let reach = r.bounds_of(pos).inflate(Vec3::new(5.0, 5.0, 5.0));
            enum SplashTarget {
                Host,
                Guest(u32),
                Mob(EntityKey, u32),
                Dragon,
                Stand(EntityKey, u32),
            }
            let mut candidates: Vec<(sunrise_sim::projectiles::TargetOrder, SplashTarget)> =
                Vec::new();
            if !(r.attached && boosted.is_none())
                && !self.common.spectator(&lp.common)
                && let Some(p) = self.player_view(lp)
                && p.bounds.intersects(reach)
            {
                let pos = lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .map_or(Vec3::ZERO, |pl| pl.position);
                candidates.push((
                    sunrise_sim::projectiles::TargetOrder::entity(pos, 0),
                    SplashTarget::Host,
                ));
            }
            if let Some(host) = self.server.lan.as_ref() {
                let players = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                for g in host
                    .hub
                    .guests
                    .iter()
                    .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &players))
                {
                    if host.hub.here(lp.lv.hub_level(), &g)
                        && !g.spectator()
                        && Some(g.conn) != boosted
                        && g.bounds().intersects(reach)
                    {
                        let [x, y, z] = g.position();
                        let pos = Vec3::new(x, y, z);
                        candidates.push((
                            sunrise_sim::projectiles::TargetOrder::entity(pos, g.entity_id as u64),
                            SplashTarget::Guest(g.conn),
                        ));
                    }
                }
            }
            let store = &lp.common.lv.store;
            for (key, _) in lp.common.lv.bodies.mobs.iter() {
                if let (Some(b), Some(bounds)) = (store.base(key), store.bounds(key))
                    && !b.is_removed()
                    && bounds.intersects(reach)
                {
                    candidates.push((
                        sunrise_sim::projectiles::TargetOrder::entity(
                            b.position(),
                            u64::from(b.id.get()),
                        ),
                        SplashTarget::Mob(key, b.id.get()),
                    ));
                }
            }
            if let Some((dk, d)) = lp.common.lv.bodies.dragons.iter().find(|(_, d)| d.alive())
                && d.body_bounds().intersects(reach)
                && let Some(b) = store.base(dk)
            {
                candidates.push((
                    sunrise_sim::projectiles::TargetOrder::entity(
                        b.position(),
                        u64::from(b.id.get()),
                    ),
                    SplashTarget::Dragon,
                ));
            }
            for (key, _) in lp.common.lv.bodies.armor_stands.iter() {
                if let (Some(b), Some(bounds)) = (store.base(key), store.bounds(key))
                    && bounds.intersects(reach)
                {
                    candidates.push((
                        sunrise_sim::projectiles::TargetOrder::entity(
                            b.position(),
                            u64::from(b.id.get()),
                        ),
                        SplashTarget::Stand(key, b.id.get()),
                    ));
                }
            }
            candidates.sort_by_key(|(order, _)| *order);
            let owner = r.owner;
            let by = (owner == Some(Who::Player)).then(|| {
                r.guest
                    .map_or_else(|| self.acting_player(lp), FightWho::Guest)
            });
            let causing = match owner {
                Some(Who::Player) => Some(r.guest.map_or(
                    super::commands::Target::Player,
                    super::commands::Target::Guest,
                )),
                Some(Who::Mob(id)) => Some(super::commands::Target::Mob(id)),
                None => None,
            };
            for (_, target) in candidates {
                match target {
                    SplashTarget::Host => self.rocket_blast_player(lp, from, damage),
                    SplashTarget::Guest(conn) => {
                        self.as_player(lp, conn, |g, lp| g.rocket_blast_player(lp, from, damage));
                    }
                    SplashTarget::Mob(key, mob_id) => {
                        let hit = {
                            let mob_at = crate::game::server_side::ServerAtRef {
                                g: &*self,
                                lp: &*lp,
                            };
                            let world = mob_at.mob_world_base(&[]);
                            let store = &lp.common.lv.store;
                            lp.common
                                .lv
                                .bodies
                                .mobs
                                .get(key)
                                .zip(store.base(key).filter(|b| !b.is_removed()))
                                .and_then(|(m, b)| {
                                    let at = b.position();
                                    let d2 = (at.x - from.x).powi(2)
                                        + (at.y - from.y).powi(2)
                                        + (at.z - from.z).powi(2);
                                    let sees = d2 <= 25.0
                                        && (0..2).any(|step| {
                                            let to = Vec3::new(
                                                at.x,
                                                at.y + f64::from(m.height())
                                                    * 0.5
                                                    * f64::from(step),
                                                at.z,
                                            );
                                            world.clear_between(from, to, false)
                                        });
                                    sees.then(|| (mob_id, blast_damage(damage, from, at)))
                                })
                        };
                        if let Some(hit) = hit {
                            let hits = [hit];
                            if let Some(conn) = r.guest.filter(|_| owner.is_some()) {
                                let ran = self
                                    .as_player(lp, conn, |g, lp| {
                                        g.rocket_hurt_mobs(lp, &hits, id, owner, at)
                                    })
                                    .is_some();
                                if ran
                                    && let Some(selected) = self
                                        .server
                                        .lan
                                        .as_ref()
                                        .filter(|host| {
                                            host.hub
                                                .guest(conn)
                                                .is_some_and(|guest| guest.participates_online())
                                        })
                                        .and_then(|host| host.hub.conn_incarnation(conn))
                                    && let Some(hit_key) = Self::live_key(lp, hit.0)
                                {
                                    self.edit_living(lp, hit_key, |c| c.selected = Some(selected));
                                }
                                if !ran {
                                    self.rocket_hurt_mobs(lp, &hits, id, owner, at);
                                }
                            } else {
                                self.rocket_hurt_mobs(lp, &hits, id, owner, at);
                            }
                        }
                    }
                    SplashTarget::Dragon => {
                        self.rocket_blast_dragon(lp, from, damage, reach, by, id, owner);
                    }
                    SplashTarget::Stand(key, stand_id) => {
                        let sees = {
                            let mob_at = crate::game::server_side::ServerAtRef {
                                g: &*self,
                                lp: &*lp,
                            };
                            let world = mob_at.mob_world_base(&[]);
                            let store = &lp.common.lv.store;
                            store
                                .base(key)
                                .zip(store.bounds(key))
                                .is_some_and(|(b, bounds)| {
                                    let at = b.position();
                                    let d2 = (at.x - from.x).powi(2)
                                        + (at.y - from.y).powi(2)
                                        + (at.z - from.z).powi(2);
                                    if d2 > 25.0 {
                                        return false;
                                    }
                                    let height = bounds.max_position().y - bounds.min_position().y;
                                    (0..2).any(|step| {
                                        let to = Vec3::new(
                                            at.x,
                                            at.y + height * 0.5 * f64::from(step),
                                            at.z,
                                        );
                                        world.clear_between(from, to, false)
                                    })
                                })
                        };
                        if sees {
                            self.hurt_armor_stand(
                                lp,
                                stand_id,
                                "minecraft:fireworks",
                                causing,
                                id,
                                Some(at),
                            );
                        }
                    }
                }
            }
        }
        self.native_firework_explode(lp, id, at, r.explosions.len());
    }
    /// A rocket shot at an angle (`DATA_SHOT_AT_ANGLE`): out of a dispenser
    /// (`FireworkRocketItem.asProjectile`) or a crossbow.
    ///
    /// `shoot` gives the shot's velocity from the rocket's own random, after the
    /// constructor's draws (`asProjectile`, then `spawnProjectileUsingShoot`).
    pub(in crate::game::server_side) fn launch_angled_rocket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
        stack: &ItemStack,
        owner: Option<Who>,
        shoot: impl FnOnce(&mut sunrise_core::random::LegacyRandom) -> Vec3,
    ) {
        if let Some(key) = self.store_angled_rocket(lp, at, stack, owner, shoot) {
            self.lan_add_joined(lp, key);
        }
    }
    /// [`Self::launch_angled_rocket`] up to the rocket being in the store: its join is left to the
    /// caller, who may admit it at once (`add_fresh`) and learn of a join listener's veto.
    pub(in crate::game) fn store_angled_rocket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
        stack: &ItemStack,
        owner: Option<Who>,
        shoot: impl FnOnce(&mut sunrise_core::random::LegacyRandom) -> Vec3,
    ) -> Option<sunrise_sim::store::key::EntityKey> {
        let mut own = random_source::entity();
        let (mut base, mut rocket) = self.new_rocket(at, stack, false, &mut own);
        base.velocity = shoot(&mut own);
        rocket.turn_to_shot(base.velocity);
        rocket.angled = true;
        rocket.owner = owner;
        rocket.guest = self
            .server
            .players
            .actor_conn()
            .filter(|_| owner == Some(Who::Player));
        self.spawn_rocket(lp, base, rocket, own)
    }
    /// `FireworkRocketItem.useOn`: launch from the clicked point.
    pub fn launch_firework(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hit: &Hit,
        stack: &ItemStack,
    ) -> bool {
        if &*stack.item != "minecraft:firework_rocket"
            || use_on_passes(lp.common.pl.player.as_ref().is_some_and(|p| p.fall_flying))
        {
            return false;
        }
        let at = Vec3::new(
            hit.point[0] + f64::from(hit.face[0]) * 0.15,
            hit.point[1] + f64::from(hit.face[1]) * 0.15,
            hit.point[2] + f64::from(hit.face[2]) * 0.15,
        );
        let mut own = random_source::entity();
        let (base, mut rocket) = self.new_rocket(at, stack, false, &mut own);
        rocket.owner = Some(Who::Player);
        rocket.guest = self.server.players.actor_conn();
        if let Some(key) = self.spawn_rocket(lp, base, rocket, own) {
            self.lan_add_joined(lp, key);
        }
        if !lp.common.pl.creative {
            self.consume_held(lp);
        }
        // `ItemStack.useOn` awards ITEM_USED for `FireworkRocketItem.useOn`'s SUCCESS.
        self.award_stat(lp, "used", "minecraft:firework_rocket", 1);
        self.swing_arm(lp);
        true
    }
    /// `FireworkRocketEntity.dealExplosionDamage` on a player that is not the rocket's
    /// `attachedToEntity`: within 5 blocks, when the rocket sees its feet or
    /// its middle (`ClipContext.Block.COLLIDER`, no fluids).
    pub(in crate::game::server_side) fn rocket_blast_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        from: Vec3,
        damage: f32,
    ) {
        // The splash query uses EntitySelector.NO_SPECTATORS. The attached
        // target is hurt directly, without that query's exclusion.
        if self.common.spectator(&lp.common) {
            return;
        }
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        let feet = p.position;
        let d2 = (feet.x - from.x).powi(2) + (feet.y - from.y).powi(2) + (feet.z - from.z).powi(2);
        if d2 > 25.0 {
            return;
        }
        let height = f64::from(p.dimensions.height);
        let sees = {
            let mob_at = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            let world = mob_at.mob_world_base(&[]);
            (0..2).any(|step| {
                let to = Vec3::new(feet.x, feet.y + height * 0.5 * f64::from(step), feet.z);
                world.clear_between(from, to, false)
            })
        };
        if sees {
            self.rocket_hurt_player(lp, from, blast_damage(damage, from, feet));
        }
    }
    /// `FireworkRocketEntity.explode`'s game event: EXPLODE at the rocket, from
    /// its owner (`Projectile.getOwner`), a guest's rocket as theirs.
    pub(in crate::game::server_side) fn rocket_explode_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut owner: Option<Who>,
        guest: Option<u32>,
        at: [f64; 3],
    ) {
        if let Some(conn) = guest.filter(|conn| self.server.players.actor_conn() != Some(*conn)) {
            let posted = self
                .as_player(lp, conn, |g, lp| {
                    let ctx = g.who_context(lp, owner, None);
                    g.post_game_event(lp, "minecraft:explode", at, ctx);
                })
                .is_some();
            if posted {
                return;
            }
            // An owner who left cannot resolve to the host: no source entity.
            owner = None;
        }
        let ctx = self.who_context(lp, owner, None);
        self.post_game_event(lp, "minecraft:explode", at, ctx);
    }
    pub fn rocket_hurt_mobs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hits: &[(u32, f32)],
        rocket_id: u32,
        attacker: Option<Who>,
        at: [f64; 3],
    ) {
        let mut attack = self.attack_of_who(lp, attacker);
        attack.projectile = Some(rocket_id as i32);
        attack.enchantment_direct = Some(sunrise_sim::health::EnchantmentActor {
            id: rocket_id as i32,
            kind: "minecraft:firework_rocket".into(),
            motion: None,
        });
        attack.projectile_kind = sunrise_sim::health::DirectEntity::Projectile;
        attack.projectile_type = Some("minecraft:firework_rocket");
        for &(id, amount) in hits {
            let plan = self.prepare_knockback_credit(lp, id as i32, attacker, &attack);
            // The hit's causing entity, lent to its listeners beside the victim.
            let causing = self.causer_id(lp, attacker);
            let decision = crate::game::entity_server::causer_decision!(lp; self, causing);
            if let Some(key) = Self::live_key(lp, id)
                && let Some(before) =
                    sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                        .map(|r| r.synced.health())
            {
                let hit_dim = lp.common.lv.dim();
                let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
                let mut synced =
                    crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced(
                        &lp.common.lv.store,
                        key,
                    )
                    .expect("a hit mob has its synced slots");
                crate::game::entity_server::victim_and_causer!(lp; self, key, causing, decision => victim, lend);
                let mut base = lp
                    .common
                    .lv
                    .store
                    .base(key)
                    .copied()
                    .expect("a hit mob has its base");
                let hurt = victim.damage(
                    &mut base,
                    &mut synced,
                    crate::game::entity_server::damage_level_at!(hit_dim; lp; self, &attack, &mut credit, lend),
                    amount,
                    Damage::fireworks(attacker, at),
                );
                self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                let Some((key, hurt)) = self.complete_mob_hurt(lp, key, hurt) else {
                    continue;
                };
                // LivingEntity.actuallyHurt posts after health loss, before death settlement.
                if sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                    .is_some_and(|r| r.synced.health() < before)
                    && let Some(base) = lp.common.lv.store.base(key)
                {
                    let pos = base.position().components();
                    let ctx = self.who_context(lp, Some(Who::Mob(id)), None);
                    self.post_game_event(lp, "minecraft:entity_damage", pos, ctx);
                }
                // LivingEntity.hurtServer: a player's rocket makes them the last player to hurt it.
                if Self::live_key(lp, id) == Some(key) {
                    if hurt && attacker == Some(Who::Player) {
                        self.remember_mob_player_credit(lp, id);
                    }
                    self.finish_mob_damage_at(lp, key);
                }
            }
            self.settle_mob_hurt(lp, id);
        }
    }
    /// `hurtServer` with `damageSources().fireworks` from the rocket at
    /// `from`: the rocket is the direct entity, so the player is knocked away
    /// from it and the death message names it; creative and spectator
    /// players are immune.
    pub(in crate::game::server_side) fn rocket_hurt_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        from: Vec3,
        amount: f32,
    ) {
        // Ability, spectator and death refusals belong to hurtServer, after
        // its invulnerability observation (also for an attached target).
        // No mob ever owns a rocket.
        lp.pl.combat.0.projectile_owner = None;
        lp.pl.combat.0.rocket_hit = true;
        lp.pl.combat.0.projectile_direct =
            Some(Text::translate("entity.minecraft.firework_rocket", &[]));
        let at = [from.x, from.y, from.z];
        self.hurt_player_from(
            lp,
            amount,
            Some(at),
            "minecraft:fireworks",
            sunrise_gameplay_common::game::creatures::KnownCause::None,
            false,
        );
    }
    /// `Entity.move` after a free rocket's move (`from`, the move it asked
    /// for, the one it made): a move of a block or more casts for a reset
    /// block or water, `checkFallDamage` adds the drop outside water and on
    /// the ground posts HIT_GROUND after a fall and resets it; then
    /// `applyEffectsFromBlocks`: a cobweb or powder snow makes it stuck and
    /// resets the fall, as does a bubble column (whose push the rocket's
    /// `setDeltaMovement(movement2)` undoes).
    pub(in crate::game::server_side) fn rocket_moved(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        (id, r): (u32, &mut Rocket),
        (pos, vel): (&mut Vec3, &mut Vec3),
        (from, wanted, moved, restored): (Vec3, Vec3, Vec3, Vec3),
        water: bool,
    ) {
        let movement = r.flight_contact(
            id,
            *pos,
            self.common.body_motion(&lp.common, &game_side!(lp; self)),
            wanted,
            moved,
        );
        r.fall_distance = self
            .common
            .vehicle_fall_reset(&lp.common, r.fall_distance, from, moved);
        if !water && moved.y < 0.0 {
            r.fall_distance -= f64::from(moved.y as f32);
        }
        if r.ground.on_ground {
            if r.fall_distance > 0.0 {
                // Block.fallOn (farmland's random draw, honey's slide) is not
                // run for a rocket yet, nor for the other entities that are
                // not living.
                let p = *pos;
                let state = self.landing_state(lp, p, r.bounds_of(p));
                let at = [p.x, p.y, p.z];
                self.projectile_own_event(
                    lp,
                    "minecraft:hit_ground",
                    r.owner,
                    r.guest,
                    at,
                    Some(state),
                );
            }
            r.fall_distance = 0.0;
        }
        let entity = (id, "minecraft:firework_rocket");
        let response = self
            .common
            .body_motion(&lp.common, &game_side!(lp; self))
            .restitute(entity, movement, 0.0, 0.98_f32, *vel, r.fall_distance);
        *vel = self.finish_body_restitution(lp, entity, *pos, response);
        let side = game_side!(lp; self);
        let motion = self.common.body_motion(&lp.common, &side);
        motion.apply_block_speed(*pos, vel);
        let writes = self.body_step_on(lp, entity, (*pos, r.bounds_of(*pos)), &r.ground, vel);
        super::entity::apply_contact_writes(
            writes,
            vel,
            Some(&mut r.fall_distance),
            Some(&mut r.stuck),
            None,
        );
        let side = game_side!(lp; self);
        let motion = self.common.body_motion(&lp.common, &side);
        let tops = r.apply_block_effects(motion, (from, *pos), (wanted, moved), vel);
        for top in tops {
            self.bubble_column_particles(lp, top);
        }
        // FireworkRocketEntity.tick restores the pre-move delta after block effects.
        *vel = restored;
    }
    /// The rocket's owner in projectile queries: a guest by their entity id.
    pub(in crate::game::server_side) fn rocket_owner(&self, r: &Rocket) -> Option<Who> {
        self.shooter_who(r.owner, r.guest)
    }
    /// `ProjectileUtil.getHitResultOnMoveVector`: the nearest target on the
    /// move, short of the block it clips (`ClipContext.Block.COLLIDER`), each
    /// box grown by `computeMargin` (`tickCount` is the rocket's life plus
    /// one); else that block.
    pub(in crate::game::server_side) fn rocket_struck(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        r: &Rocket,
        from: Vec3,
        motion: Vec3,
        owner: Option<Who>,
    ) -> ProjectileHit {
        use sunrise_sim::projectiles::{NearestHit, compute_margin};
        let to = from.add_vector(motion);
        let query = sunrise_gameplay_common::game::creatures::TargetQuery {
            include_guests: true,
            ..Default::default()
        };
        let view = crate::game::server_side::ServerAtRef { g: self, lp: &*lp };
        let live = view.live_proj_world(query, &[]);
        let block = live.clip(from, to);
        let entity_end = block.map_or(to, |(at, ..)| at);
        let search_area = r
            .bounds_of(from)
            .expand_towards(motion)
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        let margin = compute_margin(r.life + 1);
        let mut best = NearestHit::new();
        self.visit_projectile_targets(lp, query, &[], |c| {
            if !r.left_owner
                && let Some(o) = owner
                && self.in_same_vehicle_tree(lp, o, c.who)
            {
                return;
            }
            best.consider(c, search_area, from, entity_end, margin);
        });
        best.finish()
            .map(|(who, at)| ProjectileHit::Entity { who, at })
            .or(block.map(|(at, pos, face)| ProjectileHit::Block { pos, face, at }))
            .unwrap_or(ProjectileHit::None)
    }
    /// `Projectile.getOwner` as a target's `Who`: a guest's `Who::Player`
    /// (kept with the connection that shot it) is their entity, not the host.
    pub(in crate::game) fn shooter_who(
        &self,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> Option<Who> {
        let owner = owner?;
        let Some(conn) = guest.filter(|_| owner == Who::Player) else {
            return Some(owner);
        };
        let host = self.server.lan.as_ref()?;
        let g = host.hub.guests.iter().find(|g| g.conn == conn)?;
        Some(Who::Mob(g.entity_id as u32))
    }
    /// Water splash effect for a rocket entering water after its first tick.
    fn rocket_splash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        r: &Rocket,
        pos: Vec3,
        velocity: Vec3,
    ) {
        let mut random = lp
            .common
            .lv
            .store
            .random_mut(key)
            .cloned()
            .unwrap_or_else(random_source::fresh_entity_random);
        let mut emit = |splash| self.server_apply_item_splash(splash);
        sunrise_sim::entities::water_splash_effect(pos, velocity, 0.25, &mut random, &mut emit);
        if let Some(slot) = lp.common.lv.store.random_mut(key) {
            *slot = random;
        }
        self.projectile_own_event(
            lp,
            "minecraft:splash",
            r.owner,
            r.guest,
            [pos.x, pos.y, pos.z],
            None,
        );
    }
    /// Refuse a removed target before putting its body back into the column.
    pub(in crate::game::server_side) fn store_rocket_back(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
        rocket: Rocket,
        (pos, vel): (Vec3, Vec3),
    ) -> bool {
        if lp
            .common
            .lv
            .persist
            .contains_removal(&super::commands::Target::Rocket(id))
            || lp
                .common
                .lv
                .store
                .base(key)
                .is_none_or(|base| base.is_removed())
        {
            return false;
        }
        let on_ground = rocket.ground.on_ground;
        let fall_distance = rocket.fall_distance;
        lp.common.lv.bodies.rockets.insert(key, rocket);
        self.sync_rocket_pose(lp, key, pos, vel);
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_on_ground(on_ground);
            actor.set_fall_distance(fall_distance);
        }
        true
    }
    /// `FireworkRocketEntity.tick` after `baseTick`: one turn of the rocket `key`, ended by an explosion or a removal.
    pub fn tick_rocket_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let Some(base) = lp.common.lv.store.base(key) else {
            return Ok(());
        };
        let (id, mut pos, mut vel) = (base.id.get(), base.position(), base.velocity);
        let Some(mut r) = lp.common.lv.bodies.rockets.remove(key) else {
            return Ok(());
        };
        crate::game::record_turn!(lp.common.lv.dim(), id, "minecraft:firework_rocket", None);
        let hit = self.advance_rocket(lp, key, (id, &mut r), (&mut pos, &mut vel));
        let deflected = matches!(hit, ProjectileHit::Entity { who: Who::Mob(mob), .. }
            if Self::live_key(lp, mob)
                .and_then(|k| sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, k))
                .is_some_and(|r| r.synced.alive() && r.mob.species() == Species::Breeze));
        let canceled =
            if !deflected && !matches!(hit, ProjectileHit::None) && self.native_hears_impacts() {
                let Some((rocket, canceled)) =
                    self.rocket_impact(lp, key, r, (&mut pos, &mut vel), hit)
                else {
                    return Ok(());
                };
                r = rocket;
                canceled
            } else {
                false
            };
        let explodes_on_hit = !canceled
            && !deflected
            && match hit {
                ProjectileHit::Entity { .. } => true,
                ProjectileHit::Block { .. } => !r.explosions.is_empty(),
                ProjectileHit::None => false,
            };
        let terminal = explodes_on_hit || r.life + 1 > r.lifetime;
        let _save_lease =
            terminal.then(sunrise_gameplay_common::game::transactions::SaveGateLease::enter);
        self.sync_rocket_pose(lp, key, pos, vel);
        if !canceled {
            if let ProjectileHit::Entity {
                who: Who::Mob(mob),
                at,
            } = hit
                && deflected
            {
                if r.last_deflected_by != Some(mob) {
                    let jitter = lp
                        .common
                        .lv
                        .store
                        .random_mut(key)
                        .expect("a live rocket has its random")
                        .next_float();
                    let rot = 170.0 + jitter * 20.0;
                    r.rotation[0] += rot;
                    r.previous_rotation[0] += rot;
                    vel = vel.scale(-0.5);
                    r.last_deflected_by = Some(mob);
                    let sound = super::level_sounds_common::LevelSound::new(
                        "minecraft:entity.breeze.deflect",
                        [at.x, at.y, at.z],
                        1.0,
                        1.0,
                    )
                    .in_source(mod_api::SoundSource::Hostile);
                    self.play_bound_sound(sound, mob, None);
                }
            } else {
                match hit {
                    ProjectileHit::Entity { who, at } => {
                        if let Who::Mob(mob) = who {
                            let owner_uuid = r
                                .owner_ref
                                .map(|o| sunrise_sim::store::base::u128_to_uuid(o.uuid()));
                            self.redirect_projectile(lp, mob, r.owner, owner_uuid, r.guest, None);
                        }
                        self.explode_rocket(lp, (id, pos), &r);
                        self.projectile_landed_event(lp, id, r.owner, [at.x, at.y, at.z]);
                    }
                    ProjectileHit::Block {
                        pos: block,
                        face,
                        at,
                    } => {
                        if face != [0; 3] {
                            let hitter =
                                sunrise_gameplay_common::game::creatures::ProjectileHitter {
                                    owner: r.owner,
                                    guest: r.guest,
                                    arrow: false,
                                    kind: "minecraft:firework_rocket",
                                    position: pos,
                                };
                            let _ = self.projectile_block_impact(lp, &hitter, block, at, face);
                            self.target_block_hit(lp, &hitter, block, at, face);
                        }
                        if !r.explosions.is_empty() {
                            self.explode_rocket(lp, (id, pos), &r);
                        }
                        self.projectile_block_landed_event(lp, id, r.owner, block);
                    }
                    ProjectileHit::None => {}
                }
            }
        }
        // FireworkRocketEntity.tick runs updateRotation, launch sound, life++ even after impact.
        r.update_rotation(vel);
        if r.life == 0 && !r.silent {
            self.server_play_sound(
                "minecraft:entity.firework_rocket.launch",
                [pos.x, pos.y, pos.z],
                3.0,
                1.0,
            );
        }
        r.life += 1;
        if terminal {
            if !explodes_on_hit {
                self.explode_rocket(lp, (id, pos), &r);
            }
            self.discard_rocket(lp, key);
            return Ok(());
        }
        if lp
            .common
            .lv
            .store
            .base(key)
            .is_some_and(|base| !base.is_removed())
        {
            let rotation = r.rotation;
            let on_ground = r.ground.on_ground;
            let fall_distance = r.fall_distance;
            lp.common.lv.bodies.rockets.insert(key, r);
            self.sync_rocket_pose(lp, key, pos, vel);
            let mut edit = self.edit_server(lp);
            if let Some((mut actor, _)) = edit.turn_view(key) {
                actor.set_rotation(rotation[0], rotation[1]);
                actor.set_on_ground(on_ground);
                actor.set_fall_distance(fall_distance);
            }
        }
        Ok(())
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::entity_common::EntityCommonGameExt1 as _;

use sunrise_gameplay_common::game::fireworks::FireworksGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
