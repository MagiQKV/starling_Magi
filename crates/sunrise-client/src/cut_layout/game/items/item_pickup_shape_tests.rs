#![cfg(test)]
use mod_api::{Flow, Hooks, ItemPickedUpEvent, ModEntry, ServerHost};
use mod_platform::testing::with_mods;
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Vec3;
use sunrise_core::random::RandomSource;
use sunrise_items::items::ItemStack;
use sunrise_sim::join_seq::{
    Joined as _,
    residency::{Journal, Kind, Owner, table::EntityTable},
};
use sunrise_sim::motion::PlayerMotion;

/// What `item_picked_up_post` heard: the original count and what remained.
type Posts = Arc<Mutex<Vec<(u32, Option<u32>)>>>;
#[derive(Clone)]
struct Pickups(
    Arc<Mutex<Vec<u32>>>,
    Arc<Mutex<Vec<&'static str>>>,
    Posts,
    /// The item entity `item_picked_up` refuses.
    Arc<Mutex<u32>>,
);
#[mod_api::__subscriptions]
impl Hooks for Pickups {
    fn player_stat_award(
        &self,
        _: &mut dyn ServerHost,
        _: &mut mod_api::PlayerStatAwardEvent<'_>,
    ) -> Flow {
        self.1.lock().unwrap().push("stat");
        Flow::Continue
    }
    fn player_advancement_progress(
        &self,
        _: &mut dyn ServerHost,
        _: &mut mod_api::PlayerAdvancementProgressEvent<'_>,
    ) {
        self.1.lock().unwrap().push("criterion");
    }
    fn item_picked_up(&self, _: &mut dyn ServerHost, event: &mut ItemPickedUpEvent<'_>) {
        let id = event.item.entity().id();
        self.0.lock().unwrap().push(id);
        if id == *self.3.lock().unwrap() {
            *event.can_pickup = mod_api::TriState::False;
        }
    }
    fn item_picked_up_post(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::ItemPickedUpPostEvent<'_>,
    ) {
        self.2.lock().unwrap().push((
            event.original.count(),
            event.remaining.as_ref().map(|rest| rest.count()),
        ));
    }
}

