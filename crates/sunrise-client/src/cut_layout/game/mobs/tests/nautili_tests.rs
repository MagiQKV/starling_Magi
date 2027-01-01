//! `AbstractNautilus.interact` keeps a clicked nautilus (`setPersistenceRequired`,
//! used or not), and `AbstractNautilus.mobInteract`'s fall through to
//! `Animal.mobInteract` gives a tame nautilus at full health the 600-tick love
//! and the species' eating sound, the zombie nautilus too: `ZombieNautilus`
//! overrides neither `isFood` nor `mobInteract`.
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_gameplay_common::game::InteractTarget;
use sunrise_gameplay_common::game::Options;
use sunrise_gameplay_common::game::Progress;
#[cfg(test)]
use sunrise_gameplay_common::game::execution_role;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::Mob;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = &*resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        res,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
        lp.common.pl.selected = 0;
        game.set_mode_id(lp, 0);
    });
    game
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn mob(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &Mob {
    lp.common
        .lv
        .bodies
        .mobs
        .get(entity_key(lp, id).unwrap())
        .unwrap()
}

fn mob_mut(lp: &mut sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &mut Mob {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.mobs.get_mut(key).unwrap()
}

fn spawn(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
    id: u32,
    at: [f64; 3],
) {
    lp.common.lv.bodies.mobs = Default::default();
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let m = Mob::new(kind, 0.0);
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        m.kind.type_key,
        [0, 0, 0, id as i32],
        Vec3::new(at[0], at[1], at[2]),
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), m);
}

fn target(id: u32) -> Option<InteractTarget> {
    Some(InteractTarget {
        id: id as i32,
        location: [0.0, 0.0, 0.0],
    })
}

/// `AbstractNautilus.interact` runs `setPersistenceRequired` before
/// `Mob.interact`, so a click that does nothing (an empty hand, or something
/// a wild nautilus does not tame with) still keeps it.
#[test]
#[ignore = "daily"]
fn a_click_that_does_nothing_still_keeps_the_nautilus() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        for (id, item) in [(7, ""), (8, "minecraft:dirt")] {
            spawn(game, lp, "minecraft:nautilus", id, [2.5, 64.0, 2.5]);
            lp.common.pl.inventory[0] = if item.is_empty() {
                None
            } else {
                Some(ItemStack::new(item, 2))
            };
            assert!(!mob(lp, id).persistent, "{item:?} starts unkept");
            assert!(
                !game.interact_entity(lp, target(id)).unwrap(),
                "{item:?}: the click is refused"
            );
            assert!(mob(lp, id).persistent, "{item:?}: the click keeps it");
            assert_eq!(mob(lp, id).extra.in_love, 0, "{item:?}: no love");
            assert_eq!(
                lp.common.pl.inventory[0].as_ref().map(|s| s.count),
                if item.is_empty() { None } else { Some(2) },
                "{item:?}: nothing was eaten"
            );
        }
    })
}

/// `Animal.mobInteract` through `ZombieNautilus` (which overrides neither
/// `isFood` nor `mobInteract`): a tame zombie nautilus at full health fed a
/// fish eats it, with its own `playEatingSound`, and falls in love for 600
/// ticks.
#[test]
#[ignore = "daily"]
fn a_tame_zombie_nautilus_at_full_health_falls_in_love() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        for (id, kind, eat) in [
            (
                11,
                "minecraft:zombie_nautilus",
                "minecraft:entity.zombie_nautilus.eat",
            ),
            (12, "minecraft:nautilus", "minecraft:entity.nautilus.eat"),
        ] {
            spawn(game, lp, kind, id, [2.5, 64.0, 2.5]);
            mob_mut(lp, id).extra.tame = true;
            mob_mut(lp, id).extra.owner = Some([1, 2, 3, 4]);
            lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:cod", 2));
            game.start_audio_capture();
            assert!(game.interact_entity(lp, target(id)).unwrap(), "{kind}");
            assert_eq!(mob(lp, id).extra.in_love, 600, "{kind}");
            assert_eq!(mob(lp, id).extra.age, 0, "{kind}");
            assert_eq!(
                lp.common.pl.inventory[0].as_ref().map(|s| s.count),
                Some(1),
                "{kind}: the fish is eaten"
            );
            let sounds = std::mem::take(&mut game.server.pending_sounds);
            game.stop_audio_capture();
            assert!(
                sounds.iter().any(|s| s.event == eat),
                "{kind}: it eats: {sounds:?}"
            );
        }
    })
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
