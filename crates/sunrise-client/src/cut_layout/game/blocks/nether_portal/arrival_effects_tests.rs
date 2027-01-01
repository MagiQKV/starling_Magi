//! Actual departure/recreation and TNT blasts, not calls to the arrival-effects helper.
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_core::position::BlockPos;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::Dim;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::nether_portal::PortalState;
use sunrise_sim::store::key::EntityKey;

fn prepare(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    game.build_registries();
    game.set_allow_commands(true);
    game.options.dedicated = Some(Vec::new());
    game.native_lifecycle.world_open_ready().unwrap();
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
}

fn only_tnt(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> EntityKey {
    lp.common.lv.bodies.tnts.iter().next().unwrap().0
}

fn item_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, i: usize) -> EntityKey {
    lp.common.lv.bodies.items.iter().nth(i).unwrap().0
}

fn item_id(lp: &sunrise_gameplay::game::server_side::ServerTurn, i: usize) -> u32 {
    lp.common.lv.store.base(item_key(lp, i)).unwrap().id.get()
}

/// Capture a real portal traveller, open its destination, and light its arrival area.
fn depart(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Vec3 {
    let entry = BlockPos::new(8, 70, 8);
    let portal = game
        .pack
        .assets
        .registry
        .default_state("minecraft:nether_portal")
        .unwrap();
    lp.common
        .lv
        .world
        .set(entry.x, entry.y, entry.z, portal)
        .unwrap();
    game.send_through_portal(lp, id, entry);
    assert_eq!(game.server.portals.pending.len(), 1);
    game.set_root_dim(lp, Dim::Nether).unwrap();
    let plan = game.server.portals.pending[0].plan;
    assert_eq!(plan.dim, Dim::Nether);
    let (cx, cz) = (plan.approximate.x >> 4, plan.approximate.z >> 4);
    for z in cz - 1..=cz + 1 {
        for x in cx - 1..=cx + 1 {
            lp.lv
                .streaming
                .insert_remote(&mut lp.common.lv.world, Chunk::empty(x, z));
        }
    }
    let exit = game
        .nether_exit_portal(lp, &plan)
        .expect("exit portal built");
    game.arrival(lp, &plan, exit).0
}

#[test]
#[ignore = "daily"]
fn portal_arrival_effects_merge_items_before_their_first_tick() {
    run_portal_arrival_effects_merge_items_before_their_first_tick();
}

pub(crate) fn run_portal_arrival_effects_merge_items_before_their_first_tick() {
    for (incoming, waiting, incoming_age, waiting_age) in [
        (3, 5, 5999, 41),
        (5, 3, 7, 41),
        (3, 5, -32768, 41),
        (3, 5, 6000, 41),
    ] {
        with_game(|game| {
            game.with_turn(|game, lp| {
                prepare(game, lp);
                game.spawn_item_own(
                    lp,
                    ItemStack::new("minecraft:stick", incoming),
                    [8.5, 70.0, 8.5],
                    0,
                );
                let key = item_key(lp, 0);
                lp.common.lv.bodies.items.get_mut(key).unwrap().age = incoming_age;
                let id = item_id(lp, 0);
                let at = depart(game, lp, id);
                assert!(lp.common.lv.bodies.items.iter().len() == 0);
                game.spawn_item_own(
                    lp,
                    ItemStack::new("minecraft:stick", waiting),
                    [at.x, at.y, at.z],
                    0,
                );
                let key = item_key(lp, 0);
                lp.common.lv.bodies.items.get_mut(key).unwrap().age = waiting_age;
                game.resolve_arrivals(lp);
                game.drain_raised_transfers(lp);
                assert!(game.server.portals.pending.is_empty());
                let mergeable = incoming_age != -32768 && incoming_age < 6000;
                assert_eq!(
                    lp.common.lv.bodies.items.iter().len(),
                    if mergeable { 1 } else { 2 }
                );
                if mergeable {
                    let key = item_key(lp, 0);
                    let item = lp.common.lv.bodies.items.get(key).unwrap();
                    let base = lp.common.lv.store.base(key).unwrap();
                    assert_eq!(item.stack.count, incoming + waiting);
                    assert_eq!(item.age, incoming_age.min(waiting_age));
                    assert_eq!(
                        base.tick_count, 0,
                        "merge must not wait for ItemEntity.tick"
                    );
                }
            })
        });
    }
}

/// Expire an actual primed TNT beside a portal and an ordinary block. A valid
/// frame keeps neighbour updates from removing a protected portal indirectly.
pub(crate) fn assert_tnt_blast(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    protected: bool,
) {
    assert_eq!(lp.common.lv.bodies.tnts.iter().len(), 1);
    let key = only_tnt(lp);
    let at = lp.common.lv.store.base(key).unwrap().position();
    let (x, y, z) = (
        at.x.floor() as i32,
        at.y.floor() as i32,
        at.z.floor() as i32,
    );
    let registry = game.pack.assets.registry;
    let portal = registry.default_state("minecraft:nether_portal").unwrap();
    let obsidian = registry.default_state("minecraft:obsidian").unwrap();
    let dirt = registry.default_state("minecraft:dirt").unwrap();
    for dz in -1..=1 {
        for dx in -1..=1 {
            let (cx, cz) = ((x >> 4) + dx, (z >> 4) + dz);
            if !lp.common.lv.world.chunks.contains_key(&(cx, cz)) {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((cx, cz), std::sync::Arc::new(Chunk::empty(cx, cz)));
            }
        }
    }
    for yy in y - 1..=y + 3 {
        for xx in x - 1..=x + 2 {
            let state = if yy == y - 1 || yy == y + 3 || xx == x - 1 || xx == x + 2 {
                obsidian
            } else {
                portal
            };
            lp.common.lv.world.set(xx, yy, z, state).unwrap();
        }
    }
    lp.common.lv.world.set(x, y, z + 1, dirt).unwrap();
    let id = lp.common.lv.store.base(key).unwrap().id.get();
    lp.lv.portal_states.entities.insert(
        id,
        PortalState {
            cooldown: if protected { 0 } else { 300 },
            process: None,
        },
    );
    crate::game::minecarts::set_velocity(game, lp, key, Vec3::ZERO);
    lp.common.lv.bodies.tnts.get_mut(key).unwrap().no_gravity = true;
    lp.common.lv.bodies.tnts.get_mut(key).unwrap().fuse = 1;
    game.tick_tnt_body(lp, key).unwrap();
    assert_eq!(lp.common.lv.bodies.tnts.iter().len(), 0);
    assert_eq!(lp.common.lv.world.block(x, y, z) == portal, protected);
    assert_ne!(
        lp.common.lv.world.block(x, y, z + 1),
        dirt,
        "ordinary blocks still explode"
    );
    assert_eq!(lp.common.lv.world.block(x - 1, y, z), obsidian);
}

#[test]
#[ignore = "daily"]
fn portal_arrival_effects_tnt_protection_is_live_but_not_saved() {
    run_portal_arrival_effects_tnt_protection_is_live_but_not_saved();
}

pub(crate) fn run_portal_arrival_effects_tnt_protection_is_live_but_not_saved() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            prepare(game, lp);
            game.summon_with_nbt(
                lp,
                "minecraft:tnt",
                [8.5, 70.0, 8.5],
                "{fuse:200s,NoGravity:1b}",
            )
            .unwrap();
            let key = only_tnt(lp);
            let old = lp.common.lv.store.base(key).unwrap().id.get();
            assert!(!lp.common.lv.bodies.tnts.get(key).unwrap().used_portal);
            depart(game, lp, old);
            game.resolve_arrivals(lp);
            game.drain_raised_transfers(lp);
            assert!(game.server.portals.pending.is_empty());
            assert_eq!(lp.common.lv.bodies.tnts.iter().len(), 1);
            let key = only_tnt(lp);
            assert_ne!(lp.common.lv.store.base(key).unwrap().id.get(), old);
            assert!(lp.common.lv.bodies.tnts.get(key).unwrap().used_portal);
            let saved = game.tnt_nbt(lp, key);
            for key in ["usedPortal", "used_portal", "UsedPortal"] {
                assert!(saved.get(key).is_none());
            }
            let id = lp.common.lv.store.base(key).unwrap().id.get();
            game.apply_entity_nbt(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Tnt(id),
                saved.clone(),
            )
            .unwrap();
            assert!(
                lp.common.lv.bodies.tnts.get(key).unwrap().used_portal,
                "loading data into the live instance does not reset it"
            );
            assert_tnt_blast(game, lp, true);
            game.forget_entity(lp, id);
            let uuid = sunrise_sim::entity_nbt::uuid(&saved);
            game.load_tnt(lp, saved, uuid);
            assert!(
                !lp.common
                    .lv
                    .bodies
                    .tnts
                    .get(only_tnt(lp))
                    .unwrap()
                    .used_portal,
                "a disk recreation starts with the constructor default"
            );
            assert_tnt_blast(game, lp, false);
            game.summon_with_nbt(
                lp,
                "minecraft:tnt",
                [8.5, 70.0, 8.5],
                "{fuse:200s,NoGravity:1b}",
            )
            .unwrap();
            assert!(
                !lp.common
                    .lv
                    .bodies
                    .tnts
                    .get(only_tnt(lp))
                    .unwrap()
                    .used_portal
            );
            assert_tnt_blast(game, lp, false);
        });
    });
}

