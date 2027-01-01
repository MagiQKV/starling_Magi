//! `SulfurCube.mobInteract`'s last step, `Bucketable.bucketMobPickup`: an
//! empty bucket picks up an adult, unprimed sulfur cube, and the held stack
//! becomes `ItemUtils.createFilledResult(held, player, sulfur_cube_bucket)`
//! (tools/test_sulfur_bucket_parity.py measures the same on vanilla 26.3).
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::{InteractTarget, Options, Progress, Resources};
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{Mob, MobSyncedWork};
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::occupant::ServerOccupant;

fn game(
    resources: &mut Option<std::sync::Arc<Resources>>,
) -> sunrise_gameplay::game::ServerGame<'_> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = crate::game::load_resources(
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
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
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
        // A world open publishes the registry snapshots; this game opens no world.
        game.install_root_registry_snapshots();
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
        lp.common.pl.selected = 0;
    });
    game
}

/// A fresh mob of `kind` in front of the player, alone; returns its id.
fn mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
    edit: impl FnOnce(&mut Mob, &mut MobSyncedWork),
) -> u32 {
    lp.common.lv.bodies.mobs = Default::default();
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let mut m = Mob::new(kind, 0.0);
    let mut synced = MobSyncedWork::for_mob(&m, None);
    synced.set_no_ai(true);
    edit(&mut m, &mut synced);
    let base = EntityBase::new(
        mod_api::EntityId::new(42).unwrap(),
        m.kind.type_key,
        [0, 0, 0, 42],
        Vec3::new(0.5, 64.0, 2.5),
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob_with_synced(lp, base, ColdBase::new(), m, &synced);
    42
}

/// Clicks mob `id` holding `count` of `item` in `mode`: whether the click
/// was used, whether the mob is still there, and the inventory after it.
fn click(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    mode: i32,
    item: &str,
    count: u32,
) -> (bool, bool, Vec<(String, u32)>) {
    game.set_mode_id(lp, mode);
    lp.common.pl.inventory.iter_mut().for_each(|s| *s = None);
    lp.common.pl.inventory[0] = Some(ItemStack::new(item, count));
    let used = game
        .interact_entity(
            lp,
            Some(InteractTarget {
                id: id as i32,
                location: [0.0, 1.0, 0.0],
            }),
        )
        .unwrap();
    let there = mod_api::EntityId::new(id)
        .and_then(|id| lp.common.lv.store.by_id(id))
        .and_then(ServerOccupant::entity_key)
        .is_some_and(|key| {
            lp.common.lv.bodies.mobs.contains(key)
                && lp
                    .common
                    .lv
                    .store
                    .base(key)
                    .is_some_and(|b| !b.is_removed())
        });
    let held = lp
        .common
        .pl
        .inventory
        .iter()
        .flatten()
        .map(|s| (s.item.to_string(), s.count))
        .collect();
    (used, there, held)
}

fn owned(items: &[(&str, u32)]) -> Vec<(String, u32)> {
    items.iter().map(|(i, n)| (i.to_string(), *n)).collect()
}

#[test]
#[ignore = "daily"]
fn an_empty_bucket_picks_up_an_adult_sulfur_cube() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    // Survival, two buckets: one is filled, the other stays in the hand.
    game.with_turn(|game, lp| {
        let id = mob(game, lp, "minecraft:sulfur_cube", |_, _| {});
        assert_eq!(
            click(game, lp, id, 0, "minecraft:bucket", 2),
            (
                true,
                false,
                owned(&[("minecraft:bucket", 1), ("minecraft:sulfur_cube_bucket", 1)])
            )
        );
        // The last bucket becomes the filled one.
        let id = mob(game, lp, "minecraft:sulfur_cube", |_, _| {});
        assert_eq!(
            click(game, lp, id, 0, "minecraft:bucket", 1),
            (true, false, owned(&[("minecraft:sulfur_cube_bucket", 1)]))
        );
        // Creative keeps its bucket and gets the filled one.
        let id = mob(game, lp, "minecraft:sulfur_cube", |_, _| {});
        assert_eq!(
            click(game, lp, id, 1, "minecraft:bucket", 1),
            (
                true,
                false,
                owned(&[("minecraft:bucket", 1), ("minecraft:sulfur_cube_bucket", 1)])
            )
        );
    });
}