/// Runs the production lifted pass, not a substitute pickup loop. Binding is
/// strictly test-only; no Game residency producer is activated here.
#[test]
#[ignore = "daily"]
fn indexed_pickup_keeps_bound_survivors_and_processes_shifted_tail() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let notifications = Arc::new(Mutex::new(Vec::new()));
    let posts = Posts::default();
    let refused = Arc::new(Mutex::new(0));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "pickup_shape",
        Box::new(Pickups(
            heard.clone(),
            notifications.clone(),
            posts.clone(),
            refused.clone(),
        )),
    )]
    .into();
    with_mods(mods, || {
        let mut loaded = 0;
        for dimension in [
            sunrise_gameplay_common::game::Dim::Overworld,
            sunrise_gameplay_common::game::Dim::Nether,
        ] {
            let scratch = std::path::PathBuf::from(
                std::env::var_os("SUNRISE_HOME")
                    .expect("pickup fixture requires an isolated SUNRISE_HOME"),
            )
            .join(format!("pickup-shape-{}-{dimension:?}", std::process::id()));
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.server.world_root = scratch.clone();
                game.enter_level(dimension).unwrap();
                loaded += 1;
                game.player = Some(PlayerMotion::new(game.motion, Vec3::new(1.5, 64.0, 1.5)));
                game.inventory
                    .fill(Some(ItemStack::new("minecraft:stone", 64)));
                game.offhand = Some(ItemStack::new("minecraft:stone", 64));
                game.inventory[0] = Some(ItemStack::new("minecraft:apple", 62));
                let uuid = sunrise_sim::lan::playerdata::uuid_ints(7);
                game.level.player_uuid = Some(uuid);
                game.server.lan_acting_uuid = Some(7);
                game.server.lan_acting_name = Some("pickup_test".into());
                game.server.lan_acting_entity = Some(42);
                let data = scratch.join("data/pickup_test/advancement");
                std::fs::create_dir_all(&data).unwrap();
                std::fs::write(data.join("pickup.json"), br#"{"criteria":{"take":{"trigger":"minecraft:thrown_item_picked_up_by_player"}}}"#).unwrap();
                game.adv.tree =
                    Arc::new(sunrise_sim::advancements::Tree::load(&scratch.join("data")));
                game.adv.loaded = true;
                let level = game.level(game.dim.id()).unwrap();
                let mut ids = Vec::new();
                for count in [1, 3, 2] {
                    let item = game
                        .level_spawn_item(
                            level,
                            1.5,
                            64.0,
                            1.5,
                            ItemStack::new("minecraft:apple", count),
                            0,
                        )
                        .unwrap();
                    game.entities
                        .dropped
                        .iter_mut()
                        .find(|row| row.core.id == item.id())
                        .unwrap()
                        .thrower = Some(uuid);
                    ids.push(item.id());
                }
                let joins: Vec<_> = game
                    .entities
                    .dropped
                    .iter()
                    .map(|item| item.join_seq())
                    .collect();
                let mut registrations =
                    crate::game::server_side::entity_server::taken_pass_tests::SlotIdentities::default();
                for item in &mut game.entities.dropped {
                    let id = item.core.id;
                    registrations.observe_one(item, level.epoch(), id);
                }
                let mut table = EntityTable::new(Journal::default());
                game.common.entities.dropped.bind_residency(
                    &table.producer(),
                    Owner {
                        dimension: game.common.dim.key(),
                        kind: Kind::Item,
                    },
                    |item| (item.core.id, item.core.join),
                );
                table.drain();
                heard.lock().unwrap().clear();
                *refused.lock().unwrap() = ids[2];
                notifications.lock().unwrap().clear();
                posts.lock().unwrap().clear();
                game.world.random = sunrise_core::random::LevelRandom::for_level(
                    sunrise_core::random::LegacyRandom::new(12345),
                );
                let mut round = game.native_tick_round();
                game.tick_dropped_items(&mut round);
                assert_eq!(
                    *heard.lock().unwrap(),
                    ids,
                    "the shifted row must not be skipped"
                );
                assert_eq!(
                    *notifications.lock().unwrap(),
                    ["stat", "criterion", "stat"]
                );
                assert_eq!(
                    *posts.lock().unwrap(),
                    [(1, None), (3, Some(2))],
                    "the whole and the partial pickup are heard, not the refused one"
                );
                assert_eq!(game.inventory[0].as_ref().unwrap().count, 64);
                assert_eq!(
                    game.stats.values["minecraft:picked_up"]["minecraft:apple"],
                    2
                );
                assert_eq!(
                    game.world.random.next_int(),
                    1553932502,
                    "client pickup pitches do not consume the server level random"
                );
                assert_eq!(
                    game.entities
                        .dropped
                        .iter()
                        .map(|item| (item.core.id, item.stack.count, item.pickup_delay))
                        .collect::<Vec<_>>(),
                    [(ids[1], 2, 0), (ids[2], 2, 0)]
                );
                assert_eq!(
                    game.entities
                        .dropped
                        .iter()
                        .map(|item| item.join_seq())
                        .collect::<Vec<_>>(),
                    joins[1..]
                );
                for item in &mut game.entities.dropped {
                    let id = item.core.id;
                    registrations.observe_one(item, level.epoch(), id);
                }
                for (index, item) in game.entities.dropped.iter().enumerate() {
                    assert_eq!(game.entities.dropped.locate(item.join_seq()), Some(index));
                }
                table
                    .end_tick()
                    .expect("actual pickup pass closes its original binding");
                for &id in &ids {
                    use sunrise_sim::join_seq::residency::table::{EntityLookup, SourceEntity};
                    let result = table.entity_lookup(&game.dim.key(), id, |location| {
                        let index = game.entities.dropped.locate(location.join)?;
                        Some(SourceEntity {
                            id: game.entities.dropped[index].core.id,
                            value: index,
                        })
                    });
                    if id == ids[0] {
                        assert_eq!(result, EntityLookup::Missing);
                    } else {
                        assert!(matches!(result, EntityLookup::Found { .. }));
                    }
                }

                // A pickup the full inventory refuses is not heard.
                for item in &mut game.entities.dropped {
                    if item.core.id == ids[1] {
                        item.stack.count = 1;
                    }
                }
                heard.lock().unwrap().clear();
                posts.lock().unwrap().clear();
                let mut round = game.native_tick_round();
                game.tick_dropped_items(&mut round);
                assert_eq!(
                    heard.lock().unwrap()[..1],
                    [ids[1]],
                    "the pre hook let it through"
                );
                assert!(posts.lock().unwrap().is_empty());
                assert_eq!(
                    game.entities
                        .dropped
                        .iter()
                        .find(|item| item.core.id == ids[1])
                        .unwrap()
                        .stack
                        .count,
                    1
                );
                table.end_tick().expect("full inventory pass closes");

                // The same production pass must restore its binding on all early returns.
                for mode in 0..3 {
                    game.player = match mode {
                        0 => None,
                        _ => Some(PlayerMotion::new(game.motion, Vec3::ZERO)),
                    };
                    if mode == 1 {
                        game.player
                            .as_mut()
                            .unwrap()
                            .set_health(0.0, false)
                            .unwrap();
                    }
                    if mode == 2 {
                        game.mode = sunrise_command::args::GameMode::Spectator;
                    }
                    let before: Vec<_> = game
                        .entities
                        .dropped
                        .iter()
                        .map(|item| (item.core.id, item.join_seq(), item.stack.count))
                        .collect();
                    let mut round = game.native_tick_round();
                    game.tick_dropped_items(&mut round);
                    assert_eq!(
                        game.entities
                            .dropped
                            .iter()
                            .map(|item| (item.core.id, item.join_seq(), item.stack.count))
                            .collect::<Vec<_>>(),
                        before
                    );
                    table.end_tick().expect("early return closes pass");
                    game.mode = sunrise_command::args::GameMode::Survival;
                }
            });
            let _ = std::fs::remove_dir_all(scratch);
        }
        assert_eq!(loaded, 2, "both resource fixtures executed");
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_ticks::NativeTicksGameExt1 as _;
