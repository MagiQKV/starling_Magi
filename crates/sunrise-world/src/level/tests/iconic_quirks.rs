use super::*;

fn settle(w: &mut World) {
    for _ in 0..8 {
        w.full_tick();
    }
}

fn run_block_events(w: &mut World) {
    w.f.behaviours.run_block_events(&mut w.level, &mut w.ticks);
}

fn drops_at(w: &World, at: BlockPos) -> usize {
    w.level
        .events
        .iter()
        .filter(|e| matches!(e, LevelEvent::DropResources { pos, .. } if *pos == at))
        .count()
}

/// `PistonBaseBlock.checkIfExtend` sends event 2 when a pulse ends while its block is still arriving.
#[test]
#[ignore = "daily"]
fn a_one_tick_sticky_piston_pulse_spits_the_block_instead_of_pulling_it() {
    let mut w = world!();
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let dirt = w.id("dirt", &[]);
    let power = w.id("redstone_block", &[]);
    let air = w.b().air();
    let (base, ahead, past, source) = (
        BlockPos::new(0, 5, 0),
        BlockPos::new(1, 5, 0),
        BlockPos::new(2, 5, 0),
        BlockPos::new(-1, 5, 0),
    );
    w.set(ahead, dirt);
    w.set(base, piston);
    w.set(source, power);
    assert_eq!(w.ticks.block_events.len(), 1, "the pulse queues one extend");
    assert_eq!(w.ticks.block_events[0].param_a, 0);
    run_block_events(&mut w);
    assert_eq!(w.prop(base, "extended"), "true");
    assert!(w.name(past).starts_with("moving_piston"));
    w.set(source, air);
    assert_eq!(w.ticks.block_events.len(), 1);
    assert_eq!(
        w.ticks.block_events[0].param_a, 2,
        "the pulse ended while the block was still arriving: the spit event"
    );
    run_block_events(&mut w);
    assert_eq!(w.get(past), dirt, "the block lands where it was pushed");
    assert_eq!(w.get(ahead), air, "and is not pulled back");
    settle(&mut w);
    assert_eq!(w.get(past), dirt);
    assert_eq!(w.get(ahead), air);
}

/// A pulse that outlasts the push retracts with event 1, which pulls the block back.
#[test]
#[ignore = "daily"]
fn a_sticky_piston_pulse_held_until_the_push_lands_pulls_the_block_back() {
    let mut w = world!();
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let dirt = w.id("dirt", &[]);
    let power = w.id("redstone_block", &[]);
    let air = w.b().air();
    let (base, ahead, past, source) = (
        BlockPos::new(0, 5, 0),
        BlockPos::new(1, 5, 0),
        BlockPos::new(2, 5, 0),
        BlockPos::new(-1, 5, 0),
    );
    w.set(ahead, dirt);
    w.set(base, piston);
    w.set(source, power);
    settle(&mut w);
    assert_eq!(w.prop(base, "extended"), "true");
    assert_eq!(w.get(past), dirt);
    w.set(source, air);
    assert_eq!(w.ticks.block_events.len(), 1);
    assert_eq!(w.ticks.block_events[0].param_a, 1);
    settle(&mut w);
    assert_eq!(w.get(ahead), dirt, "pulled back");
    assert_eq!(w.get(past), air);
}

/// A queued retract runs on whatever piston stands there by then, and `removeBlock` ignores hardness.
#[test]
#[ignore = "daily"]
fn a_retract_event_on_a_replaced_piston_removes_the_bedrock_in_front() {
    let mut w = world!();
    let extended = w.id("piston", &[("facing", "east"), ("extended", "true")]);
    let head = w.id("piston_head", &[("facing", "east"), ("type", "normal")]);
    let retracted = w.id("piston", &[("facing", "east"), ("extended", "false")]);
    let bedrock = w.id("bedrock", &[]);
    let air = w.b().air();
    let (base, arm) = (BlockPos::new(0, 5, 0), BlockPos::new(1, 5, 0));
    w.put(base, extended);
    w.put(arm, head);
    let block = w.b().block(extended);
    assert!(w.ticks.queue_block_event(BlockEventData {
        pos: base,
        block,
        param_a: 1,
        param_b: Direction::East as i32,
        note_override: None,
    }));
    w.put(base, retracted);
    w.put(arm, bedrock);
    run_block_events(&mut w);
    assert_eq!(w.get(arm), air, "the bedrock is gone");
    assert!(w.name(base).starts_with("moving_piston"));
    settle(&mut w);
    assert_eq!(w.get(arm), air);
}

