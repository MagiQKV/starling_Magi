//! Primed TNT, falling blocks, projectiles, tridents, firework rockets and
//! end crystals on a server's client (`ClientPacketListener.handleAddEntity`
//! and `handleSetEntityData`): the server simulates them, the client draws
//! them where it says and interpolates their moves.
use super::{
    FallingBlock,
    fireworks::{Rocket, fireworks_of},
};
use sunrise_client_render::particles::ParticleLevel;
use sunrise_core::{geometry::Vec3, position::BlockPos, random::RandomSource};
use sunrise_gameplay_common::game::native_ticks::{TickRound, places_of, slot_place};
use sunrise_items::items::ItemStack;
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_protocol::entity_data::Value;
use sunrise_sim::join_seq::{JoinList, RestoreOrder};
use sunrise_sim::projectiles::{Projectile, ProjectileKind};
use sunrise_world::registry::BlockStateId;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static HANDBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[allow(unused_imports)]
pub(in crate::game) use sunrise_client_gameplay::remote::projectiles::{
    RemoteCloud, TRIDENT, cloud_client_tick, default_cloud_particle, projectile_kind,
    remote_projectile_item, remote_projectile_power, remote_projectile_step,
    shulker_bullet_trail_at,
};
#[allow(unused_imports)]
#[cfg(test)]
pub(in crate::game) use sunrise_client_gameplay::remote::projectiles::{
    remote_bullet_tick, remote_projectile_tick,
};

/// Maps a validated `PrimedTnt.DATA_BLOCK_STATE_ID` value to `PrimedTnt.block_state`,
/// storing `None` for the default `minecraft:tnt` state.
#[cfg(feature = "client")]
fn tnt_block_state(
    state: BlockStateId,
    registry: &sunrise_world::registry::BlockRegistry,
) -> Option<BlockStateId> {
    (Some(state) != registry.default_state("minecraft:tnt")).then_some(state)
}

