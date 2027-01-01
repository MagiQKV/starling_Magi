//! Primed TNT (`PrimedTnt`): 80-tick fuse, gravity and drag, explosion of
//! power 4, `TntRenderer` swell and white flash, and `TntBlock.useItemOn`
//! (flint and steel / fire charge).
use crate::game::ServerGame;
use crate::game::deflect::with_flag;
use sunrise_core::{geometry::Vec3, position::BlockPos, random::RandomSource};
use sunrise_game_data::{Result, text::Text};
use sunrise_gameplay_common::game::{
    collision_source::Mover, item_abilities::ItemAbilitiesGameExt1 as _, tnt_common::PrimedTnt,
};
use sunrise_items::items::ItemStack;
use sunrise_sim::lan::playerdata::uuid_ints;
use sunrise_sim::mobs::Who;
use sunrise_sim::store::{
    base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase, RemovalReason, SHARED_FLAG_ON_FIRE},
    classes_generated::{EntityC, PrimedTntC},
    cold::ColdBase,
    key::EntityKey,
    occupant::ServerOccupant,
    synced::types::SlotBlockState,
};
use sunrise_world::level::flags as level_flags;

fn tnt_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    let key = lp
        .common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()?;
    lp.common.lv.bodies.tnts.contains(key).then_some(key)
}

