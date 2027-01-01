//! The Rust side of tools/test_dispenser_parity.py: with
//! `SUNRISE_DISPENSE_FIXTURE=CASES,OUTPUT` the game loads its resources, runs
//! every case (a dispenser or dropper with items, blocks and target entities
//! around it) through `dispense_from` on a fresh headless world and prints what
//! changed in the format of `VanillaDispenserOracle`.
use super::dispenser::{Slot, body_equipment_species, mob_set_slot, mob_slot_item};
use serde_json::Value;
use std::{cell::RefCell, fmt::Write as _, io::Write as _, sync::Arc};
use sunrise_command::args::GameMode;
use sunrise_core::{fast_hash::FxHashMap, position::BlockPos, random::RandomSource};
use sunrise_game_data::{Result, gamerules::Value as RuleValue};
use sunrise_items::{
    item_data::{canon_stack, parse_stack},
    items::ItemStack,
};
use sunrise_level::{chunk::Chunk, containers::BlockEntity};
use sunrise_sim::{
    blocks::BlockFacts,
    mobs::{
        Mob, MobSyncedRef, MobSyncedWork, Species, mob_read, mob_synced_ref,
        spawner::{SpawnDataExt, SpawnerExt},
    },
    motion::PlayerMotion,
    projectiles::ProjectileKind,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
        cold::ColdBase,
        entity_store::{FamilyBody, MobSpeciesSlots},
        key::EntityKey,
    },
};
use sunrise_world::{level::Ticks, registry::BlockStateId};

type Turn = crate::game::server_side::ServerTurn;

