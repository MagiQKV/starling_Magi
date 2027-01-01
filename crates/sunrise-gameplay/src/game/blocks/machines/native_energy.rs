//! Energy in a block's buffer for native server mods (docs/modding/src/how-to/native-mods.md): the buffer a mod
//! block declared through `native_block_entity_energy`, as the game's own `ENERGY` capability
//! reaches it through a side. Vanilla has no energy; the contract is NeoForge's
//! `SimpleEnergyHandler`. They act where the world is simulated, never on a client's copy, and
//! only on the handle's own level, installed or parked; their writes are kept by the transaction they are given.
use crate::game::ServerGame;
use mod_api::{BlockSide, TransactionContext};
use std::sync::LazyLock;
use sunrise_core::nbt::{Compound, JavaString, Tag};
use sunrise_gameplay_common::game::machine_containers::mod_energy_buffer;
use sunrise_gameplay_common::game::transactions::{KeptEnergy, LevelKey};
use sunrise_level::containers::{BlockEntity, ModEnergyBuffer};

/// Cached `"energy"` NBT key so reads and writes never allocate a `Vec<u16>`.
pub(in crate::game) fn energy_nbt_key() -> &'static JavaString {
    static KEY: LazyLock<JavaString> = LazyLock::new(|| JavaString::from("energy"));
    &KEY
}

/// The amount in `nbt`: the int `energy`, as `SimpleEnergyHandler` saves it;
/// anything else, or a negative, reads as empty.
fn read_energy(nbt: &Compound) -> i32 {
    match nbt.get(energy_nbt_key()) {
        Some(Tag::Int(energy)) => (*energy).max(0),
        _ => 0,
    }
}

/// `SimpleEnergyHandler.insert`: the room left (none when the amount is
/// over the capacity), the call's limit and what was offered, whichever is
/// least.
fn insert_amount(buffer: &ModEnergyBuffer, energy: i32, offered: i32) -> i32 {
    (buffer.capacity.saturating_sub(energy))
        .min(offered)
        .min(buffer.max_insert)
        .max(0)
}

/// `SimpleEnergyHandler.extract`: what is stored, the call's limit and what
/// was asked, whichever is least.
fn extract_amount(buffer: &ModEnergyBuffer, energy: i32, asked: i32) -> i32 {
    energy.min(asked).min(buffer.max_extract).max(0)
}

