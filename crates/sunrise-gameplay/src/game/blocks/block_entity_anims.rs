//! The client side of animated block entities (`sunrise_client::block_entity_anim`):
//! their client tickers (`Level.tickBlockEntities` on the client level) and
//! the block events that drive them (`ClientboundBlockEventPacket` reaching
//! `BlockEntity.triggerEvent`). The renderer reads the resulting state through
//! [`Game::block_anim`] and [`Game::chest_lid`].
use crate::game::ServerGame;
use crate::game::block_entity_ticks::AnimPass;
use crate::game::commands::entity_key_of;
use crate::game::server_side::native_mob_refs::mob_key;
use sunrise_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use sunrise_gameplay_common::game::block_entity_anims_common::PLAYER;
use sunrise_level::fast_hash::FxHashSet;
use sunrise_level::{
    block_entity_ticks::{BellEntity, ConduitServer, Ticker, closer_to_center_than},
    shulker_box::{Shulker, ShulkerStatus},
};
use sunrise_level::{
    collisions::{SceneCollisions, no_collision_empty},
    containers::BlockEntity,
    effects::EffectInstance,
};
use sunrise_sim::mobs::{Damage, DamageKind, mob_read, mob_synced_ref};

impl ServerGame<'_> {
    /// A player opened (`open`) or closed the container at `key`: the opener
    /// count block event (`ContainerOpenersCounter` / `ShulkerBoxBlockEntity`
    /// `startOpen`/`stopOpen`) for chests, ender chests and shulker boxes,
    /// on both halves of a double chest (`CompoundContainer`). True when the
    /// count went from 0 to 1 or back to 0: the only moments the container
    /// plays its open or close sound.
    pub(in crate::game::server_side) fn container_opener_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        open: bool,
    ) -> bool {
        // Spectators never count as openers.
        !self.common.spectator(&lp.common) && self.container_openers_changed(lp, key, open)
    }
    /// `container_opener_event` for a player who is not a spectator (a guest).
    pub fn container_openers_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        open: bool,
    ) -> bool {
        let partner = self.common.chest_other_half(&lp.common, key);
        self.container_openers_changed_for(lp, key, partner, open)
    }

    pub(in crate::game::server_side) fn container_openers_changed_for(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        partner: Option<(i32, i32, i32)>,
        open: bool,
    ) -> bool {
        // Declared containers use their own counter, even on a lid-bearing template.
        if self.common.mod_menu_at(&lp.common, key).is_some() {
            return false;
        }
        let pos = [key.0, key.1, key.2];
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]).0;
        match self.server.be_anims.ticker(state) {
            Some(Ticker::Lid) => {
                let edge = self.lid_openers_changed(lp, key, open);
                if let Some(other) = partner {
                    self.lid_openers_changed(lp, other, open);
                }
                edge
            }
            _ if self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(pos[0], pos[1], pos[2]))
                .name
                .as_ref()
                == "minecraft:barrel" =>
            {
                self.barrel_openers_changed(lp, key, open)
            }
            Some(Ticker::Shulker { .. }) => {
                let shulker = lp.lv.anims.ensure_shulker(pos);
                let (count, edge) = if open {
                    shulker.start_open()
                } else {
                    shulker.stop_open()
                };
                self.block_entity_event(lp, pos, 1, count);
                self.lan_block_event(lp, pos, 1, count);
                edge
            }
            _ => false,
        }
    }
    /// `ContainerOpenersCounter.incrementOpeners` / `decrementOpeners` of the
    /// chest at `key` (the host and the guests are counted), then
    /// `ChestBlockEntity.signalOpenCount`: block event 1 with the count, here
    /// and for the guests. True when the count crossed zero.
    pub(in crate::game::server_side) fn lid_openers_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        open: bool,
    ) -> bool {
        let (before, count) = self.count_opener(lp, key, open);
        let pos = [key.0, key.1, key.2];
        self.block_entity_event(lp, pos, 1, count);
        self.lan_block_event(lp, pos, 1, count);
        // TrappedChestBlockEntity.signalOpenCount: its signal is the count
        // (`TrappedChestBlock.getSignal`), so the blocks around it and
        // below it hear of a change.
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if before != count
            && self.common.res.facts().get(state).name.as_ref() == "minecraft:trapped_chest"
        {
            let p = BlockPos::new(pos[0], pos[1], pos[2]);
            self.with_level(lp, |b, level, ticks| {
                b.trapped_chest_update_neighbors(level, ticks, p, state);
            });
        }
        (before == 0) != (count == 0)
    }
    /// `BarrelBlockEntity.openersCounter`: the first opener opens the barrel
    /// (`open=true`), the last one to leave closes it (`updateBlockState`).
    /// True when the count crossed zero.
    pub(in crate::game::server_side) fn barrel_openers_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        open: bool,
    ) -> bool {
        let (before, count) = self.count_opener(lp, key, open);
        let edge = (before == 0) != (count == 0);
        if edge {
            self.set_bool_prop(
                lp,
                key,
                "open",
                count > 0,
                sunrise_world::level::flags::UPDATE_ALL,
            );
        }
        edge
    }
    /// One opener more (`open`) or less at `key`: the count before and after
    /// (`ContainerOpenersCounter.incrementOpeners` / `decrementOpeners`).
    pub(in crate::game::server_side) fn count_opener(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        open: bool,
    ) -> (i32, i32) {
        // `ContainerOpenersCounter` lives on the block entity: a replacement at
        // the same position opens from zero instead of inheriting the count
        // (and the first-open sound) of the entity it replaced.
        if let Some(generation) = lp.common.lv.world.block_entities.generation(&key) {
            if lp
                .lv
                .lid_opener_entities
                .get(&key)
                .is_some_and(|known| *known != generation)
            {
                lp.lv.lid_openers.remove(&key);
            }
            lp.lv.lid_opener_entities.insert(key, generation);
        }
        let count = lp.lv.lid_openers.entry(key).or_default();
        let before = *count;
        *count = (before + if open { 1 } else { -1 }).max(0);
        let after = *count;
        if after == 0 {
            lp.lv.lid_openers.remove(&key);
            lp.lv.lid_opener_entities.remove(&key);
        }
        // `ContainerOpenersCounter.incrementOpeners`: the first opener
        // schedules the five-tick recheck of who still has the container open
        // (`scheduleRecheck`, `CHECK_TICK_DELAY`).
        if open && before == 0 {
            let pos = BlockPos::new(key.0, key.1, key.2);
            self.with_level(lp, |b, level, ticks| b.schedule_tick(level, ticks, pos, 5));
        }
        (before, after)
    }
    /// `BellBlockEntity.updateEntities`: the living entities whose bounding
    /// box meets the bell's block box inflated by 48.
    pub(in crate::game) fn server_bell_gather(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Vec<u64> {
        let area = Aabb::new(
            Vec3::new(
                f64::from(pos[0]) - 48.0,
                f64::from(pos[1]) - 48.0,
                f64::from(pos[2]) - 48.0,
            ),
            Vec3::new(
                f64::from(pos[0]) + 49.0,
                f64::from(pos[1]) + 49.0,
                f64::from(pos[2]) + 49.0,
            ),
        );
        let mut out = Vec::new();
        if self
            .player_view(lp)
            .is_some_and(|p| p.bounds.intersects(area))
        {
            out.push(PLAYER);
        }
        for (key, m) in lp.common.lv.bodies.mobs.iter() {
            let Some(base) = lp.common.lv.store.base(key) else {
                continue;
            };
            if !base.is_removed() && m.bounds(base).intersects(area) {
                out.push(u64::from(base.id.get()));
            }
        }
        out
    }
    /// `BellBlockEntity.updateEntities`: every gathered entity alive within 32
    /// blocks of the bell's centre gets `HEARD_BELL_TIME` (only villagers
    /// have a brain that reads it).
    pub(in crate::game) fn server_bell_heard(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        now: i64,
    ) {
        let nearby = lp
            .lv
            .anims
            .bells
            .get(&pos)
            .and_then(|b| b.nearby.clone())
            .unwrap_or_default();
        for handle in nearby {
            let Some(key) = u32::try_from(handle).ok().and_then(|id| mob_key(lp, id)) else {
                continue;
            };
            let Some(base) = lp.common.lv.store.base(key) else {
                continue;
            };
            let (removed, at) = (base.is_removed(), base.position());
            if removed {
                continue;
            }
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            if mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
                && closer_to_center_than(pos, [at.x, at.y, at.z], 32.0)
            {
                sunrise_sim::mobs::villager_brain::heard_bell(m, now);
            }
        }
    }
    /// `BellBlockEntity.serverTick` and `makeRaidersGlow` on the server.
    pub(in crate::game) fn server_tick_bell(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        tags: &sunrise_items::items::EntityTypeTags,
    ) {
        let player = self.player_view(lp).map(|p| BellEntity {
            position: [p.position.x, p.position.y, p.position.z],
            alive: p.alive,
            raider: false,
        });
        let store = &lp.common.lv.store;
        let mobs = &lp.common.lv.bodies.mobs;
        let entity = |h: u64| {
            if h == PLAYER {
                return player;
            }
            let key = entity_key_of(store, u32::try_from(h).ok()?)?;
            let (base, m) = (store.base(key)?, mobs.get(key)?);
            let at = base.position();
            Some(BellEntity {
                position: [at.x, at.y, at.z],
                alive: mob_synced_ref(store, key)?.alive() && !base.is_removed(),
                raider: tags.has_bit(
                    m.kind.flags.entity_tag_slot,
                    sunrise_items::items::EntityTypeTags::RAIDERS,
                ),
            })
        };
        let tick = lp.lv.anims.ensure_bell(pos).tick(pos, entity);
        let centre = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        if tick.resonate {
            self.server_play_sound("minecraft:block.bell.resonate", centre, 1.0, 1.0);
        }
        if let Some((_, glow)) = tick.ended {
            // makeRaidersGlow (the server's effect).
            let targets: Vec<u32> = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .filter_map(|(key, _)| lp.common.lv.store.base(key))
                .filter(|base| glow.contains(&u64::from(base.id.get())))
                .map(|base| base.id.get())
                .collect();
            for mob_id in targets {
                self.add_mob_effect(lp, mob_id, EffectInstance::new("glowing", 60, 0), None);
            }
        }
    }
    /// `ShulkerBoxBlock.canOpen`: a closed box opens only when its lid has
    /// room to rise (`level.noCollision` of the half-open lid box).
    pub(in crate::game::server_side) fn shulker_can_open(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> bool {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]).0;
        let Some(Ticker::Shulker { facing }) = self.server.be_anims.ticker(state) else {
            return true;
        };
        let closed = lp
            .lv
            .anims
            .shulkers
            .get(&pos)
            .is_none_or(|s| s.status == ShulkerStatus::Closed);
        if !closed {
            return true;
        }
        let b = Shulker::lid_box(pos, facing);
        let mut scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        no_collision_empty(
            &mut scene,
            Aabb::new(Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5])),
        )
    }
    /// `BellBlockEntity.serverTick` of one bell ticker, in a chunk that ticks blocks; a bell whose block is gone is dropped.
    pub(in crate::game) fn tick_bell_ticker(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        ticking: &dyn Fn(i32, i32) -> bool,
        tags: &mut Option<std::sync::Arc<sunrise_items::items::EntityTypeTags>>,
    ) {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]).0;
        if self.server.be_anims.ticker(state) != Some(Ticker::Bell) {
            lp.lv.anims.remove_bell(pos);
        } else if ticking(pos[0], pos[2]) {
            let tags = tags.get_or_insert_with(|| self.items().entity_type_tags.clone());
            self.server_tick_bell(lp, pos, tags);
        }
    }

    /// The server tickers of the bells and conduits in insertion order; the conduits are looked for every 40 ticks.
    pub(in crate::game::server_side) fn tick_block_entity_servers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if self.level_data.game_time % 40 == 0 {
            self.find_conduits(lp);
        }
        self.tick_anim_tickers(lp, AnimPass::Servers);
    }
    /// Updates `be_anims.level.conduit_servers` from block-ticking chunks, preserving existing state.
    pub(in crate::game::server_side) fn find_conduits(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let levels = lp.lv.chunk_ticking.tickets.levels();
        let kinds = &self.server.be_anims.kinds;
        let is_conduit = |id: u32| matches!(kinds.get(id as usize), Some(Some(Ticker::Conduit)));
        let mut found = Vec::new();
        for (&(cx, cz), chunk) in &lp.common.lv.world.chunks {
            if !levels.block_ticking_at(cx * 16, cz * 16) {
                continue;
            }
            for (si, section) in chunk.sections.iter().enumerate() {
                if !section.blocks.maybe_has(is_conduit) {
                    continue;
                }
                for i in 0..4096 {
                    if is_conduit(section.get(i)) {
                        found.push([
                            cx * 16 + (i & 15) as i32,
                            lp.common.lv.world.bottom_y() + si as i32 * 16 + (i >> 8) as i32,
                            cz * 16 + ((i >> 4) & 15) as i32,
                        ]);
                    }
                }
            }
        }
        let found_set: FxHashSet<[i32; 3]> = found.iter().copied().collect(); // LOOKUP
        let stale: Vec<[i32; 3]> = lp
            .lv
            .anims
            .conduit_servers
            .keys()
            .copied()
            .filter(|pos| !found_set.contains(pos))
            .collect();
        // ORDER-FREE: removal marks each ticker slot, whatever the visit order.
        for pos in stale {
            lp.lv.anims.remove_conduit(pos);
        }
        // ORDER: Level.blockEntityTickers registration; the chunk scan stands in for the block entity load.
        for pos in found {
            lp.lv.anims.ensure_conduit(pos);
        }
    }
    /// `ConduitBlockEntity.serverTick` of the conduit at `pos`, in a chunk
    /// that ticks blocks: the shape check every 40 ticks with its sounds, the
    /// power for players in range, the hurt for an enemy, then the ambient
    /// sounds.
    pub(in crate::game::server_side) fn tick_conduit_server(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]).0;
        if self.server.be_anims.ticker(state) != Some(Ticker::Conduit) {
            // Broken since the chunks were searched.
            lp.lv.anims.remove_conduit(pos);
            return;
        }
        if !lp
            .lv
            .chunk_ticking
            .tickets
            .levels()
            .block_ticking_at(pos[0], pos[2])
            || !lp
                .common
                .lv
                .border
                .contains(f64::from(pos[0]), f64::from(pos[2]))
        {
            return;
        }
        let time = self.level_data.game_time;
        let Some(slot) = lp.lv.anims.conduit_servers.get_mut(&pos) else {
            return;
        };
        let mut conduit = std::mem::take(slot);
        let check = {
            let world = &lp.common.lv.world;
            let facts = self.common.res.facts();
            let registry = self.common.pack.assets.registry;
            let frames = self
                .common
                .res
                .items()
                .block_tags
                .get("minecraft:conduit_effect_block");
            // Level.isWaterAt: the fluid at the position is water.
            let is_water = |p: [i32; 3]| {
                facts.get(world.block(p[0], p[1], p[2])).fluid
                    == sunrise_items::blocks::Fluid::Water
            };
            let is_frame = |p: [i32; 3]| {
                registry
                    .state(world.block(p[0], p[1], p[2]))
                    .is_some_and(|s| frames.is_some_and(|f| f.contains(&s.name)))
            };
            conduit.check(pos, time, is_water, is_frame)
        };
        let centre = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        if let Some(check) = check {
            if let Some(active) = check.toggled {
                let sound = if active {
                    "minecraft:block.conduit.activate"
                } else {
                    "minecraft:block.conduit.deactivate"
                };
                self.server_play_sound(sound, centre, 1.0, 1.0);
            }
            if let Some(frames) = check.frames {
                self.conduit_apply_effects(lp, pos, frames);
                self.conduit_attack(lp, &mut conduit, pos, frames >= 42);
            }
        }
        let (ambient, short) = conduit.ambient(time, lp.common.lv.world.random.get_mut());
        if ambient {
            self.server_play_sound("minecraft:block.conduit.ambient", centre, 1.0, 1.0);
        }
        if short {
            self.server_play_sound("minecraft:block.conduit.ambient.short", centre, 1.0, 1.0);
        }
        if let Some(slot) = lp.lv.anims.conduit_servers.get_mut(&pos) {
            *slot = conduit;
        }
    }
    /// `ConduitBlockEntity.applyEffects`: conduit power for every player
    /// in water or rain within `frames / 7 * 16` blocks.
    pub(in crate::game::server_side) fn conduit_apply_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        frames: usize,
    ) {
        let range = (frames / 7 * 16) as i64;
        self.for_each_player(lp, |g, lp| {
            let Some(p) = lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|p| !p.health.dead_or_dying())
            else {
                return;
            };
            if g.spectator(&lp.common) {
                return;
            }
            let at = p.position;
            let in_water = p.fluids.was_touching_water;
            let top = at.y + f64::from(p.dimensions.height);
            // BlockPos.closerThan: the squared distance under range squared.
            let d = [at.x, at.y, at.z]
                .map(|v| v.floor() as i64)
                .iter()
                .zip(pos)
                .map(|(a, b)| (a - i64::from(b)).pow(2))
                .sum::<i64>();
            if d >= range * range || !(in_water || g.in_rain(lp, at, top)) {
                return;
            }
            let power = EffectInstance {
                ambient: true,
                ..EffectInstance::new("conduit_power", 260, 0)
            };
            g.add_player_effect(lp, power);
        });
    }
    /// `Entity.isInRain`: rain at the block position or at the top of the box.
    pub(in crate::game) fn in_rain(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
        top: f64,
    ) -> bool {
        // A server's client has no live biome features to ask: it answers from
        // the chunks and the weather it was sent.
        if !self.common.is_logical_server() {
            return self.rain_falls_on(lp, at, top);
        }
        let (p, up) = rain_positions(at, top);
        self.with_level(lp, |b, level, _| {
            b.is_raining_at(level, p) || b.is_raining_at(level, up)
        })
    }
    /// [`Self::in_rain`] read without the level access (no snapshot, no flushes): a server's
    /// client asks the chunks and weather it was sent, single player the side's read-only
    /// `Level.isRainingAt`.
    pub(in crate::game) fn rain_falls_on(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        at: Vec3,
        top: f64,
    ) -> bool {
        use sunrise_sim::motion::SideLevel;
        let (p, up) = rain_positions(at, top);
        if !self.common.is_logical_server() {
            return self.raining_at(lp, p) || self.raining_at(lp, up);
        }
        use sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt as _;
        let side = sunrise_gameplay_common::game_side!(lp; self, self.side_game_side_meta(&lp.common, &lp.pl));
        side.is_raining_at(&lp.common.lv.world, p) || side.is_raining_at(&lp.common.lv.world, up)
    }
    /// `ConduitBlockEntity.updateAndAttackTarget`: while the conduit hunts
    /// (42 frame blocks) its target stays until it dies or leaves the 8
    /// blocks, else a random enemy in water or rain is chosen; the target
    /// takes 4 magic damage. The target is the block entity's (`Target`), so
    /// a saved or `/data` one is kept or dropped as vanilla's reference is.
    pub(in crate::game::server_side) fn conduit_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conduit: &mut ConduitServer,
        pos: [i32; 3],
        hunting: bool,
    ) {
        let key = (pos[0], pos[1], pos[2]);
        let saved = match lp.common.lv.world.block_entities.get(&key) {
            Some(BlockEntity::Conduit(target)) => Some(*target),
            _ => None,
        };
        // EntityReference.getLivingEntity: a reference no loaded mob answers
        // is no target, and no new one is chosen in its place this time.
        let current = match saved {
            Some(Some(uuid)) => Some(self.mob_by_uuid(lp, uuid)),
            Some(None) => None,
            None => conduit.target.map(Some),
        };
        conduit.target = match current {
            _ if !hunting => None,
            None => self.conduit_new_target(lp, pos),
            Some(None) => None,
            Some(Some(id)) => mob_key(lp, id).and_then(|key| {
                let mob = mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)?;
                let base = mob.base;
                let at = base.position();
                let at = [at.x, at.y, at.z].map(|v| v.floor() as i64);
                (!base.is_removed()
                    && mob.synced.alive()
                    && at
                        .iter()
                        .zip(pos)
                        .map(|(a, b)| (a - i64::from(b)).pow(2))
                        .sum::<i64>()
                        < 64)
                    .then_some(id)
            }),
        };
        if saved.is_some() {
            let target = conduit.target.map(|id| self.mob_uuid(lp, id));
            if saved != Some(target)
                && let Some(BlockEntity::Conduit(saved)) =
                    lp.common.lv.world.block_entities.get_mut(&key)
            {
                // `sendBlockUpdated`: the new target reaches the clients.
                *saved = target;
                self.mark_block_entity_updated(lp, key);
            }
        }
        let Some(key) = conduit.target.and_then(|id| mob_key(lp, id)) else {
            return;
        };
        let hit_dim = lp.common.lv.dim();
        let Some(mut base) = lp.common.lv.store.base(key).copied() else {
            return;
        };
        let at = base.position();
        let at = [at.x, at.y, at.z];
        let Some(mut synced) =
            crate::game::creatures_server::borrowed_tick::lend_mob_synced(&lp.common.lv.store, key)
        else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        m.damage(
            &mut base,
            &mut synced,
            crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                self,
                &sunrise_sim::health::NO_ATTACK,
                no_push,
                None
            ),
            4.0,
            Damage::of(DamageKind::Magic),
        );
        self.settle_mob_row(lp, key, Some(&base), Some(&synced));
        self.finish_mob_damage_at(lp, key);
        self.server_play_sound("minecraft:block.conduit.attack.target", at, 1.0, 1.0);
    }
    /// `ConduitBlockEntity.selectNewTarget`: one of the enemies in water or
    /// rain whose box meets the conduit's block inflated by 8.
    pub fn conduit_new_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Option<u32> {
        let [x, y, z] = pos.map(f64::from);
        let area = Aabb::new(
            Vec3::new(x - 8.0, y - 8.0, z - 8.0),
            Vec3::new(x + 9.0, y + 9.0, z + 9.0),
        );
        let near: Vec<(u32, bool, Vec3, f64)> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, m)| {
                let base = lp.common.lv.store.base(key)?;
                // `instanceof Enemy`, not the monster category: the zombie horse, camel husk and zombie nautilus are `Animal`s.
                if base.is_removed() || !m.is_enemy() || !m.bounds(base).intersects(area) {
                    return None;
                }
                let at = base.position();
                Some((
                    base.id.get(),
                    base.flags
                        .contains(sunrise_sim::store::base::BaseFlags::IN_WATER),
                    at,
                    at.y + f64::from(m.height()),
                ))
            })
            .collect();
        let candidates: Vec<u32> = near
            .into_iter()
            .filter(|&(_, in_water, at, top)| in_water || self.in_rain(lp, at, top))
            .map(|(id, ..)| id)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let pick = lp
            .common
            .lv
            .world
            .random
            .get_mut()
            .next_int_bound(candidates.len() as i32)
            .unwrap_or(0);
        Some(candidates[pick as usize])
    }
    /// `TheEndGatewayBlockEntity.portalTick` (the server ticker), from
    /// `Level.tickBlockEntities`: the age counts up in the block entity itself,
    /// which `/data get block` and the chunk save read; the cooldown an entry
    /// started runs out, and every 2400 ticks `triggerCooldown` sends its
    /// block event.
    pub fn tick_end_gateway(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: (i32, i32, i32),
    ) {
        let key = [pos.0, pos.1, pos.2];
        let initial = self.common.gateway_loaded(&lp.common, key);
        let server = lp.lv.anims.ensure_gateway(key, initial);
        let triggered = server.portal_tick();
        let age = server.age;
        let mut aged = false;
        if let Some(BlockEntity::EndGateway(g)) = lp.common.lv.world.block_entities.get_mut(&pos)
            && g.age != age
        {
            g.age = age;
            aged = true;
        }
        if aged {
            // `TheEndGatewayBlockEntity.portalTick` ends with `setChanged`: the
            // age the beam and the chunk save read moved.
            lp.common.lv.world.modified.insert((pos.0 >> 4, pos.2 >> 4));
        }
        if triggered {
            self.gateway_cooldown_event(lp, key);
        }
    }
    /// Whether the gateway at `pos` can be entered (`!isCoolingDown`).
    pub fn gateway_available(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> bool {
        lp.lv
            .anims
            .gateway_servers
            .get(&pos)
            .copied()
            .unwrap_or_else(|| self.common.gateway_loaded(&lp.common, pos))
            .teleport_cooldown
            <= 0
    }

    /// `EndGatewayBlock.entityInside` on the server: whether the gateway at
    /// `pos` let the entity in (`triggerCooldown`, with its block event).
    pub fn gateway_enter(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> bool {
        let initial = self.common.gateway_loaded(&lp.common, pos);
        let entered = lp.lv.anims.ensure_gateway(pos, initial).enter();
        if entered {
            // `TheEndGatewayBlockEntity.triggerCooldown`: event 1 here, and
            // `Level.blockEvent` so the window's copy starts the beam.
            self.gateway_cooldown_event(lp, pos);
        }
        entered
    }
    /// `triggerCooldown`'s block event 1, on this level and for the window
    /// (`ClientboundBlockEventPacket` within 64 blocks).
    pub(in crate::game::server_side) fn gateway_cooldown_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) {
        self.block_entity_event(lp, pos, 1, 0);
        self.lan_block_event(lp, pos, 1, 0);
    }

    /// `BlockEntity.triggerEvent(a, b)` on the block entity at `pos`.
    pub(in crate::game) fn block_entity_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        a: i32,
        b: i32,
    ) {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]).0;
        let time = self.level_data.game_time;
        // PotentSulfurBlock.triggerEvent.
        if self
            .common
            .potent_sulfur_eruption_event(&mut lp.common, (pos[0], pos[1], pos[2]))
        {
            return;
        }
        match self.server.be_anims.ticker(state) {
            Some(Ticker::Shulker { .. }) => {
                if lp.lv.anims.ensure_shulker(pos).trigger_event(a, b) {
                    // Publish shulker lid status change to the collision snapshot immediately.
                    Self::sync_shulker(lp, pos);
                }
            }
            Some(Ticker::Bell) => {
                let gathered = self.server_bell_gather(lp, pos);
                let rung = lp
                    .lv
                    .anims
                    .ensure_bell(pos)
                    .trigger_event(a, b, time, || gathered);
                if rung {
                    self.server_bell_heard(lp, pos, time);
                }
            }
            _ => {}
        }
    }

    /// Copies the lid of the shulker box at `pos` into the world, where the collision queries read it (`SceneCollisions::shulker_collision_state`).
    pub(in crate::game) fn sync_shulker(
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) {
        if let Some(shulker) = lp.lv.anims.shulkers.get(&pos) {
            lp.common.lv.world.shulkers.insert(pos, shulker.clone());
        }
    }
}

