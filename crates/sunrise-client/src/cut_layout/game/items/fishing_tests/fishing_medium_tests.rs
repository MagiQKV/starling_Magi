//! `fishing_medium` through the game's own bobber: no listener and a None answer leave the
//! bobber falling; an answer floats it at its surface, tells the caster, and the catch rolls
//! its checked table; the client keeps only the surface; the first mod in order wins.
#![cfg(feature = "client")]
use sunrise_core::geometry::Vec3;
use sunrise_core::random::{EntityRandom, LegacyRandom};
use sunrise_gameplay::game::server_side::entity_io::admit_loaded_body;
use sunrise_gameplay::game::server_side::fishing::WARNED_TABLES;
use sunrise_gameplay_common::game::fishing_common::{Hook, State, bounds};
use sunrise_items::items::ItemStack;
// Included as fishing's child so fixtures can construct its private hook state.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use sunrise_core::identifier::Identifier;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
    owner::EntityOwner,
};
use sunrise_world::loot::{
    bind::{GenerationSources, LootRegistry},
    kinds::RegistryKind,
};
use sunrise_world::rows::{RegistryRows, RowRegistry};
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
    sunrise_gameplay::game::native_entity_refs::tests::with_game_at,
};

const JUNK: &str = "minecraft:gameplay/fishing/junk";
/// The bobber's caster stands here; a medium's surface is 4 blocks under their feet.
const FEET: [f64; 3] = [0.5, 64.0, 0.5];
const FISH: [&str; 4] = [
    "minecraft:cod",
    "minecraft:salmon",
    "minecraft:pufferfish",
    "minecraft:tropical_fish",
];