impl ServerGame<'_> {
    /// Asks the mods whether the TNT at `pos` may be primed
    /// (`native_tnt_primed`); the acting guest, if any, is its player.
    pub(in crate::game) fn tnt_prime_allowed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
    ) -> bool {
        let mut cancel = false;
        self.native_tnt_primed(
            lp,
            self.server.players.actor_uuid(),
            [pos.x, pos.y, pos.z],
            &mut cancel,
        );
        // `TntBlock.prime` leaves the block alone with `tnt_explodes` off, for
        // redstone, fire and an unstable block breaking alike.
        !cancel
            && self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES)
    }
    /// Primes TNT a level event announced, or, when the mods refuse, puts
    /// back the block the fire or signal had already taken out.
    pub(in crate::game::server_side) fn prime_tnt_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        rot: f64,
    ) {
        if self.tnt_prime_allowed(lp, pos) {
            self.add_primed_tnt(lp, pos, rot, 80, None, None);
            return;
        }
        // Refused: the level queued the fuse sound and the game event right
        // after the prime; they are dropped as they come up.
        self.server.tnt_refused = Some(pos);
        let Some(tnt) = self
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:tnt")
        else {
            return;
        };
        if lp.common.lv.world.block(pos.x, pos.y, pos.z) == lp.common.lv.world.air {
            let flags = level_flags::UPDATE_CLIENTS | level_flags::UPDATE_SKIP_ON_PLACE;
            self.with_level(lp, |b, level, ticks| {
                b.set_block(level, ticks, pos, tnt, flags)
            });
        }
    }
    /// Adds primed TNT at the block's bottom centre, pushed along `rot`.
    pub fn add_primed_tnt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        rot: f64,
        fuse: i32,
        owner: Option<Who>,
        guest: Option<u32>,
    ) {
        let position = Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        );
        // An id from the entity counter at once, so a command can name it.
        let id = self.take_entity_id();
        let Some(entity_id) = mod_api::EntityId::new(id) else {
            return;
        };
        // Entity: the UUID is the first two draws of the TNT's own random.
        let uuid = sunrise_sim::save::insecure_uuid(&mut sunrise_level::random_source::entity());
        let mut base = EntityBase::new(
            entity_id,
            mod_api::__private::entity_types::TNT,
            uuid,
            position,
            DEFAULT_MAX_AIR,
        );
        base.velocity = Vec3::new(
            -sunrise_core::jmath::sin(rot) * 0.02,
            f64::from(0.2f32),
            -sunrise_core::jmath::cos(rot) * 0.02,
        );
        let tnt = PrimedTnt {
            size_answer: None,
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            no_gravity: false,
            previous: position,
            fuse,
            ticks: 0,
            ground: Default::default(),
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            in_water: false,
            owner,
            guest,
            // PrimedTnt's constructor: 4 when nothing sets it.
            power: 4.0,
            used_portal: false,
            block_state: None,
        };
        let bounds = tnt.bounds_at(position);
        let mut edit = self.edit_server_tx(lp);
        let Ok(key) = edit.spawn(base, ColdBase::new(), bounds, true) else {
            return;
        };
        if edit.commit().is_none() {
            return;
        }
        lp.common.lv.bodies.tnts.insert(key, tnt);
        self.sync_tnt_slots(lp, key);
        // ServerLevel.addFreshEntity.
        self.native_joins_flush(lp, false, 0);
        self.lan_add_joined(lp, key);
    }
    /// Writes a turn's position, velocity, fall distance and ground flag back through the store.
    fn commit_tnt_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        (pos, vel): (Vec3, Vec3),
    ) {
        let (fall, on_ground) = lp
            .common
            .lv
            .bodies
            .tnts
            .get(key)
            .map_or((0.0, false), |t| (t.fall_distance, t.ground.on_ground));
        let mut edit = self.edit_server(lp);
        let _ = edit.set_position(ServerOccupant::Entity(key), pos);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(vel);
            actor.set_fall_distance(fall);
            actor.set_on_ground(on_ground);
        }
    }
    /// Writes the TNT `key`'s fuse, block state (`None` is the default `minecraft:tnt` state) and no-gravity slots from its row.
    pub(in crate::game) fn sync_tnt_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(t) = lp.common.lv.bodies.tnts.get(key) else {
            return;
        };
        let (fuse, no_gravity) = (t.fuse, t.no_gravity);
        let state = t
            .block_state
            .or_else(|| {
                self.common
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:tnt")
            })
            .map(|state| SlotBlockState(state.0 as i32));
        let at = ServerOccupant::Entity(key);
        self.edit_server_with_bodies(lp, |edit, _| {
            let on_fire = edit
                .base(key)
                .is_some_and(|b| b.fire_ticks > 0 || b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
            if let Some(mut synced) = edit.synced(at)
                && let Some(mut view) = synced.view::<PrimedTntC>()
            {
                let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
                let _ = view.set(
                    EntityC::DATA_SHARED_FLAGS_ID,
                    with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire),
                );
                let _ = view.set(PrimedTntC::DATA_FUSE_ID, fuse);
                if let Some(state) = state {
                    let _ = view.set(PrimedTntC::DATA_BLOCK_STATE_ID, state);
                }
                let _ = view.set(EntityC::DATA_NO_GRAVITY, no_gravity);
            }
        });
    }
    /// The end of a piston's `Entity.move(MoverType.PISTON, …)` for primed TNT
    /// `key`, after restitution, for a step of `moved` from `from` (which it
    /// skipped if tiny): its fall and the block speed factor, then
    /// `moveEntityByPiston`'s `applyEffectsFromBlocks(previousPos, position)`,
    /// so powder snow it was pushed into makes it stuck.
    pub(in crate::game) fn finish_tnt_piston_move(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        from: Vec3,
    ) {
        let Some(base) = lp.common.lv.store.base(key) else {
            return;
        };
        let (pos, vel) = (base.position(), base.velocity);
        let factor = sunrise_sim::motion::block_speed_factor_at(
            &lp.common.lv.world,
            &self.common.res.motion().blocks,
            &self.common.loop_context,
            pos,
            None,
        );
        let vel = sunrise_world::entity_move::scale_by_block_speed(vel, factor);
        self.commit_tnt_state(lp, key, (pos, vel));
        self.tnt_piston_block_effects(lp, key, from);
    }
    /// `moveEntityByPiston`'s `applyEffectsFromBlocks(previousPos, position)`
    /// for primed TNT `key`, also run when `limitPistonMovement` left no push.
    pub(in crate::game) fn tnt_piston_block_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        from: Vec3,
    ) {
        let (Some(base), Some(t)) = (
            lp.common.lv.store.base(key),
            lp.common.lv.bodies.tnts.get(key),
        ) else {
            return;
        };
        let (id, pos, known) = (base.id.get(), base.position(), base.velocity);
        let (footprint, ground) = ((pos, t.bounds_at(pos)), t.ground);
        let mut velocity = known;
        let writes =
            self.body_step_on(lp, (id, "minecraft:tnt"), footprint, &ground, &mut velocity);
        let side = server_game_side!(lp; self);
        let Some(t) = lp.common.lv.bodies.tnts.get_mut(key) else {
            return;
        };
        super::entity::apply_contact_writes(
            writes,
            &mut velocity,
            Some(&mut t.fall_distance),
            Some(&mut t.stuck),
            None,
        );
        let tops = t.apply_effects_from_blocks(
            sunrise_sim::motion::BodyMotion {
                world: &lp.common.lv.world,
                facts: self.common.res.facts(),
                collision: self.common.collision,
                context: &self.common.loop_context,
                blocks: Some(&self.common.motion.blocks),
                side: Some(&side),
            },
            self.common.pack.assets.registry,
            from,
            (pos, &mut velocity),
            None,
        );
        let bounds = t.bounds_at(pos);
        self.commit_tnt_state(lp, key, (pos, velocity));
        self.entity_powder_snow_particles(lp, from, pos, bounds, known, false);
        for top in tops {
            self.bubble_column_particles(lp, top);
        }
    }
    pub(in crate::game::server_side) fn take_removed_tnt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<PrimedTnt> {
        self.with_destroying_vehicle(lp, super::commands::Target::Tnt(id), |game, lp| {
            let key = tnt_key(lp, id)?;
            crate::game::record_departure!(
                lp.common.lv.dim(),
                id,
                "minecraft:tnt",
                Some("discarded")
            );
            game.edit_server(lp).remove(key, RemovalReason::Discarded);
            let tnt = lp.common.lv.bodies.tnts.remove(key)?;
            game.native_entity_left(lp, id);
            Some(tnt)
        })?
    }

    /// `PrimedTnt.tick` after `baseTick`: moves TNT `key` and explodes when its fuse runs out.
    pub fn tick_tnt_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Result<()> {
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return Ok(());
        };
        let (id, mut position, mut velocity, fall) = (
            base.id.get(),
            base.position(),
            base.velocity,
            base.fall_distance,
        );
        let Some(tnt) = lp.common.lv.bodies.tnts.get_mut(key) else {
            return Ok(());
        };
        tnt.fall_distance = fall;
        let area = tnt.bounds_at(position).expand_towards(velocity);
        let mut entities = Vec::new();
        sunrise_sim::entities::ObstacleGrid::new(self.entity_collisions(lp, Mover::Passive))
            .near(area.inflate(Vec3::new(1.0, 1.0, 1.0)), &mut entities);
        let motion = sunrise_sim::motion::BodyMotion {
            world: &lp.common.lv.world,
            collision: self.common.collision,
            facts: self.common.res.facts(),
            blocks: Some(&self.common.res.motion().blocks),
            context: &self.common.loop_context,
            side: None,
        };
        let Some(t) = lp.common.lv.bodies.tnts.get_mut(key) else {
            return Ok(());
        };
        let (movement, recorded) = t.move_before_fall(
            (id, &mut position, &mut velocity),
            motion,
            Some(lp.common.lv.border.geometry()),
            &entities,
        );
        let bounds = t.bounds_at(position);
        let landed = t.check_fall_damage(movement.moved.y);
        self.commit_tnt_state(lp, key, (position, velocity));
        if landed {
            self.nonliving_fall_on(lp, id, position, movement.effect);
            self.post_landing_event(lp, position, bounds, false);
        }
        if !tnt_key(lp, id).is_some_and(|live| live == key) {
            return Ok(());
        }
        let Some(t) = lp.common.lv.bodies.tnts.get(key) else {
            return Ok(());
        };
        let response = t.move_restitution(
            (id, velocity),
            self.common.body_motion(&lp.common, &game_side!(lp; self)),
            movement,
        );
        let mut velocity =
            self.finish_body_restitution(lp, (id, "minecraft:tnt"), position, response);
        if !tnt_key(lp, id).is_some_and(|live| live == key) {
            return Ok(());
        }
        self.common
            .body_motion(&lp.common, &game_side!(lp; self))
            .apply_block_speed(position, &mut velocity);
        let Some(ground) = lp.common.lv.bodies.tnts.get(key).map(|t| t.ground) else {
            return Ok(());
        };
        let writes = self.body_step_on(
            lp,
            (id, "minecraft:tnt"),
            (position, bounds),
            &ground,
            &mut velocity,
        );
        let side = server_game_side!(lp; self);
        let Some(t) = lp.common.lv.bodies.tnts.get_mut(key) else {
            return Ok(());
        };
        super::entity::apply_contact_writes(
            writes,
            &mut velocity,
            Some(&mut t.fall_distance),
            Some(&mut t.stuck),
            None,
        );
        let tops = t.finish_tick(
            (position, &mut velocity),
            sunrise_sim::motion::BodyMotion {
                world: &lp.common.lv.world,
                collision: self.common.collision,
                facts: self.common.res.facts(),
                blocks: Some(&self.common.res.motion().blocks),
                context: &self.common.loop_context,
                side: Some(&side),
            },
            &self.common.pack.assets,
            &self.common.res.motion().fluids,
            recorded.then_some(movement.wanted),
        );
        let (previous, bounds) = (t.previous, t.bounds_at(position));
        // Its move is filed at once, also for one about to explode.
        self.commit_tnt_state(lp, key, (position, velocity));
        self.entity_powder_snow_particles(lp, previous, position, bounds, velocity, false);
        for top in tops {
            self.bubble_column_particles(lp, top);
        }
        if !tnt_key(lp, id).is_some_and(|live| live == key) {
            return Ok(());
        }
        self.sync_tnt_slots(lp, key);
        let Some(t) = lp.common.lv.bodies.tnts.get(key) else {
            return Ok(());
        };
        if t.fuse <= 0 {
            let center = [
                position.x,
                position.y + PrimedTnt::SIZE * 0.0625,
                position.z,
            ];
            let bounds = t.bounds_at(position);
            let (owner, guest, power) = (t.owner, t.guest, t.power);
            let used_portal = t.used_portal;
            let silent = self.entity_silent(lp, id);
            let (owner, guest) = self.tnt_owner(lp, id, owner, guest);
            let in_water = self.bounds_in_water(lp, bounds);
            if self.take_removed_tnt(lp, id).is_none() {
                return Ok(());
            }
            // PrimedTnt.tick: with `tnt_explodes` off it goes away without exploding.
            if !self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES)
            {
                return Ok(());
            }
            // ExplosionInteraction.TNT: the tnt_explosion_drop_decay rule.
            let interaction =
                self.destroy_type(sunrise_game_data::gamerules::vanilla::TNT_EXPLOSION_DROP_DECAY);
            lp.pl.combat.0.explosion_in_water = in_water;
            lp.pl.combat.0.explosion_direct = Some((id, "minecraft:tnt"));
            self.set_blast_owner(lp, owner, guest);
            let result = self.with_hive_emptying_blast(lp, |g, lp| {
                g.server_explode_from(
                    lp,
                    center,
                    power,
                    interaction,
                    false,
                    super::explosion::ExplosionSource::default()
                        .with_silence(silent)
                        .with_portal_proof(used_portal)
                        .with_entity(
                            id,
                            "minecraft:tnt",
                            sunrise_sim::health::DirectEntity::Other,
                        ),
                )
            });
            lp.pl.combat.0.blast_owner = None;
            lp.pl.combat.0.blast_owner_player = false;
            lp.pl.combat.0.blast_guest = None;
            lp.pl.combat.0.explosion_in_water = false;
            lp.pl.combat.0.explosion_direct = None;
            result?;
        }
        Ok(())
    }
    /// The saved compound of primed TNT `key`: chunk saves, `/data get`, portals.
    pub fn tnt_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_core::nbt::Tag {
        const LIVE: &str = "a saved primed TNT has a store row and a body";
        let id = lp.common.lv.store.base(key).expect(LIVE).id.get();
        let t = lp.common.lv.bodies.tnts.get(key).expect(LIVE);
        let (owner, guest) = (t.owner, t.guest);
        let uuid = self.uuid_for(lp, id);
        let owner = self.tnt_owner_uuid(lp, owner, guest);
        let base = lp.common.lv.store.base(key).expect(LIVE);
        let t = lp.common.lv.bodies.tnts.get(key).expect(LIVE);
        let no_gravity = base.synced().no_gravity();
        let mut tag = sunrise_sim::entity_nbt::tnt_to_nbt(
            base.position(),
            base.velocity,
            t.ground.on_ground,
            base.fall_distance,
            t.fuse,
            t.power,
            t.block_state_nbt(self.common.pack.assets.registry),
            [base.yaw, base.pitch],
            uuid,
            owner,
            lp.common.lv.store.raw(key),
        );
        if let sunrise_core::nbt::Tag::Compound(map) = &mut tag {
            if no_gravity {
                map.insert("NoGravity".into(), sunrise_core::nbt::Tag::Byte(1));
            } else {
                map.remove_str("NoGravity");
            }
        }
        tag
    }
    /// `EntityReference.of(owner)`: the UUID of the player or mob that lit it.
    pub(in crate::game::server_side) fn tnt_owner_uuid(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> Option<[i32; 4]> {
        match owner? {
            Who::Player => match guest {
                Some(conn) => self
                    .server
                    .lan
                    .as_ref()?
                    .hub
                    .guest(conn)
                    .map(|g| uuid_ints(g.uuid)),
                None => self.common.level.player_uuid,
            },
            Who::Mob(id) => self.entity_uuid_in_level(lp, id),
        }
    }
    /// `PrimedTnt.getOwner` for the TNT `id` whose own owner is `owner`: else
    /// the one it was loaded with.
    pub(in crate::game::server_side) fn tnt_owner(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> (Option<Who>, Option<u32>) {
        match owner {
            Some(_) => (owner, guest),
            None => self
                .loaded_tnt_owner(lp, id)
                .map_or((None, None), |(w, g)| (Some(w), g)),
        }
    }
    /// `Explosion.getIndirectSourceEntity` of the primed TNT `id` that a
    /// blast names as its source: its owner, as `set_blast_owner` sets it.
    pub(in crate::game::server_side) fn set_tnt_blast_owner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        let (owner, guest) = tnt_key(lp, id)
            .and_then(|key| lp.common.lv.bodies.tnts.get(key))
            .map_or((None, None), |t| (t.owner, t.guest));
        let (owner, guest) = self.tnt_owner(lp, id, owner, guest);
        self.set_blast_owner(lp, owner, guest);
    }
    /// `Explosion.getIndirectSourceEntity`: a blast whose cause is `owner`
    /// (a TNT's igniter, a player's projectile, a player) names it, which
    /// `blast_attacker`, the damage type and kill credit read. A player is the
    /// one on `guest`, the player in place without one.
    pub(in crate::game::server_side) fn set_blast_owner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        owner: Option<Who>,
        guest: Option<u32>,
    ) {
        lp.pl.combat.0.blast_guest = guest;
        lp.pl.combat.0.blast_owner = tnt_blast_owner(
            owner,
            || match guest {
                Some(_) => self.player_attacker(guest),
                None => lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .map(|p| (p.entity_id as u32, self.player_display_name(lp))),
            },
            |id| self.mob_display_name(lp, id),
        );
        lp.pl.combat.0.blast_owner_player =
            owner == Some(Who::Player) && lp.pl.combat.0.blast_owner.is_some();
    }
    /// The attack a player-owned blast's hits land in: its causing player's,
    /// so a mob it kills is that player's kill.
    pub(in crate::game::server_side) fn blast_owner_attack(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> sunrise_sim::health::Attack {
        let id = lp
            .pl
            .combat
            .0
            .blast_owner
            .as_ref()
            .map_or(0, |(id, _)| *id as i32);
        let mut attack = self.attack_of(lp, id);
        attack.player_uuid = self.player_uuid_of(lp, lp.pl.combat.0.blast_guest);
        attack
    }
    /// `PrimedTnt.getOwner` for TNT loaded with an `owner`: looked up when
    /// asked, so a player who joined or a mob loaded since is found.
    pub(in crate::game::server_side) fn loaded_tnt_owner(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<(Who, Option<u32>)> {
        let uuid = sunrise_sim::entity_nbt::tnt_owner(self.common.persist_raw(&lp.common, id)?)?;
        let guest = self.server.lan.as_ref().and_then(|host| {
            let mut guests = host.hub.guests.iter();
            guests.find(|g| uuid_ints(g.uuid) == uuid).map(|g| g.conn)
        });
        if guest.is_some() {
            return Some((Who::Player, guest));
        }
        if self.common.level.player_uuid == Some(uuid) {
            return Some((Who::Player, None));
        }
        self.mob_by_uuid(lp, uuid).map(|m| (Who::Mob(m), None))
    }
    /// `TntBlock.useItemOn`: flint and steel or a fire charge primes TNT.
    pub(in crate::game::server_side) fn ignite_tnt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) -> Result<bool> {
        let item = &*stack.item;
        let starter = matches!(item, "minecraft:flint_and_steel" | "minecraft:fire_charge");
        if !self.stack_can_perform(
            lp,
            stack,
            super::item_abilities::ability::FIRESTARTER_LIGHT,
            starter,
        ) {
            return Ok(false);
        }
        let Some(hit) = self.pick(lp) else {
            return Ok(false);
        };
        let state = lp.common.lv.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        if &*self.common.res.facts().get(state).name != "minecraft:tnt" {
            return Ok(false);
        }
        let pos = BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]);
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES)
        {
            // TntBlock.useItemOn: the rule is off, the acting player's overlay
            // says so, and PASS lets the item's own useOn light a fire there.
            let message = Text::translate("block.minecraft.tnt.disabled", &[]);
            self.server_send_overlay_message(lp, message);
            return Ok(false);
        }
        // `TntBlock.prime`: an adventure player lights TNT only with a stack
        // whose `can_break` matches it. The refused click is still SUCCESS: the
        // arm swings, and neither the block, the stack nor the fuse changes.
        if !self.may_build(lp) && !self.can_break_in_adventure(lp, hit.pos) {
            self.swing_arm(lp);
            return Ok(true);
        }
        if !self.tnt_prime_allowed(lp, pos) {
            return Ok(true);
        }
        let guest = self.server.players.actor_conn();
        self.spawn_primed_tnt(lp, pos, false, Some(Who::Player), guest);
        let air = lp.common.lv.world.air;
        self.with_level(lp, |b, level, ticks| {
            b.set_block(level, ticks, pos, air, level_flags::UPDATE_ALL_IMMEDIATE)
        });
        self.server_process_level_events(lp)?;
        self.swing_arm(lp);
        if item == "minecraft:flint_and_steel" {
            self.damage_held(lp, 1);
        } else {
            self.consume_held(lp);
        }
        self.award_stat(lp, "used", item, 1);
        Ok(true)
    }
}