/// `AbstractHurtingProjectile.getTrailParticle`: smoke for every one of them
/// but the wind charges (no trail) and the dragon's fireball (its own).
pub(in crate::game) fn has_smoke_trail(kind: &ProjectileKind) -> bool {
    matches!(
        kind,
        ProjectileKind::SmallFireball
            | ProjectileKind::LargeFireball { .. }
            | ProjectileKind::WitherSkull { .. }
    )
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `Arrow.handleEntityEvent(0)`: a tipped arrow stuck for 600 ticks bursts
    /// into twenty particles in its colour. The server turns it into a plain
    /// arrow and does not send the colour again, so it stops here.
    pub(in crate::game::client_side) fn remote_arrow_puff(&mut self, id: u32) {
        let Some(i) = self
            .common
            .entities
            .projectiles
            .iter()
            .position(|p| p.core.id == id)
        else {
            return;
        };
        let Some((at, color)) = self.common.entities.projectiles.update(i, |p| {
            let a = p.arrow.as_mut()?;
            Some((p.core.position, std::mem::replace(&mut a.effect_color, -1)))
        }) else {
            return;
        };
        self.arrow_makeparticle(at, color, 20);
    }

    /// `handleAddEntity` for these types; false when `kind` isn't one.
    pub fn spawn_remote_projectile(
        &mut self,
        kind: &str,
        packet: &sunrise_protocol::packets::play::AddEntity,
        rotation: (f32, f32),
    ) -> bool {
        let id = packet.id;
        self.remove_remote_projectile(id as u32);
        self.spawn_remote_projectile_inner(kind, packet, rotation)
    }

    /// Whether the client tracks `id` already: asked by `AddEntity` before it tracks the new one.
    pub(in crate::game::client_side) fn tracks_remote_entity(&self, id: i32) -> bool {
        self.client
            .remote
            .as_ref()
            .is_some_and(|r| r.tracked_entity(id).is_some())
    }

    /// `AddEntity`'s `spawn_remote_projectile`. Only an id the client already tracked (`replace`)
    /// can still be in `falling` or `tnts`, so a new id skips those passes; the crystals and the
    /// small lists are filtered every time, since the client adds to some of those itself.
    pub(in crate::game::client_side) fn spawn_added_projectile(
        &mut self,
        p: &sunrise_protocol::packets::play::AddEntity,
        kind: &str,
        rotation: (f32, f32),
        replace: bool,
    ) {
        if replace {
            self.spawn_remote_projectile(kind, p, rotation);
        } else {
            self.common
                .entities
                .crystals
                .retain(|c| c.id != p.id as u32);
            self.remove_remote_small_projectiles(p.id as u32);
            self.spawn_remote_projectile_inner(kind, p, rotation);
        }
    }

    /// `handleSetEntityData` for these types: what changes how they look.
    pub fn remote_projectile_data(&mut self, id: i32, values: &[(u8, i32, Value)]) {
        let id = id as u32;
        self.remote_hook_data(id, values);
        if let Some(at) = self
            .client
            .remote_clouds
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.at)
        {
            // AreaEffectCloud.DATA_RADIUS, DATA_WAITING and DATA_PARTICLE.
            for (index, _, value) in values {
                let particle = match (index, value) {
                    (10, Value::Particle(p)) => self.received_particle(p, at),
                    _ => None,
                };
                let Some(c) = self.client.remote_clouds.iter_mut().find(|c| c.id == id) else {
                    return;
                };
                match (index, value) {
                    (8, Value::Float(r)) => c.radius = *r,
                    (9, Value::Bool(w)) => c.waiting = *w,
                    (10, Value::Particle(_)) => {
                        if let Some(particle) = particle {
                            c.particle = particle;
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
        if self.common.entities.rockets.iter().any(|r| r.core.id == id) {
            for (index, _, value) in values {
                match (index, value) {
                    // Entity.DATA_SILENT: suppresses client burst blast and twinkle sounds.
                    (4, Value::Bool(silent)) => {
                        if let Some(r) = self
                            .common
                            .entities
                            .rockets
                            .iter_mut()
                            .find(|r| r.core.id == id)
                        {
                            r.silent = *silent;
                        }
                    }
                    // FireworkRocketEntity.DATA_ID_FIREWORKS_ITEM: its
                    // explosions for `createFireworks`.
                    (8, Value::Item(stack)) => {
                        if let Some(stack) = self.to_stack(stack)
                            && let Some(r) = self
                                .common
                                .entities
                                .rockets
                                .iter_mut()
                                .find(|r| r.core.id == id)
                        {
                            let (_, explosions) = fireworks_of(&stack);
                            r.explosions = explosions.into();
                            r.item = stack.into();
                        }
                    }
                    // DATA_ATTACHED_TO_TARGET (OptionalInt: the id plus 1).
                    (9, Value::Id(v)) => {
                        let v = (*v != 0).then(|| v.wrapping_sub(1) as u32);
                        if let Some(r) = self
                            .common
                            .entities
                            .rockets
                            .iter_mut()
                            .find(|r| r.core.id == id)
                        {
                            r.attached_to = v;
                        }
                    }
                    // DATA_SHOT_AT_ANGLE.
                    (10, Value::Bool(a)) => {
                        if let Some(r) = self
                            .common
                            .entities
                            .rockets
                            .iter_mut()
                            .find(|r| r.core.id == id)
                        {
                            r.angled = *a;
                        }
                    }
                    _ => {}
                }
            }
        }
        if self.common.potions.has_thrown(id) {
            // ThrowableItemProjectile.DATA_ITEM_STACK: the potion it is.
            for (index, _, value) in values {
                if let (8, Value::Item(stack)) = (index, value)
                    && let Some(stack) = self.to_stack(stack)
                {
                    crate::game::client_side::potions::remote_thrown_item(
                        &mut self.common.potions,
                        id,
                        stack,
                    );
                }
            }
            return;
        }
        // Fireball.DATA_ITEM_STACK: the item a fireball is drawn as.
        if let Some(stack) = values
            .iter()
            .find_map(|(index, _, value)| match (index, value) {
                (8, Value::Item(stack)) => Some(stack),
                _ => None,
            })
            && let Some(stack) = self.to_stack(stack)
        {
            remote_projectile_item(&mut self.common.entities.projectiles, id, stack);
        }
        for (index, _, value) in values {
            if let Some(t) = self
                .common
                .entities
                .tnts
                .iter_mut()
                .find(|t| t.core.id == id)
            {
                // PrimedTnt.DATA_FUSE_ID and DATA_BLOCK_STATE_ID.
                match (index, value) {
                    (5, Value::Bool(no_gravity)) => t.no_gravity = *no_gravity,
                    (8, Value::Int(fuse)) => t.fuse = *fuse,
                    (9, Value::Id(raw)) => {
                        t.block_state = tnt_block_state(
                            BlockStateId(*raw as u32),
                            self.common.pack.assets.registry,
                        );
                    }
                    _ => {}
                }
            } else if let Some(i) = self
                .common
                .entities
                .falling
                .iter()
                .position(|f| f.core.id == id)
            {
                // FallingBlockEntity.DATA_START_POS (the model's seed).
                match (index, value) {
                    (5, Value::Bool(no_gravity)) => self.common.entities.falling.update(i, |f| {
                        f.no_gravity = *no_gravity;
                    }),
                    (8, Value::Pos(p)) => self.common.entities.falling.update(i, |f| {
                        f.start_pos = BlockPos::new(p[0], p[1], p[2]);
                    }),
                    _ => {}
                };
            } else if let Some(c) = self
                .common
                .entities
                .crystals
                .iter_mut()
                .find(|c| c.id == id)
            {
                // EndCrystal.DATA_BEAM_TARGET and DATA_SHOW_BOTTOM.
                match (index, value) {
                    (8, Value::OptPos(beam)) => c.beam = *beam,
                    (9, Value::Bool(show)) => c.show_bottom = *show,
                    _ => {}
                }
            } else if let Some(t) = self
                .common
                .entities
                .tridents
                .iter_mut()
                .find(|t| t.core.id == id)
            {
                // AbstractArrow.ID_FLAGS (no physics) and IN_GROUND, and
                // ThrownTrident.ID_LOYALTY.
                match (index, value) {
                    (5, Value::Bool(no_gravity)) => t.no_gravity = *no_gravity,
                    (8, Value::Byte(flags)) => t.no_physics = flags & 2 != 0,
                    (10, Value::Bool(in_ground)) => t.in_ground = *in_ground,
                    (11, Value::Byte(loyalty)) => t.loyalty = u32::from(*loyalty as u8),
                    _ => {}
                }
            } else if let Some(i) = self
                .common
                .entities
                .projectiles
                .iter()
                .position(|p| p.core.id == id)
            {
                self.common.entities.projectiles.update(i, |p| {
                    match (&mut p.kind, index, value) {
                        // Entity.DATA_SHARED_FLAGS_ID's FLAG_ONFIRE: Entity.isOnFire on
                        // a client, which draws the flames. A client doesn't count the
                        // fire down: the flag goes off when the server's fire is out.
                        (_, 0, Value::Byte(flags)) => {
                            if let Some(a) = p.arrow.as_mut() {
                                a.synced_fire = flags & 1 != 0;
                            } else {
                                p.synced_fire = flags & 1 != 0;
                            }
                        }
                        (_, 1, Value::Int(air_supply)) => p.air_supply = *air_supply,
                        // AbstractArrow.ID_FLAGS (critical) and IN_GROUND.
                        (ProjectileKind::Arrow { critical, .. }, 8, Value::Byte(flags)) => {
                            *critical = flags & 1 != 0;
                            if let Some(a) = p.arrow.as_mut() {
                                a.no_physics = flags & 2 != 0;
                            }
                        }
                        (_, 5, Value::Bool(no_gravity)) => {
                            p.no_gravity = *no_gravity;
                        }
                        (ProjectileKind::Arrow { .. }, 10, Value::Bool(in_ground)) => {
                            // AbstractArrow.onSyncedDataUpdated: IN_GROUND turning true after
                            // the first tick starts the shake.
                            if *in_ground
                                && !p.stuck
                                && p.age > 0
                                && let Some(a) = p.arrow.as_mut()
                                && a.shake <= 0
                            {
                                a.shake = 7;
                            }
                            p.stuck = *in_ground;
                            if let Some(a) = p.arrow.as_mut() {
                                a.in_ground = *in_ground;
                            }
                        }
                        // Arrow.ID_EFFECT_COLOR.
                        (ProjectileKind::Arrow { .. }, 11, Value::Int(color)) => {
                            if let Some(a) = p.arrow.as_mut() {
                                a.effect_color = *color;
                            }
                        }
                        // WitherSkull.DATA_DANGEROUS.
                        (ProjectileKind::WitherSkull { dangerous }, 8, Value::Bool(d)) => {
                            *dangerous = *d;
                        }
                        _ => {}
                    }
                });
            }
        }
    }

    /// A move's rotation for a projectile or trident.
    pub(in crate::game) fn turn_remote_projectile(
        &mut self,
        id: i32,
        rotation: Option<(f32, f32)>,
    ) {
        let (id, Some((yaw, pitch))) = (id as u32, rotation) else {
            return;
        };
        if let Some(i) = self
            .common
            .entities
            .projectiles
            .iter()
            .position(|p| p.core.id == id)
        {
            self.common.entities.projectiles.update(i, |p| {
                p.yaw = yaw;
                p.pitch = pitch;
            });
        } else if let Some(t) = self
            .common
            .entities
            .tridents
            .iter_mut()
            .find(|t| t.core.id == id)
        {
            t.yaw = yaw;
            t.pitch = pitch;
        }
    }

    /// `Entity.getEyePosition` of a projectile's owner: this game's player or
    /// another player the server sent.
    pub(in crate::game::client_side) fn remote_eye(&self, id: u32) -> Option<Vec3> {
        if self.remote_player_id() == Some(id) {
            let eye = self.common.eye_position()?;
            return Some(Vec3::new(eye[0], eye[1], eye[2]));
        }
        let m = self.common.entities.mobs.iter().find(|m| m.core.id == id)?;
        Some(Vec3::new(
            m.core.position.x,
            m.core.position.y + m.eye_height(),
            m.core.position.z,
        ))
    }

    /// This client's own player's entity id on the server.
    pub(in crate::game::client_side) fn remote_player_id(&self) -> Option<u32> {
        self.client.remote.as_ref().map(|r| r.entity_id as u32)
    }

    /// `FireworkRocketEntity.tick` for the rockets attached to this client's
    /// own player, once the player has moved (it ticks before them in
    /// `ClientLevel.tickEntities`), each with its spark.
    pub(in crate::game) fn tick_own_rockets(&mut self) {
        let Some(me) = self.remote_player_id() else {
            return;
        };
        if !self.common.clock.runs_normally()
            || self.common.player.is_none()
            || !self
                .common
                .entities
                .rockets
                .iter()
                .any(|r| r.attached_to == Some(me))
        {
            return;
        }
        self.with_lifted_rockets(|game, rockets| {
            #[cfg(test)]
            nested_spawn_tests::after_lift(game, nested_spawn_tests::Point::OwnRocket);
            for r in rockets.iter_mut().filter(|r| r.attached_to == Some(me)) {
                game.follow_own_player(r);
                game.pick_section_move(r.core.id, r.core.position.components());
                game.rocket_spark(r);
            }
        });
    }

    /// One tick of interpolation, as `tick_remote_objects`.
    pub fn tick_remote_projectiles(&mut self, mut step: impl FnMut(u32, Vec3) -> Vec3) {
        self.tick_remote_fangs();
        // PrimedTnt.tick runs on a client too: it falls, bounces and burns its
        // fuse down (the swell and flash follow it) between the server's
        // updates (every 10 ticks), and a client discards it when the fuse
        // runs out; only the server explodes it.
        let (world, collision, assets, facts, fluids, border, blocks) = (
            &self.common.world,
            self.common.collision,
            &self.common.pack.assets,
            self.common.res.facts(),
            &self.common.res.motion().fluids,
            Some(self.common.border.geometry()),
            Some(&self.common.res.motion().blocks),
        );
        let side_server = self.game_side_client();
        let side = client_game_side!(self, side_server);
        let sections = self.client.client_pick.sections.get_mut();
        self.common.entities.tnts.retain_mut(|t| {
            // A fluid lookup that fails leaves it where its move put it.
            let _ = t.tick_among(
                world,
                collision,
                assets,
                facts,
                fluids,
                &self.common.loop_context,
                border,
                blocks,
                Some(&side),
                &[],
            );
            let kept = t.fuse > 0;
            if kept {
                sections.move_id(t.core.id, t.core.position.components());
            } else {
                sections.remove(t.core.id);
            }
            kept
        });
        // PrimedTnt.tick: while the fuse is still lit, a client adds one SMOKE
        // particle at (x, y + 0.5, z). The server's Level.addParticle never
        // reaches this window.
        let smoking: Vec<Vec3> = self
            .common
            .entities
            .tnts
            .iter()
            .map(|t| t.core.position)
            .collect();
        let smoke = ParticleOptions::simple(ParticleType::Smoke);
        for p in smoking {
            self.client
                .particles
                .0
                .add(&smoke, [p.x, p.y + 0.5, p.z], [0.0; 3]);
        }
        // Clients simulate motion and drag; only the server places/removes the landing block.
        self.with_lifted_falling(|game, falling| {
            #[cfg(test)]
            nested_spawn_tests::after_lift(game, nested_spawn_tests::Point::Falling);
            falling.for_each_mut(|f| {
                let _ = game.client_fall_step(f);
                game.pick_section_move(f.core.id, f.core.position.components());
            });
        });
        // Projectiles tick on the client too and fly on between the tracker's
        // updates (10 to 20 ticks apart); a block stops them there, and only
        // the server decides what they hit. EntityTickEvent.Pre and .Post bracket each remote
        // projectile and trident individually when subscribed; when unsubscribed, the fast loop
        // runs with zero hand-backs.
        let mut round = self.native_tick_round();
        let told = round.told_listening();
        let mut bubbles = Vec::new();
        let mut arrow_events = Vec::new();
        self.with_lifted_remote_projectiles(
            |_game, projectiles| {
                #[cfg(test)]
                nested_spawn_tests::after_lift(_game, nested_spawn_tests::Point::Projectile);
                bubbles = projectiles
                    .iter()
                    .filter_map(Projectile::water_bubbles)
                    .collect();
            },
            |game, mut projectiles, mut tridents| {
                #[cfg(test)]
                nested_spawn_tests::after_lift(game, nested_spawn_tests::Point::Trident);
                if told {
                    (projectiles, tridents) = game.tick_remote_projectiles_told(
                        projectiles,
                        tridents,
                        &mut round,
                        &mut arrow_events,
                    );
                } else {
                    // Their visits, counted once the loop hands the game back: no hook runs between.
                    let mut visited = Vec::new();
                    {
                        let rain = game.arrow_rain();
                        let arrow_scene = game.client_arrow_scene(&rain);
                        let side = game.client_mob_side();
                        let w = game.client_mob_world_base(&[], &side);
                        let world = super::creatures::ProjWorld {
                            w: &w,
                            targets: &[],
                            border: Some(game.common.border.bounds()),
                        };
                        projectiles.for_each_mut(|p| {
                            visited.push(p.core.id);
                            remote_projectile_step(p, &arrow_scene, &world, &mut arrow_events);
                            game.pick_section_move(p.core.id, p.core.position.components());
                        });
                        for t in &mut tridents {
                            visited.push(t.core.id);
                            crate::game::client_side::trident_client::remote_tick(
                                t,
                                &world,
                                game.remote_eye(t.owner),
                            );
                            game.pick_section_move(t.core.id, t.core.position.components());
                        }
                    }
                    for id in visited {
                        game.count_client_tick(id);
                    }
                }
                (projectiles, tridents)
            },
        );
        for (at, event) in arrow_events {
            self.client_arrow_event(at, event);
        }
        self.arrow_effect_particles();
        let trails: Vec<Vec3> = self
            .common
            .entities
            .projectiles
            .iter()
            .filter(|p| has_smoke_trail(&p.kind))
            .map(|p| p.core.position)
            .collect();
        self.smoke_trails(trails);
        self.dragon_breath_trails();
        self.shulker_bullet_trails();
        self.throwable_bubbles(bubbles);
        // FireworkRocketEntity.tick: a rocket attached to another entity
        // follows it, and every rocket leaves its spark trail on a client. One
        // boosting this client's own player ticks after it (`tick_own_rockets`).
        let me = self.remote_player_id();
        self.with_lifted_rockets(|game, rockets| {
            #[cfg(test)]
            nested_spawn_tests::after_lift(game, nested_spawn_tests::Point::RemoteRocket);
            for r in rockets.iter_mut() {
                let side_server = game.game_side_client();
                r.remote_step(
                    game.common
                        .body_motion(&client_game_side!(game, side_server)),
                );
                if let Some(target) = r.attached_to {
                    if me == Some(target) {
                        game.pick_section_move(r.core.id, r.core.position.components());
                        continue;
                    }
                    if let Some(m) = game
                        .common
                        .entities
                        .mobs
                        .iter()
                        .find(|m| m.core.id == target)
                    {
                        // Another player's motion is not known here: its step.
                        r.core.velocity = Vec3::new(
                            m.core.position.x - r.previous.x,
                            m.core.position.y - r.previous.y,
                            m.core.position.z - r.previous.z,
                        );
                        r.core.position = m.core.position;
                    }
                }
                game.pick_section_move(r.core.id, r.core.position.components());
                game.rocket_spark(r);
            }
        });
        for c in &mut self.common.entities.crystals {
            // ClientLevel.tickNonPassenger's setOldPosAndRot, then the interpolation step.
            c.previous = c.position;
            c.time += 1;
            c.position = step(c.id, c.position);
        }
        self.step_remote_thrown();
        self.tick_remote_hooks();
        self.common.end.step_remote_eyes();
        self.tick_remote_clouds();
    }

    pub fn remove_remote_projectile(&mut self, id: u32) {
        self.common.entities.tnts.retain(|t| t.core.id != id);
        self.common.entities.falling.retain(|f| f.core.id != id);
        self.common.entities.crystals.retain(|c| c.id != id);
        self.remove_remote_small_projectiles(id);
    }

    pub(in crate::game::client_side) fn remove_remote_small_projectiles(&mut self, id: u32) {
        self.common.entities.fangs.list.retain(|f| f.id != id);
        self.common.entities.projectiles.retain(|p| p.core.id != id);
        self.common.entities.tridents.retain(|t| t.core.id != id);
        self.common.entities.rockets.retain(|r| r.core.id != id);
        crate::game::client_side::potions::remove_remote_thrown(&mut self.common.potions, id);
        self.client.remote_clouds.retain(|c| c.id != id);
        self.common.end.remove_remote_eye(id);
        self.remove_remote_hook(id);
    }

    /// Every one a server sent (a new connection, level or dimension).
    pub fn clear_remote_projectiles(&mut self) {
        self.common.entities.fangs.list.clear();
        self.common.entities.tnts.clear();
        self.common.entities.falling.clear();
        self.common.entities.projectiles.clear();
        self.common.entities.tridents.clear();
        self.common.entities.rockets.clear();
        self.common.entities.crystals.clear();
        // The dragon a server sent goes with its crystals.
        self.common.entities.dragon.discard();
        self.common.potions.clear_thrown();
        self.client.remote_clouds.clear();
        self.common.end.clear_remote_eyes();
        self.clear_remote_hooks();
    }

    /// Their kind and place, for client `status` (including remote fishing hooks).
    pub(in crate::game) fn client_projectiles_status(&self) -> Vec<serde_json::Value> {
        let mut out = self.common.projectiles_status();
        out.extend(self.hooks_status());
        out
    }

    /// Subscribed path for remote projectiles and tridents: each entity is bracketed
    /// individually right before and right after its own tick, with both lists handed back so
    /// hook handles read the live rows. A canceled one keeps its state.
    pub(in crate::game::client_side) fn tick_remote_projectiles_told(
        &mut self,
        mut projectiles: JoinList<Projectile, false>,
        mut tridents: JoinList<sunrise_sim::thrown_trident::ThrownTrident>,
        round: &mut TickRound,
        arrow_events: &mut Vec<(Vec3, sunrise_sim::entities::arrows::ArrowEvent)>,
    ) -> (
        JoinList<Projectile, false>,
        JoinList<sunrise_sim::thrown_trident::ThrownTrident>,
    ) {
        let slots: Vec<u32> = projectiles.iter().map(|p| p.core.id).collect();
        let mut places = None;
        for slot in 0..slots.len() {
            let Some(mut i) = slot_place(&places, &slots, slot) else {
                continue;
            };
            let (id, kind) = (projectiles[i].core.id, projectiles[i].entity_type());
            if round.pre() {
                let mut ticks = true;
                let changed;
                (projectiles, tridents, changed) =
                    self.remote_projectiles_told(projectiles, tridents, |game| {
                        told_visit(game, id, |game| {
                            ticks = game.native_tick_pre_one(round, id, kind);
                            ticks
                        });
                    });
                if changed.0 {
                    places = Some(places_of(projectiles.iter().map(|p| p.core.id)));
                }
                let Some(at) = slot_place(&places, &slots, slot).filter(|_| ticks) else {
                    continue;
                };
                i = at;
            } else {
                // Only Post is subscribed: no Pre can cancel its tick, so its visit counts here.
                self.count_client_tick(id);
            }
            {
                let rain = self.arrow_rain();
                let scene = self.client_arrow_scene(&rain);
                let side = self.client_mob_side();
                let w = self.client_mob_world_base(&[], &side);
                let world = super::creatures::ProjWorld {
                    w: &w,
                    targets: &[],
                    border: Some(self.common.border.bounds()),
                };
                projectiles.update(i, |p| {
                    remote_projectile_step(p, &scene, &world, arrow_events);
                    self.pick_section_move(p.core.id, p.core.position.components());
                });
            }
            if round.post() {
                let changed;
                (projectiles, tridents, changed) =
                    self.remote_projectiles_told(projectiles, tridents, |game| {
                        game.native_tick_post_one(round, id, kind);
                    });
                if changed.0 {
                    places = Some(places_of(projectiles.iter().map(|p| p.core.id)));
                }
            }
        }
        let slots: Vec<u32> = tridents.iter().map(|t| t.core.id).collect();
        let mut places = None;
        for slot in 0..slots.len() {
            let id = slots[slot];
            let Some(mut i) = slot_place(&places, &slots, slot) else {
                continue;
            };
            if round.pre() {
                let mut ticks = true;
                let changed;
                (projectiles, tridents, changed) =
                    self.remote_projectiles_told(projectiles, tridents, |game| {
                        told_visit(game, id, |game| {
                            ticks = game.native_tick_pre_one(round, id, TRIDENT);
                            ticks
                        });
                    });
                if changed.1 {
                    places = Some(places_of(tridents.iter().map(|t| t.core.id)));
                }
                let Some(at) = slot_place(&places, &slots, slot).filter(|_| ticks) else {
                    continue;
                };
                i = at;
            } else {
                // Only Post is subscribed: no Pre can cancel its tick, so its visit counts here.
                self.count_client_tick(id);
            }
            {
                let side = self.client_mob_side();
                let w = self.client_mob_world_base(&[], &side);
                let world = super::creatures::ProjWorld {
                    w: &w,
                    targets: &[],
                    border: Some(self.common.border.bounds()),
                };
                let eye = self.remote_eye(tridents[i].owner);
                let t = &mut tridents[i];
                crate::game::client_side::trident_client::remote_tick(t, &world, eye);
                self.pick_section_move(t.core.id, t.core.position.components());
            }
            if round.post() {
                let changed;
                (projectiles, tridents, changed) =
                    self.remote_projectiles_told(projectiles, tridents, |game| {
                        game.native_tick_post_one(round, id, TRIDENT);
                    });
                if changed.1 {
                    places = Some(places_of(tridents.iter().map(|t| t.core.id)));
                }
            }
        }
        (projectiles, tridents)
    }

    /// Reset the per-thread remote projectile handback counter (test support).
    #[cfg(any(test, feature = "test-support"))]
    pub fn reset_remote_projectile_handbacks() {
        HANDBACKS.with(|count| count.set(0));
    }

    /// Read the per-thread remote projectile handback counter (test support).
    #[cfg(any(test, feature = "test-support"))]
    pub fn remote_projectile_handbacks() -> usize {
        HANDBACKS.with(std::cell::Cell::get)
    }

    /// Hands the client's lifted projectiles and tridents back for a hook told
    /// about one of them, and takes them again. Whether each list came back
    /// written (its write stamp): its rows may then have moved. What spawns
    /// meanwhile goes after them, as at the end of the family's tick.
    pub(in crate::game::client_side) fn remote_projectiles_told(
        &mut self,
        projectiles: JoinList<Projectile, false>,
        tridents: JoinList<sunrise_sim::thrown_trident::ThrownTrident>,
        tell: impl FnOnce(&mut Self),
    ) -> (
        JoinList<Projectile, false>,
        JoinList<sunrise_sim::thrown_trident::ThrownTrident>,
        (bool, bool),
    ) {
        #[cfg(any(test, feature = "test-support"))]
        HANDBACKS.with(|count| count.set(count.get() + 1));
        self.common
            .entities
            .projectiles
            .restore(projectiles, RestoreOrder::SurvivorsFirst);
        self.common
            .entities
            .tridents
            .restore(tridents, RestoreOrder::SurvivorsFirst);
        let stamps = (
            self.common.entities.projectiles.stamp(),
            self.common.entities.tridents.stamp(),
        );
        tell(self);
        let changed = (
            self.common.entities.projectiles.stamp() != stamps.0,
            self.common.entities.tridents.stamp() != stamps.1,
        );
        (
            self.common.entities.projectiles.lift(),
            self.common.entities.tridents.lift(),
            changed,
        )
    }

    #[inline(always)]
    fn with_lifted_falling(
        &mut self,
        work: impl FnOnce(&mut Self, &mut JoinList<FallingBlock, false>),
    ) {
        let mut falling = self.common.entities.falling.lift();
        work(self, &mut falling);
        self.common
            .entities
            .falling
            .restore(falling, RestoreOrder::SurvivorsFirst);
    }

    #[inline(always)]
    fn with_lifted_rockets(&mut self, work: impl FnOnce(&mut Self, &mut JoinList<Rocket>)) {
        let mut rockets = self.common.entities.rockets.lift();
        work(self, &mut rockets);
        self.common
            .entities
            .rockets
            .restore(rockets, RestoreOrder::SurvivorsFirst);
    }

    #[inline(always)]
    fn with_lifted_remote_projectiles(
        &mut self,
        between_lifts: impl FnOnce(&mut Self, &JoinList<Projectile, false>),
        work: impl FnOnce(
            &mut Self,
            JoinList<Projectile, false>,
            JoinList<sunrise_sim::thrown_trident::ThrownTrident>,
        ) -> (
            JoinList<Projectile, false>,
            JoinList<sunrise_sim::thrown_trident::ThrownTrident>,
        ),
    ) {
        let projectiles = self.common.entities.projectiles.lift();
        between_lifts(self, &projectiles);
        let tridents = self.common.entities.tridents.lift();
        let (projectiles, tridents) = work(self, projectiles, tridents);
        self.common
            .entities
            .projectiles
            .restore(projectiles, RestoreOrder::SurvivorsFirst);
        self.common
            .entities
            .tridents
            .restore(tridents, RestoreOrder::SurvivorsFirst);
    }
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `Arrow.tick` and `SpectralArrow.tick` on a client: a tipped arrow
    /// sheds two entity-effect swirls in its colour while flying, one every
    /// fifth tick in a block; a spectral arrow an effect sparkle at its
    /// position while flying.
    pub(in crate::game::client_side) fn arrow_effect_particles(&mut self) {
        let mut puffs: Vec<(Vec3, i32, u32)> = Vec::new();
        for p in &self.common.entities.projectiles {
            let Some(a) = p.arrow.as_ref().filter(|_| p.is_arrow()) else {
                continue;
            };
            let at = p.core.position;
            if p.is_spectral_arrow() {
                if !p.stuck {
                    let options = ParticleOptions::simple(ParticleType::Effect);
                    self.client
                        .particles
                        .0
                        .add(&options, [at.x, at.y, at.z], [0.0; 3]);
                }
                continue;
            }
            let count = match (p.stuck, a.in_ground_time % 5) {
                (true, 0) => 1,
                (true, _) => 0,
                (false, _) => 2,
            };
            puffs.push((at, a.effect_color, count));
        }
        for (at, color, count) in puffs {
            self.arrow_makeparticle(at, color, count);
        }
    }
    /// `Arrow.makeParticle`: `count` entity-effect swirls in `color` (an ARGB
    /// int, -1 for none) inside the arrow's 0.5 x 0.5 box.
    pub(in crate::game::client_side) fn arrow_makeparticle(
        &mut self,
        at: Vec3,
        color: i32,
        count: u32,
    ) {
        // `EntityType.ARROW` is 0.5 x 0.5.
        const SIZE: f64 = 0.5;
        if color == -1 {
            return;
        }
        // ColorParticleOption.create(ENTITY_EFFECT, colour): ARGB as floats.
        let channel = |shift: u32| (color as u32 >> shift & 255) as f32 / 255.0;
        let options = ParticleOptions::colored(
            ParticleType::EntityEffect,
            [channel(16), channel(8), channel(0), channel(24)],
        );
        for _ in 0..count {
            // getRandomX(0.5), getRandomY, getRandomZ(0.5).
            let r = self.client.particles.0.random();
            let x = at.x + SIZE * (2.0 * r.next_double() - 1.0) * 0.5;
            let y = at.y + SIZE * r.next_double();
            let z = at.z + SIZE * (2.0 * r.next_double() - 1.0) * 0.5;
            self.client.particles.0.add(&options, [x, y, z], [0.0; 3]);
        }
    }
    /// `DragonFireball.getTrailParticle`: dragon breath, where
    /// `createParticleTrail` puts every hurting projectile's trail.
    pub(in crate::game) fn dragon_breath_trails(&mut self) {
        let trail = ParticleOptions::simple(ParticleType::DragonBreath);
        let at: Vec<Vec3> = self
            .common
            .entities
            .projectiles
            .iter()
            .filter(|p| p.kind == ProjectileKind::DragonFireball)
            .map(|p| p.core.position)
            .collect();
        for p in at {
            self.client
                .particles
                .0
                .add(&trail, [p.x, p.y + 0.5, p.z], [0.0; 3]);
        }
    }
    /// `ShulkerBullet.tick` on a client: two `END_ROD` particles in its
    /// 0.3125 box (`getRandomX(0.5)`, `getRandomY`, `getRandomZ(0.5)`).
    pub(in crate::game::client_side) fn shulker_bullet_trails(&mut self) {
        let bullets: Vec<Vec3> = self
            .common
            .entities
            .projectiles
            .iter()
            .filter(|p| matches!(p.kind, ProjectileKind::ShulkerBullet { .. }))
            .map(|p| p.core.position)
            .collect();
        let options = ParticleOptions::simple(ParticleType::EndRod);
        for at in bullets {
            for _ in 0..2 {
                let p = shulker_bullet_trail_at(at, self.client.particles.0.random());
                self.client.particles.0.add(&options, p, [0.0; 3]);
            }
        }
    }
    /// `AbstractHurtingProjectile.createParticleTrail`: one smoke puff half a
    /// block above each position.
    pub(in crate::game) fn smoke_trails(&mut self, at: impl IntoIterator<Item = Vec3>) {
        let smoke = ParticleOptions::simple(ParticleType::Smoke);
        for p in at {
            self.client
                .particles
                .0
                .add(&smoke, [p.x, p.y + 0.5, p.z], [0.0; 3]);
        }
    }
    /// `spawn_remote_projectile` without first removing an entity under the same id: for
    /// `AddEntity` of an id the client does not track yet, which no list holds.
    pub(in crate::game::client_side) fn spawn_remote_projectile_inner(
        &mut self,
        kind: &str,
        packet: &sunrise_protocol::packets::play::AddEntity,
        rotation: (f32, f32),
    ) -> bool {
        let id = packet.id as u32;
        let position = packet.position;
        let velocity = packet.velocity;
        let data = packet.data;
        let at = Vec3::new(position[0], position[1], position[2]);
        let velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        let (yaw, pitch) = rotation;
        match kind {
            "minecraft:evoker_fangs" => self.common.insert_fangs(id, position, yaw, 0, 0),
            "minecraft:tnt" => self.common.entities.tnts.push(
                sunrise_gameplay_common::game::tnt_common::PrimedTnt {
                    size_answer: None,
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    core: sunrise_sim::entity_core::EntityCore::new(id, at, velocity),
                    no_gravity: false,
                    previous: at,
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
                },
            ),
            // FallingBlockEntity.recreateFromPacket: the block state is the data.
            "minecraft:falling_block" => self.common.entities.falling.push(FallingBlock {
                size_answer: None,
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                core: sunrise_sim::entity_core::EntityCore::new(id, at, velocity),
                state: BlockStateId(data.max(0) as u32),
                blocks_building: true,
                start_pos: BlockPos::default(),
                previous: at,
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: true,
                fall_distance: 0.0,
                ground: Default::default(),
                fire_ticks: 0,
                sync_velocity: false,
                stuck: Vec3::ZERO,
                damage: Default::default(),
                saved: None,
            }),
            "minecraft:trident" => {
                let mut t = sunrise_sim::thrown_trident::ThrownTrident::remote(id, at, yaw, pitch);
                t.core.velocity = velocity;
                // Projectile.getAddEntityPacket: the owner's id is the data.
                t.owner = data as u32;
                self.common.entities.tridents.push(t);
            }
            "minecraft:firework_rocket" => {
                self.common
                    .entities
                    .rockets
                    .push(super::fireworks::Rocket::remote(id, at, velocity));
            }
            "minecraft:splash_potion"
            | "minecraft:lingering_potion"
            | "minecraft:experience_bottle" => {
                crate::game::client_side::potions::add_remote_thrown(
                    &mut self.common.potions,
                    id,
                    kind,
                    at,
                    velocity,
                );
            }
            "minecraft:area_effect_cloud" => self.client.remote_clouds.push(RemoteCloud {
                id,
                at: position,
                radius: 3.0,
                waiting: false,
                particle: default_cloud_particle(),
                random: sunrise_level::random_source::entity(),
            }),
            "minecraft:eye_of_ender" => {
                self.common
                    .end
                    .add_remote_eye(id, position, [velocity.x, velocity.y, velocity.z])
            }
            // FishingHook.recreateFromPacket: the owner's id is the data.
            "minecraft:fishing_bobber" => self.spawn_remote_hook(
                id,
                sunrise_sim::lan::playerdata::uuid_ints(packet.uuid),
                at,
                velocity,
                data,
            ),
            "minecraft:end_crystal" => {
                // EndCrystal's constructor starts `time` from the crystal's own
                // random, so each placed crystal spins from its own phase. The id is the
                // server's, given in the order its chunks load, so under `SUNRISE_STILL` the
                // position alone seeds it.
                let drawn = sunrise_sim::mobs::entity_random(id, at)
                    .next_int_bound(100_000)
                    .unwrap_or(0);
                let time = sunrise_gameplay_common::game::dragon_common::Crystal::start_time(
                    at,
                    drawn,
                    self.common.clock.still(),
                );
                self.common.entities.crystals.push(
                    sunrise_gameplay_common::game::dragon_common::Crystal::new(id, at, true, time),
                );
            }
            _ => {
                let Some(k) = projectile_kind(kind) else {
                    return false;
                };
                if k == ProjectileKind::LlamaSpit {
                    self.client
                        .particles
                        .0
                        .llama_spit_burst(position, [velocity.x, velocity.y, velocity.z]);
                }
                let mut p = Projectile::new(k, at, None);
                // SpectralArrow: its own type; its pickup item says so.
                if kind == "minecraft:spectral_arrow"
                    && let Some(a) = p.arrow.as_mut()
                {
                    a.pickup_item = ItemStack::new("minecraft:spectral_arrow", 1);
                }
                p.core.id = id;
                p.core.velocity = velocity;
                p.yaw = yaw;
                p.pitch = pitch;
                if let Some(a) = p.arrow.as_mut()
                    && !p.stuck
                {
                    a.spawn_pos = Some(p.core.position);
                    a.spawn_velocity = Some(p.core.velocity);
                    a.spawn_rot = Some((p.pitch, p.yaw));
                }
                self.common.entities.projectiles.push(p);
            }
        }
        true
    }
    pub(in crate::game::client_side) fn throwable_bubbles(
        &mut self,
        at: Vec<([f64; 3], [f64; 3])>,
    ) {
        let bubble = ParticleOptions::simple(ParticleType::Bubble);
        for (position, speed) in at {
            for _ in 0..4 {
                self.client.particles.0.add(&bubble, position, speed);
            }
        }
    }
    /// `AreaEffectCloud.clientTick` for each cloud a server tracks.
    pub(in crate::game::client_side) fn tick_remote_clouds(&mut self) {
        let level = ParticleLevel::new(
            &self.common.world,
            self.common.res.facts(),
            self.common.collision,
        );
        for c in &mut self.client.remote_clouds {
            cloud_client_tick(
                &mut self.client.particles.0,
                &level,
                c.at,
                c.radius,
                c.waiting,
                &c.particle,
                &mut c.random,
            );
        }
    }
}

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;
    use sunrise_core::geometry::Aabb;
    use sunrise_sim::mobs::Who;
    use sunrise_sim::projectiles::ProjectileWorld;

    /// A world with nothing in it: the client tick of a projectile only
    /// needs the blocks around it.
    struct Empty;
    impl ProjectileWorld for Empty {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
    }

    /// An upward bubble column at (0, 100, 0) with water over it.
    struct Column;
    impl ProjectileWorld for Column {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
        fn bubble_column(&self, p: [i32; 3]) -> Option<(bool, bool)> {
            (p == [0, 100, 0]).then_some((false, false))
        }
    }

    /// `ShulkerBullet.tick` applies the blocks' effects on the client too
    /// (`applyEffectsFromBlocks` after its move), so a bullet in a bubble
    /// column gets `Projectile.onInsideBubbleColumn`'s 0.06 up and its fall
    /// reset there, between the server's updates.
    #[test]
    fn a_client_shulker_bullet_in_a_bubble_column_is_pushed_up() {
        let mut p = Projectile::new(
            ProjectileKind::ShulkerBullet {
                target: Some(Who::Player),
                dir: None,
                steps: 0,
                delta: [0.0; 3],
                seed: 0,
            },
            Vec3::new(0.5, 100.1, 0.5),
            None,
        );
        p.fall_distance = 5.0;
        remote_bullet_tick(&mut p, &Column);
        assert_eq!(p.core.velocity, Vec3::new(0.0, 0.06, 0.0));
        assert_eq!(p.fall_distance, 0.0);
        assert!(p.bubble_surfaces.is_empty());
    }

    /// A thrown item, as a server's client tracks it: the spawn position and
    /// the motion the server gave it.
    fn thrown(kind: ProjectileKind) -> Projectile {
        let mut p = Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), None);
        p.core.velocity = Vec3::new(1.5, 0.0, 0.0);
        p
    }

    /// The same, under the id a server tracks it by.
    fn tracked(kind: ProjectileKind, id: u32) -> Projectile {
        let mut p = thrown(kind);
        p.core.id = id;
        p
    }

    #[test]
    fn a_shulker_bullet_trail_stays_inside_its_box() {
        let at = Vec3::new(10.0, 20.0, 30.0);
        let mut random = sunrise_core::random::LegacyRandom::new(1);
        for _ in 0..32 {
            let [x, y, z] = shulker_bullet_trail_at(at, &mut random);
            assert!((x - at.x).abs() <= 0.3125 * 0.5 + 1e-12, "{x}");
            assert!((0.0..0.3125 + 1e-12).contains(&(y - at.y)), "{y}");
            assert!((z - at.z).abs() <= 0.3125 * 0.5 + 1e-12, "{z}");
        }
    }

    /// `Entity.setOldPosAndRot`: what the renderer interpolates a projectile's
    /// rotation from is the rotation the last tick ended with. An arrow shot
    /// straight up at the lowest power a bow fires turns over within a few
    /// ticks, so every tick has to carry the value of the one before it.
    #[test]
    fn a_thrown_item_flies_on_between_the_server_updates() {
        // A thrown egg, an ender pearl and a wind charge (#1762): the server
        // sends their position every 10 ticks, and the client ticks them
        // itself in between, as vanilla's no-op interpolation handler does.
        for kind in [
            ProjectileKind::Egg,
            ProjectileKind::EnderPearl,
            ProjectileKind::WindCharge,
        ] {
            let mut p = thrown(kind);
            remote_projectile_tick(&mut p, &Empty);
            assert!(
                p.core.position.x > 1.0,
                "the projectile did not fly on: {p:?}"
            );
            // A second tick moves it further: it keeps flying, not a hop.
            let first = p.core.position.x;
            remote_projectile_tick(&mut p, &Empty);
            assert!(p.core.position.x > first, "the projectile stopped: {p:?}");
        }
    }

    #[test]
    fn a_thrown_item_falls_and_drags_like_a_throwable_projectile() {
        // ThrowableProjectile.tick: gravity 0.03, then the air drag 0.99F
        // (`getAirDrag`, a float widened to the double it scales by).
        let drag = f64::from(0.99_f32);
        let mut p = thrown(ProjectileKind::Egg);
        remote_projectile_tick(&mut p, &Empty);
        assert!((p.core.velocity.x - 1.5 * drag).abs() < 1e-9, "{p:?}");
        assert!((p.core.velocity.y - (-0.03 * drag)).abs() < 1e-9, "{p:?}");
        // A wind charge keeps its speed: no gravity and no drag
        // (AbstractWindCharge: acceleration 0, inertia 1).
        let mut p = thrown(ProjectileKind::WindCharge);
        remote_projectile_tick(&mut p, &Empty);
        assert!((p.core.velocity.x - 1.5).abs() < 1e-9, "{p:?}");
        assert!((p.core.velocity.y - 0.0).abs() < 1e-9, "{p:?}");
    }

    #[test]
    fn a_power_packet_gives_a_fireball_the_power_its_next_tick_uses() {
        // ClientPacketListener.handleProjectilePowerPacket: the fireball with
        // id 12 gets the power the server sends bundled with its motion.
        let mut list: sunrise_sim::join_seq::JoinList<Projectile, false> =
            [tracked(ProjectileKind::LargeFireball { power: 1 }, 12)]
                .into_iter()
                .collect();
        remote_projectile_power(&mut list, 12, 0.5);
        assert_eq!(list[0].acceleration, 0.5);
        // AbstractHurtingProjectile.applyInertia: (1.5 + 0.5) * (double) 0.95f.
        list.update(0, |p| remote_projectile_tick(p, &Empty));
        assert_eq!(list[0].core.velocity.x, 1.899_999_976_158_142);
    }

    #[test]
    fn a_power_packet_ignores_an_arrow_an_unknown_id_and_a_thrown_item() {
        // Vanilla's instanceof AbstractHurtingProjectile: an arrow and a
        // thrown egg are none, and no entity is id 99.
        let mut list: sunrise_sim::join_seq::JoinList<Projectile, false> = [
            tracked(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                3,
            ),
            tracked(ProjectileKind::Egg, 4),
            tracked(ProjectileKind::LargeFireball { power: 1 }, 12),
        ]
        .into_iter()
        .collect();
        remote_projectile_power(&mut list, 3, 0.5);
        remote_projectile_power(&mut list, 4, 0.5);
        remote_projectile_power(&mut list, 99, 0.5);
        assert_eq!(
            list.iter().map(|p| p.acceleration).collect::<Vec<_>>(),
            [0.1; 3]
        );
    }

    #[test]
    fn a_guest_draws_a_fireball_as_the_item_the_server_sends() {
        // `ClientPacketListener.handleSetEntityData` of
        // Fireball.DATA_ITEM_STACK: the item `Fireball.getItem` returns, which
        // is the fire charge the default was until the server says otherwise.
        let mut list: sunrise_sim::join_seq::JoinList<Projectile, false> = [
            tracked(ProjectileKind::LargeFireball { power: 1 }, 12),
            tracked(ProjectileKind::SmallFireball, 13),
            tracked(ProjectileKind::Snowball, 14),
        ]
        .into_iter()
        .collect();
        remote_projectile_item(&mut list, 12, ItemStack::new("minecraft:diamond", 4));
        assert_eq!(
            list[0].item.as_ref().map(|i| (&*i.item, i.count)),
            Some(("minecraft:diamond", 1)),
            "one of it, as `setItem` keeps"
        );
        // The default fire charge goes back when the server sends an empty
        // stack, and a snowball is no `Fireball`: it has no item to set.
        remote_projectile_item(&mut list, 13, ItemStack::new("minecraft:air", 1));
        assert_eq!(
            list[1].item.as_ref().map(|i| (&*i.item, i.count)),
            Some(("minecraft:fire_charge", 1))
        );
        remote_projectile_item(&mut list, 14, ItemStack::new("minecraft:diamond", 1));
        assert_eq!(list[2].item, None);
    }
}

/// The visit of one entity told alone: a passenger counts before its Pre (`tickPassenger`), a
/// root once `pre` let it through (`tickNonPassenger`).
#[cfg(feature = "client")]
pub(in crate::game::client_side) fn told_visit(
    game: &mut crate::game::ClientGame<'_>,
    id: u32,
    pre: impl FnOnce(&mut crate::game::ClientGame<'_>) -> bool,
) {
    let passenger = game.client_passenger(id);
    if passenger {
        game.count_client_tick(id);
    }
    if pre(game) && !passenger {
        game.count_client_tick(id);
    }
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::fireworks::FireworksGameExt1 as _;

use sunrise_gameplay_common::game::native_ticks::NativeTicksGameExt1 as _;

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod nested_spawn_tests {
    use super::*;
    use std::cell::Cell;
    const ID: u32 = 1_900_000_001;
    const AT: Vec3 = Vec3::new(3.5, 80.0, 3.5);
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(in crate::game) enum Point {
        Falling,
        Projectile,
        Trident,
        RemoteRocket,
        OwnRocket,
    }
    type Spawn = fn(&mut crate::game::ClientGame<'_>, u32);
    thread_local! { static PENDING: Cell<Option<(Point, Spawn)>> = const { Cell::new(None) }; }
    pub(super) fn after_lift(game: &mut crate::game::ClientGame<'_>, point: Point) {
        if let Some((expected, spawn)) = PENDING.get()
            && point == expected
        {
            PENDING.set(None);
            spawn(game, ID);
        }
    }
    fn with_spawn(point: Point, spawn: Spawn, action: impl FnOnce()) {
        assert!(PENDING.replace(Some((point, spawn))).is_none());
        action();
        assert!(PENDING.take().is_none(), "requested lift was not exercised");
    }
    fn spawn(game: &mut crate::game::ClientGame<'_>, kind: &str, data: i32, id: u32) {
        assert!(game.spawn_remote_projectile(
            kind,
            &sunrise_protocol::packets::play::AddEntity {
                id: id as i32,
                uuid: u128::from(id),
                kind: 0,
                position: [AT.x, AT.y, AT.z],
                velocity: [1.0, 0.0, 0.0],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data
            },
            (0.0, 0.0),
        ));
    }
    fn falling(game: &mut crate::game::ClientGame<'_>, id: u32) {
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        spawn(game, "minecraft:falling_block", sand.0 as i32, id);
    }
    #[test]
    #[ignore = "daily"]
    fn client_falling_block_keeps_collision_bounce_through_drag() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            use std::sync::Arc;
            let slime = game
                .pack
                .assets
                .registry
                .default_state("minecraft:slime_block")
                .unwrap();
            game.common
                .world
                .chunks
                .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
            game.world.set(4, 63, 4, slime).unwrap();
            falling(game, 48);
            game.entities.falling.update(0, |f| {
                f.core.position = Vec3::new(4.5, 64.25, 4.5);
                f.core.velocity = Vec3::new(0.0, -0.96, 0.0);
            });
            game.tick_remote_projectiles(|_, p| p);
            let f = &game.entities.falling[0];
            assert_eq!(f.core.position.y.to_bits(), 64.0_f64.to_bits());
            assert_eq!(
                f.core.velocity.y.to_bits(),
                0.7878808308504466_f64.to_bits()
            );
            assert!(f.ground.on_ground);
        });
    }
    fn projectile(game: &mut crate::game::ClientGame<'_>, id: u32) {
        spawn(game, "minecraft:shulker_bullet", 0, id);
    }
    fn trident(game: &mut crate::game::ClientGame<'_>, id: u32) {
        spawn(game, "minecraft:trident", 0, id);
    }
    fn rocket(game: &mut crate::game::ClientGame<'_>, id: u32) {
        spawn(game, "minecraft:firework_rocket", 0, id);
    }
    fn own_rocket(game: &mut crate::game::ClientGame<'_>, id: u32) {
        rocket(game, id);
        let me = game.client.remote.as_ref().unwrap().entity_id as u32;
        game.entities.rockets.for_each_mut(|r| {
            if r.core.id == id {
                r.attached_to = Some(me);
            }
        });
    }
    fn identities(
        game: &mut crate::game::ClientGame<'_>,
        point: Point,
        remove: bool,
    ) -> Vec<(u32, sunrise_sim::join_seq::JoinSeq)> {
        macro_rules! rows {
            ($list:expr) => {{
                if remove {
                    let _ = $list.remove(1);
                }
                $list.iter().map(|e| (e.core.id, e.core.join)).collect()
            }};
        }
        match point {
            Point::Falling => rows!(game.entities.falling),
            Point::Projectile => rows!(game.entities.projectiles),
            Point::Trident => rows!(game.entities.tridents),
            Point::RemoteRocket | Point::OwnRocket => rows!(game.entities.rockets),
        }
    }
    struct Case {
        point: Point,
        spawn: Spawn,
        position: fn(&crate::game::ClientGame<'_>) -> Vec3,
    }
    #[test]
    #[ignore = "daily"]
    fn remote_lift_restores_each_nested_spawn_without_ticking_it_early() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.common.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                .unwrap();
            for case in [
                Case {
                    point: Point::Falling,
                    spawn: falling,
                    position: |g| {
                        g.entities
                            .falling
                            .iter()
                            .find(|e| e.core.id == ID)
                            .unwrap()
                            .core
                            .position
                    },
                },
                Case {
                    point: Point::Projectile,
                    spawn: projectile,
                    position: |g| {
                        g.entities
                            .projectiles
                            .iter()
                            .find(|e| e.core.id == ID)
                            .unwrap()
                            .core
                            .position
                    },
                },
                Case {
                    point: Point::Trident,
                    spawn: trident,
                    position: |g| {
                        g.entities
                            .tridents
                            .iter()
                            .find(|e| e.core.id == ID)
                            .unwrap()
                            .core
                            .position
                    },
                },
                Case {
                    point: Point::RemoteRocket,
                    spawn: rocket,
                    position: |g| {
                        g.entities
                            .rockets
                            .iter()
                            .find(|e| e.core.id == ID)
                            .unwrap()
                            .core
                            .position
                    },
                },
            ] {
                game.clear_remote_projectiles();
                for id in [71, 72, 73] {
                    (case.spawn)(game, id);
                }
                let mut expected = identities(game, case.point, true);
                with_spawn(case.point, case.spawn, || {
                    game.tick_remote_projectiles(|_, at| at)
                });
                assert_eq!(
                    (case.position)(game),
                    AT,
                    "{:?} ticked during its spawn pass",
                    case.point
                );
                let actual = identities(game, case.point, false);
                expected.push(*actual.iter().find(|e| e.0 == ID).unwrap());
                assert_eq!(
                    actual, expected,
                    "{:?} whole-list identity/order",
                    case.point
                );
                game.tick_remote_projectiles(|_, at| at);
                assert!(
                    (case.position)(game).x > AT.x,
                    "{:?} missed the next pass",
                    case.point
                );
            }
        });
    }
    #[test]
    #[ignore = "daily"]
    fn own_rocket_lift_keeps_a_new_attachment_until_the_next_pass() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let (client, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(client, "NestedRocket").unwrap();
            game.client.remote.as_mut().unwrap().entity_id = 99;
            game.player = Some(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                Vec3::new(20.0, 80.0, 20.0),
            ));
            game.common.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                .unwrap();
            for id in [7, 8, 9] {
                own_rocket(game, id);
            }
            let mut expected = identities(game, Point::OwnRocket, true);
            with_spawn(Point::OwnRocket, own_rocket, || game.tick_own_rockets());
            assert_eq!(
                game.entities
                    .rockets
                    .iter()
                    .find(|r| r.core.id == ID)
                    .unwrap()
                    .core
                    .position,
                AT
            );
            let actual = identities(game, Point::OwnRocket, false);
            expected.push(*actual.iter().find(|e| e.0 == ID).unwrap());
            assert_eq!(actual, expected);
            game.tick_own_rockets();
            assert_ne!(
                game.entities
                    .rockets
                    .iter()
                    .find(|r| r.core.id == ID)
                    .unwrap()
                    .core
                    .position,
                AT
            );
        });
    }
    #[test]
    #[ignore = "daily"]
    fn remote_projectiles_told_restores_fifo_and_tracks_write_stamps() {
        use sunrise_sim::join_seq::residency::{Change, Kind};
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.clear_remote_projectiles();
            game.client_reset_entity_residency();
            projectile(game, 71);
            trident(game, 72);
            let journal = game.common.resident_entities.table.borrow().producer();
            let mut events = Vec::new();
            journal.drain_into(&mut events);
            events.clear();
            let mut read_only = None;
            let mut trident_write = None;
            game.with_lifted_remote_projectiles(
                |_, _| {},
                |game, projectiles, tridents| {
                    let (projectiles, tridents, first) =
                        game.remote_projectiles_told(projectiles, tridents, |g| {
                            let _ = (
                                g.common.entities.projectiles.len(),
                                g.common.entities.tridents.len(),
                            );
                        });
                    read_only = Some(first);
                    let (projectiles, tridents, second) =
                        game.remote_projectiles_told(projectiles, tridents, |g| {
                            g.common.entities.tridents.for_each_mut(|_| {});
                        });
                    trident_write = Some(second);
                    (projectiles, tridents)
                },
            );
            assert_eq!(read_only, Some((false, false)));
            assert_eq!(trident_write, Some((false, true)));
            journal.drain_into(&mut events);
            let markers: Vec<_> = events
                .into_iter()
                .map(|event| (event.owner.kind, event.change))
                .collect();
            assert_eq!(
                markers,
                [
                    (Kind::Projectile, Change::Lifted),
                    (Kind::Trident, Change::Lifted),
                    (Kind::Projectile, Change::Restored),
                    (Kind::Trident, Change::Restored),
                    (Kind::Projectile, Change::Lifted),
                    (Kind::Trident, Change::Lifted),
                    (Kind::Projectile, Change::Restored),
                    (Kind::Trident, Change::Restored),
                    (Kind::Projectile, Change::Lifted),
                    (Kind::Trident, Change::Lifted),
                    (Kind::Projectile, Change::Restored),
                    (Kind::Trident, Change::Restored),
                ]
            );
        });
    }
}