use mod_api::{EntityConstructingEvent, EntityJoinLevelEvent, Flow, Hooks, HostSide, ServerHost};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

struct RemoveOnArrival {
    armed: Arc<AtomicBool>,
    victim: Arc<AtomicU32>,
    calls: Arc<AtomicU32>,
}

#[mod_api::__subscriptions]
impl Hooks for RemoveOnArrival {
    fn entity_join_level(
        &self,
        host: &mut dyn ServerHost,
        event: &mut EntityJoinLevelEvent<'_>,
    ) -> Flow {
        if event.kind == "minecraft:item" && self.armed.swap(false, Ordering::SeqCst) {
            let victim = self.victim.load(Ordering::SeqCst);
            let victim = if victim == 0 {
                event.subject.id().get()
            } else {
                victim
            };
            assert!(host.entity(victim).unwrap().discard(host));
            self.calls.fetch_add(1, Ordering::SeqCst);
        }
        Flow::Continue
    }
}

fn callback_destination(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    portal: bool,
) -> Vec3 {
    if portal {
        depart(game, lp, id)
    } else {
        game.set_root_dim(lp, Dim::Nether).unwrap();
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        Vec3::new(8.5, 70.0, 8.5)
    }
}

fn complete_callback_arrival(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    portal: bool,
    at: Vec3,
) {
    if portal {
        game.resolve_arrivals(lp);
        assert!(game.server.portals.pending.is_empty());
    } else {
        game.set_root_dim(lp, Dim::Overworld).unwrap();
        let entity = game.entity(lp, id).unwrap();
        assert!(game.entity_teleport_to_level(
            lp,
            entity,
            "minecraft:the_nether",
            [at.x, at.y, at.z],
            None,
        ));
        game.set_root_dim(lp, Dim::Nether).unwrap();
    }
    game.drain_raised_transfers(lp);
}