/// The entity key the wire id `id` names in this level.
fn entity_key(lp: &Turn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

/// The key of the entity `id` names unless it is removed.
fn live_key(lp: &Turn, id: u32) -> Option<EntityKey> {
    let key = entity_key(lp, id)?;
    let base = lp.common.lv.store.base(key)?;
    (!base.is_removed()).then_some(key)
}

/// A fixture target's base: the wire id, a UUID made of it, and its place and facing.
fn target_base(
    id: u32,
    kind: mod_api::EntityTypeKey,
    at: sunrise_core::geometry::Vec3,
    yaw: f32,
) -> EntityBase {
    let mut base = EntityBase::new(
        mod_api::EntityId::new(id).expect("non-zero entity id"),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    base.yaw = yaw;
    base
}

thread_local! {
    /// Level and game events recorded while a fixture case runs.
    pub(in crate::game) static LOG: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    /// The running case is exact (`"exact": true`): `num` prints raw bits.
    pub(in crate::game) static EXACT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Record a line if a fixture case is running.
pub(in crate::game) fn record(line: impl FnOnce() -> String) {
    LOG.with(|log| {
        if let Some(lines) = log.borrow_mut().as_mut() {
            lines.push(line());
        }
    });
}
/// Start recording level and game event lines (another fixture's case).
pub fn start_recording() {
    LOG.with(|log| *log.borrow_mut() = Some(Vec::new()));
}
/// The lines recorded since `start_recording`; recording stops.
pub fn stop_recording() -> Vec<String> {
    LOG.with(|log| log.borrow_mut().take()).unwrap_or_default()
}
/// `Level.levelEvent` lines for the level events the behaviour library reported.
pub(in crate::game::server_side) fn record_events(events: &[sunrise_world::level::LevelEvent]) {
    for event in events {
        if let sunrise_world::level::LevelEvent::LevelEvent { id, pos, data, .. } = event {
            record(|| format!("L {id} {},{},{} {data}", pos.x, pos.y, pos.z));
        }
    }
}

/// The `S` line for a level event whose sound `LevelEventHandler` plays on the
/// client: the server sends only the event, and the client plays the sound
/// (`game_client.rs`), so the server never captures it. These are the events a
/// dispenser, dropper or crafter can cause: the dispenser's dispense, fail and
/// launch sounds (1000-1002), a firework (1004), a fire charge (1018), the
/// crafter (1049, 1050), a wind charge (1051), bone meal (1505), the lava fizz
/// (1501), `ComposterBlock.handleFill` (1500, `data > 0` = success), a fire put
/// out (1009) and a block broken (2001, its sound type's break sound).
pub(in crate::game::server_side) fn event_sound(line: &str, facts: &BlockFacts) -> Option<String> {
    let mut parts = line.strip_prefix("L ")?.split(' ');
    let (id, pos, data) = (parts.next()?, parts.next()?, parts.next()?);
    let data = data.parse::<i32>().ok()?;
    let sound = match id {
        "1000" => "minecraft:block.dispenser.dispense",
        "1001" => "minecraft:block.dispenser.fail",
        "1002" => "minecraft:block.dispenser.launch",
        "1004" => "minecraft:entity.firework_rocket.shoot",
        "1018" => "minecraft:entity.blaze.shoot",
        "1049" => "minecraft:block.crafter.craft",
        "1050" => "minecraft:block.crafter.fail",
        "1051" => "minecraft:entity.wind_charge.throw",
        "1505" => "minecraft:item.bone_meal.use",
        "1501" => "minecraft:block.lava.extinguish",
        "1500" if data > 0 => "minecraft:block.composter.fill_success",
        "1500" => "minecraft:block.composter.fill",
        "1009" if data == 0 => "minecraft:block.fire.extinguish",
        "1009" if data == 1 => "minecraft:block.generic.extinguish_fire",
        "2001" => {
            let state = BlockStateId(u32::try_from(data).ok()?);
            if facts.is_air(state) {
                return None;
            }
            let sound = facts.get(state).sounds.break_sound.as_str();
            return Some(format!(
                "S {pos} {}",
                sunrise_sim::mobs::entity_sounds::full_id(sound)
            ));
        }
        _ => return None,
    };
    Some(format!("S {pos} {sound}"))
}

/// Java's `String.format("%.6f")`: the exact value rounded half up (away
/// from zero) where Rust rounds a tie to even. An exact case prints the raw
/// bits instead, as the oracle's `num` does then.
pub(in crate::game::server_side) fn num(v: f64) -> String {
    if EXACT.get() {
        return format!("{:x}", v.to_bits());
    }
    let exact = format!("{:.40}", v.abs());
    let tie = exact
        .split_once('.')
        .is_some_and(|(_, f)| f[6..].starts_with('5') && f[7..].bytes().all(|b| b == b'0'));
    if tie {
        format!("{:.6}", v + 0.5e-6_f64.copysign(v))
    } else {
        format!("{v:.6}")
    }
}
pub(in crate::game) fn floor_pos(p: [f64; 3]) -> String {
    format!(
        "{},{},{}",
        p[0].floor() as i32,
        p[1].floor() as i32,
        p[2].floor() as i32
    )
}

/// The targets a case put in front of the dispenser.
pub(in crate::game) enum Target {
    Mob(u32),
    Stand(u32),
    /// A chest boat or raft (`ContainerEntity`).
    Boat(u32),
    /// A chest or hopper minecart (`ContainerEntity`).
    Cart(u32),
}

impl crate::game::ServerGame<'_> {
    /// Run every case of `spec` ("CASES,OUTPUT") and write the results.
    pub fn dispense_fixture(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        spec: &str,
    ) -> Result<()> {
        assert!(
            !self.options.execution_role.is_client(),
            "fixture requires a server Game"
        );
        let (input, output) = spec
            .split_once(',')
            .ok_or("SUNRISE_DISPENSE_FIXTURE=CASES,OUTPUT")?;
        // Saplings and feature placers grow from the live feature registry.
        self.install_live_features();
        let text = std::fs::read_to_string(input)?;
        let mut out = std::io::BufWriter::new(std::fs::File::create(output)?);
        for (index, line) in text.lines().enumerate() {
            let case: Value = serde_json::from_str(line)?;
            writeln!(out, "case {index}")?;
            match self.dispense_case(lp, &case) {
                Ok(lines) => {
                    for l in lines {
                        writeln!(out, "{l}")?;
                    }
                }
                Err(e) => writeln!(out, "failed {e}")?,
            }
        }
        LOG.with(|log| *log.borrow_mut() = None);
        Ok(())
    }

    pub(in crate::game::server_side) fn fixture_reset_in(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        seed: i64,
        dim: super::Dim,
    ) {
        let mut world =
            sunrise_gameplay_common::game::world_for_mods(self.common.res.facts().air, seed);
        // The oracle level is plains everywhere (bone meal's flowers, freezing).
        let plains = u32::from(world_biomes!(self).id("minecraft:plains"));
        for cx in -2..=2 {
            for cz in -2..=2 {
                let mut chunk = Chunk::empty(cx, cz);
                for section in &mut chunk.sections {
                    Arc::make_mut(section).biomes = sunrise_core::paletted::PalettedContainer::new(
                        sunrise_level::chunk::BIOME_STRATEGY,
                        plains,
                    );
                }
                world.chunks.insert((cx, cz), Arc::new(chunk));
            }
        }
        let old = self
            .adopt_world(lp, dim, world)
            .expect("the fixture level adopts its dimension");
        drop(old);
        lp.common.lv.block_ticks = Ticks::new(0);
        lp.lv.tick_chunks.clear();
        self.sync_tick_chunks(lp);
        macro_rules! discard_all {
            ($($column:ident),*) => {$(
                let keys: Vec<EntityKey> = lp.common.lv.bodies.$column.iter().map(|(key, _)| key).collect();
                for key in keys {
                    self.edit_server(lp).remove(key, RemovalReason::Discarded);
                    lp.common.lv.bodies.$column.remove(key);
                }
            )*};
        }
        discard_all!(
            mobs,
            dragons,
            items,
            projectiles,
            tnts,
            boats,
            carts,
            armor_stands,
            crystals,
            paintings,
            item_frames,
            rockets,
            orbs,
            falling
        );
        lp.common.lv.level_events.clear();
        // Hopper cooldowns of an earlier case.
        lp.lv.hoppers.clear();
        self.common.ui.rules = Default::default();
        lp.pl.respawn.set_live(None);
        // The oracle level plays on normal difficulty.
        self.common.ui.difficulty = 2;
        // The oracle level has world seed 0 and fresh random sequences.
        self.common.level.seed = 0;
        self.server.rand_sequences = Default::default();
    }

    pub(in crate::game::server_side) fn dispense_case(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        case: &Value,
    ) -> Result<Vec<String>> {
        let seed = case["seed"].as_i64().unwrap_or(0);
        EXACT.set(case["exact"].as_bool().unwrap_or(false));
        let case_dim = match case["dim"].as_str() {
            Some("nether") => super::Dim::Nether,
            Some("end") => super::Dim::End,
            _ => super::Dim::Overworld,
        };
        self.fixture_reset_in(lp, seed, case_dim);
        if let Some(op) = case.get("blocking_wear") {
            return self.fixture_blocking_wear(lp, op);
        }
        // The oracle level answers one sky and one block light everywhere.
        let light = case["light"].as_array();
        let level = |i: usize, default: i64| {
            light
                .and_then(|l| l.get(i))
                .and_then(Value::as_i64)
                .unwrap_or(default) as u8
        };
        let packed = (level(0, 15) << 4) | level(1, 0);
        for chunk in lp.common.lv.world.chunks.values_mut() {
            for section in &mut Arc::make_mut(chunk).sections {
                Arc::make_mut(section).light = sunrise_level::chunk::Light::Uniform(packed);
            }
        }
        self.level_data.game_time = case["time"].as_i64().unwrap_or(0);
        // The level's build range follows its dimension, as `enter_dimension` sets it.
        lp.common.lv.world.shape = lp.common.lv.dim().shape();
        // The oracle level's clock stands at day time 6000.
        self.common.set_day_time(&lp.common.lv, 6000);
        if let Some(rules) = case["rules"].as_object() {
            for (name, value) in rules {
                if let Some(b) = value.as_bool() {
                    self.common.ui.rules.set(name, RuleValue::Bool(b));
                }
            }
        }
        let mut before: FxHashMap<(i32, i32, i32), u32> = FxHashMap::default(); // LOOKUP
        for cell in case["cells"].as_array().into_iter().flatten() {
            let p = (
                cell[0].as_i64().unwrap_or(0) as i32,
                cell[1].as_i64().unwrap_or(0) as i32,
                cell[2].as_i64().unwrap_or(0) as i32,
            );
            let state = BlockStateId(cell[3].as_u64().unwrap_or(0) as u32);
            lp.common.lv.world.set(p.0, p.1, p.2, state)?;
            before.insert(p, state.0);
            if let Some(entity) = BlockEntity::for_block(&self.common.res.facts().get(state).name) {
                lp.common.lv.world.block_entities.insert(p, entity);
            }
        }
        for item in case["items"].as_array().into_iter().flatten() {
            let p = (
                item[0].as_i64().unwrap_or(0) as i32,
                item[1].as_i64().unwrap_or(0) as i32,
                item[2].as_i64().unwrap_or(0) as i32,
            );
            let slot = item[3].as_u64().unwrap_or(0) as usize;
            let stack = parse_stack(item[4].as_str().unwrap_or("-"))?;
            self.fixture_fill(lp, p, slot, stack);
        }
        // CrafterBlock.newBlockEntity copies the state's triggered flag;
        // CrafterBlockEntity.setSlotState disables only empty slots.
        let crafter_positions: Vec<(i32, i32, i32)> = lp
            .common
            .lv
            .world
            .block_entities
            .iter()
            .filter(|(_, e)| matches!(e, BlockEntity::Crafter(_)))
            .map(|(p, _)| *p)
            .collect();
        for p in crafter_positions {
            let state = lp.common.lv.world.block(p.0, p.1, p.2);
            let triggered = self
                .common
                .pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get("triggered"))
                .is_some_and(|v| v == "true");
            if let Some(BlockEntity::Crafter(c)) = lp.common.lv.world.block_entities.get_mut(&p) {
                c.triggered = i32::from(triggered);
                c.state_triggered = Some(triggered);
            }
        }
        for d in case["disabled"].as_array().into_iter().flatten() {
            let p = (
                d[0].as_i64().unwrap_or(0) as i32,
                d[1].as_i64().unwrap_or(0) as i32,
                d[2].as_i64().unwrap_or(0) as i32,
            );
            if let Some(BlockEntity::Crafter(c)) = lp.common.lv.world.block_entities.get_mut(&p) {
                c.set_slot_state(d[3].as_u64().unwrap_or(0) as usize, false);
            }
        }
        let mut targets = Vec::new();
        for e in case["entities"].as_array().into_iter().flatten() {
            targets.push(self.fixture_target(lp, e)?);
        }
        // Leashable.setLeashedTo: a lead from a target to an earlier one.
        for (e, t) in case["entities"]
            .as_array()
            .into_iter()
            .flatten()
            .zip(&targets)
        {
            let (Some(holder), Target::Mob(id)) = (e["leash"].as_u64(), t) else {
                continue;
            };
            let holder = match targets.get(holder as usize) {
                Some(Target::Mob(h)) => sunrise_sim::mobs::leash::Holder::Mob(*h),
                _ => continue,
            };
            if let Some(key) = entity_key(lp, *id)
                && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
            {
                m.extra.leash = Some(holder);
            }
        }
        // Creating the targets must not move the stream the dispenser draws from.
        lp.common.lv.world.random.get_mut().set_seed(seed);
        lp.common.lv.world.block_log = Some(Vec::new());
        self.start_audio_capture();
        LOG.with(|log| *log.borrow_mut() = Some(Vec::new()));
        let lv = &lp.common.lv;
        let ids = |keys: &mut dyn Iterator<Item = EntityKey>| -> Vec<u32> {
            keys.filter_map(|key| lv.store.base(key))
                .map(|base| base.id.get())
                .collect()
        };
        let old_mobs = ids(&mut lv.bodies.mobs.iter().map(|(key, _)| key));
        let old_stands = ids(&mut lv.bodies.armor_stands.iter().map(|(key, _)| key));
        let old_vehicles = ids(&mut lv
            .bodies
            .boats
            .iter()
            .map(|(key, _)| key)
            .chain(lv.bodies.carts.iter().map(|(key, _)| key)));

        let pos = &case["pos"];
        let origin = BlockPos::new(
            pos[0].as_i64().unwrap_or(0) as i32,
            pos[1].as_i64().unwrap_or(0) as i32,
            pos[2].as_i64().unwrap_or(0) as i32,
        );
        let state = lp.common.lv.world.block(origin.x, origin.y, origin.z);
        let mut used = Vec::new();
        if let Some(op) = case.get("shield_hit") {
            used = self.fixture_shield_hit(lp, op)?;
        } else if let Some(op) = case.get("special_attack") {
            used = self.fixture_special_attack(lp, op)?;
        } else if let Some(op) = case.get("wind_burst") {
            let center = [
                op["center"][0].as_f64().ok_or("wind center x")?,
                op["center"][1].as_f64().ok_or("wind center y")?,
                op["center"][2].as_f64().ok_or("wind center z")?,
            ];
            let breeze = op["breeze"].as_bool().unwrap_or(false);
            self.wind_burst(
                lp,
                center,
                op["radius"].as_f64().unwrap_or(3.0) as f32,
                1.0,
                super::wind::Source::charge(breeze, false),
            )?;
        } else if let Some(op) = case.get("remove") {
            used = self.fixture_remove(lp, origin, op)?;
        } else if let Some(op) = case.get("use") {
            used = self.fixture_use(lp, origin, op)?;
        } else if let Some(op) = case.get("use_item") {
            used = self.fixture_use_item(lp, origin, op)?;
        } else if let Some(op) = case.get("respawn_at") {
            // ServerPlayer.findRespawnAndUseSpawnBlock for a respawn point at the origin.
            let config = super::respawn_anchor::RespawnConfig::wrapped(
                lp.common.lv.dim(),
                [origin.x, origin.y, origin.z],
                op["yaw"].as_f64().map_or(0.0, |v| v as f32),
                op["forced"].as_bool().unwrap_or(false),
            );
            let found =
                self.find_respawn_and_use(lp, config, op["consume"].as_bool().unwrap_or(true))?;
            used.push(match found {
                Some((p, yaw, _pitch)) => format!(
                    "respawn {} {} {} {}",
                    num(p.x),
                    num(p.y),
                    num(p.z),
                    yaw.to_bits() as i32
                ),
                None => "respawn none".to_owned(),
            });
        } else if let Some(op) = case.get("wake") {
            used.push(self.fixture_wake(lp, origin, op)?);
        } else if let Some(op) = case.get("attack") {
            used = self.fixture_attack(lp, op, &targets)?;
        } else if case.get("hopper").is_some() {
            // HopperBlockEntity.pushItemsTick, once.
            self.hopper_try_move_items(lp, (origin.x, origin.y, origin.z));
            self.server_process_level_events(lp)?;
        } else {
            self.dispense_from(lp, origin, state)?;
            // CrafterBlockEntity.serverTick, the crafting animation running down.
            let mut crafters: Vec<(i32, i32, i32)> = lp
                .common
                .lv
                .world
                .block_entities
                .iter()
                .filter(|(_, e)| matches!(e, BlockEntity::Crafter(_)))
                .map(|(p, _)| *p)
                .collect();
            crafters.sort_unstable();
            for _ in 0..case["ticks"].as_u64().unwrap_or(0) {
                for &p in &crafters {
                    self.tick_crafter(lp, p);
                }
            }
        }

        let mut out = Vec::new();
        let mut changed: Vec<(i32, i32, i32)> =
            lp.common.lv.world.block_log.take().unwrap_or_default();
        // Quiet edits such as a sapling advancing its stage do not send a client update.
        // Compare the input cells too, rather than using network notifications as all edits.
        changed.extend(before.keys().copied()); // ORDER-FREE: changed is sorted below
        changed.sort_unstable();
        changed.dedup();
        for p in changed {
            let now = lp.common.lv.world.block(p.0, p.1, p.2).0;
            if before
                .get(&p)
                .copied()
                .unwrap_or(self.common.res.facts().air.0)
                != now
            {
                out.push(format!("set {},{},{} {now}", p.0, p.1, p.2));
            }
        }
        let mut containers: Vec<_> = lp.common.lv.world.block_entities.keys().copied().collect();
        containers.sort_unstable();
        for p in containers {
            let entity = &lp.common.lv.world.block_entities[&p];
            let single = match entity {
                BlockEntity::Jukebox(j) => &j.items,
                _ => entity.slots(),
            };
            for (i, slot) in single.iter().enumerate() {
                if let Some(stack) = slot {
                    out.push(format!(
                        "inv {},{},{} {i} {}",
                        p.0,
                        p.1,
                        p.2,
                        canon_stack(Some(stack), self.res.items())
                    ));
                }
            }
        }
        let mut crafters: Vec<_> = lp
            .common
            .lv
            .world
            .block_entities
            .iter()
            .filter_map(|(p, e)| match e {
                BlockEntity::Crafter(c) => Some((*p, c)),
                _ => None,
            })
            .collect();
        crafters.sort_unstable_by_key(|c| c.0);
        for (p, c) in crafters {
            let disabled: Vec<String> = (0..9)
                .filter(|&i| c.disabled[i])
                .map(|i| i.to_string())
                .collect();
            out.push(format!(
                "crafter {},{},{} ticks={} triggered={} signal={} disabled={}",
                p.0,
                p.1,
                p.2,
                c.crafting_ticks,
                c.is_triggered(),
                c.redstone_signal(),
                disabled.join(",")
            ));
        }
        // A spawner's next spawn data (its id and number of keys), potentials and delay.
        let mut spawners: Vec<_> = lp
            .common
            .lv
            .world
            .block_entities
            .iter()
            .filter_map(|(p, e)| match e {
                BlockEntity::Spawner(s) => Some((*p, s)),
                _ => None,
            })
            .collect();
        spawners.sort_unstable_by_key(|s| s.0);
        for (p, s) in spawners {
            let next = s.next_data().map_or("-".to_owned(), |d| {
                format!(
                    "{}/{}",
                    d.id().unwrap_or_else(|| "?".into()),
                    d.entity.len()
                )
            });
            out.push(format!(
                "spawner {},{},{} next={next} potentials={} delay={}",
                p.0,
                p.1,
                p.2,
                s.potentials.len(),
                s.spawn_delay as i16
            ));
        }
        // A command block's flags, as the oracle prints `CommandBlockEntity`'s.
        let mut commands: Vec<_> = lp
            .common
            .lv
            .world
            .block_entities
            .iter()
            .filter_map(|(p, e)| match e {
                BlockEntity::CommandBlock(c) => Some((*p, c)),
                _ => None,
            })
            .collect();
        commands.sort_unstable_by_key(|c| c.0);
        for (p, c) in commands {
            out.push(format!(
                "command_block {},{},{} auto={} powered={} condition_met={} track_output={} command={}",
                p.0, p.1, p.2, c.auto, c.powered, c.condition_met, c.track_output, c.command
            ));
        }
        // The block ticks left pending, for the cases that ask (`VanillaBlockUpdateOracle.pending`).
        // The oracle level has tick containers for chunks -3..=3 only
        // (`VanillaBlockUpdateOracle.build`) and `fixture_reset` loads -2..=2, so this window
        // lists every tick either side can hold.
        if case["pending"].as_bool().unwrap_or(false) {
            let time = self.level_data.game_time;
            let table = &self.common.res.behaviours().table;
            let mut rows = Vec::new();
            for x in -3..=3 {
                for z in -3..=3 {
                    let chunk = sunrise_core::position::ChunkPos::new(x, z);
                    for t in lp
                        .common
                        .lv
                        .block_ticks
                        .blocks
                        .chunk(chunk)
                        .map_or(&[][..], |c| c.queued())
                    {
                        let block = sunrise_world::level::BlockId(t.kind.0 as u16);
                        rows.push(format!(
                            "bt {},{},{} {} {} {}",
                            t.pos.x,
                            t.pos.y,
                            t.pos.z,
                            table.info(block).name,
                            t.trigger_tick - time,
                            t.priority as i32
                        ));
                    }
                }
            }
            // Sorted as the oracle sorts its rows.
            rows.sort();
            out.extend(rows);
        }
        self.fixture_entities(lp, &old_mobs, &old_stands, &old_vehicles, &mut out);
        if case["pickup_delay"].as_bool().unwrap_or(false) {
            for (_, item) in lp.common.lv.bodies.items.iter() {
                out.push(format!(
                    "pickup {} {}",
                    canon_stack(Some(&item.stack), self.res.items()),
                    item.pickup_delay
                ));
            }
        }
        for (i, t) in targets.iter().enumerate() {
            out.push(self.fixture_describe(lp, i, t));
            self.fixture_vehicle_items(lp, i, t, &mut out);
        }
        // Each level event's sound right after the event, as the oracle frames its log.
        for line in LOG.with(|log| log.borrow_mut().take()).unwrap_or_default() {
            let sound = event_sound(&line, self.common.res.facts());
            out.push(line);
            out.extend(sound);
        }
        for s in std::mem::take(&mut self.server.pending_sounds) {
            out.push(format!("S {} {}", floor_pos(s.position), s.event));
        }
        self.stop_audio_capture();
        // The sounds bound to an entity (a sheared mob's) are the server's too.
        for s in std::mem::take(&mut self.server.bound_sounds) {
            out.push(format!("S {} {}", floor_pos(s.at), s.name));
        }
        out.extend(used);
        out.push(format!(
            "rng {}",
            lp.common.lv.world.random.get_mut().next_long()
        ));
        Ok(out)
    }

    /// Actual player combat and blocking-item side effects, without a window or connection.
    pub(in crate::game::server_side) fn fixture_shield_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        op: &Value,
    ) -> Result<Vec<String>> {
        let stack = parse_stack(op["item"].as_str().ok_or("shield_hit item")?)?
            .ok_or("shield_hit requires an item")?;
        let item = stack.item.clone();
        lp.common.pl.creative = op["creative"].as_bool().unwrap_or(false);
        lp.common.pl.mode = if lp.common.pl.creative {
            GameMode::Creative
        } else {
            GameMode::Survival
        };
        let mut player = PlayerMotion::new(
            self.common.motion,
            sunrise_core::geometry::Vec3::new(0.0, 0.0, 0.0),
        );
        // A creative player is invulnerable (`GameType.updatePlayerAbilities`): the
        // arrow's hurt is refused before the shield is reached.
        player.invulnerable = lp.common.pl.creative;
        let console_body = Box::new(player);
        self.with_console_body(lp, console_body, |game, lp| -> Result<Vec<String>> {
            lp.common.pl.yaw = 0.0;
            lp.common.pl.armor = Default::default();
            lp.common.pl.offhand = Some(stack);
            lp.common.pl.using = Some((super::shield::OFFHAND_SLOT, 100));
            lp.pl.combat.0 = Default::default();
            let before = lp.common.pl.stats.get("used", &item);
            let from = sunrise_core::geometry::Vec3::new(
                0.0,
                0.0,
                if op["behind"].as_bool().unwrap_or(false) {
                    -1.0
                } else {
                    1.0
                },
            );
            let mut arrow = sunrise_sim::projectiles::Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: op["damage"].as_f64().unwrap_or(8.0),
                    critical: false,
                    effect: None,
                },
                from,
                None,
            );
            arrow.arrow.as_mut().unwrap().pierce =
                u8::from(op["pierce"].as_bool().unwrap_or(false));
            let id = game.take_entity_id();
            let mut base = target_base(id, arrow.type_key(), from, 0.0);
            base.velocity = sunrise_core::geometry::Vec3::new(0.0, 0.0, 1.0);
            let (kind, bounds, held) = (base.kind, arrow.bounds_at(from), arrow.clone());
            let key = crate::game::server_side::entity_io::admit_loaded_body(
                game,
                lp,
                base,
                ColdBase::new(),
                bounds,
                FamilyBody::for_kind(kind),
                &[],
                true,
                move |bodies, key| {
                    bodies.projectiles.insert(key, held);
                },
            )
            .ok_or("the arrow clashes with a live entity")?;
            game.projectile_hit(
                lp,
                key,
                &arrow,
                sunrise_sim::projectiles::Hit::Entity {
                    who: sunrise_sim::mobs::Who::Player,
                    at: sunrise_core::geometry::Vec3::ZERO,
                },
            )?;
            let out = vec![format!(
                "shield health={} used={} stack={}",
                num(f64::from(
                    lp.common.pl.player.as_ref().unwrap().health.health()
                )),
                lp.common.pl.stats.get("used", &item) - before,
                lp.common
                    .pl
                    .offhand
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), |s| format!("{}:{}", s.count, s.damage))
            )];
            lp.common.pl.offhand = None;
            lp.common.pl.using = None;
            Ok(out)
        })
    }

    /// A player holding the case's item right-clicks the block at `pos`
    /// (`use_item_as_player`'s block steps): the statistics, the result
    /// and the held stack, as `VanillaDispenserOracle.use` prints them.
    pub(in crate::game::server_side) fn fixture_use(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        op: &Value,
    ) -> Result<Vec<String>> {
        let stack = parse_stack(op["item"].as_str().unwrap_or("-"))?;
        lp.common.pl.creative = op["creative"].as_bool().unwrap_or(false);
        lp.common.pl.inventory[lp.common.pl.selected] = stack.clone();
        let used_before = stack
            .as_ref()
            .map_or(0, |s| lp.common.pl.stats.get("used", &s.item));
        let at = [pos.x, pos.y, pos.z];
        let mut consumed = self.use_composter(lp, at, stack.as_ref())
            != crate::game::server_side::composter::ComposterUse::Pass;
        if !consumed {
            let player = sunrise_world::level::PlayerContext {
                yaw: 0.0,
                pitch: 90.0,
                may_build: true,
                can_eat: lp.common.pl.creative,
                game_master: false,
                respawn_point: None,
            };
            let hit = sunrise_core::geometry::Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 1.0,
                f64::from(pos.z) + 0.5,
            );
            let state = lp.common.lv.world.block(pos.x, pos.y, pos.z);
            let result = self.with_level(lp, |b, level, ticks| {
                b.use_without_item(
                    level,
                    ticks,
                    state,
                    sunrise_core::geometry::BlockHit {
                        block: pos,
                        direction: sunrise_core::geometry::Direction::Up,
                        location: hit,
                        inside: false,
                    },
                    player,
                )
            });
            consumed = result.consumes_action();
        }
        self.server_process_level_events(lp)?;
        let mut out = Vec::new();
        if let Some(s) = &stack {
            let used = lp.common.pl.stats.get("used", &s.item) - used_before;
            if used != 0 {
                out.push(format!("stat {} minecraft:used {used}", s.item));
            }
        }
        out.push(format!(
            "use {} held {}",
            if consumed { "consumed" } else { "pass" },
            canon_stack(
                lp.common.pl.inventory[lp.common.pl.selected].as_ref(),
                self.res.items()
            )
        ));
        Ok(out)
    }

    /// A player three blocks south of `pos`, turned to the case's `yaw`,
    /// right-clicks its top face (or the case's `face`) holding
    /// the case's item (`use_item_as_player` on that hit): the statistics,
    /// the held stack and the item it started using, as
    /// `VanillaDispenserOracle.useItem` prints them.
    pub(in crate::game::server_side) fn fixture_use_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        op: &Value,
    ) -> Result<Vec<String>> {
        let stack = parse_stack(op["item"].as_str().unwrap_or("-"))?;
        lp.common.pl.mode = if op["creative"].as_bool().unwrap_or(false) {
            GameMode::Creative
        } else {
            GameMode::Survival
        };
        lp.common.pl.creative = lp.common.pl.mode == GameMode::Creative;
        let distance = op["distance"].as_f64().unwrap_or(3.0);
        let mut player = PlayerMotion::new(
            self.common.motion,
            sunrise_core::geometry::Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 1.0,
                f64::from(pos.z) + 0.5 + distance,
            ),
        );
        if let Some(r) = op["respawn"].as_array() {
            let p = |i: usize| r.get(i).and_then(Value::as_i64).unwrap_or(0) as i32;
            lp.pl
                .respawn
                .set_live(Some(super::respawn_anchor::RespawnConfig {
                    dim: lp.common.lv.dim(),
                    pos: [p(0), p(1), p(2)],
                    yaw: 0.0,
                    pitch: 0.0,
                    forced: false,
                }));
        }
        player.health.food.food = op["food"].as_i64().unwrap_or(20) as i32;
        let console_body = Box::new(player);
        self.with_console_body(lp, console_body, |game, lp| -> Result<Vec<String>> {
            lp.common.pl.yaw = op["yaw"].as_f64().unwrap_or(0.0) as f32;
            lp.common.pl.pitch = 90.0;
            game.server_clear_acting_input(lp);
            // The oracle supplies the acting player's logical sneak state for each click.
            game.server_set_acting_sneak(lp, op["sneaking"].as_bool().unwrap_or(false));
            lp.common.pl.using = None;
            // The oracle's player wears nothing: no armor left on from an earlier case.
            lp.common.pl.armor = Default::default();
            lp.common.pl.inventory[lp.common.pl.selected] = stack.clone();
            lp.common.pl.offhand = parse_stack(op["offhand"].as_str().unwrap_or("-"))?;
            // The used statistic of each item held, once.
            let mut items: Vec<_> = [stack.as_ref(), lp.common.pl.offhand.as_ref()]
                .into_iter()
                .flatten()
                .map(|s| s.item.clone())
                .collect();
            items.dedup();
            let used_before: Vec<_> = items
                .iter()
                .map(|i| lp.common.pl.stats.get("used", i))
                .collect();
            // The top face, or the case's `face`, clicked at its centre.
            let face = match op["face"].as_str() {
                Some("down") => [0, -1, 0],
                Some("north") => [0, 0, -1],
                Some("south") => [0, 0, 1],
                Some("west") => [-1, 0, 0],
                Some("east") => [1, 0, 0],
                _ => [0, 1, 0],
            };
            let centre = |c: i32, f: i32| f64::from(c) + 0.5 + f64::from(f) * 0.5;
            game.server.forced_hit = Some(super::Hit {
                pos: [pos.x, pos.y, pos.z],
                face,
                point: [
                    centre(pos.x, face[0]),
                    centre(pos.y, face[1]),
                    centre(pos.z, face[2]),
                ],
                inside: false,
            });
            game.server.chat_capture = Some(Vec::new());
            game.server.use_failed = false;
            // A case's `game_master`: the oracle's player is an operator at game master level, or none.
            let record_level = lp.pl.permission;
            let level = match op["game_master"].as_bool() {
                Some(game_master) => {
                    lp.pl.permission = u8::from(game_master) * 2;
                    lp.pl.permission
                }
                None => game.common.ui.registries.permission,
            };
            let used = game.with_source_permission(level, |game| game.use_item_as_player(lp));
            lp.pl.permission = record_level;
            game.server.forced_hit = None;
            let messages = game.server.chat_capture.take().unwrap_or_default();
            // The hand whose click ended `startUseItem` and whether it failed, which the
            // oracle prints when the case asks (`result`): the only trace of a block's
            // SUCCESS against its PASS to an item whose `useOn` then fails.
            let ended = match used? {
                Some(hand) => format!(
                    "ended {} {}",
                    if matches!(hand, sunrise_sim::first_person_sim::Hand::Main) {
                        "main"
                    } else {
                        "off"
                    },
                    if game.server.use_failed {
                        "fail"
                    } else {
                        "success"
                    }
                ),
                None => "ended -".to_owned(),
            };
            game.server_process_level_events(lp)?;
            let mut out = Vec::new();
            if op["result"].as_bool().unwrap_or(false) {
                out.push(ended);
            }
            for m in messages {
                let key = m.component()["translate"]
                    .as_str()
                    .map_or_else(|| m.plain(), str::to_owned);
                // The oracle player's advancements are not tracked.
                if !key.starts_with("chat.type.advancement") {
                    out.push(format!("msg {key}"));
                }
            }
            for (item, before) in items.iter().zip(used_before) {
                let used = lp.common.pl.stats.get("used", item) - before;
                if used != 0 {
                    out.push(format!("stat {item} minecraft:used {used}"));
                }
            }
            let using = lp
                .common
                .pl
                .using
                .and_then(|(slot, _)| game.common.stack_in(&lp.common, slot))
                .map_or("-".to_owned(), |s| s.item.to_string());
            out.push(format!(
                "held {} offhand {} using {using}",
                canon_stack(
                    lp.common.pl.inventory[lp.common.pl.selected].as_ref(),
                    game.res.items()
                ),
                canon_stack(lp.common.pl.offhand.as_ref(), game.res.items())
            ));
            out.push(match lp.pl.respawn.live() {
                Some(c) => format!(
                    "respawn {} {},{},{}",
                    c.dim.id(),
                    c.pos[0],
                    c.pos[1],
                    c.pos[2]
                ),
                None => "respawn -".to_owned(),
            });
            lp.common.pl.using = None;
            lp.common.pl.offhand = None;
            Ok(out)
        })
    }

    /// Compare a raised item's durability across two frontal hits.
    pub(in crate::game::server_side) fn fixture_blocking_wear(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        op: &Value,
    ) -> Result<Vec<String>> {
        let stack = parse_stack(op["item"].as_str().ok_or("missing blocking stack")?)?
            .ok_or("empty blocking stack")?;
        // Reload the stack just as a player inventory does between sessions.
        let saved = sunrise_items::item_nbt::item_to_nbt(&stack, self.common.res.items());
        lp.common.pl.inventory[lp.common.pl.selected] =
            sunrise_items::item_nbt::item_from_nbt(&saved);
        let (creative, mode) = (lp.common.pl.creative, lp.common.pl.mode);
        lp.common.pl.creative = op["creative"].as_bool().unwrap_or(false);
        lp.common.pl.mode = if lp.common.pl.creative {
            GameMode::Creative
        } else {
            GameMode::Survival
        };
        lp.pl.combat.0 = Default::default();
        lp.common.pl.using = None;
        lp.pl.shield_cooldown = 0;
        lp.common.pl.yaw = 0.0;
        let console_body = Box::new(PlayerMotion::new(
            self.common.motion,
            sunrise_core::geometry::Vec3::new(0.0, 64.0, 0.0),
        ));
        self.with_console_body(lp, console_body, |game, lp| -> Result<Vec<String>> {
            if !game.raise_shield(lp, lp.common.pl.selected) || lp.common.pl.using.is_none() {
                return Err("could not raise blocking stack".into());
            }
            let mut lines = Vec::new();
            for _ in 0..2 {
                game.hurt_player_from(
                    lp,
                    4.0,
                    Some([0.0, 64.0, 2.0]),
                    "minecraft:arrow",
                    sunrise_gameplay_common::game::creatures::KnownCause::None,
                    false,
                );
                let stack = lp.common.pl.inventory[lp.common.pl.selected].as_ref();
                let (count, damage) = stack.map_or((0, 0), |stack| (stack.count, stack.damage));
                lines.push(format!("blocking wear {count} {damage}"));
            }
            lp.common.pl.using = None;
            lp.common.pl.inventory[lp.common.pl.selected] = None;
            lp.common.pl.creative = creative;
            lp.common.pl.mode = mode;
            Ok(lines)
        })
    }

    /// The player's hit on the first target with the case's item, from the
    /// attack strength's scaled `base` damage on: the item's damage bonus and
    /// source, the hurt with the weapon's armor effects, then `weapon_hit`
    /// (the mace's smash, post-attack enchantments, the wear), as
    /// `VanillaDispenserOracle.attack` prints them.
    pub(in crate::game::server_side) fn fixture_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        op: &Value,
        targets: &[Target],
    ) -> Result<Vec<String>> {
        let stack = parse_stack(op["item"].as_str().unwrap_or("-"))?;
        lp.common.pl.mode = if op["creative"].as_bool().unwrap_or(false) {
            GameMode::Creative
        } else {
            GameMode::Survival
        };
        lp.common.pl.creative = lp.common.pl.mode == GameMode::Creative;
        let v3 = |v: &Value| {
            sunrise_core::geometry::Vec3::new(
                v[0].as_f64().unwrap_or(0.0),
                v[1].as_f64().unwrap_or(0.0),
                v[2].as_f64().unwrap_or(0.0),
            )
        };
        // A new player: no combat of an earlier case's.
        lp.pl.combat.0 = Default::default();
        let mut player = PlayerMotion::new(self.common.motion, v3(&op["player"]));
        player.velocity = v3(&op["motion"]);
        player.fall_distance = op["fall"].as_f64().unwrap_or(0.0);
        player.fall_flying = op["fall_flying"].as_bool().unwrap_or(false);
        player.flying = op["flying"].as_bool().unwrap_or(false);
        // A creative player's abilities: it may fly and is invulnerable, as
        // `GameType.updatePlayerAbilities` sets them (a victim's Thorns hurts no one then).
        player.may_fly = lp.common.pl.creative;
        player.invulnerable = lp.common.pl.creative;
        if !op["impact"].is_null() {
            player.impulse.impact_position = Some(v3(&op["impact"]));
        }
        let feet = [player.position.x, player.position.y, player.position.z];
        let console_body = Box::new(player);
        self.with_console_body(lp, console_body, |game, lp| -> Result<Vec<String>> {
            lp.common.pl.inventory[lp.common.pl.selected] = stack.clone();
            let used_before = stack
                .as_ref()
                .map_or(0, |s| lp.common.pl.stats.get("used", &s.item));
            let taken_before = lp.common.pl.stats.get("custom", "minecraft:damage_taken");
            let base = op["base"].as_f64().unwrap_or(0.0) as f32;
            let source = game.attack_source(lp, feet);
            let (bonus, hurt) = match targets.first() {
                Some(&Target::Mob(id)) => {
                    let key = entity_key(lp, id)
                        .filter(|&key| lp.common.lv.bodies.mobs.contains(key))
                        .ok_or("the target is gone")?;
                    let kind = lp.common.lv.bodies.mobs.get(key).unwrap().kind.id.clone();
                    let bonus = game.smash_damage_bonus(lp, &kind, Some(id));
                    let (hurt, _) = game.hurt_by_player(lp, key, base + bonus, source);
                    let gone = lp.common.lv.store.base(key).is_none_or(|b| b.is_removed());
                    let mob = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(key)
                        .filter(|_| !gone)
                        .ok_or("the target is gone")?;
                    // The hurt sound the mob raised, where it stands.
                    for event in std::mem::take(&mut mob.outbox) {
                        if let sunrise_sim::mobs::MobEvent::Sound(s, at, volume, pitch) = event {
                            game.server_play_sound(&format!("minecraft:{s}"), at, volume, pitch);
                        }
                    }
                    if hurt {
                        game.weapon_hit(lp, key, sunrise_sim::mobs::Damage::player([0.0; 3]));
                    }
                    (bonus, hurt)
                }
                Some(&Target::Stand(id)) => {
                    let key = entity_key(lp, id)
                        .filter(|&key| lp.common.lv.bodies.armor_stands.contains(key))
                        .ok_or("the target is gone")?;
                    let bonus = game.smash_damage_bonus(lp, "minecraft:armor_stand", Some(id));
                    (bonus, game.hit_armor_stand(lp, key, |_, _lp, _, _| {}))
                }
                _ => return Err("an attack case has a living target or armor stand".into()),
            };
            game.server_process_level_events(lp)?;
            let mut out = Vec::new();
            // What the player's tick makes of its own hurt (the victim's Thorns):
            // the combat record with its statistic, the hurt sound where it
            // stands and the damage game event of the health it lost.
            let events = lp
                .common
                .pl
                .player
                .as_mut()
                .map(|p| std::mem::take(&mut p.events))
                .unwrap_or_default();
            game.record_combat(lp, &events);
            for event in &events {
                if let sunrise_sim::motion::MotionEvent::HurtSound(sound) = event {
                    out.push(format!("S {} {sound}", floor_pos(feet)));
                }
            }
            if lp
                .common
                .pl
                .player
                .as_ref()
                .is_some_and(|p| p.health.health() < 20.0)
            {
                game.post_entity_event(
                    lp,
                    "minecraft:entity_damage",
                    sunrise_sim::mobs::Who::Player,
                );
            }
            if let Some(s) = &stack {
                let used = lp.common.pl.stats.get("used", &s.item) - used_before;
                if used != 0 {
                    out.push(format!("stat {} minecraft:used {used}", s.item));
                }
            }
            let taken = lp.common.pl.stats.get("custom", "minecraft:damage_taken") - taken_before;
            if taken != 0 {
                out.push(format!(
                    "stat minecraft:damage_taken minecraft:custom {taken}"
                ));
            }
            let source = match source.kind {
                sunrise_sim::mobs::DamageKind::MaceSmash => "minecraft:mace_smash",
                sunrise_sim::mobs::DamageKind::Spear => "minecraft:spear",
                _ => "minecraft:player_attack",
            };
            out.push(format!(
                "attack bonus={} source={source} hurt={hurt}",
                num(f64::from(bonus))
            ));
            for (i, t) in targets.iter().enumerate() {
                let (health, v) = match *t {
                    Target::Mob(id) => {
                        let lv = &lp.common.lv;
                        match entity_key(lp, id)
                            .and_then(|key| mob_read(&lv.bodies.mobs, &lv.store, key))
                        {
                            Some(r) => (num(f64::from(r.synced.health())), r.base.velocity),
                            None => continue,
                        }
                    }
                    Target::Stand(id) => {
                        let lv = &lp.common.lv;
                        match entity_key(lp, id).and_then(|key| {
                            lv.bodies.armor_stands.contains(key).then_some(())?;
                            lv.store.base(key)
                        }) {
                            Some(base) => ("-".to_owned(), base.velocity),
                            None => {
                                out.push(format!("V {i} gone"));
                                continue;
                            }
                        }
                    }
                    Target::Boat(_) | Target::Cart(_) => continue,
                };
                out.push(format!(
                    "V {i} {health} {} {} {}",
                    num(v.x),
                    num(v.y),
                    num(v.z)
                ));
            }
            // What the first target wears, worn by its Thorns.
            if let Some(&Target::Mob(id)) = targets.first()
                && let Some(m) =
                    entity_key(lp, id).and_then(|key| lp.common.lv.bodies.mobs.get(key))
            {
                use sunrise_sim::mobs::finalize as f;
                for (slot, name) in [
                    (f::FEET, "feet"),
                    (f::LEGS, "legs"),
                    (f::CHEST, "chest"),
                    (f::HEAD, "head"),
                ] {
                    if let Some(s) = f::item_stack(m, slot) {
                        out.push(format!(
                            "W {name} {}",
                            canon_stack(Some(&s), game.res.items())
                        ));
                    }
                }
            }
            if let Some(p) = lp.common.pl.player.as_ref() {
                out.push(format!("H {}", num(f64::from(p.health.health()))));
            }
            if let Some(p) = lp.common.pl.player.take_live().map(|e| e.into_motion()) {
                let impact = p.impulse.impact_position.map_or("-".to_owned(), |i| {
                    format!("{},{},{}", num(i.x), num(i.y), num(i.z))
                });
                out.push(format!(
                    "P {} {} {} fall={} impact={impact} grace={} extra={}",
                    num(p.velocity.x),
                    num(p.velocity.y),
                    num(p.velocity.z),
                    num(p.fall_distance),
                    p.impulse.reset_grace_time,
                    p.spawn_extra_particles_on_fall
                ));
            }
            out.push(format!(
                "held {}",
                canon_stack(
                    lp.common.pl.inventory[lp.common.pl.selected].as_ref(),
                    game.res.items()
                )
            ));
            Ok(out)
        })
    }

    /// A stack in a block entity's slot: a container's, a jukebox's record, a
    /// lectern's book, or the items of a block entity Sunrise keeps as saved.
    pub(in crate::game::server_side) fn fixture_fill(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: (i32, i32, i32),
        slot: usize,
        stack: Option<ItemStack>,
    ) {
        let jukebox = &*self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(p.0, p.1, p.2))
            .name
            == "minecraft:jukebox";
        match lp.common.lv.world.block_entities.get_mut(&p) {
            Some(BlockEntity::Jukebox(j)) => j.items[0] = stack,
            Some(BlockEntity::Lectern(l)) => l.book = stack,
            Some(BlockEntity::Campfire(c)) => {
                if let Some(cell) = c.items.get_mut(slot) {
                    *cell = stack;
                }
            }
            Some(e) => {
                if let Some(cell) = e.slots_mut().get_mut(slot) {
                    *cell = stack;
                }
            }
            None if jukebox => {
                // JukeboxBlockEntity holding its record (setSongItemWithoutPlaying).
                lp.common.lv.world.block_entities.insert(
                    p,
                    BlockEntity::Jukebox(sunrise_level::containers::Jukebox {
                        song_clock_present: stack
                            .as_ref()
                            .and_then(|s| self.common.res.items().get(&s.item))
                            .is_some_and(|i| i.jukebox_song.is_some()),
                        items: [stack],
                        ticks: 0,
                        playing: false,
                        loaded_clock: false,
                    }),
                );
            }
            None => self.fixture_fill_saved(lp, p, slot, stack),
        }
    }
    /// The saved block entity of a campfire, decorated pot, chiseled
    /// bookshelf or shelf, as a loaded world keeps it.
    pub(in crate::game::server_side) fn fixture_fill_saved(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: (i32, i32, i32),
        slot: usize,
        stack: Option<ItemStack>,
    ) {
        use sunrise_core::nbt::Tag;
        let name = self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(p.0, p.1, p.2))
            .name
            .clone();
        let id = match name.strip_prefix("minecraft:").unwrap_or(&name) {
            "campfire" | "soul_campfire" => "minecraft:campfire",
            "decorated_pot" => "minecraft:decorated_pot",
            "chiseled_bookshelf" => "minecraft:chiseled_bookshelf",
            n if n.ends_with("_shelf") => "minecraft:shelf",
            _ => return,
        };
        let Some(chunk) = lp.common.lv.world.chunks.get_mut(&(p.0 >> 4, p.2 >> 4)) else {
            return;
        };
        let chunk = Arc::make_mut(chunk);
        let saved = Arc::make_mut(chunk.saved.get_or_insert_with(Default::default));
        let at = |t: &Tag| {
            t.get("x") == Some(&Tag::Int(p.0))
                && t.get("y") == Some(&Tag::Int(p.1))
                && t.get("z") == Some(&Tag::Int(p.2))
        };
        let index = match saved.block_entities.iter().position(at) {
            Some(i) => i,
            None => {
                saved.block_entities.push(Tag::compound([
                    ("id", Tag::String(id.into())),
                    ("x", Tag::Int(p.0)),
                    ("y", Tag::Int(p.1)),
                    ("z", Tag::Int(p.2)),
                ]));
                saved.block_entities.len() - 1
            }
        };
        let Tag::Compound(map) = &mut saved.block_entities[index] else {
            return;
        };
        let Some(stack) = stack else { return };
        if id == "minecraft:decorated_pot" {
            map.insert(
                "item".into(),
                sunrise_sim::save::item_to_nbt(&stack, self.common.res.items()),
            );
            return;
        }
        let mut item = sunrise_sim::save::item_to_nbt(&stack, self.common.res.items());
        if let Tag::Compound(c) = &mut item {
            c.insert("Slot".into(), Tag::Byte(slot as i8));
        }
        match map
            .entry("Items".into())
            .or_insert_with(|| Tag::List(Vec::new()))
        {
            Tag::List(list) => list.push(item),
            other => *other = Tag::List(vec![item]),
        }
    }
    /// `Level.setBlock`, `destroyBlock` or `removeBlock` on the case's block, or
    /// a player mining it (`fixture_mine`).
    pub(in crate::game::server_side) fn fixture_remove(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        origin: BlockPos,
        op: &Value,
    ) -> Result<Vec<String>> {
        match op["op"].as_str().unwrap_or("") {
            "set" => {
                let state = BlockStateId(op["state"].as_u64().unwrap_or(0) as u32);
                let flags = op["flags"].as_i64().unwrap_or(3) as i32;
                self.with_level(lp, |b, level, ticks| {
                    b.set_block(level, ticks, origin, state, flags)
                });
            }
            "destroy" => {
                let drop = op["drop"].as_bool().unwrap_or(true);
                self.with_level(lp, |b, level, ticks| {
                    b.destroy_block(level, ticks, origin, drop)
                });
            }
            "remove" => {
                self.with_level(lp, |b, level, ticks| {
                    b.remove_block(level, ticks, origin, false)
                });
            }
            "mine" => return self.fixture_mine(lp, origin, op),
            other => return Err(format!("unknown removal {other}").into()),
        }
        self.server_process_level_events(lp)?;
        Ok(Vec::new())
    }

    /// A player three blocks south of `pos` mines it holding the case's item
    /// (`break_block`, which every player's mining goes through), in survival
    /// or in creative, where the block and its contents never drop: the
    /// statistics and the held stack, as `VanillaDispenserOracle.mine` prints
    /// them.
    pub(in crate::game::server_side) fn fixture_mine(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        op: &Value,
    ) -> Result<Vec<String>> {
        let stack = parse_stack(op["item"].as_str().unwrap_or("-"))?;
        lp.common.pl.mode = if op["creative"].as_bool().unwrap_or(false) {
            GameMode::Creative
        } else {
            GameMode::Survival
        };
        lp.common.pl.creative = lp.common.pl.mode == GameMode::Creative;
        let console_body = Box::new(PlayerMotion::new(
            self.common.motion,
            sunrise_core::geometry::Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 1.0,
                f64::from(pos.z) + 3.5,
            ),
        ));
        self.with_console_body(lp, console_body, |game, lp| -> Result<Vec<String>> {
            lp.common.pl.yaw = 0.0;
            lp.common.pl.pitch = 90.0;
            game.server_clear_acting_input(lp);
            lp.common.pl.inventory[lp.common.pl.selected] = stack.clone();
            lp.common.pl.offhand = None;
            let state = lp.common.lv.world.block(pos.x, pos.y, pos.z);
            let block = game.common.res.facts().get(state).name.clone();
            let item = stack.as_ref().map(|s| s.item.clone());
            let before = |lp: &crate::game::server_side::ServerTurn| {
                let used = item
                    .as_ref()
                    .map_or(0, |i| lp.common.pl.stats.get("used", i));
                (used, lp.common.pl.stats.get("mined", &block))
            };
            let (used, mined) = before(lp);
            game.break_block(lp, [pos.x, pos.y, pos.z])?;
            let (used_after, mined_after) = before(lp);
            let mut out = Vec::new();
            if let Some(item) = &item
                && used_after != used
            {
                out.push(format!("stat {item} minecraft:used {}", used_after - used));
            }
            if mined_after != mined {
                out.push(format!(
                    "stat {block} minecraft:mined {}",
                    mined_after - mined
                ));
            }
            out.push(format!(
                "mine held {}",
                canon_stack(
                    lp.common.pl.inventory[lp.common.pl.selected].as_ref(),
                    game.res.items()
                )
            ));
            Ok(out)
        })
    }

    /// A villager lying in the bed at `origin` with `yaw` wakes up
    /// (`Villager.stopSleeping`): where it stands and the yaw it turns to.
    pub(in crate::game::server_side) fn fixture_wake(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        origin: BlockPos,
        op: &Value,
    ) -> Result<String> {
        let kind = self
            .common
            .res
            .mob_types()
            .get("minecraft:villager")
            .cloned()
            .ok_or("no mob type minecraft:villager")?;
        let bed = [origin.x, origin.y, origin.z];
        let lying = sunrise_core::geometry::Vec3::new(
            f64::from(bed[0]) + 0.5,
            f64::from(bed[1]) + 0.6875,
            f64::from(bed[2]) + 0.5,
        );
        let yaw = op["yaw"].as_f64().unwrap_or(0.0) as f32;
        let mut villager = Mob::new(kind, yaw);
        let mut base = target_base(1, villager.kind.type_key, lying, yaw);
        sunrise_sim::mobs::villager::ext_mut(&mut villager).sleeping_pos = Some(bed);
        let mut events = Vec::new();
        let mob_at = crate::game::server_side::ServerAtRef {
            g: &*self,
            lp: &*lp,
        };
        let w = mob_at.mob_world_base(&[]);
        sunrise_sim::mobs::villager::stop_sleeping(&mut villager, &mut base, &w, &mut events);
        let p = base.position();
        Ok(format!(
            "wake {} {} {} {}",
            num(p.x),
            num(p.y),
            num(p.z),
            base.yaw.to_bits() as i32
        ))
    }

    /// `EntityType.create` and `snapTo` for one target: no spawn finalization.
    pub(in crate::game::server_side) fn fixture_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        e: &Value,
    ) -> Result<Target> {
        let kind = e["type"].as_str().unwrap_or("minecraft:pig");
        let p = &e["pos"];
        let at = sunrise_core::geometry::Vec3::new(
            p[0].as_f64().unwrap_or(0.0),
            p[1].as_f64().unwrap_or(0.0),
            p[2].as_f64().unwrap_or(0.0),
        );
        let yaw = e["yaw"].as_f64().unwrap_or(0.0) as f32;
        self.server.next_entity += 1;
        let id = self.server.next_entity;
        if let Some(cart) = super::minecarts::CartKind::from_id(kind) {
            let mut c = super::minecarts::Minecart::new(cart, at);
            c.yaw = yaw;
            let base = target_base(id, super::minecarts::cart_key(cart), at, yaw);
            self.admit_new_cart(lp, base, ColdBase::new(), c);
            return Ok(Target::Cart(id));
        }
        if let Some((wood, chest)) =
            sunrise_gameplay_common::game::boats_common::any_boat_wood(kind)
        {
            let mut boat =
                sunrise_gameplay_common::game::boats_common::Boat::new(wood.into(), at, yaw);
            if chest {
                boat = boat.with_chest();
            }
            let base = target_base(id, boat.kind(), at, yaw);
            self.admit_new_boat(lp, base, ColdBase::new(), boat);
            return Ok(Target::Boat(id));
        }
        if kind == "minecraft:armor_stand" {
            let (mut stand, uuid, random) =
                sunrise_sim::entities::ArmorStand::new_with_uuid(at, yaw);
            stand.marker = e["marker"].as_bool().unwrap_or(false);
            stand.ground.on_ground = e["ground"].as_bool().unwrap_or(false);
            stand.show_arms = e["arms"].as_bool().unwrap_or(false);
            stand.disabled_slots = e["disabled"].as_i64().unwrap_or(0) as i32;
            if let Some(last_hit) = e["last_hit"].as_i64() {
                stand.last_hit = last_hit;
            }
            let mut base = target_base(id, mod_api::__private::entity_types::ARMOR_STAND, at, yaw);
            base.uuid = uuid;
            let bounds = stand.bounds_at(at);
            crate::game::server_side::entity_io::admit_loaded_body(
                self,
                lp,
                base,
                ColdBase::with_random(random),
                bounds,
                FamilyBody::for_kind(mod_api::__private::entity_types::ARMOR_STAND),
                &[],
                true,
                move |bodies, key| {
                    bodies.armor_stands.insert(key, stand);
                },
            )
            .ok_or("the armor stand clashes with a live entity")?;
            return Ok(Target::Stand(id));
        }
        let t = self
            .common
            .res
            .mob_types()
            .get(kind)
            .cloned()
            .ok_or_else(|| format!("no mob type {kind}"))?;
        let mut mob = Mob::new(t, yaw);
        let mut synced = MobSyncedWork::for_mob(&mob, Some(world_variants!(self)));
        // EntityType.create equips nothing (that is finalizeSpawn's job).
        mob.extra.set_body_stack(None);
        for slot in sunrise_items::equipment::MAINHAND..=sunrise_items::equipment::HEAD {
            mob.extra.set_slot_stack(slot, None);
        }
        let s = mob.species();
        let flag = |name: &str| e[name].as_bool().unwrap_or(false);
        let ageable = !matches!(
            s,
            Species::Zombie | Species::Skeleton | Species::Bogged | Species::SnowGolem
        );
        if flag("baby") && ageable {
            mob.extra.age = -24000;
        }
        let tamable = body_equipment_species(s)
            || matches!(s, Species::Cat | Species::Parrot | Species::Ocelot);
        if flag("tame") && tamable {
            mob.extra.tame = true;
        }
        if flag("sheared")
            && matches!(s, Species::Sheep | Species::Bogged | Species::SnowGolem)
            && let Some(slots) = synced.species_mut()
        {
            slots.set_sheared(true);
        }
        if flag("chest")
            && matches!(
                s,
                Species::Donkey | Species::Mule | Species::Llama | Species::TraderLlama
            )
            && let Some(slots) = synced.species_mut()
        {
            slots.set_chested(true);
        }
        if flag("loot") {
            mob.extra.pick_up_loot = true;
        }
        if let Some(health) = e["health"].as_f64() {
            mob.attrs.max_health = health as f32;
            synced.set_health(health as f32);
        }
        if let Some(resistance) = e["knockback_resistance"].as_f64() {
            mob.attrs.knockback_resistance = resistance;
        }
        if flag("brown") && s == Species::Mooshroom {
            mob.extra.variant = 1;
        }
        let equip = e["equip"].as_object();
        for (name, snbt) in equip.into_iter().flatten() {
            if let (Some(slot), Some(stack)) = (
                Slot::from_name(name),
                parse_stack(snbt.as_str().unwrap_or("-"))?,
            ) {
                // `setItemSlot` keeps the whole stack: a piece's enchantments and damage.
                let kept = ["mainhand", "offhand", "feet", "legs", "chest", "head"]
                    .iter()
                    .position(|s| s == name)
                    .filter(|_| stack.extra.is_some() || stack.damage > 0);
                match kept {
                    Some(at) => sunrise_sim::mobs::finalize::set_item_stack(&mut mob, at, stack),
                    None => mob_set_slot(&mut mob, slot, stack),
                }
            }
        }
        // VanillaDispenserOracle's target has ticked since it was equipped: its
        // collectEquipmentChanges put the worn pieces' armor and other modifiers
        // on its attributes, which the hit's absorption reads.
        if equip.is_some_and(|equip| !equip.is_empty()) {
            crate::game::living_attributes::collect_equipment(
                self.common.motion.attributes(),
                self.items(),
                &mut mob,
            );
        }
        let mut base = target_base(id, mob.kind.type_key, at, yaw);
        base.flags.set(
            sunrise_sim::store::base::BaseFlags::ON_GROUND,
            flag("ground"),
        );
        self.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
        Ok(Target::Mob(id))
    }

    /// Occupied vehicle slots, shared by the target summary and full item records.
    pub(in crate::game::server_side) fn fixture_vehicle_stacks<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        target: &Target,
    ) -> impl Iterator<Item = (usize, &'a ItemStack)> {
        let items = match *target {
            Target::Boat(id) => live_key(lp, id)
                .and_then(|key| lp.common.lv.bodies.boats.get(key))
                .map(|b| &b.items),
            Target::Cart(id) => live_key(lp, id)
                .and_then(|key| lp.common.lv.bodies.carts.get(key))
                .map(|c| &c.items),
            Target::Mob(_) | Target::Stand(_) => None,
        };
        items
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(slot, stack)| stack.as_ref().map(|stack| (slot, stack)))
    }

    /// `Tinv` lines: a container entity target's items by slot, as
    /// `VanillaDispenserOracle` prints a `ContainerEntity`'s.
    pub(in crate::game::server_side) fn fixture_vehicle_items(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        index: usize,
        target: &Target,
        out: &mut Vec<String>,
    ) {
        for (slot, stack) in self.fixture_vehicle_stacks(lp, target) {
            out.push(format!(
                "Tinv {index} {slot} {}",
                canon_stack(Some(stack), self.res.items())
            ));
        }
    }

    /// `T` lines: removal, equipment by `EquipmentSlot`, shearing readiness, chests.
    pub(in crate::game::server_side) fn fixture_describe(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        index: usize,
        target: &Target,
    ) -> String {
        let mut line = format!("T {index} ");
        match *target {
            Target::Boat(id) => {
                match live_key(lp, id).and_then(|key| lp.common.lv.bodies.boats.get(key)) {
                    Some(b) => line.push_str(&b.entity_type()),
                    None => line.push_str("removed"),
                }
            }
            Target::Cart(id) => {
                match live_key(lp, id).and_then(|key| lp.common.lv.bodies.carts.get(key)) {
                    Some(c) => line.push_str(c.kind.id()),
                    None => line.push_str("removed"),
                }
            }
            Target::Stand(id) => {
                line.push_str("minecraft:armor_stand");
                let Some(stand) =
                    live_key(lp, id).and_then(|key| lp.common.lv.bodies.armor_stands.get(key))
                else {
                    line.push_str(" removed");
                    return line;
                };
                for (slot, name) in [
                    (0, "mainhand"),
                    (1, "offhand"),
                    (2, "feet"),
                    (3, "legs"),
                    (4, "chest"),
                    (5, "head"),
                ] {
                    if let Some(s) = &stand.equipment[slot] {
                        let _ = write!(line, " {name}={}x{}", s.item, s.count);
                    }
                }
            }
            Target::Mob(id) => {
                let Some((key, m)) = entity_key(lp, id)
                    .and_then(|key| Some((key, lp.common.lv.bodies.mobs.get(key)?)))
                else {
                    return line + "removed";
                };
                let synced = mob_synced_ref(&lp.common.lv.store, key);
                let departed = lp.common.lv.store.base(key).is_none_or(|b| b.is_removed());
                line.push_str(&m.kind.id);
                if departed || !synced.is_some_and(MobSyncedRef::alive) {
                    line.push_str(" removed");
                }
                let s = m.species();
                let x = &m.extra;
                let species = synced.and_then(MobSyncedRef::species);
                let sheared = species.and_then(MobSpeciesSlots::sheared) == Some(true);
                let chested = species.and_then(MobSpeciesSlots::chested) == Some(true);
                for (slot, name) in [
                    (Slot::MainHand, "mainhand"),
                    (Slot::OffHand, "offhand"),
                    (Slot::Feet, "feet"),
                    (Slot::Legs, "legs"),
                    (Slot::Chest, "chest"),
                    (Slot::Head, "head"),
                    (Slot::Body, "body"),
                    (Slot::Saddle, "saddle"),
                ] {
                    if let Some(item) = mob_slot_item(m, slot) {
                        let _ = write!(line, " {name}={item}x1");
                    }
                }
                let ready = match s {
                    Species::Sheep => Some(!sheared && !m.is_baby()),
                    Species::Mooshroom => Some(!m.is_baby()),
                    Species::Bogged => Some(!sheared),
                    Species::SnowGolem => Some(!sheared),
                    Species::CopperGolem => Some(self.common.golem_shearable(&lp.common, key)),
                    _ => None,
                };
                if let Some(r) = ready {
                    line.push_str(if r { " ready" } else { " unready" });
                }
                if chested
                    && matches!(
                        s,
                        Species::Donkey | Species::Mule | Species::Llama | Species::TraderLlama
                    )
                {
                    line.push_str(" chest");
                }
                if x.leash.is_some() {
                    line.push_str(" leashed");
                }
            }
        }
        for (slot, stack) in self.fixture_vehicle_stacks(lp, target) {
            let _ = write!(
                line,
                " slot{slot}={}",
                canon_stack(Some(stack), self.res.items())
            );
        }
        line
    }

    /// `N` lines for every entity the dispenser added.
    pub(in crate::game::server_side) fn fixture_entities(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        old_mobs: &[u32],
        old_stands: &[u32],
        old_vehicles: &[u32],
        out: &mut Vec<String>,
    ) {
        let line = |kind: &str, p: [f64; 3], v: [f64; 3], extra: &str| {
            let mut l = format!(
                "N {kind} {} {} {} {} {} {}",
                num(p[0]),
                num(p[1]),
                num(p[2]),
                num(v[0]),
                num(v[1]),
                num(v[2])
            );
            if !extra.is_empty() {
                l.push(' ');
                l.push_str(extra);
            }
            l
        };
        let lv = &lp.common.lv;
        let at = |key: EntityKey| {
            let base = lv.store.base(key)?;
            let (p, v) = (base.position(), base.velocity);
            Some(([p.x, p.y, p.z], [v.x, v.y, v.z], base.id.get()))
        };
        for (key, m) in lv.bodies.mobs.iter() {
            if let Some((p, v, id)) = at(key)
                && !old_mobs.contains(&id)
            {
                out.push(line(&m.kind.id, p, v, ""));
            }
        }
        for (key, _) in lv.bodies.dragons.iter() {
            if let Some((p, ..)) = at(key) {
                out.push(line("minecraft:ender_dragon", p, [0.0; 3], ""));
            }
        }
        for (key, _) in lv.bodies.armor_stands.iter() {
            if let Some((p, v, id)) = at(key)
                && !old_stands.contains(&id)
            {
                out.push(line("minecraft:armor_stand", p, v, ""));
            }
        }
        for (key, d) in lv.bodies.items.iter() {
            if let Some((p, v, _)) = at(key) {
                out.push(line(
                    "minecraft:item",
                    p,
                    v,
                    &canon_stack(Some(&d.stack), self.common.res.items()),
                ));
            }
        }
        for (key, shot) in lv.bodies.projectiles.iter() {
            let kind = match &shot.kind {
                ProjectileKind::SpectralArrow { .. } => "minecraft:spectral_arrow",
                ProjectileKind::Arrow { .. } => "minecraft:arrow",
                ProjectileKind::Snowball => "minecraft:snowball",
                ProjectileKind::Egg => "minecraft:egg",
                ProjectileKind::SmallFireball => "minecraft:small_fireball",
                ProjectileKind::WindCharge => "minecraft:wind_charge",
                ProjectileKind::Potion(_, true) => "minecraft:lingering_potion",
                ProjectileKind::Potion(..) => "minecraft:splash_potion",
                ProjectileKind::ExperienceBottle => "minecraft:experience_bottle",
                _ => "minecraft:unknown_projectile",
            };
            if let Some((p, v, _)) = at(key) {
                out.push(line(kind, p, v, ""));
            }
        }
        for (key, _) in lv.bodies.rockets.iter() {
            if let Some((p, v, _)) = at(key) {
                out.push(line("minecraft:firework_rocket", p, v, ""));
            }
        }
        for (key, t) in lv.bodies.tnts.iter() {
            if let Some((p, v, _)) = at(key) {
                out.push(line("minecraft:tnt", p, v, &format!("fuse={}", t.fuse)));
            }
        }
        for (key, b) in lv.bodies.boats.iter() {
            if let Some((p, v, id)) = at(key)
                && !old_vehicles.contains(&id)
            {
                out.push(line(&b.entity_type(), p, v, ""));
            }
        }
        // A merged orb prints once per count, as the oracle does: whether orbs
        // merge depends on entity ids, which differ from vanilla's.
        for (key, o) in lv.bodies.orbs.iter() {
            if let Some((p, v, _)) = at(key) {
                for _ in 0..o.count.max(1) {
                    out.push(line(
                        "minecraft:experience_orb",
                        p,
                        v,
                        &format!("value={}", o.value),
                    ));
                }
            }
        }
        for (key, c) in lv.bodies.carts.iter() {
            if let Some((p, v, id)) = at(key)
                && !old_vehicles.contains(&id)
            {
                out.push(line(c.kind.id(), p, v, ""));
            }
        }
        for (key, _) in lv.bodies.crystals.iter() {
            if let Some((p, ..)) = at(key) {
                out.push(line("minecraft:end_crystal", p, [0.0; 3], ""));
            }
        }
        // A hanging entity's position is its box's centre (HangingEntity.recalculateBoundingBox).
        let centre =
            |(lo, hi): ([f64; 3], [f64; 3])| std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0);
        for (_, p) in lv.bodies.paintings.iter() {
            out.push(line("minecraft:painting", centre(p.bounds()), [0.0; 3], ""));
        }
        for (_, f) in lv.bodies.item_frames.iter() {
            let kind = if f.glow {
                "minecraft:glow_item_frame"
            } else {
                "minecraft:item_frame"
            };
            out.push(line(kind, centre(f.bounds()), [0.0; 3], ""));
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;