/// `Entity.isInRain`'s two positions: `blockPosition()` and the same column at the box's top.
pub(in crate::game::server_side) fn rain_positions(at: Vec3, top: f64) -> (BlockPos, BlockPos) {
    let p = BlockPos::new(
        at.x.floor() as i32,
        at.y.floor() as i32,
        at.z.floor() as i32,
    );
    (p, BlockPos::new(p.x, top.floor() as i32, p.z))
}

#[cfg(any(test, feature = "test-support"))]
pub mod conduit_target_tests {
    //! `ConduitBlockEntity.selectNewTarget` picks `Enemy`s only, and its
    //! `Target` reaches every window through `sendBlockUpdated`; the window
    //! then spits a nautilus particle at the mob.

    /// A conduit in a loaded chunk.
    pub fn setup(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        for command in [
            "difficulty normal",
            "forceload add 0 0",
            "setblock 8 100 8 minecraft:conduit",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
    }

    /// A mob of `kind` beside the conduit, in the water.
    pub fn summon(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
    ) -> u32 {
        assert!(game.run_command(lp, &format!("summon minecraft:{kind} 4.5 100 8.5")));
        let id = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, _)| lp.common.lv.store.base(key))
            .map(|base| base.id.get())
            .max()
            .expect("the summoned mob is in the store");
        let key = super::mob_key(lp, id).expect("the summoned mob is a live mob");
        let mut edit = game.edit_server(lp);
        let (mut actor, _) = edit
            .turn_view(key)
            .expect("the summoned mob is in the store");
        actor.set_in_water(true);
        id
    }

    pub fn attack_conduit_for_test(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        hunting: bool,
    ) {
        game.conduit_attack(lp, &mut super::ConduitServer::default(), pos, hunting);
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::weather::WeatherGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;