fn carried_on_slime(top: &str) {
    let mut w = world!();
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let slime = w.id("slime_block", &[]);
    let power = w.id("redstone_block", &[]);
    let air = w.b().air();
    let top_state = w.id(top, &[]);
    let (base, source) = (BlockPos::new(0, 5, 0), BlockPos::new(-1, 5, 0));
    w.set(BlockPos::new(1, 5, 0), slime);
    w.set(BlockPos::new(1, 6, 0), top_state);
    w.set(base, piston);
    w.set(source, power);
    settle(&mut w);
    assert_eq!(w.prop(base, "extended"), "true");
    assert_eq!(w.get(BlockPos::new(2, 5, 0)), slime, "{top}: slime pushed");
    let pushed = w.name(BlockPos::new(2, 6, 0));
    assert!(pushed.starts_with(top), "{top} pushed: got {pushed}");
    w.set(source, air);
    settle(&mut w);
    assert_eq!(w.prop(base, "extended"), "false");
    assert_eq!(w.get(BlockPos::new(1, 5, 0)), slime, "{top}: slime pulled");
    let pulled = w.name(BlockPos::new(1, 6, 0));
    assert!(pulled.starts_with(top), "{top} pulled back: got {pulled}");
}

/// The carpet the slime carries survives a push and a pull.
#[test]
#[ignore = "daily"]
fn a_carpet_riding_on_slime_survives_a_push_and_a_pull() {
    carried_on_slime("white_carpet");
}

/// The rail the slime carries survives a push and a pull.
#[test]
#[ignore = "daily"]
fn a_rail_riding_on_slime_survives_a_push_and_a_pull() {
    carried_on_slime("rail");
}

/// `CarpetBlock.updateShape` breaks a carpet whose support goes, dropping it once.
#[test]
#[ignore = "daily"]
fn a_carpet_that_loses_its_support_drops_and_clears() {
    let mut w = world!();
    let stone = w.id("stone", &[]);
    let carpet = w.id("white_carpet", &[]);
    let air = w.b().air();
    let (under, at) = (BlockPos::new(0, 4, 0), BlockPos::new(0, 5, 0));
    w.set(under, stone);
    w.set(at, carpet);
    w.level.events.clear();
    w.set(under, air);
    let drops: Vec<(BlockPos, BlockStateId)> = w
        .level
        .events
        .iter()
        .filter_map(|e| match e {
            LevelEvent::DropResources { pos, state } => Some((*pos, *state)),
            _ => None,
        })
        .collect();
    assert_eq!(drops, vec![(at, carpet)]);
    assert_eq!(w.get(at), air);
}

/// `BaseRailBlock.neighborChanged` drops a rail the pushed block no longer supports.
#[test]
#[ignore = "daily"]
fn a_rail_on_a_block_a_piston_pushes_drops_once_and_clears() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let piston = w.id("piston", &[("facing", "east")]);
    let stone = w.id("stone", &[]);
    let rail = w.id("rail", &[]);
    let power = w.id("redstone_block", &[]);
    let rail_pos = BlockPos::new(2, 2, 0);
    w.set(BlockPos::new(0, 1, 0), piston);
    w.set(BlockPos::new(1, 1, 0), stone);
    w.set(BlockPos::new(2, 1, 0), stone);
    w.set(rail_pos, rail);
    w.level.events.clear();
    w.set(BlockPos::new(-1, 1, 0), power);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.get(rail_pos), w.b().air());
    assert_eq!(drops_at(&w, rail_pos), 1);
}

/// Quasi-connectivity: pistons, dispensers and droppers read the power around the block above them.
#[test]
#[ignore = "daily"]
fn quasi_connectivity_powers_pistons_dispensers_and_droppers() {
    let mut w = world!();
    let at = BlockPos::new(0, 5, 0);
    w.set(at, w.id("piston", &[("facing", "east")]));
    w.set(BlockPos::new(0, 6, 1), w.id("redstone_block", &[]));
    w.set(BlockPos::new(0, 5, -1), w.id("stone", &[]));
    settle(&mut w);
    assert_eq!(
        w.prop(at, "extended"),
        "true",
        "piston: beside the block above"
    );
    for name in ["dispenser", "dropper"] {
        for (offset, triggered) in [((1, 1, 0), "true"), ((1, -1, 0), "false")] {
            let mut w = world!();
            w.set(at, w.id(name, &[("facing", "north")]));
            w.set(
                BlockPos::new(offset.0, 5 + offset.1, offset.2),
                w.id("redstone_block", &[]),
            );
            let stone = w.id("stone", &[]);
            let air = w.b().air();
            w.set(BlockPos::new(-1, 5, 0), stone);
            w.set(BlockPos::new(-1, 5, 0), air);
            assert_eq!(w.prop(at, "triggered"), triggered, "{name} {offset:?}");
        }
    }
}

