//! Actual entity removal, commands and chunk-save assembly, with no intervening tick.
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::commands_common as commands;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};
use {
    crate::game::*,
    sunrise_gameplay_common::game::{
        Arc, Instant, Options, PathBuf, PlayerMotion, Progress, Vec3, World, execution_role,
    },
};

fn admit_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    pos: Vec3,
    mob: Mob,
) -> EntityKey {
    admit_mob_with_uuid(game, lp, id, [0, 0, 0, id as i32], pos, mob)
}

fn admit_mob_with_uuid(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    uuid: [i32; 4],
    pos: Vec3,
    mob: Mob,
) -> EntityKey {
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        uuid,
        pos,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

fn entity_ref(epoch: mod_api::WorldEpoch, id: u32) -> mod_api::EntityRef {
    mod_api::EntityRef::new(
        epoch,
        mod_api::EntityId::new(id).unwrap(),
        mod_api::Incarnation::ENTITY,
    )
}

/// The ids admitted by `admit_mob`, read back from each saved tag's `UUID` (`[0, 0, 0, id]`).
fn saved_ids(saved: &[((i32, i32), Vec<Tag>)]) -> Vec<i32> {
    saved
        .iter()
        .flat_map(|(_, tags)| tags)
        .map(|tag| match tag.get("UUID") {
            Some(Tag::IntArray(words)) => words[3],
            _ => unreachable!("saved entity without a UUID"),
        })
        .collect()
}

#[test]
#[ignore = "daily"]
fn discarded_mob_leaves_selectors_and_saves_while_frozen() {
    run_discarded_mob_leaves_selectors_and_saves_while_frozen();
}

pub(crate) fn run_discarded_mob_leaves_selectors_and_saves_while_frozen() {
    let root = PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {game.native_lifecycle
        .begin_open(Some(mod_api::Authority::IntegratedServer));
    game.replace_world_for_test(lp, World::new(game.res.facts().air, 1));
    lp.common.lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.hold_console_body(
        lp,
        Box::new(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5))),
    );
    let world = game.server.session.fixture_root_path();
    sunrise_gameplay::game::game_tests::tests::stage_fixture_world_tables(
        game,
        lp,
        execution_role::ExecutionRole::IntegratedServer,
        &root,
        &world,
    );
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command(lp, "tick freeze"));
    assert!(game.clock.frozen());
    let kind = game.res.mob_types().get("minecraft:blaze").unwrap().clone();
    let k42 = admit_mob(game, lp, 42, Vec3::new(0.5, 64.0, 2.5), Mob::new(kind.clone(), 0.0));
    let k43 = admit_mob(game, lp, 43, Vec3::new(1.5, 64.0, 2.5), Mob::new(kind, 0.0));
    // The survivor is dying, but not removed. Keep existing selection semantics:
    // generic entity lookup/UUID still finds it; @e keeps its death_time filter.
    game.with_mob_synced(lp, k43, |w| w.set_health(0.0));
    let dying = lp.common.lv.bodies.mobs.get_mut(k43).unwrap();
    dying.death_time = 1;
    let removed_uuid = game.uuid_for(lp, 42);
    let dying_uuid = game.uuid_for(lp, 43);
    let selector = |game: &sunrise_gameplay::game::ServerGame<'_>, text: &str| {
        sunrise_command::selector::parse(
            &mut sunrise_command::Reader::new(text),
            &game.ui.registries,
            true,
        )
        .unwrap()
    };
    let all = selector(game, "@e[type=minecraft:blaze]");
    assert_eq!(game.select(lp, &all), [commands::Target::Mob(42)]);
    let before_id = game.level_entity(lp, 42).is_some();
    let before_uuid = game.target_with_uuid(lp, removed_uuid).is_some();
    assert!(before_id && before_uuid);
    assert_eq!(
        game.target_with_uuid(lp, dying_uuid),
        Some(commands::Target::Mob(43))
    );
    let keys = [(0, 0)].into();
    let saved = game.entity_chunks(lp, &keys, false);
    // A dying but not removed entity still saves until its death animation
    // completes. Both roots are savable before the explicit discard.
    assert_eq!(saved.iter().map(|(_, tags)| tags.len()).sum::<usize>(), 2);
    let before_save = saved.iter().any(|(_, tags)| !tags.is_empty());
    let world_time = game.level_data.game_time;
    assert!(!game.entity_discard(
        lp,
        entity_ref(mod_api::WorldEpoch::new(u64::MAX), 42)
    ));
    assert!(game.entity_discard(
        lp,
        entity_ref(game.native_lifecycle.epoch().unwrap(), 42)
    ));
    assert!(!game.entity_discard(
        lp,
        entity_ref(game.native_lifecycle.epoch().unwrap(), 42)
    ));
    assert_eq!(game.level_data.game_time, world_time);
    assert!(
        lp.common.lv.store.base(k42).is_none() && lp.common.lv.bodies.mobs.get(k42).is_none(),
        "discard retires the mob row immediately"
    );
    assert!(
        lp.common.lv.bodies.items.iter().len() == 0,
        "discard must not roll death loot"
    );
    assert!(
        lp.common.lv.bodies.orbs.iter().len() == 0,
        "discard must not award death XP"
    );
    let after_enumeration = !game.select(lp, &all).is_empty();
    assert!(!after_enumeration);
    assert_eq!(game.level_entity(lp, 42), None);
    assert_eq!(game.target_with_uuid(lp, removed_uuid), None);
    assert_eq!(
        game.target_with_uuid(lp, dying_uuid),
        Some(commands::Target::Mob(43))
    );
    assert_eq!(game.level_entity(lp, 43), Some(commands::Target::Mob(43)));
    assert!(game.run_command(lp, "execute unless entity @e[type=minecraft:blaze] run data merge storage fixture:discard {gone:1b}"));
    assert_eq!(
        game.score.storage.get("fixture:discard").get("gone"),
        Some(&Tag::Byte(1))
    );
    // UUID-backed commands also bypass the entity-list enumeration.
    let uuid = sunrise_sim::lan::playerdata::ints_uuid(removed_uuid);
    let uuid = sunrise_protocol::crypto::uuid_string(uuid);
    assert!(game.run_command(lp, &format!(
        "execute unless entity {uuid} run data merge storage fixture:discard {{uuid_gone:1b}}"
    )));
    assert_eq!(
        game.score.storage.get("fixture:discard").get("uuid_gone"),
        Some(&Tag::Byte(1))
    );
    let saved = game.entity_chunks(lp, &keys, false);
    assert_eq!(
        saved_ids(&saved),
        [43],
        "discard removes only its target; the dying survivor still saves"
    );
    let report = serde_json::json!({
        "before_id": before_id, "before_uuid": before_uuid, "before_save": before_save,
        "after_id": game.level_entity(lp, 42).is_some(),
        "after_uuid": game.target_with_uuid(lp, removed_uuid).is_some(),
        "after_enumeration": after_enumeration,
        "after_save": saved_ids(&saved).contains(&42),
        "removed": lp.common.lv.store.base(k42).is_none_or(|b| b.is_removed()),
    });
    if let Some(path) = std::env::var_os("SUNRISE_DISCARD_REPORT") {
        std::fs::write(path, serde_json::to_vec(&report).unwrap()).unwrap();
    }
    // Removing another mob during its death animation also hides UUID lookup
    // immediately. No dead/alive predicate was added to general lookup.
    assert!(game.entity_discard(
        lp,
        entity_ref(game.native_lifecycle.epoch().unwrap(), 43)
    ));
    assert_eq!(game.target_with_uuid(lp, dying_uuid), None);
    // A discarded entity's UUID must not shadow a newly joined entity with the same UUID.
    let kind = game.res.mob_types().get("minecraft:blaze").unwrap().clone();
    admit_mob_with_uuid(game, lp, 44, removed_uuid, Vec3::new(0.5, 64.0, 2.5), Mob::new(kind, 0.0));
    assert_eq!(
        game.target_with_uuid(lp, removed_uuid),
        Some(commands::Target::Mob(44))
    );
    // Root save suppression alone is insufficient: a live but discarded
    // passenger must not reappear under an otherwise savable vehicle.
    let kind = game.res.mob_types().get("minecraft:blaze").unwrap().clone();
    admit_mob(game, lp, 45, Vec3::new(0.5, 65.0, 2.5), Mob::new(kind, 0.0));
    assert!(game.try_mount_mob(lp, 45, 44));
    let saved = game.entity_chunks(lp, &keys, false);
    let root = &saved[0].1[0];
    assert!(matches!(root.get("Passengers"), Some(Tag::List(list)) if list.len() == 1));
    assert!(game.entity_discard(
        lp,
        entity_ref(game.native_lifecycle.epoch().unwrap(), 45)
    ));
    let saved = game.entity_chunks(lp, &keys, false);
    assert_eq!(saved[0].1.len(), 1);
    assert!(saved[0].1[0].get("Passengers").is_none());
    // EntitySelectorParser gives @e and @n `Entity::isAlive`: a nearer mob at
    // no health is skipped before its death timer starts (a /kill in the
    // same tick), though its UUID still resolves.
    let kind = game.res.mob_types().get("minecraft:blaze").unwrap().clone();
    let killed = admit_mob(game, lp, 46, Vec3::new(0.5, 64.0, 1.5), Mob::new(kind, 0.0));
    game.with_mob_synced(lp, killed, |w| w.set_health(0.0));
    let killed_uuid = game.uuid_for(lp, 46);
    assert_eq!(game.select(lp, &all), [commands::Target::Mob(44)]);
    let nearest = selector(game, "@n[type=minecraft:blaze]");
    assert_eq!(game.select(lp, &nearest), [commands::Target::Mob(44)]);
    assert_eq!(
        game.target_with_uuid(lp, killed_uuid),
        Some(commands::Target::Mob(46))
    );});
}