#[test]
#[ignore = "daily"]
fn portal_arrival_effects_join_removals_cannot_consume_live_stacks() {
    run_portal_arrival_effects_join_removals_cannot_consume_live_stacks();
}

pub(crate) fn run_portal_arrival_effects_join_removals_cannot_consume_live_stacks() {
    for portal in [true, false] {
        for remove_incoming in [false, true] {
            let armed = Arc::new(AtomicBool::new(false));
            let victim = Arc::new(AtomicU32::new(0));
            let calls = Arc::new(AtomicU32::new(0));
            let mods = vec![mod_api::ModEntry::new(
                "arrival-removal",
                Box::new(RemoveOnArrival {
                    armed: armed.clone(),
                    victim: victim.clone(),
                    calls: calls.clone(),
                }),
            )];
            mod_api::testing::engine_platform::with_mods(mods.into(), || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        prepare(game, lp);
                        game.spawn_item_own(
                            lp,
                            ItemStack::new("minecraft:stick", 3),
                            [8.5, 70.0, 8.5],
                            0,
                        );
                        let id = item_id(lp, 0);
                        let incoming_uuid = game.uuid_for(lp, id);
                        let at = callback_destination(game, lp, id, portal);
                        game.spawn_item_own(
                            lp,
                            ItemStack::new("minecraft:stick", 5),
                            [at.x, at.y, at.z],
                            0,
                        );
                        let waiting = item_id(lp, 0);
                        let waiting_uuid = game.uuid_for(lp, waiting);
                        game.native_joins_flush(lp, false, 0);
                        victim.store(if remove_incoming { 0 } else { waiting }, Ordering::SeqCst);
                        armed.store(true, Ordering::SeqCst);
                        complete_callback_arrival(game, lp, id, portal, at);
                        assert_eq!(calls.load(Ordering::SeqCst), 1);
                        game.native_removals_flush(lp);
                        assert_eq!(lp.common.lv.bodies.items.iter().len(), 1);
                        let survivor_key = item_key(lp, 0);
                        let survivor = lp.common.lv.bodies.items.get(survivor_key).unwrap();
                        let survivor_base = lp.common.lv.store.base(survivor_key).unwrap();
                        assert_eq!(survivor.stack.count, if remove_incoming { 5 } else { 3 });
                        assert_eq!(
                            sunrise_gameplay_common::game::commands_common::entity_uuid_of(
                                &lp.common.lv.store,
                                survivor_base.id.get()
                            ),
                            Some(if remove_incoming {
                                waiting_uuid
                            } else {
                                incoming_uuid
                            }),
                        );
                        assert_eq!(survivor_base.tick_count, 0);
                    });
                });
            });
        }
    }
}