/// What a probe mod answers, and what it was told.
#[derive(Default)]
struct Probe {
    /// None answers no medium; otherwise the surface is the caster's feet less 4.
    table: Option<Option<String>>,
    lure_ticks: Option<[i32; 2]>,
    asks: usize,
    told: Option<(
        mod_api::LevelRef,
        u32,
        Option<mod_api::PlayerRef>,
        Option<[f64; 3]>,
    )>,
}
struct Medium(Arc<Mutex<Probe>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Medium {
    fn fishing_medium(
        &self,
        _: mod_api::HostSide<'_>,
        event: &mut mod_api::FishingMediumEvent,
    ) -> Option<mod_api::FishingMedium> {
        let mut probe = self.0.lock().unwrap();
        probe.asks += 1;
        probe.told = Some((
            event.level,
            event.bobber.id().get(),
            event.owner,
            event.owner_position,
        ));
        let table = probe.table.clone()?;
        Some(mod_api::FishingMedium {
            surface: event.owner_position.unwrap_or(FEET)[1] - 4.0,
            loot_table: table,
            lure_ticks: probe.lure_ticks,
        })
    }
}
fn probe(table: Option<Option<&str>>) -> Arc<Mutex<Probe>> {
    Arc::new(Mutex::new(Probe {
        table: table.map(|t| t.map(str::to_owned)),
        lure_ticks: Some([20, 60]),
        ..Default::default()
    }))
}
fn mods(probes: &[(&'static str, &Arc<Mutex<Probe>>)]) -> mod_api::Mods {
    probes
        .iter()
        .map(|(id, probe)| mod_api::ModEntry::new(id, Box::new(Medium(Arc::clone(probe)))))
        .collect::<Vec<_>>()
        .into()
}

/// A server's caster (UUID 7, entity 20) at `FEET` over an empty chunk of air, rod in hand,
/// with the server's loot tables loaded.
fn caster(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
    lp.common.pl.player.set_live(PlayerMotion::new(
        game.motion,
        Vec3::new(FEET[0], FEET[1], FEET[2]),
    ));
    lp.common.pl.inventory[lp.common.pl.selected] =
        Some(ItemStack::new("minecraft:fishing_rod", 1));
    game.server.players.forged_actor().uuid = Some(7);
    game.server.players.forged_actor().entity = Some(20);
    reload_loot(game, &[]);
}
/// The catalog's rows and permissive entries, as `CatalogSources` in sunrise-items binds vanilla tables.
struct CatalogSources {
    rows: [HashMap<String, u32>; 4],
    block_tags: HashSet<String>,
}
impl CatalogSources {
    fn of(items: &sunrise_items::items::Items) -> Self {
        let ordered = |ids: Vec<&str>| {
            ids.into_iter()
                .enumerate()
                .map(|(row, id)| (id.to_owned(), row as u32))
                .collect::<HashMap<_, _>>()
        };
        let mut blocks: Vec<&str> = items.block_items.keys().map(String::as_str).collect();
        blocks.sort_unstable();
        let mut damage: Vec<&str> = items
            .damage_type_tag_order
            .values()
            .flatten()
            .map(String::as_str)
            .collect();
        damage.sort_unstable();
        damage.dedup();
        let entities = items.entity_type_tags.registry_source();
        Self {
            rows: [
                ordered(entities.ids.iter().map(Identifier::as_str).collect()),
                ordered(damage),
                ordered(blocks),
                ordered(items.registry_order.iter().map(|id| &**id).collect()),
            ],
            block_tags: items.block_tags.keys().cloned().collect(),
        }
    }
}
impl RegistryRows for CatalogSources {
    fn row(&self, registry: RowRegistry, id: &Identifier) -> Option<u32> {
        self.rows
            .get(usize::from(registry.0))?
            .get(id.as_str())
            .copied()
    }
    fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}
impl GenerationSources for CatalogSources {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }
    fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
        true
    }
    fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
        true
    }
    fn has_row_tag(&self, registry: RowRegistry, tag: &Identifier) -> bool {
        registry == RowRegistry::BLOCK && self.block_tags.contains(tag.as_str())
    }
    fn has_param_set(&self, _: &Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}
/// The key of the bobber the caster cast.
fn own_hook(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Option<EntityKey> {
    let owner = game.own_profile_uuid(lp)?;
    game.own_hook(&lp.common, owner).map(|(key, _)| key)
}
fn hook_mut<'a>(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &'a mut sunrise_gameplay::game::server_side::ServerTurn,
) -> &'a mut Hook {
    let key = own_hook(game, lp).expect("the bobber stays out");
    lp.common.lv.bodies.hooks.get_mut(key).unwrap()
}
fn status(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> serde_json::Value {
    let owner = game.own_profile_uuid(lp).unwrap();
    game.hook_status(&lp.common, owner).unwrap()
}
/// Take the caster's bobber out of the level, if it is out.
fn discard_hook(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    if let Some(key) = own_hook(game, lp) {
        let id = lp.common.lv.store.base(key).unwrap().id.get();
        game.remove_fishing_hook(lp, id);
    }
}
/// Cast a bobber at (5.5, 66, 0.5), over the air, and tick it `ticks` times: its id.
fn cast(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ticks: usize,
) -> u32 {
    discard_hook(game, lp);
    let id = game.take_entity_id();
    let at = Vec3::new(5.5, 66.0, 0.5);
    let mut bobber = Hook::remote(at);
    bobber.owner_ref = game.own_profile_uuid(lp).map(EntityOwner::new);
    let kind = mod_api::__private::entity_types::FISHING_BOBBER;
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::with_random(EntityRandom::own(LegacyRandom::new(1))),
        bounds(at),
        FamilyBody::for_kind(kind),
        &[],
        true,
        |bodies, key| {
            bodies.hooks.insert(key, bobber);
        },
    )
    .expect("the bobber is admitted");
    for _ in 0..ticks {
        game.tick_entities_walk(lp, true).unwrap();
    }
    id
}
/// Catch with the bobber `times` times.
fn reel_in(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    times: usize,
) {
    let rod = ItemStack::new("minecraft:fishing_rod", 1);
    let key = own_hook(game, lp).expect("the bobber stays out");
    let (id, pos) = {
        let base = lp.common.lv.store.base(key).unwrap();
        (base.id.get(), base.position())
    };
    for _ in 0..times {
        let mut hook = lp.common.lv.bodies.hooks.remove(key).unwrap();
        hook.nibble = 1;
        game.retrieve_hook_extracted(lp, &rod, &hook, key, id, pos);
        lp.common.lv.bodies.hooks.insert(key, hook);
    }
}
fn bobber_y(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> f64 {
    let key = own_hook(game, lp).expect("the bobber stays out");
    lp.common.lv.store.base(key).unwrap().position().y
}
fn item_keys(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> Vec<EntityKey> {
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .map(|(key, _)| key)
        .collect()
}
fn caught_since(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    before: &[EntityKey],
) -> Vec<String> {
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .filter(|(key, _)| !before.contains(key))
        .map(|(_, item)| item.stack.item.to_string())
        .collect()
}

#[test]
#[ignore = "daily"]
fn with_no_listener_the_bobber_falls() {
    mod_platform::testing::with_mods(Default::default(), || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                caster(game, lp);
                cast(game, lp, 40);
                assert!(bobber_y(game, lp) < 58.0, "fell to {}", bobber_y(game, lp));
                assert_eq!(status(game, lp)["state"], "Flying");
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_mods_medium_floats_the_bobber_and_its_catch_rolls_the_checked_table() {
    if run_fresh_cases(
        "cut_layout::game::server_side::fishing::fishing_medium_tests::a_mods_medium_floats_the_bobber_and_its_catch_rolls_the_checked_table",
        "SUNRISE_FISHING_MEDIUM_CASE",
        &["float-and-catch"],
    ) {
        return;
    }
    let medium = probe(None);
    // FishingHook.catchingFish waits at least 100 ticks before the approach starts. Keep that
    // vanilla wait for the float check; a bite deliberately plunges the bobber below the surface.
    medium.lock().unwrap().lure_ticks = None;
    mod_platform::testing::with_mods(mods(&[("medium", &medium)]), || {
        let root = crate::prepared_test_root::prepared_root(&[]);
        with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let scratch = tempfile::tempdir().unwrap();
                game.server.session.install_fixture_root(scratch.path());
                caster(game, lp);

                // Answered None: asked, and the bobber falls as vanilla's.
                cast(game, lp, 40);
                assert!(bobber_y(game, lp) < 58.0, "fell to {}", bobber_y(game, lp));
                assert!(medium.lock().unwrap().asks > 0);

                // A medium: the bobber floats at its surface, 60, and the caster is told.
                medium.lock().unwrap().table = Some(Some(JUNK.into()));
                let id = cast(game, lp, 100);
                assert_eq!(status(game, lp)["state"], "Bobbing");
                assert_eq!(hook_mut(game, lp).nibble, 0);
                let y = bobber_y(game, lp);
                assert!((59.0..61.0).contains(&y), "floats at {y}");
                assert_eq!(status(game, lp)["loot_table"], JUNK);
                let told = medium.lock().unwrap().told;
                assert_eq!(
                    told,
                    Some((
                        game.level(lp, "minecraft:overworld").unwrap(),
                        id,
                        game.player(lp, 7),
                        Some(FEET),
                    ))
                );
                assert!(told.unwrap().2.is_some(), "the caster is a player handle");

                // Its catch rolls the junk table, which has no fish (vanilla's mostly does).
                let before = item_keys(lp);
                reel_in(game, lp, 6);
                let caught = caught_since(lp, &before);
                assert!(!caught.is_empty());
                assert!(
                    caught.iter().all(|item| !FISH.contains(&item.as_str())),
                    "{caught:?}"
                );

                // A hooked bobber is not asked.
                let asks = medium.lock().unwrap().asks;
                hook_mut(game, lp).state = State::Hooked(12345);
                game.tick_entities_walk(lp, true).unwrap();
                assert_eq!(medium.lock().unwrap().asks, asks);
                discard_hook(game, lp);

                // Answered None later, the bobber no longer keeps the old table.
                cast(game, lp, 100);
                medium.lock().unwrap().table = None;
                game.tick_entities_walk(lp, true).unwrap();
                assert!(status(game, lp)["loot_table"].is_null());
                discard_hook(game, lp);

                // An id that names no table, or is not an identifier, rolls vanilla's table and
                // warns once for that mod and id; the medium still holds the bobber.
                for id in ["minecraft:no_such_table", "Not An Id!"] {
                    medium.lock().unwrap().table = Some(Some(id.into()));
                    cast(game, lp, 100);
                    assert_eq!(status(game, lp)["state"], "Bobbing", "{id}");
                    let before = item_keys(lp).len();
                    reel_in(game, lp, 2);
                    assert_eq!(item_keys(lp).len(), before + 2, "{id}");
                    let warned = WARNED_TABLES.lock().unwrap();
                    assert_eq!(
                        warned
                            .iter()
                            .filter(|(m, t)| *m == "medium" && t == id)
                            .count(),
                        1,
                        "{id}"
                    );
                    drop(warned);
                    discard_hook(game, lp);
                }
            })
        });
    });
}