/// A registered selector type keeps every candidate it is offered.
#[cfg(test)]
struct Fallen;
#[cfg(test)]
impl mod_api::EntitySelectorType for Fallen {
    fn base(&self) -> mod_api::SelectorBase {
        mod_api::SelectorBase::new(false, None, mod_api::SelectorSort::Arbitrary, "test.fallen")
    }
    fn matches(
        &self,
        _: &mut dyn mod_api::ServerHost,
        _: &mod_api::CommandSource,
        _: mod_api::EntityRef,
    ) -> bool {
        true
    }
}
#[cfg(test)]
struct FallenMod;
#[cfg(test)]
#[mod_api::__subscriptions]
impl mod_api::Hooks for FallenMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_entity_selector("fallen", Fallen).unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn dead_guest_leaves_at_e_but_reaches_a_registered_selector() {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "fallen_fixture",
        Box::new(FallenMod),
    )]
    .into();
    mod_api::testing::rebuild_parts(|| {
        sunrise_gameplay_common::game::api_values::install_parts(&mods)
    })
    .unwrap();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(13)
                    .unwrap()
                    .player;
                let mut body = game.server.players.get_mut(key).unwrap().body_parts();
                body.body.set_health(0.0);
                body.death.dead = true;
                game.as_player(lp, 12, |game, lp| {
                    let selector = |token: Option<&str>| sunrise_command::args::Selector {
                        kind: 'e',
                        include_entities: true,
                        token: token.map(Into::into),
                        limit: usize::MAX,
                        ..Default::default()
                    };
                    let guests = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                                  lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                                  token| {
                        let mut found: Vec<_> = game
                            .select(lp, &selector(token))
                            .into_iter()
                            .filter(|t| {
                                matches!(t, commands::Target::Player | commands::Target::Guest(_))
                            })
                            .collect();
                        found.sort_by_key(|t| matches!(t, commands::Target::Guest(_)));
                        found
                    };
                    // EntitySelectorParser gives the built-in @e `Entity::isAlive`;
                    // a registered type decides for itself and sees the dead guest.
                    assert_eq!(guests(game, lp, None), [commands::Target::Player]);
                    assert_eq!(
                        guests(game, lp, Some("fallen")),
                        [commands::Target::Player, commands::Target::Guest(13)]
                    );
                });
            });
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