#[test]
#[ignore = "daily"]
fn no_pickup_without_an_empty_bucket_or_of_a_baby_or_primed_cube() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    fn plain(_: &mut Mob, _: &mut MobSyncedWork) {}
    fn baby(m: &mut Mob, _: &mut MobSyncedWork) {
        m.extra.age = -24000;
    }
    fn primed(m: &mut Mob, synced: &mut MobSyncedWork) {
        m.extra.set_body(Some("minecraft:tnt".into()));
        let mut base = EntityBase::new(
            mod_api::EntityId::new(42).unwrap(),
            m.kind.type_key,
            [0, 0, 0, 42],
            Vec3::new(0.5, 64.0, 2.5),
            DEFAULT_MAX_AIR,
        );
        assert!(sunrise_sim::mobs::sulfur_cube::prime(
            m,
            &mut base,
            synced.read(),
            false
        ));
    }
    let cases: [(&str, fn(&mut Mob, &mut MobSyncedWork), &str); 3] = [
        ("water bucket", plain, "minecraft:water_bucket"),
        ("baby", baby, "minecraft:bucket"),
        ("primed", primed, "minecraft:bucket"),
    ];
    game.with_turn(|game, lp| {
        for (case, edit, item) in cases {
            let id = mob(game, lp, "minecraft:sulfur_cube", edit);
            let (_, there, held) = click(game, lp, id, 0, item, 1);
            assert!(there, "{case}: the cube stays");
            assert_eq!(held, owned(&[(item, 1)]), "{case}: the hand is unchanged");
        }
        // A cod still takes a water bucket.
        let id = mob(game, lp, "minecraft:cod", |_, _| {});
        assert_eq!(
            click(game, lp, id, 0, "minecraft:water_bucket", 1),
            (true, false, owned(&[("minecraft:cod_bucket", 1)]))
        );
    });
}

/// The filled bucket the click left in the inventory.
fn filled(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    item: &str,
) -> ItemStack {
    lp.common
        .pl
        .inventory
        .iter()
        .flatten()
        .find(|s| &*s.item == item)
        .cloned()
        .unwrap()
}
fn component(stack: &ItemStack, id: &str) -> Option<Tag> {
    stack.extra.as_ref().and_then(|d| d.other(id)).cloned()
}
fn field(tag: &Option<Tag>, key: &str) -> Option<Tag> {
    match tag {
        Some(Tag::Compound(c)) => c.get(&key.into()).cloned(),
        _ => None,
    }
}

/// Added controls (after the baseline): `saveToBucketTag` writes the live
/// cube's age, age lock and body, and nothing for a cube with no body; a
/// cod's bucket keeps its own data.
#[test]
#[ignore = "daily"]
fn the_sulfur_bucket_carries_the_live_cube_s_age_lock_and_body() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        let id = mob(game, lp, "minecraft:sulfur_cube", |m, synced| {
            m.extra.age = 1200;
            synced.set_age_locked(true);
            m.extra.set_body(Some("minecraft:oak_planks".into()));
            synced.set_health(3.0);
        });
        assert!(click(game, lp, id, 0, "minecraft:bucket", 1).0);
        let bucket = filled(game, lp, "minecraft:sulfur_cube_bucket");
        let data = component(&bucket, "minecraft:bucket_entity_data");
        assert_eq!(field(&data, "age"), Some(Tag::Int(1200)));
        assert_eq!(field(&data, "age_locked"), Some(Tag::Byte(1)));
        assert_eq!(field(&data, "Health"), Some(Tag::Float(3.0f32.to_bits())));
        assert_eq!(field(&data, "NoAI"), Some(Tag::Byte(1)));
        assert_eq!(
            field(&component(&bucket, "minecraft:sulfur_cube_content"), "id"),
            Some(Tag::String("minecraft:oak_planks".into()))
        );
        // No body, no content; an unlocked adult.
        let id = mob(game, lp, "minecraft:sulfur_cube", |_, _| {});
        assert!(click(game, lp, id, 0, "minecraft:bucket", 1).0);
        let bucket = filled(game, lp, "minecraft:sulfur_cube_bucket");
        let data = component(&bucket, "minecraft:bucket_entity_data");
        assert_eq!(
            (field(&data, "age"), field(&data, "age_locked")),
            (Some(Tag::Int(0)), Some(Tag::Byte(0)))
        );
        assert_eq!(component(&bucket, "minecraft:sulfur_cube_content"), None);
        // A cod's bucket has no sulfur fields.
        let id = mob(game, lp, "minecraft:cod", |_, _| {});
        assert!(click(game, lp, id, 0, "minecraft:water_bucket", 1).0);
        let bucket = filled(game, lp, "minecraft:cod_bucket");
        let data = component(&bucket, "minecraft:bucket_entity_data");
        assert_eq!(
            (field(&data, "age"), field(&data, "age_locked")),
            (None, None)
        );
        assert_eq!(component(&bucket, "minecraft:sulfur_cube_content"), None);
    });
}