#[cfg(test)]
mod firework_attach_high_bit_tests {
    use super::*;
    use sunrise_protocol::entity_data::serializer;

    /// A player id above `i32::MAX` as the wire's unsigned int holds it.
    const ME: u32 = 0x8000_0002;
    const ROCKET: u32 = 7;

    fn set_attachment(game: &mut crate::game::ClientGame<'_>, value: i32) {
        game.remote_projectile_data(
            ROCKET as i32,
            &[(9, serializer::OPTIONAL_UNSIGNED_INT, Value::Id(value))],
        );
    }

    fn attached(game: &crate::game::ClientGame<'_>) -> Option<u32> {
        game.common
            .entities
            .rockets
            .iter()
            .find(|rocket| rocket.core.id == ROCKET)
            .unwrap()
            .attached_to
    }

    /// `handleSetEntityData`'s `DATA_ATTACHED_TO_TARGET` (the stored id plus one, 0 for
    /// none) keeps the whole unsigned id: `i32::MIN` is `0x7fff_ffff` plus one, and a
    /// rocket attached to `0x8000_0002` is the local player's.
    #[test]
    #[ignore = "daily"]
    fn attached_rocket_metadata_keeps_high_bit_ids() {
        // The platform's init array only installs under `deps/`; a test binary elsewhere in
        // the target tree (and `--exact` runs) needs it explicitly, as `install` is idempotent.
        mod_platform::__private::test_platform::install();
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let (client, _server) = sunrise_protocol::connection::Pipe::pair();
            game.connect_local(client, "HighBitRocket").unwrap();
            game.client.remote.as_mut().unwrap().entity_id = ME as i32;
            game.common.entities.rockets.push(
                sunrise_gameplay_common::game::fireworks::Rocket::remote(
                    ROCKET,
                    Vec3::ZERO,
                    Vec3::ZERO,
                ),
            );

            set_attachment(game, 0);
            assert_eq!(attached(game), None, "0 clears the attachment");

            set_attachment(game, i32::MIN);
            assert_eq!(attached(game), Some(0x7fff_ffff));

            set_attachment(game, ME.wrapping_add(1) as i32);
            assert_eq!(attached(game), Some(ME));
            assert_eq!(
                attached(game),
                Some(game.client.remote.as_ref().unwrap().entity_id as u32),
                "the rocket attached to 0x8000_0002 is the local player's"
            );
        });
    }
}