/// Replace the server's loot tables, as a reload does, with the root's and `files`.
fn reload_loot(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    files: &[(String, Vec<Vec<u8>>)],
) {
    let sources = CatalogSources::of(game.res.items());
    let loot = sunrise_world::loot::LootData::load(
        &game.options.resources,
        &sunrise_world::loot::PackOverlay::new(files),
        game.res.item_defaults(),
        |_| {},
        &sources,
    )
    .unwrap();
    game.server.server_loot.0.set(Some(Arc::new(loot)));
}

/// The catch rolls the tables loaded when the bobber is reeled in, not those it floated with.
#[test]
#[ignore = "daily"]
fn a_reload_removes_or_adds_the_mediums_table_under_a_floating_bobber() {
    if run_fresh_cases(
        "cut_layout::game::server_side::fishing::fishing_medium_tests::a_reload_removes_or_adds_the_mediums_table_under_a_floating_bobber",
        "SUNRISE_FISHING_MEDIUM_RELOAD_CASE",
        &["reload"],
    ) {
        return;
    }
    let medium = probe(Some(Some("medium:pool")));
    medium.lock().unwrap().lure_ticks = None;
    mod_platform::testing::with_mods(mods(&[("medium", &medium)]), || {
        let root = crate::prepared_test_root::prepared_root(&[]);
        with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                let scratch = tempfile::tempdir().unwrap();
                game.server.session.install_fixture_root(scratch.path());
                caster(game, lp);
                let pool = [(
                    "loot_table/medium:pool".to_owned(),
                    vec![
                        br#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bedrock"}]}]}"#
                            .to_vec(),
                    ],
                )];
                for added in [false, true] {
                    let (floats, caught_with): (&[_], &[_]) =
                        if added { (&[], &pool) } else { (&pool, &[]) };
                    reload_loot(game, floats);
                    cast(game, lp, 90);
                    assert_eq!(status(game, lp)["state"], "Bobbing");
                    reload_loot(game, caught_with);
                    // The medium is asked again before the rod is used.
                    game.tick_entities_walk(lp, true).unwrap();
                    let before = item_keys(lp);
                    reel_in(game, lp, 1);
                    let caught = caught_since(lp, &before);
                    assert_eq!(caught.len(), 1, "added {added}: {caught:?}");
                    assert_eq!(caught[0] == "minecraft:bedrock", added, "{caught:?}");
                    discard_hook(game, lp);
                }
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn the_first_mod_in_order_to_answer_wins() {
    let first = probe(Some(Some(JUNK)));
    let second = probe(Some(Some("minecraft:gameplay/fishing/fish")));
    mod_platform::testing::with_mods(mods(&[("first", &first), ("second", &second)]), || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                caster(game, lp);
                let at = Vec3::new(5.5, 59.5, 0.5);
                let feet = Some(Vec3::new(FEET[0], FEET[1], FEET[2]));
                let answer = game.hook_medium(lp, 1, at, feet, true).unwrap();
                assert_eq!(answer.mod_id, "first");
                assert_eq!(answer.answer.loot_table.as_deref(), Some(JUNK));
                assert_eq!(second.lock().unwrap().asks, 0, "the first answer ends it");
                first.lock().unwrap().table = None;
                let answer = game.hook_medium(lp, 1, at, feet, true).unwrap();
                assert_eq!(answer.mod_id, "second");
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_client_keeps_only_the_surface_and_draws_the_bobber_floating() {
    let medium = probe(Some(Some(JUNK)));
    mod_platform::testing::with_mods(mods(&[("medium", &medium)]), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, client, "Fisher").unwrap();
                game.client.remote.as_mut().unwrap().logged_in = true;
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                let feet = Vec3::new(FEET[0], FEET[1], FEET[2]);
                let answer = game
                    .hook_medium(lp, 1, Vec3::new(5.5, 59.5, 0.5), Some(feet), true)
                    .unwrap();
                assert_eq!(answer.answer.surface, 60.0);
                assert_eq!(answer.answer.loot_table, None);
                assert_eq!(answer.answer.lure_ticks, None);
                assert!(game.local_player().is_some());
                assert_eq!(medium.lock().unwrap().told.unwrap().2, game.local_player());

                let mut state = (
                    Vec3::new(5.5, 62.0, 0.5),
                    Vec3::ZERO,
                    State::Flying,
                    Default::default(),
                );
                let mut random = LegacyRandom::new(7);
                for tick in 0..100 {
                    state =
                        game.client_hook_step(lp, 1, Some(feet), true, state, &mut random, None);
                    if tick > 60 {
                        assert!((59.0..61.0).contains(&state.0.y), "client at {}", state.0.y);
                    }
                }
            })
        });
    });
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