impl ServerGame<'_> {
    /// The buffer of the mod block at `at` in the handle's level and the energy it holds,
    /// if `at`'s side reaches a fill or a drain (none: every side does).
    fn energy_buffer<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        at: BlockSide,
    ) -> Option<(&'a ModEnergyBuffer, i32)> {
        let parts = self.handle_parts(lp, at.level).ok()?;
        let [x, y, z] = at.pos;
        let world = &parts.common.world;
        let (buffer, entity) = mod_energy_buffer(
            world,
            world.block(x, y, z),
            world.block_entities.get(&(x, y, z)),
            at.side,
        )
        .flatten()?;
        Some((&**buffer, read_energy(&entity.nbt)))
    }
    /// What the buffer at `at` takes (`insert`) or gives of up to `amount` through its side,
    /// written into its block entity, saved with its chunk and kept by the transaction.
    fn energy_moved(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: BlockSide,
        amount: u32,
        insert: bool,
    ) -> u32 {
        let Ok(dim) = self.handle_dim(lp, at.level) else {
            return 0;
        };
        let Some(parts) = self.server.levels.0.parts_mut(lp, dim) else {
            return 0;
        };
        let level = parts.common;
        let [x, y, z] = at.pos;
        let pos = (x, y, z);
        let Some(buffer) = level
            .world
            .block_entities
            .mod_energy(level.world.block(x, y, z).0)
        else {
            return 0;
        };
        let faces = match insert {
            true => &buffer.insert_faces,
            false => &buffer.extract_faces,
        };
        if at.side.is_some_and(|face| !faces[face as usize]) {
            return 0;
        }
        let Some(BlockEntity::Mod(m)) = level.world.block_entities.get(&pos) else {
            return 0;
        };
        let key = energy_nbt_key();
        let old_tag = m.nbt.get(key);
        let energy = match old_tag {
            Some(Tag::Int(e)) => (*e).max(0),
            _ => 0,
        };
        let amount = i32::try_from(amount).unwrap_or(i32::MAX);
        let (moved, after) = match insert {
            true => {
                let moved = insert_amount(buffer, energy, amount);
                (moved, energy.saturating_add(moved))
            }
            false => {
                let moved = extract_amount(buffer, energy, amount);
                (moved, energy - moved)
            }
        };
        if moved > 0 {
            let old_cloned = old_tag.cloned();
            let generation = level.world.block_entities.generation(&pos);
            self.common.transactions.writes = self.common.transactions.writes.wrapping_add(1);
            if let Some(journal) = self.common.transactions.level_mut(LevelKey::of(level)) {
                if !journal.block_entities.contains_key(&pos) {
                    journal.energy_only.entry(pos).or_insert(KeptEnergy {
                        energy: old_cloned,
                        generation,
                    });
                }
            } else {
                level.world.modified.insert((x >> 4, z >> 4));
            }
            if let Some(BlockEntity::Mod(m)) = level.world.block_entities.get_mut(&pos) {
                if let Some(slot) = m.nbt.get_mut(key) {
                    *slot = Tag::Int(after);
                } else {
                    m.nbt.insert(key.clone(), Tag::Int(after));
                }
            }
        }
        moved.unsigned_abs()
    }
    /// The energy the buffer of the mod block at `at` in the handle's level holds, for the
    /// game's own energy capability: none where no buffer is, for a stale handle, a chunk that
    /// isn't loaded, or the block entity ticking now, or where `at`'s side reaches neither a
    /// fill nor a drain.
    pub(in crate::game) fn energy_amount(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        at: BlockSide,
    ) -> Option<u32> {
        Some(self.energy_buffer(lp, at)?.1.unsigned_abs())
    }
    /// The capacity of the buffer at `at` (`energy_amount`), 0 where none is.
    pub(in crate::game) fn energy_capacity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        at: BlockSide,
    ) -> u32 {
        self.energy_buffer(lp, at)
            .map_or(0, |(buffer, _)| buffer.capacity.max(0).unsigned_abs())
    }
    /// `SimpleEnergyHandler.insert`: puts up to `amount` into the buffer at `at`
    /// (`energy_amount`) through its side, no more than its room and its limit per call,
    /// kept by transaction `tx`. How much went in.
    pub(in crate::game) fn energy_insert(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: BlockSide,
        amount: u32,
        tx: &TransactionContext,
    ) -> u32 {
        if !self.transaction_context_is_current(tx) {
            return 0;
        }
        self.energy_moved(lp, at, amount, true)
    }
    /// `SimpleEnergyHandler.extract`: takes up to `amount` out of the buffer at `at`
    /// (`energy_amount`) by its side, no more than it holds and its limit per call, kept
    /// by transaction `tx`. How much came out.
    pub(in crate::game) fn energy_extract(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: BlockSide,
        amount: u32,
        tx: &TransactionContext,
    ) -> u32 {
        if !self.transaction_context_is_current(tx) {
            return 0;
        }
        self.energy_moved(lp, at, amount, false)
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::HostTransaction;
    use mod_api::ServerHost;
    use std::sync::Arc;
    use sunrise_gameplay_common::game::SideGame as _;

    fn buffer(capacity: i32, max_insert: i32, max_extract: i32) -> ModEnergyBuffer {
        ModEnergyBuffer {
            capacity,
            max_insert,
            max_extract,
            insert_faces: [true; 6],
            extract_faces: [true; 6],
        }
    }

    fn with_capability_game(test: impl FnOnce(&mut crate::game::ServerGame<'_>)) {
        struct ArmorStandKey;

        #[mod_api::__subscriptions]
        impl mod_api::Hooks for ArmorStandKey {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                let _ = r.entity_type_key("minecraft:armor_stand");
            }
        }

        // Match the capability fixture's entity key slot before the game caches it.
        let mods = vec![mod_api::ModEntry::new("doubler", Box::new(ArmorStandKey))].into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(test)
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_energy_and_fluids_move_and_roll_back() {
        use mod_api::{
            BlockUpdateFlags, ENERGY, ENTITY_ENERGY, ENTITY_FLUIDS, Holder, move_energy,
            resource_util::move_resources,
        };
        use mod_platform::__private::part_tests::{game_thread, robot_fluid_key};
        use sunrise_core::geometry::{Direction, Vec3};
        use sunrise_level::chunk::Chunk;
        use sunrise_level::containers::{ModBlockEntity, ModBlockEntityFields};
        use sunrise_level::fast_hash::FxHashMap;
        use sunrise_sim::entities::ArmorStand;
        use sunrise_sim::mobs::Mob;
        use sunrise_sim::store::{
            base::{DEFAULT_MAX_AIR, EntityBase},
            cold::ColdBase,
        };
        with_capability_game(|game| {
            game.with_turn(|game, lp| {
                let _mods = game_thread();
                // Installing the capability fixture replaces the registry snapshot.
                sunrise_gameplay_common::game::mods::register_iterated_registries(
                    &game.options.resources,
                )
                .unwrap();
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let block = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                // Neither a fill nor a drain by the bottom.
                let mut faces = [true; 6];
                faces[Direction::Down as usize] = false;
                let declared = ModEnergyBuffer {
                    insert_faces: faces,
                    extract_faces: faces,
                    ..buffer(1000, 1000, 1000)
                };
                let pos = [0, 64, 0];
                assert_eq!(
                    game.level_set_block(lp, level, pos, block, BlockUpdateFlags::NEIGHBORS),
                    Ok(true)
                );
                let mut fields = ModBlockEntityFields::default();
                fields.nbt.insert("energy".into(), Tag::Int(800));
                lp.common.lv.world.block_entities.insert(
                    (0, 64, 0),
                    BlockEntity::Mod(Box::new(ModBlockEntity::new("test:battery".into(), fields))),
                );
                use mod_api::LevelHost as _;
                use sunrise_gameplay_common::game::GameGameExt1 as _;
                // Before the block entity pass builds the declared-buffer table (as on a client,
                // which never builds it), the view cannot resolve the game's buffer at the mod
                // block entity, and still tells a block with none.
                assert!(!lp.common.lv.world.block_entities.has_mod_energy_table());
                game.with_level(lp, |_, world, ticks| {
                    let view = world.view(ticks);
                    assert_eq!(view.has_energy_capability(pos, None), None);
                    assert_eq!(view.has_energy_capability([1, 64, 0], None), Some(false));
                });
                lp.common
                    .lv
                    .world
                    .block_entities
                    .set_mod_energy(FxHashMap::from_iter([(block.0, Arc::new(declared))]));
                // A placement preview that staged a block at `pos` sees no block entity there, so
                // the buffer does not answer; without the staged block it does.
                let staged = sunrise_world::level::PreviewBlocks::from_iter([(
                    sunrise_core::position::BlockPos::new(0, 64, 0),
                    block,
                )]);
                game.with_placement_preview_level(lp, |_, world, ticks| {
                    let preview = world.view(ticks).previewing(Some(&staged));
                    assert_eq!(preview.has_energy_capability(pos, None), Some(false));
                    let live = world.view(ticks).previewing(None);
                    assert_eq!(live.has_energy_capability(pos, None), Some(true));
                });
                // A read level (the one comparator signals and path hooks read) answers the same.
                let read = sunrise_gameplay_common::game::native_level_signals::ReadLevel::new(
                    lp,
                    &*game,
                    level,
                    &lp.common.lv.world,
                );
                assert_eq!(read.has_energy_capability(pos, None), Some(true));
                assert_eq!(
                    read.has_energy_capability(pos, Some(Direction::Down)),
                    Some(false)
                );
                assert_eq!(read.has_energy_capability([1, 64, 0], None), Some(false));
                for id in [13, 14] {
                    let base = EntityBase::new(
                        mod_api::EntityId::new(id).unwrap(),
                        mod_api::__private::resolved_entity_type_key("minecraft:armor_stand")
                            .unwrap(),
                        [0, 0, 0, id as i32],
                        Vec3::ZERO,
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_armor_stand(
                        lp,
                        base,
                        ColdBase::new(),
                        ArmorStand::new(Vec3::ZERO, 0.0),
                    );
                }
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let pig = Mob::new(pig, 0.0);
                let base = EntityBase::new(
                    mod_api::EntityId::new(15).unwrap(),
                    pig.kind.type_key,
                    [0, 0, 0, 15],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), pig);
                let (stand, other, pig) = (
                    game.entity(lp, 13).unwrap(),
                    game.entity(lp, 14).unwrap(),
                    game.entity(lp, 15).unwrap(),
                );
                // A level view asks presence without a host or a handler, by the same buffer rule
                // as acquisition: the buffer answers unsided and from every side but the bottom; a
                // neighbouring air block and an unloaded column do not.
                for (at, side, expected) in [
                    (pos, None, Some(true)),
                    (pos, Some(Direction::Up), Some(true)),
                    (pos, Some(Direction::North), Some(true)),
                    (pos, Some(Direction::Down), Some(false)),
                    ([1, 64, 0], None, Some(false)),
                    ([16, 64, 0], None, None),
                ] {
                    game.with_level(lp, |_, world, ticks| {
                        assert_eq!(
                            world.view(ticks).has_energy_capability(at, side),
                            expected,
                            "{at:?} {side:?}"
                        );
                    });
                    if expected.is_some() {
                        let host: &mut dyn ServerHost = &mut game.at(lp);
                        let acquired = level.capability(host, &ENERGY, at, side).is_some();
                        assert_eq!(Some(acquired), expected, "{at:?} {side:?}");
                    }
                }
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert!(pig.capability(host, &ENTITY_ENERGY, None).is_none());
                assert!(pig.capability(host, &ENTITY_FLUIDS, None).is_none());
                let source = level.capability(host, &ENERGY, pos, None).unwrap();
                // The side reaches the provider: this one answers from every side but below.
                assert!(
                    stand
                        .capability(host, &ENTITY_ENERGY, Some(Direction::Down))
                        .is_none()
                );
                assert!(
                    stand
                        .capability(host, &ENTITY_ENERGY, Some(Direction::Up))
                        .is_some()
                );
                let target = stand.capability(host, &ENTITY_ENERGY, None).unwrap();
                assert_eq!(
                    host.transaction(|host, tx| move_energy(host, &source, &target, 100, tx)),
                    Ok(100)
                );
                assert_eq!((source.amount(host), target.amount(host)), (700, 100));
                let abort: Result<(), mod_api::TransactionError<()>> =
                    host.transaction(|host, tx| {
                        assert_eq!(move_energy(host, &source, &target, 100, tx), Ok(100));
                        Err(())
                    });
                assert!(abort.is_err());
                assert_eq!((source.amount(host), target.amount(host)), (700, 100));
                robot_fluid_key()
                    .set(host, Holder::Entity(14), 600)
                    .unwrap();
                let tank = stand.capability(host, &ENTITY_FLUIDS, None).unwrap();
                let from = other.capability(host, &ENTITY_FLUIDS, None).unwrap();
                assert_eq!(
                    host.transaction(|host, tx| move_resources(
                        host,
                        &from,
                        &tank,
                        |_, _| true,
                        100,
                        Some(tx)
                    )),
                    Ok(100)
                );
                assert_eq!((from.amount(host, 0), tank.amount(host, 0)), (500, 100));
                let abort: Result<(), mod_api::TransactionError<()>> =
                    host.transaction(|host, tx| {
                        assert_eq!(
                            move_resources(host, &from, &tank, |_, _| true, 100, Some(tx)),
                            Ok(100)
                        );
                        Err(())
                    });
                assert!(abort.is_err());
                assert_eq!((from.amount(host, 0), tank.amount(host, 0)), (500, 100));
            })
        });
    }

    #[test]
    fn an_insert_stops_at_the_room_the_limit_and_the_offer() {
        let b = buffer(1000, 100, 50);
        assert_eq!(insert_amount(&b, 0, 40), 40);
        assert_eq!(insert_amount(&b, 0, 500), 100);
        assert_eq!(insert_amount(&b, 950, 500), 50);
        assert_eq!(insert_amount(&b, 1000, 500), 0);
        // Over the capacity after a mod update shrank it: nothing goes in.
        assert_eq!(insert_amount(&b, 1500, 500), 0);
        assert_eq!(insert_amount(&b, 0, i32::MAX), 100);
        assert_eq!(
            insert_amount(&buffer(i32::MAX, i32::MAX, 0), 5, i32::MAX),
            i32::MAX - 5
        );
    }

    #[test]
    fn an_extract_stops_at_what_is_stored_the_limit_and_the_ask() {
        let b = buffer(1000, 100, 50);
        assert_eq!(extract_amount(&b, 800, 30), 30);
        assert_eq!(extract_amount(&b, 800, 500), 50);
        assert_eq!(extract_amount(&b, 20, 500), 20);
        assert_eq!(extract_amount(&b, 0, 500), 0);
        assert_eq!(extract_amount(&buffer(1000, 100, 0), 800, 500), 0);
    }

    #[test]
    fn the_amount_reads_as_the_saved_int_and_anything_else_as_empty() {
        let mut nbt = Compound::new();
        assert_eq!(read_energy(&nbt), 0);
        nbt.insert(JavaString::from("energy"), Tag::Int(750));
        assert_eq!(read_energy(&nbt), 750);
        nbt.insert(JavaString::from("energy"), Tag::Int(-5));
        assert_eq!(read_energy(&nbt), 0);
        nbt.insert(
            JavaString::from("energy"),
            Tag::String(JavaString::from("lots")),
        );
        assert_eq!(read_energy(&nbt), 0);
    }

    #[test]
    #[ignore = "daily"]
    fn a_buffers_energy_moves_by_its_sides_and_limits_and_an_abort_puts_it_back() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::{BlockUpdateFlags, ENERGY, move_energy};
        use sunrise_core::geometry::Direction;
        use sunrise_level::chunk::Chunk;
        use sunrise_level::containers::{ModBlockEntity, ModBlockEntityFields};
        use sunrise_level::fast_hash::FxHashMap;
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let level = game.level(lp, "minecraft:overworld").unwrap();
                let block = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                // A buffer of 1000 taking at most 300 an insert, from every side but its top, and
                // giving at most 500 an extract, by every side.
                let mut fills = [true; 6];
                fills[Direction::Up as usize] = false;
                let buffer = ModEnergyBuffer {
                    insert_faces: fills,
                    ..buffer(1000, 300, 500)
                };
                let tables = FxHashMap::from_iter([(block.0, Arc::new(buffer))]);
                lp.common.lv.world.block_entities.set_mod_energy(tables);
                let (from, to) = ([0, 64, 0], [2, 64, 0]);
                for (pos, energy) in [(from, 800), (to, 0)] {
                    let flags = BlockUpdateFlags::NEIGHBORS;
                    assert_eq!(game.level_set_block(lp, level, pos, block, flags), Ok(true));
                    let mut fields = ModBlockEntityFields::default();
                    fields
                        .nbt
                        .insert(JavaString::from("energy"), Tag::Int(energy));
                    let entity = BlockEntity::Mod(Box::new(ModBlockEntity::new(
                        "test:battery".into(),
                        fields,
                    )));
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .insert((pos[0], pos[1], pos[2]), entity);
                }
                let moved = |game: &mut crate::game::ServerGame<'_>,
                             lp: &mut crate::game::server_side::ServerTurn,
                             side,
                             max,
                             commit: bool| {
                    let host: &mut dyn ServerHost = &mut game.at(lp);
                    let source = level.capability(host, &ENERGY, from, None).unwrap();
                    let target = level.capability(host, &ENERGY, to, side).unwrap();
                    host.transaction(|host, tx| {
                        let moved = move_energy(host, &source, &target, max, tx).unwrap();
                        if commit { Ok(moved) } else { Err(moved) }
                    })
                };
                let held =
                    |game: &mut crate::game::ServerGame<'_>,
                     lp: &mut crate::game::server_side::ServerTurn| {
                        let host: &mut dyn ServerHost = &mut game.at(lp);
                        [from, to].map(|pos| {
                            let buffer = level.capability(host, &ENERGY, pos, None).unwrap();
                            buffer.amount(host)
                        })
                    };
                // The target's limit per insert: the move is tried again with the 300 it took.
                assert_eq!(moved(game, lp, None, 1000, true), Ok(300));
                assert_eq!(held(game, lp), [500, 300]);
                // Its top takes no fill, and nothing moves.
                assert_eq!(moved(game, lp, Some(Direction::Up), 1000, true), Ok(0));
                assert_eq!(held(game, lp), [500, 300]);
                // An aborted move leaves both as they were and marks nothing modified.
                lp.common.lv.world.modified.clear();
                assert_eq!(
                    moved(game, lp, None, 200, false),
                    Err(mod_api::TransactionError::Aborted(200))
                );
                assert_eq!(held(game, lp), [500, 300]);
                assert!(
                    lp.common.lv.world.modified.is_empty(),
                    "aborted root energy move must not dirty chunks"
                );

                // Nested abort inside an outer committing transaction restores both sides.
                lp.common.lv.world.modified.clear();
                let outer_ok: Result<(), mod_api::TransactionError<()>> = {
                    let host: &mut dyn ServerHost = &mut game.at(lp);
                    let source = level.capability(host, &ENERGY, from, None).unwrap();
                    let target = level.capability(host, &ENERGY, to, None).unwrap();
                    host.transaction(|host, _| {
                        let inner: Result<u32, mod_api::TransactionError<u32>> =
                            host.transaction(|host, tx| {
                                let m = move_energy(host, &source, &target, 150, tx).unwrap();
                                Err(m)
                            });
                        assert_eq!(inner, Err(mod_api::TransactionError::Aborted(150)));
                        Ok(())
                    })
                };
                assert_eq!(outer_ok, Ok(()));
                assert_eq!(held(game, lp), [500, 300]);
                assert!(
                    lp.common.lv.world.modified.is_empty(),
                    "nested aborted energy move must not dirty chunks"
                );

                // Inner commit followed by outer abort (same dimension) restores both sides.
                lp.common.lv.world.modified.clear();
                let outer_abort: Result<(), mod_api::TransactionError<()>> = {
                    let host: &mut dyn ServerHost = &mut game.at(lp);
                    let source = level.capability(host, &ENERGY, from, None).unwrap();
                    let target = level.capability(host, &ENERGY, to, None).unwrap();
                    host.transaction(|host, _| {
                        let inner = host.transaction(|host, tx| {
                            Ok::<u32, ()>(move_energy(host, &source, &target, 150, tx).unwrap())
                        });
                        assert_eq!(inner, Ok(150));
                        assert_eq!(source.amount(host), 350);
                        assert_eq!(target.amount(host), 450);
                        Err(())
                    })
                };
                assert!(outer_abort.is_err());
                assert_eq!(held(game, lp), [500, 300]);
                assert!(
                    lp.common.lv.world.modified.is_empty(),
                    "outer-aborted same-dim energy move must not dirty chunks"
                );

                // Inner commit followed by outer abort across dimensions: Overworld outer ->
                // Nether middle -> Overworld inner commits -> Nether commits -> Overworld outer aborts.
                lp.common.lv.world.modified.clear();
                let overworld_dim = lp.common.lv.dim();
                let overworld_id =
                    crate::game::server_side::levels::LevelId::loaded(lp, game, overworld_dim)
                        .unwrap();
                let nether_id = game.test_admit_dim(lp, sunrise_gameplay_common::game::Dim::Nether);
                game.storage_scope(lp, |game, lp, _| {
                    let nether_entered = game.run_in_level(lp, nether_id, |game, lp| {
                        game.storage_scope(lp, |game, lp, _| {
                            let overworld_entered =
                                game.run_in_level(lp, overworld_id, |game, lp| {
                                    let host: &mut dyn ServerHost = &mut game.at(lp);
                                    let source =
                                        level.capability(host, &ENERGY, from, None).unwrap();
                                    let target = level.capability(host, &ENERGY, to, None).unwrap();
                                    let inner = host.transaction(|host, tx| {
                                        Ok::<u32, ()>(
                                            move_energy(host, &source, &target, 150, tx).unwrap(),
                                        )
                                    });
                                    assert_eq!(inner, Ok(150));
                                    assert_eq!(source.amount(host), 350);
                                    assert_eq!(target.amount(host), 450);
                                });
                            assert!(overworld_entered.is_ok(), "the inner level is entered");
                            ((), true)
                        })
                    });
                    assert!(nether_entered.is_ok(), "the middle level is entered");
                    ((), false)
                });
                assert_eq!(held(game, lp), [500, 300]);
                assert!(
                    lp.common.lv.world.modified.is_empty(),
                    "outer-aborted cross-dim energy move must not dirty chunks"
                );
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn energy_push_161_machines_benchmark() {
        use crate::game::native_entity_refs::tests::with_game_at;
        use mod_api::{
            Block, BlockCapabilityCache, BlockEntityPart, BlockEntityTickEvent, BlockPart,
            BlockUpdateFlags, ENERGY, EnergyHandler, Hooks, InfiniteEnergyHandler, ModEntry, Mods,
            Overanswered, Registrar, RegistrationContext, ServerHost, TransactionContext,
            TransactionError, move_energy,
        };
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use std::time::Instant;
        use sunrise_core::geometry::Direction;
        use sunrise_level::chunk::Chunk;
        use sunrise_level::containers::{ModBlockEntity, ModBlockEntityFields};
        use sunrise_level::fast_hash::FxHashMap;

        const CREATIVE_BLOCK: &str = "powah_repro:creative_cell";
        const CABLE_BLOCK: &str = "powah_repro:cable";
        const BASIC_BLOCK: &str = "powah_repro:basic_cell";
        const MACHINE_BLOCK: &str = "powah_repro:machine";

        struct CableEnergy {
            level: mod_api::LevelRef,
            sink_pos: [i32; 3],
        }
        impl EnergyHandler for CableEnergy {
            fn amount(&self, _: &mut dyn ServerHost) -> u32 {
                0
            }
            fn capacity(&self, _: &mut dyn ServerHost) -> u32 {
                100_000
            }
            fn insert(
                &self,
                host: &mut dyn ServerHost,
                tx: &TransactionContext,
                amount: u32,
            ) -> Result<u32, TransactionError<Overanswered>> {
                if let Some(sink) =
                    self.level
                        .capability(host, &ENERGY, self.sink_pos, Some(Direction::West))
                {
                    sink.insert(host, tx, amount)
                } else {
                    Ok(0)
                }
            }
            fn extract(
                &self,
                _: &mut dyn ServerHost,
                _: &TransactionContext,
                _: u32,
            ) -> Result<u32, TransactionError<Overanswered>> {
                Ok(0)
            }
        }

        type CapCachePair = (
            BlockCapabilityCache<dyn EnergyHandler>,
            BlockCapabilityCache<dyn EnergyHandler>,
        );
        type CapCacheMap = FxHashMap<[i32; 3], CapCachePair>;

        #[derive(Clone, Default)]
        struct PowahReproMod {
            pushed: Arc<AtomicU64>,
            use_cache: Arc<AtomicBool>,
            caches: Arc<Mutex<CapCacheMap>>,
        }

        #[mod_api::__subscriptions]
        impl Hooks for PowahReproMod {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                let creative = r
                    .block_entity_type("creative_cell")
                    .blocks(&[CREATIVE_BLOCK])
                    .build();
                let cable = r.block_entity_type("cable").blocks(&[CABLE_BLOCK]).build();
                let basic = r
                    .block_entity_type("basic_cell")
                    .blocks(&[BASIC_BLOCK])
                    .build();
                let machine = r
                    .block_entity_type("machine")
                    .blocks(&[MACHINE_BLOCK])
                    .build();
                r.block_entity_part(&creative, self.clone()).unwrap();
                r.block_entity_part(&cable, self.clone()).unwrap();
                r.block_entity_part(&basic, self.clone()).unwrap();
                r.block_entity_part(&machine, self.clone()).unwrap();
                r.block_entity_capability(&ENERGY, &creative, |_, _, _, _, offer| {
                    offer.offer(|| Box::new(InfiniteEnergyHandler));
                });
                r.block_entity_capability(&ENERGY, &cable, |_, at, _, _, offer| {
                    // Each line runs +X from x=0 (creative) through x=1..=16 (cables) to x=17 (basic).
                    let sink_pos = [17, at.pos[1], at.pos[2]];
                    offer.offer(|| {
                        Box::new(CableEnergy {
                            level: at.level,
                            sink_pos,
                        })
                    });
                });
            }
            fn blocks(&self, _: &RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
                for id in [CREATIVE_BLOCK, CABLE_BLOCK, BASIC_BLOCK, MACHINE_BLOCK] {
                    event.register(Block::new(id, "minecraft:stone")).unwrap();
                }
            }
        }

        #[mod_api::sunrise_part]
        impl BlockPart for PowahReproMod {}

        #[mod_api::sunrise_part]
        impl BlockEntityPart for PowahReproMod {
            fn block_entity_tick(&self, event: &mut BlockEntityTickEvent<'_>) {
                let Some((id, handle)) = event.subject.with_view(|mut view| {
                    let id = view.id().to_owned();
                    let handle = view.handle();
                    if id == "powah_repro:cable" {
                        return (id, handle);
                    }
                    let counter = match view.nbt().get(&JavaString::from("tick_count")) {
                        Some(Tag::Int(n)) => *n,
                        _ => 0,
                    };
                    let _ =
                        view.set_nbt(JavaString::from("tick_count"), Some(Tag::Int(counter + 1)));
                    (id, handle)
                }) else {
                    return;
                };
                if id == "powah_repro:cable" {
                    return;
                }
                if id == "powah_repro:creative_cell" || id == "powah_repro:basic_cell" {
                    let host = event.subject.host();
                    let Some(pos) = handle.position(host) else {
                        return;
                    };
                    let level = handle.level();
                    let next_pos = if id == "powah_repro:creative_cell" {
                        [pos[0] + 1, pos[1], pos[2]]
                    } else {
                        [pos[0] - 1, pos[1], pos[2]]
                    };
                    if self.use_cache.load(Ordering::Relaxed) {
                        let mut caches = self.caches.lock().unwrap();
                        let (from_cache, to_cache) = caches.entry(pos).or_insert_with(|| {
                            (
                                BlockCapabilityCache::new(
                                    &ENERGY,
                                    level,
                                    pos,
                                    Some(Direction::East),
                                ),
                                BlockCapabilityCache::new(
                                    &ENERGY,
                                    level,
                                    next_pos,
                                    Some(Direction::West),
                                ),
                            )
                        });
                        if let (Some(from), Some(to)) = (from_cache.get(host), to_cache.get(host))
                            && let Ok(moved) =
                                host.transaction(|host, tx| move_energy(host, from, to, 500, tx))
                        {
                            self.pushed.fetch_add(u64::from(moved), Ordering::Relaxed);
                        }
                    } else {
                        let from = level.capability(host, &ENERGY, pos, Some(Direction::East));
                        let to = level.capability(host, &ENERGY, next_pos, Some(Direction::West));
                        if let (Some(from), Some(to)) = (from, to)
                            && let Ok(moved) =
                                host.transaction(|host, tx| move_energy(host, &from, &to, 500, tx))
                        {
                            self.pushed.fetch_add(u64::from(moved), Ordering::Relaxed);
                        }
                    }
                }
            }
        }

        let part = PowahReproMod::default();
        let mods: Mods = vec![ModEntry::new("powah_repro", Box::new(part.clone()))].into();
        mod_platform::__private::install(mods.clone());
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        let base = crate::game::native_entity_refs::tests::fixture_root();
        let root =
            sunrise_gameplay_common::game::mods::content_root(&base, &Default::default()).unwrap();

        with_game_at(root.prepared().to_path_buf(), |game| {
            game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            for cx in 0..=2 {
                for cz in 0..=1 {
                    lp.common.lv
                        .world
                        .chunks
                        .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
                }
            }
            let level = game.level(lp, "minecraft:overworld").unwrap();
            let registry = game.pack.assets.registry;
            let creative_state = registry.default_state(CREATIVE_BLOCK).unwrap();
            let cable_state = registry.default_state(CABLE_BLOCK).unwrap();
            let basic_state = registry.default_state(BASIC_BLOCK).unwrap();
            let machine_state = registry.default_state(MACHINE_BLOCK).unwrap();

            // Basic cells use the game's built-in ENERGY buffer (SimpleEnergyHandler).
            game.bind_server_ticking_states(lp);
            lp.common.lv
                .world
                .block_entities
                .set_mod_energy(FxHashMap::from_iter([(
                    basic_state.0,
                    Arc::new(buffer(i32::MAX, 1_000, 1_000)),
                )]));

            let place = |game: &mut ServerGame<'_>,
                         lp: &mut crate::game::server_side::ServerTurn,
                         pos: [i32; 3],
                         state,
                         be_id: &str,
                         energy: Option<i32>| {
                assert_eq!(
                    game.level_set_block(lp, level, pos, state, BlockUpdateFlags::NEIGHBORS),
                    Ok(true)
                );
                let mut fields = ModBlockEntityFields::default();
                fields
                    .nbt
                    .insert(JavaString::from("tick_count"), Tag::Int(0));
                fields.nbt.insert(JavaString::from("tier"), Tag::Int(3));
                fields.nbt.insert(JavaString::from("mode"), Tag::Int(1));
                if let Some(e) = energy {
                    fields.nbt.insert(JavaString::from("energy"), Tag::Int(e));
                }
                lp.common.lv.world.block_entities.insert(
                    (pos[0], pos[1], pos[2]),
                    BlockEntity::Mod(Box::new(ModBlockEntity::new(be_id.into(), fields))),
                );
            };

            // 8 lines: creative cell (x=0) -> 16 cables (x=1..=16) -> basic cell (x=17) = 144 blocks.
            for z in 0..8 {
                place(
                    game,
                    lp,
                    [0, 64, z],
                    creative_state,
                    "powah_repro:creative_cell",
                    None,
                );
                for x in 1..=16 {
                    place(game, lp, [x, 64, z], cable_state, "powah_repro:cable", None);
                }
                place(
                    game,
                    lp,
                    [17, 64, z],
                    basic_state,
                    "powah_repro:basic_cell",
                    Some(100_000),
                );
            }
            // 8 solar panels + 8 generators + 1 charger = 17 standing machines -> 161 total.
            for i in 0..17 {
                place(
                    game,
                    lp,
                    [i, 64, 10],
                    machine_state,
                    "powah_repro:machine",
                    None,
                );
            }
            assert_eq!(lp.common.lv.world.block_entities.len(), 161);

            // Warmup 20 ticks.
            for _ in 0..20 {
                game.tick_block_entities(lp).unwrap();
            }

            // 1) Microbench: LevelRef::capability(&ENERGY) uncached (mod provider & game default)
            let iters = 5_000u32;
            let t0 = Instant::now();
            for _ in 0..iters {
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let c = level
                    .capability(host, &ENERGY, [1, 64, 0], Some(Direction::West))
                    .unwrap();
                std::hint::black_box(c);
            }
            let cap_mod_us = t0.elapsed().as_secs_f64() * 1e6 / f64::from(iters);

            let t0 = Instant::now();
            for _ in 0..iters {
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let c = level
                    .capability(host, &ENERGY, [17, 64, 0], Some(Direction::West))
                    .unwrap();
                std::hint::black_box(c);
            }
            let cap_game_us = t0.elapsed().as_secs_f64() * 1e6 / f64::from(iters);

            // 2) Microbench: BlockCapabilityCache::get (repeat hit)
            let mut cache =
                BlockCapabilityCache::new(&ENERGY, level, [17, 64, 0], Some(Direction::West));
            {
                let host: &mut dyn ServerHost = &mut game.at(lp);
                assert!(cache.get(host).is_some());
            }
            let t0 = Instant::now();
            for _ in 0..iters {
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let c = cache.get(host).unwrap();
                std::hint::black_box(c as *const _);
            }
            let cache_hit_us = t0.elapsed().as_secs_f64() * 1e6 / f64::from(iters);

            // 3) Microbench: host.transaction(move_energy(creative -> basic_cell))
            let (from, to) = {
                let host: &mut dyn ServerHost = &mut game.at(lp);
                (
                    level
                        .capability(host, &ENERGY, [0, 64, 0], Some(Direction::East))
                        .unwrap(),
                    level
                        .capability(host, &ENERGY, [17, 64, 0], Some(Direction::West))
                        .unwrap(),
                )
            };
            let t0 = Instant::now();
            for _ in 0..iters {
                let host: &mut dyn ServerHost = &mut game.at(lp);
                let moved = host
                    .transaction(|host, tx| move_energy(host, &from, &to, 100, tx))
                    .unwrap();
                std::hint::black_box(moved);
            }
            let tx_move_us = t0.elapsed().as_secs_f64() * 1e6 / f64::from(iters);

            // 4) Microbench: single machine tick (BE view read + set_nbt write-back)
            let t0 = Instant::now();
            for _ in 0..iters {
                assert!(game.tick_mod_block_entity_loaded(lp, (0, 64, 10)));
            }
            let machine_tick_us = t0.elapsed().as_secs_f64() * 1e6 / f64::from(iters);

            // 5) Full 161-block scene: 200 ticks uncached, then 200 ticks with BlockCapabilityCache.
            let ticks = 200u32;
            part.use_cache.store(false, Ordering::Relaxed);
            let t0 = Instant::now();
            for _ in 0..ticks {
                game.tick_block_entities(lp).unwrap();
            }
            let scene_mspt = t0.elapsed().as_secs_f64() * 1e3 / f64::from(ticks);

            part.use_cache.store(true, Ordering::Relaxed);
            // Prime caches for 5 ticks before measuring steady-state cached MSPT.
            for _ in 0..5 {
                game.tick_block_entities(lp).unwrap();
            }
            let t0 = Instant::now();
            for _ in 0..ticks {
                game.tick_block_entities(lp).unwrap();
            }
            let scene_cached_mspt = t0.elapsed().as_secs_f64() * 1e3 / f64::from(ticks);

            println!(
                "BENCH_7308 cap_mod_us={cap_mod_us:.3} cap_game_us={cap_game_us:.3} cache_hit_us={cache_hit_us:.3} tx_move_us={tx_move_us:.3} machine_tick_us={machine_tick_us:.3} scene_161_mspt={scene_mspt:.3} scene_161_cached_mspt={scene_cached_mspt:.3}"
            );
            assert!(part.pushed.load(Ordering::Relaxed) > 0);
        })
        });
    }
}