/// `CrafterBlock.neighborChanged` asks `hasNeighborSignal(pos)` only: no quasi-connectivity.
#[test]
#[ignore = "daily"]
fn a_crafter_has_no_quasi_connectivity_and_only_a_direct_signal_triggers_it() {
    let at = BlockPos::new(0, 5, 0);
    for (offset, triggered) in [
        ((0, 0, 1), "true"),
        ((0, 1, 0), "true"),
        ((1, 1, 0), "false"),
        ((0, 1, 1), "false"),
        ((0, 2, 0), "false"),
    ] {
        let mut w = world!();
        w.set(at, w.id("crafter", &[("orientation", "north_up")]));
        assert_eq!(w.prop(at, "triggered"), "false");
        w.set(
            BlockPos::new(offset.0, 5 + offset.1, offset.2),
            w.id("redstone_block", &[]),
        );
        let stone = w.id("stone", &[]);
        let air = w.b().air();
        w.set(BlockPos::new(-1, 5, 0), stone);
        w.set(BlockPos::new(-1, 5, 0), air);
        assert_eq!(w.prop(at, "triggered"), triggered, "crafter {offset:?}");
    }
}

/// `ServerLevel.blockEvents` is a FIFO that drops an event equal to one still queued.
#[test]
fn the_block_event_queue_is_fifo_and_drops_a_queued_duplicate() {
    let event = |x: i32, a: i32| BlockEventData {
        pos: BlockPos::new(x, 0, 0),
        block: BlockId(7),
        param_a: a,
        param_b: 0,
        note_override: None,
    };
    let mut ticks = Ticks::new(0);
    assert!(ticks.queue_block_event(event(0, 0)));
    assert!(ticks.queue_block_event(event(1, 0)));
    assert!(!ticks.queue_block_event(event(0, 0)));
    assert!(ticks.queue_block_event(event(0, 1)));
    assert_eq!(ticks.pop_block_event(), Some(event(0, 0)));
    assert!(
        ticks.queue_block_event(event(0, 0)),
        "popped, so queued again at the back"
    );
    assert_eq!(ticks.pop_block_event(), Some(event(1, 0)));
    assert_eq!(ticks.pop_block_event(), Some(event(0, 1)));
    assert_eq!(ticks.pop_block_event(), Some(event(0, 0)));
    assert_eq!(ticks.pop_block_event(), None);
}

/// An event queued while the queue drains runs in the same `runBlockEvents` call.
#[test]
#[ignore = "daily"]
fn a_block_event_queued_by_a_block_event_runs_in_the_same_pass() {
    let mut w = world!();
    let a_off = w.id("piston", &[("facing", "east"), ("extended", "false")]);
    let b_on = w.id("piston", &[("facing", "up"), ("extended", "true")]);
    let power = w.id("redstone_block", &[]);
    let (a, b, held) = (
        BlockPos::new(0, 5, 0),
        BlockPos::new(1, 6, 0),
        BlockPos::new(1, 5, 0),
    );
    w.put(a, a_off);
    w.put(BlockPos::new(0, 4, 0), power);
    w.put(held, power);
    w.put(b, b_on);
    let block = w.b().block(a_off);
    assert!(w.ticks.queue_block_event(BlockEventData {
        pos: a,
        block,
        param_a: 0,
        param_b: Direction::East as i32,
        note_override: None,
    }));
    run_block_events(&mut w);
    assert_eq!(w.prop(a, "extended"), "true");
    assert!(
        w.ticks.block_events.is_empty(),
        "the chained event already ran"
    );
    assert!(
        w.name(b).starts_with("moving_piston"),
        "the piston that lost its power retracted in the same pass"
    );
}

/// `PistonStructureResolver`: a fragile block at the start of the push pops and the piston extends.
#[test]
#[ignore = "daily"]
fn a_fragile_block_at_the_start_of_a_push_pops_with_a_drop() {
    let mut w = world!();
    w.floor(0, 4, "stone");
    let torch = w.id("torch", &[]);
    w.set(BlockPos::new(1, 1, 0), torch);
    w.set(
        BlockPos::new(0, 1, 0),
        w.id("piston", &[("facing", "east")]),
    );
    w.set(BlockPos::new(-1, 1, 0), w.id("redstone_block", &[]));
    settle(&mut w);
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "extended"), "true");
    assert!(w.name(BlockPos::new(1, 1, 0)).starts_with("piston_head"));
    assert_eq!(drops_at(&w, BlockPos::new(1, 1, 0)), 1);
}