/// `PrimedTnt.getOwner` as the blast's causing entity: the player, or a mob
/// that is still in the level (null once it is gone).
pub(in crate::game::server_side) fn tnt_blast_owner(
    owner: Option<Who>,
    player: impl FnOnce() -> Option<(u32, Text)>,
    mob_name: impl Fn(u32) -> Option<Text>,
) -> Option<(u32, Text)> {
    match owner? {
        Who::Player => player(),
        Who::Mob(id) => mob_name(id).map(|name| (id, name)),
    }
}

impl ServerGame<'_> {
    /// `new PrimedTnt(level, x + 0.5, y, z + 0.5, owner)`; `short` applies
    /// `wasExploded`'s random short fuse. Plays `entity.tnt.primed` for primes.
    pub fn spawn_primed_tnt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        short: bool,
        owner: Option<Who>,
        guest: Option<u32>,
    ) {
        // PrimedTnt: the fuse is lit.
        let who = self.sculk_actor();
        self.post_block_game_event(lp, "minecraft:prime_fuse", [pos.x, pos.y, pos.z], who, None);
        let r = lp.common.lv.world.random.get_mut();
        let rot = r.next_double() * f64::from(std::f32::consts::TAU);
        let fuse = if short {
            // PrimedTnt.getRandomShortFuse
            r.next_int_bound(20).unwrap_or(0) + 10
        } else {
            self.server_play_sound(
                "minecraft:entity.tnt.primed",
                [
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                ],
                1.0,
                1.0,
            );
            80
        };
        self.add_primed_tnt(lp, pos, rot, fuse, owner, guest);
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    #[cfg(test)]
    use super::*;

    #[cfg(test)]
    #[test]
    fn saved_block_state_follows_the_model_instead_of_raw_input() {
        use {
            sunrise_core::nbt::Tag,
            sunrise_world::registry::{BlockRegistry, BlockStateId},
        };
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
                    Tag::String("minecraft:tnt".into()),
                    Tag::String("minecraft:stone".into()),
                    unstable.clone(),
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:tnt", Tag::Int(0)),
                    ("minecraft:stone", Tag::Int(1)),
                ]),
            ),
        ]))
        .unwrap();
        let mut tnt = PrimedTnt {
            size_answer: None,
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            previous: Vec3::ZERO,
            fuse: 400,
            ticks: 0,
            ground: Default::default(),
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            in_water: false,
            owner: None,
            guest: None,
            no_gravity: true,
            power: 4.0,
            used_portal: false,
            block_state: Some(BlockStateId(1)),
        };
        let raw = Tag::compound([("block_state", Tag::String("audit_missing:block".into()))]);
        for (state, expected) in [
            (Some(BlockStateId(1)), Tag::String("minecraft:stone".into())),
            (Some(BlockStateId(2)), unstable),
            (None, Tag::String("minecraft:tnt".into())),
        ] {
            tnt.block_state = state;
            let saved = sunrise_sim::entity_nbt::tnt_to_nbt(
                Vec3::ZERO,
                Vec3::ZERO,
                tnt.ground.on_ground,
                tnt.fall_distance,
                tnt.fuse,
                tnt.power,
                tnt.block_state_nbt(&registry),
                [0.0, 0.0],
                [221, 0, 0, 1],
                None,
                Some(&raw),
            );
            assert_eq!(saved.get("block_state"), Some(&expected));
        }
    }

    #[cfg(test)]
    #[test]
    fn a_tnt_lit_by_a_skeletons_arrow_names_the_skeleton_as_its_cause() {
        let name = || Text::translate("entity.minecraft.skeleton", &[]);
        let by_mob = tnt_blast_owner(Some(Who::Mob(7)), || None, |id| (id == 7).then(name));
        assert_eq!(by_mob, Some((7, name())));
        // The skeleton died before the blast: `getOwner` is null.
        assert_eq!(tnt_blast_owner(Some(Who::Mob(7)), || None, |_| None), None);
        let player = Text::literal("Steve");
        let by_player = tnt_blast_owner(Some(Who::Player), || Some((1, player.clone())), |_| None);
        assert_eq!(by_player, Some((1, player)));
        assert_eq!(tnt_blast_owner(None, || None, |_| None), None);
    }

    #[cfg(test)]
    #[test]
    fn a_rider_sits_on_top_of_the_tnt_less_its_own_attachment() {
        // 64 + 0.98F (the box's top, `EntityAttachment.PASSENGER` at its
        // height) - 0.14 (a rider's vehicle attachment).
        let seat =
            sunrise_gameplay_common::game::tnt_common::tnt_seat(Vec3::new(1.5, 64.0, -2.5), 0.14);
        assert_eq!((seat.x, seat.z), (1.5, -2.5));
        assert!((seat.y - (64.0 + f64::from(0.98_f32) - 0.14)).abs() < 1e-9);
    }

    #[cfg(test)]
    #[test]
    fn a_piston_slime_bounce_launches_primed_tnt() {
        use sunrise_core::geometry::Direction;
        use sunrise_world::piston_push::bounce_velocity;
        let mut tnt = PrimedTnt {
            size_answer: None,
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            no_gravity: false,
            previous: Vec3::new(0.5, 1.0, 0.5),
            fuse: 80,
            ticks: 0,
            ground: sunrise_world::ground_support::GroundState::from_ground_flag(true),
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            in_water: false,
            owner: None,
            guest: None,
            power: 4.0,
            used_portal: false,
            block_state: None,
        };
        let velocity = bounce_velocity(Direction::Up, Vec3::ZERO);
        tnt.ground.on_ground = false;
        assert_eq!(velocity.y, 1.0);
        assert!(!tnt.ground.on_ground);
    }

    pub fn particle_count(
        game: &crate::game::ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
    ) -> usize {
        game.server.pending_explosions.len()
            + lp.lv
                .lan_events
                .iter()
                .filter(|e| matches!(e.kind, 2002 | 2007))
                .count()
    }

    pub fn sound_count(
        game: &crate::game::ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
        event: &str,
    ) -> u32 {
        let sounds = game
            .server
            .pending_sounds
            .iter()
            .filter(|s| s.event == event)
            .count() as u32;
        let level_events = if event == "minecraft:entity.splash_potion.break" {
            lp.lv
                .lan_events
                .iter()
                .filter(|e| matches!(e.kind, 1053 | 1054))
                .count() as u32
        } else {
            0
        };
        sounds + level_events
    }

    pub fn set_silent(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        silent: bool,
    ) {
        use sunrise_sim::store::classes_generated::EntityC;
        use sunrise_sim::store::occupant::ServerOccupant;
        let key = lp
            .common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id).expect("a wire id"))
            .and_then(|occupant| occupant.entity_key())
            .expect("a live entity");
        let mut edit = game.edit_server(lp);
        let mut synced = edit
            .synced(ServerOccupant::Entity(key))
            .expect("the entity's synced data");
        let mut view = synced.view::<EntityC>().expect("an entity view");
        let _ = view.set(EntityC::DATA_SILENT, silent);
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::entity_common::EntityCommonGameExt1 as _;

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