#[cfg(all(test, feature = "client"))]
mod tnt_block_state_sync_tests {
    use super::*;
    use crate::game::ClientGame;
    use sunrise_core::nbt::Tag;
    use sunrise_protocol::{
        entity_data::serializer,
        packets::play::{self, Clientbound as C},
    };
    use sunrise_world::registry::BlockRegistry;

    #[test]
    fn tnt_block_state_maps_default_air_and_custom_states() {
        let unstable = Tag::compound([
            ("id", Tag::String("minecraft:tnt".into())),
            (
                "properties",
                Tag::compound([("unstable", Tag::String("true".into()))]),
            ),
        ]);
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(sunrise_world::DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    Tag::String("minecraft:air".into()),
                    Tag::String("minecraft:tnt".into()),
                    Tag::String("minecraft:stone".into()),
                    unstable,
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("minecraft:tnt", Tag::Int(1)),
                    ("minecraft:stone", Tag::Int(2)),
                ]),
            ),
        ]))
        .unwrap();

        assert_eq!(
            tnt_block_state(BlockStateId(2), &registry),
            Some(BlockStateId(2))
        );
        assert_eq!(
            tnt_block_state(BlockStateId(3), &registry),
            Some(BlockStateId(3))
        );
        assert_eq!(tnt_block_state(BlockStateId(1), &registry), None);
        assert_eq!(
            tnt_block_state(BlockStateId(0), &registry),
            Some(BlockStateId(0))
        );
    }

    #[test]
    #[ignore = "daily"]
    fn primed_tnt_block_state_syncs_from_packet_to_client_replica() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            concat!(
                module_path!(),
                "::primed_tnt_block_state_syncs_from_packet_to_client_replica"
            )
            .split_once("::")
            .unwrap()
            .1,
            "SUNRISE_TNT_BLOCK_STATE_SYNC_CLIENT_CHILD",
            &["tnt-replica"],
        ) {
            return;
        }
        let root = crate::prepared_test_root::prepared_root(&[
            sunrise_core::prepared_test_support::STREAMING_INPUTS,
            sunrise_core::prepared_test_support::SERVER_INPUTS,
            &["entity-models.json", "gameplay-facts.json"],
        ]);
        crate::game::native_entity_refs::tests::with_game_role_client(
            root,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
            |game| {
                use std::time::{Duration, Instant};
                use sunrise_client_lib::{multiplayer::Screen, title::Mode};
                use sunrise_protocol::{
                    connection::Connection,
                    packets::{Empty, configuration as cfg, play::Serverbound as S},
                };

                let connect = |game: &mut ClientGame<'_>| {
                    let mut server = Connection::local(
                        crate::game::client_side::native_client_session::tests::logged_client(game),
                    );
                    server
                        .reader
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    crate::game::client_side::native_client_session::tests::finish_login(
                        game,
                        &mut server,
                    );
                    server
                        .reader
                        .set_read_timeout(Some(Duration::from_millis(20)))
                        .unwrap();
                    server
                };
                let sync_ping = |game: &mut ClientGame<'_>, server: &mut Connection, ping: i32| {
                    server
                        .send(&C::Ping(cfg::Ping { id: ping }).encode())
                        .unwrap();
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while Instant::now() < deadline {
                        game.poll_remote().unwrap();
                        while let Ok((id, body)) = server.recv() {
                            if matches!(S::decode(id, &body), Ok(S::Pong(p)) if p.id == ping) {
                                return;
                            }
                        }
                        std::thread::yield_now();
                    }
                    panic!("client did not answer Ping({ping})");
                };
                let assert_decoder_disconnect =
                    |game: &mut ClientGame<'_>,
                     server: &mut Connection,
                     forbidden_pong: Option<i32>| {
                        let mut saw_forbidden_pong = false;
                        let deadline = Instant::now() + Duration::from_secs(5);
                        while game.client.remote.is_some() && Instant::now() < deadline {
                            game.poll_remote().unwrap();
                            while let Ok((id, body)) = server.recv() {
                                if let Some(ping) = forbidden_pong
                                    && matches!(S::decode(id, &body), Ok(S::Pong(p)) if p.id == ping)
                                {
                                    saw_forbidden_pong = true;
                                }
                            }
                            std::thread::yield_now();
                        }
                        assert!(
                            game.client.remote.is_none(),
                            "invalid BLOCK_STATE wire id must disconnect the session"
                        );
                        assert!(
                            !saw_forbidden_pong,
                            "bundle trailing Ping must not run after BLOCK_STATE decode error"
                        );
                        let Some(Mode::Multiplayer(Screen::Disconnected { reason, .. })) =
                            game.client.title.0.as_ref().map(|t| &t.mode)
                        else {
                            panic!("missing Disconnected screen after invalid BLOCK_STATE decode");
                        };
                        assert_ne!(
                            reason.translation_key(),
                            Some("disconnect.packetError"),
                            "invalid BLOCK_STATE must fail at wire decode, not handler level"
                        );
                        assert!(
                            reason.plain().contains(
                                "io.netty.handler.codec.DecoderException: Failed to decode packet 'clientbound/minecraft:set_entity_data'"
                            ),
                            "unexpected disconnect reason: {}",
                            reason.plain()
                        );
                    };

                let mut server = connect(game);
                let tnt_kind = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:entity_type")
                    .unwrap()
                    .id("minecraft:tnt")
                    .unwrap();
                let id = 420_i32;
                server
                    .send(
                        &C::AddEntity(play::AddEntity {
                            id,
                            uuid: 0x6870_0001,
                            kind: tnt_kind,
                            position: [4.5, 64.0, 4.5],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        })
                        .encode(),
                    )
                    .unwrap();
                sync_ping(game, &mut server, 1);

                let registry = game.common.pack.assets.registry;
                let default_tnt = registry.default_state("minecraft:tnt").unwrap();
                let mut unstable_state = registry.state(default_tnt).unwrap().clone();
                unstable_state
                    .properties
                    .insert("unstable".into(), "true".into());
                let unstable_tnt = registry.id(&unstable_state).unwrap();
                let stone = registry.default_state("minecraft:stone").unwrap();
                let air = registry.default_state("minecraft:air").unwrap();
                let out_of_range = registry.len() as i32;
                assert_ne!(stone, default_tnt);
                assert_ne!(unstable_tnt, default_tnt);

                fn tnt<'a>(
                    game: &'a ClientGame<'_>,
                    id: i32,
                ) -> &'a sunrise_gameplay_common::game::tnt_common::PrimedTnt {
                    game.common
                        .entities
                        .tnts
                        .iter()
                        .find(|t| t.core.id == id as u32)
                        .expect("client replica primed TNT")
                }
                assert_eq!(tnt(game, id).block_state, None);
                assert_eq!(
                    tnt(game, id).block_state_nbt(registry),
                    Tag::String("minecraft:tnt".into())
                );

                server
                    .send(
                        &C::SetEntityData(play::SetEntityData {
                            id,
                            values: vec![
                                (8, serializer::INT, Value::Int(35)),
                                (9, serializer::BLOCK_STATE, Value::Id(stone.0 as i32)),
                            ],
                        })
                        .encode(),
                    )
                    .unwrap();
                sync_ping(game, &mut server, 2);
                assert_eq!(tnt(game, id).fuse, 35);
                assert_eq!(tnt(game, id).block_state, Some(stone));
                assert_eq!(
                    tnt(game, id).block_state_nbt(registry),
                    Tag::String("minecraft:stone".into())
                );

                // Non-default TNT blockstate property (`unstable=true`) is preserved.
                server
                    .send(
                        &C::SetEntityData(play::SetEntityData {
                            id,
                            values: vec![(
                                9,
                                serializer::BLOCK_STATE,
                                Value::Id(unstable_tnt.0 as i32),
                            )],
                        })
                        .encode(),
                    )
                    .unwrap();
                sync_ping(game, &mut server, 3);
                assert_eq!(tnt(game, id).block_state, Some(unstable_tnt));

                // Air (`0`) is an explicit non-default block state, distinct from `minecraft:tnt`.
                server
                    .send(
                        &C::SetEntityData(play::SetEntityData {
                            id,
                            values: vec![(9, serializer::BLOCK_STATE, Value::Id(air.0 as i32))],
                        })
                        .encode(),
                    )
                    .unwrap();
                sync_ping(game, &mut server, 4);
                assert_eq!(tnt(game, id).block_state, Some(air));
                assert_eq!(
                    tnt(game, id).block_state_nbt(registry),
                    Tag::String("minecraft:air".into())
                );

                // Reverting to default TNT maps back to `None`.
                server
                    .send(
                        &C::SetEntityData(play::SetEntityData {
                            id,
                            values: vec![(
                                9,
                                serializer::BLOCK_STATE,
                                Value::Id(default_tnt.0 as i32),
                            )],
                        })
                        .encode(),
                    )
                    .unwrap();
                sync_ping(game, &mut server, 5);
                assert_eq!(tnt(game, id).block_state, None);
                assert_eq!(
                    tnt(game, id).block_state_nbt(registry),
                    Tag::String("minecraft:tnt".into())
                );

                // Viewed-level `SetEntityData` runs also enforce the active block-state upper bound
                // so out-of-range positive IDs cannot be stored in viewed entities.
                std::sync::Arc::make_mut(&mut game.client.remote.as_mut().unwrap().registries)
                    .registries
                    .entry("minecraft:dimension_type".into())
                    .or_default()
                    .push(("minecraft:the_nether".into(), None));
                let viewed_payload = |raw: &[u8]| -> Vec<u8> {
                    let mut r = sunrise_protocol::buf::Reader::new(raw);
                    let pkt_id = r.varint().unwrap();
                    match C::decode(pkt_id, r.rest()).unwrap() {
                        C::CustomPayload(p) => p.data,
                        other => panic!("expected CustomPayload, got {other:?}"),
                    }
                };
                let viewed_level =
                    sunrise_protocol::viewed_levels::Level::Bound { slot: 0, epoch: 1 };
                let open_viewed = viewed_payload(&sunrise_protocol::viewed_levels::open(
                    viewed_level,
                    4,
                    &play::SpawnInfo {
                        dimension_type: 0,
                        dimension: "minecraft:the_nether".into(),
                        seed: 1,
                        game_type: 0,
                        previous_game_type: None,
                        debug: false,
                        flat: false,
                        last_death: None,
                        portal_cooldown: 0,
                        sea_level: 63,
                    },
                ));
                game.route_viewed_levels(&open_viewed).unwrap();
                let mut valid_viewed_run = sunrise_protocol::viewed_levels::Run::new(
                    viewed_level,
                    &C::AddEntity(play::AddEntity {
                        id: 90,
                        uuid: 90,
                        kind: tnt_kind,
                        position: [0.5, 64.0, 0.5],
                        velocity: [0.0; 3],
                        pitch: 0,
                        yaw: 0,
                        head_yaw: 0,
                        data: 0,
                    })
                    .encode(),
                )
                .unwrap();
                valid_viewed_run
                    .push(
                        &C::SetEntityData(play::SetEntityData {
                            id: 90,
                            values: vec![(9, serializer::BLOCK_STATE, Value::Id(stone.0 as i32))],
                        })
                        .encode(),
                    )
                    .unwrap();
                game.route_viewed_levels(&viewed_payload(&valid_viewed_run.finish()))
                    .unwrap();
                assert_eq!(
                    game.client
                        .remote
                        .as_ref()
                        .unwrap()
                        .viewed
                        .get(0)
                        .unwrap()
                        .entities
                        .get(90)
                        .unwrap()
                        .values
                        .get(&9),
                    Some(&(serializer::BLOCK_STATE, Value::Id(stone.0 as i32)))
                );
                let bad_viewed_run = sunrise_protocol::viewed_levels::Run::new(
                    viewed_level,
                    &C::SetEntityData(play::SetEntityData {
                        id: 90,
                        values: vec![(9, serializer::BLOCK_STATE, Value::Id(out_of_range))],
                    })
                    .encode(),
                )
                .unwrap();
                assert_eq!(
                    game.route_viewed_levels(&viewed_payload(&bad_viewed_run.finish())),
                    Err(
                        crate::game::client_side::viewed_worlds::routing::RouteError::Codec(
                            sunrise_protocol::viewed_levels::ViewedLevelsError::MalformedPacket(
                                sunrise_protocol::ids::play::clientbound::SET_ENTITY_DATA,
                            )
                        )
                    )
                );
                assert_eq!(
                    game.client
                        .remote
                        .as_ref()
                        .unwrap()
                        .viewed
                        .get(0)
                        .unwrap()
                        .entities
                        .get(90)
                        .unwrap()
                        .values
                        .get(&9),
                    Some(&(serializer::BLOCK_STATE, Value::Id(stone.0 as i32)))
                );

                // Invalid BLOCK_STATE id for a present entity fails wire decoding before bundle
                // assembly (`IdMap.byIdOrThrow` -> DecoderException), never delivering the bundle.
                // Frame the full bundle into one buffer so the receive thread closing immediately
                // after the invalid frame cannot race a trailing write with BrokenPipe.
                let mut wire = Vec::new();
                for packet in [
                    C::BundleDelimiter(Empty),
                    C::SetEntityData(play::SetEntityData {
                        id,
                        values: vec![
                            (8, serializer::INT, Value::Int(12)),
                            (9, serializer::BLOCK_STATE, Value::Id(out_of_range)),
                        ],
                    }),
                    C::Ping(cfg::Ping { id: 99 }),
                    C::BundleDelimiter(Empty),
                ] {
                    let contents = server.writer.contents(&packet.encode()).unwrap();
                    server.writer.frame_into(&contents, &mut wire);
                }
                server.writer.write_raw(&wire).unwrap();
                assert_decoder_disconnect(game, &mut server, Some(99));

                // Invalid BLOCK_STATE ids addressed to an absent entity also fail wire decoding
                // before entity lookup.
                for invalid in [-5_i32, out_of_range] {
                    let mut server = connect(game);
                    server
                        .send(
                            &C::SetEntityData(play::SetEntityData {
                                id: 9999,
                                values: vec![(9, serializer::BLOCK_STATE, Value::Id(invalid))],
                            })
                            .encode(),
                        )
                        .unwrap();
                    assert_decoder_disconnect(game, &mut server, None);
                }
            },
        );
    }
}