/// A fragile block past a full twelve-block line pops without counting toward the limit.
#[test]
#[ignore = "daily"]
fn twelve_blocks_push_and_pop_the_fragile_block_beyond_them() {
    let mut w = world!();
    w.floor(0, 14, "stone");
    let dirt = w.id("dirt", &[]);
    let torch = w.id("torch", &[]);
    for x in 1..=12 {
        w.set(BlockPos::new(x, 1, 0), dirt);
    }
    w.set(BlockPos::new(13, 1, 0), torch);
    w.set(
        BlockPos::new(0, 1, 0),
        w.id("piston", &[("facing", "east")]),
    );
    w.set(BlockPos::new(-1, 1, 0), w.id("redstone_block", &[]));
    settle(&mut w);
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "extended"), "true");
    for x in 2..=13 {
        assert_eq!(w.get(BlockPos::new(x, 1, 0)), dirt, "x = {x}");
    }
    assert_eq!(drops_at(&w, BlockPos::new(13, 1, 0)), 1);
}

/// The sticky-piston TNT duper: the original TNT moves on while one is primed.
#[test]
#[ignore = "daily"]
fn a_piston_moves_the_tnt_while_one_tnt_is_primed() {
    let f = fixture();
    let mut w = World::new(f);
    let base = BlockPos::new(0, 2, 0);
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let slime = w.id("slime_block", &[]);
    let tnt = w.id("tnt", &[]);
    let torch = w.id("wall_torch", &[("facing", "north")]);
    let power = w.id("redstone_block", &[]);
    w.put(base, piston);
    w.put(base.offset(1, 0, 0), slime);
    w.put(base.offset(2, 0, 0), slime);
    w.put(base.offset(2, -1, 0), slime);
    w.put(base.offset(2, -1, -1), tnt);
    w.put(base.offset(2, 0, -1), torch);
    w.put(base.offset(2, -1, -2), power);
    w.put(base.offset(-1, 0, 0), power);
    f.behaviours.handle_neighbor_changed(
        &mut w.level,
        &mut w.ticks,
        base,
        f.behaviours.block(power),
    );
    f.behaviours.run_block_events(&mut w.level, &mut w.ticks);
    for _ in 0..10 {
        w.level.time += 1;
        f.behaviours.tick_block_entities(&mut w.level, &mut w.ticks);
    }
    let primed = w
        .level
        .events
        .iter()
        .filter(|e| matches!(e, LevelEvent::PrimeTnt { .. }))
        .count();
    assert_eq!(primed, 1);
    assert_eq!(w.get(base.offset(3, -1, -1)), tnt, "the moved TNT survives");
}

struct Rules {
    inner: TestLevel,
    rules: GameRules,
}
impl crate::level::BlockEntityNeighbors for Rules {}
impl LevelAccess for Rules {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.inner.block_state(pos)
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        self.inner.set_raw(pos, state)
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.inner.is_loaded(pos)
    }
    fn random(&mut self) -> &mut LevelRandom {
        self.inner.random()
    }
    fn game_time(&self) -> i64 {
        self.inner.game_time()
    }
    fn game_rules(&self) -> GameRules {
        self.rules
    }
}

/// `FlowingFluid.getNewLiquid`: two water sources beside a cell make a third only with `water_source_conversion`.
#[test]
#[ignore = "daily"]
fn two_water_sources_make_a_third_only_with_the_conversion_rule() {
    let f = fixture();
    let b = &f.behaviours;
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    let water = f.registry.default_state("minecraft:water").unwrap();
    for converts in [true, false] {
        let mut level = Rules {
            inner: TestLevel::new(b),
            rules: GameRules {
                water_source_conversion: converts,
                ..GameRules::default()
            },
        };
        let mut ticks = Ticks::new(0);
        for x in -4..4 {
            for z in -4..4 {
                ticks.add_empty_chunk(ChunkPos::new(x, z)).unwrap();
            }
        }
        for x in -12..=12 {
            for z in -12..=12 {
                level.inner.blocks.insert(BlockPos::new(x, 0, z), stone);
            }
        }
        for x in [0, 2] {
            assert!(b.set_block(
                &mut level,
                &mut ticks,
                BlockPos::new(x, 1, 0),
                water,
                flags::UPDATE_ALL
            ));
        }
        for _ in 0..20 {
            level.inner.time += 1;
            b.tick_scheduled(&mut level, &mut ticks);
        }
        let middle = level.block_state(BlockPos::new(1, 1, 0));
        assert_eq!(
            middle == water,
            converts,
            "water_source_conversion={converts}"
        );
    }
}