struct SpawnDuringArrival {
    armed: Arc<AtomicBool>,
    calls: Arc<AtomicU32>,
    at: Arc<std::sync::Mutex<[f64; 3]>>,
    constructing: bool,
}

impl SpawnDuringArrival {
    fn spawn(&self, host: &mut dyn ServerHost) {
        if !self.armed.swap(false, Ordering::SeqCst) {
            return;
        }
        let nbt = Tag::compound([(
            "Item",
            Tag::compound([
                ("id", Tag::String("minecraft:dirt".into())),
                ("count", Tag::Int(1)),
            ]),
        )]);
        let Tag::Compound(nbt) = nbt else {
            unreachable!()
        };
        let level = host.level("minecraft:the_nether").unwrap();
        assert!(
            level
                .summon(host, "minecraft:item", *self.at.lock().unwrap(), nbt)
                .unwrap()
                .is_some()
        );
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

#[mod_api::__subscriptions]
impl Hooks for SpawnDuringArrival {
    fn entity_constructing(&self, host: HostSide<'_>, event: &mut EntityConstructingEvent) {
        if self.constructing
            && event.kind == "minecraft:item"
            && let HostSide::Server(host) = host
        {
            self.spawn(host);
        }
    }

    fn entity_join_level(
        &self,
        host: &mut dyn ServerHost,
        event: &mut EntityJoinLevelEvent<'_>,
    ) -> Flow {
        if !self.constructing && event.kind == "minecraft:item" {
            self.spawn(host);
        }
        Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn portal_arrival_effects_nested_spawns_do_not_hide_the_real_arrival() {
    run_portal_arrival_effects_nested_spawns_do_not_hide_the_real_arrival();
}

pub(crate) fn run_portal_arrival_effects_nested_spawns_do_not_hide_the_real_arrival() {
    for portal in [true, false] {
        let armed = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicU32::new(0));
        let nested_at = Arc::new(std::sync::Mutex::new([0.0; 3]));
        let mods = vec![mod_api::ModEntry::new(
            "arrival-spawn",
            Box::new(SpawnDuringArrival {
                armed: armed.clone(),
                calls: calls.clone(),
                at: nested_at.clone(),
                constructing: portal,
            }),
        )];
        mod_api::testing::engine_platform::with_mods(mods.into(), || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    prepare(game, lp);
                    game.spawn_item_own(
                        lp,
                        ItemStack::new("minecraft:stick", 3),
                        [8.5, 70.0, 8.5],
                        0,
                    );
                    let id = item_id(lp, 0);
                    let at = callback_destination(game, lp, id, portal);
                    game.spawn_item_own(
                        lp,
                        ItemStack::new("minecraft:stick", 5),
                        [at.x, at.y, at.z],
                        0,
                    );
                    let waiting = item_id(lp, 0);
                    game.native_joins_flush(lp, false, 0);
                    *nested_at.lock().unwrap() = [at.x, at.y, at.z];
                    armed.store(true, Ordering::SeqCst);
                    complete_callback_arrival(game, lp, id, portal, at);
                    assert_eq!(calls.load(Ordering::SeqCst), 1);
                    assert_eq!(lp.common.lv.bodies.items.iter().len(), 2);
                    let (survivor_key, survivor) = lp
                        .common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .find(|(key, _)| lp.common.lv.store.base(*key).unwrap().id.get() == waiting)
                        .unwrap();
                    assert_eq!(survivor.stack.count, 8);
                    assert_eq!(lp.common.lv.store.base(survivor_key).unwrap().tick_count, 0);
                    let nested = lp
                        .common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .find(|(_, item)| &*item.stack.item == "minecraft:dirt")
                        .unwrap()
                        .1;
                    assert_eq!(nested.stack.count, 1);
                });
            });
        });
    }
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
