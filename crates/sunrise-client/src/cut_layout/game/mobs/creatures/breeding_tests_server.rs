use crate::game::creatures::breeding_tests::Bred;
use crate::game::creatures::breeding_tests::SeededBreed;
use mod_api::{EntityId, ServerHost};
use sunrise_core::geometry::Vec3;
use sunrise_core::random::RandomSource;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_sim::mobs::Mob;
use sunrise_sim::mobs::MobEvent;
use sunrise_sim::mobs::MobWorld;
use sunrise_sim::mobs::{
    EmptyRides, MobSyncedWork, Species,
    finalize::{Attr, set_base},
    goals::Breed,
};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn mob_body(lp: &ServerTurn, id: u32) -> &Mob {
    lp.common
        .lv
        .bodies
        .mobs
        .get(entity_key(lp, id).unwrap())
        .unwrap()
}

fn mob_body_mut(lp: &mut ServerTurn, id: u32) -> &mut Mob {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.mobs.get_mut(key).unwrap()
}

fn mob_base(id: u32, mob: &Mob, position: Vec3) -> EntityBase {
    EntityBase::new(
        EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        position,
        DEFAULT_MAX_AIR,
    )
}

fn admit_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    mob: Mob,
    position: Vec3,
) -> EntityKey {
    let base = mob_base(id, &mob, position);
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

#[test]
#[ignore = "daily"]
fn breeding_announces_the_orb_before_the_lower_id_child() {
    use mod_api::{self, BabyEntitySpawnEvent, EntityJoinLevelEvent, Flow, Hooks};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    struct Observer {
        joins: Arc<Mutex<Vec<(u32, String)>>>,
        cancel: Arc<AtomicBool>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Observer {
        fn baby_entity_spawn(
            &self,
            _: &mut dyn ServerHost,
            _: &mut BabyEntitySpawnEvent<'_>,
        ) -> Flow {
            if self.cancel.load(Ordering::SeqCst) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
        fn entity_join_level(
            &self,
            _: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            self.joins
                .lock()
                .unwrap()
                .push((event.subject.id().get(), event.kind.into()));
            Flow::Continue
        }
    }
    let joins = Arc::new(Mutex::new(Vec::new()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "breeding-observer",
        Box::new(Observer {
            joins: joins.clone(),
            cancel: cancel.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                assert!(
                    sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }
                    .mob_world_base(&[])
                    .asks_baby_spawn
                );
                let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                let base = game.server.next_entity;
                game.server.next_entity += 2;
                admit_mob(
                    game,
                    lp,
                    base + 1,
                    Mob::new(cow.clone(), 0.0),
                    Vec3::new(0.0, 64.0, 0.0),
                );
                admit_mob(
                    game,
                    lp,
                    base + 2,
                    Mob::new(cow, 0.0),
                    Vec3::new(1.0, 64.0, 0.0),
                );
                game.native_joins_skip(lp);
                let warm = game.world_variants().cow.lookup("minecraft:warm").unwrap();
                let parent_key = entity_key(lp, base + 1).unwrap();
                game.with_mob_synced(lp, parent_key, |w| {
                    w.species_mut().map(|s| s.set_cow_variant(warm))
                });
                let parent = mob_body_mut(lp, base + 1);
                parent.random = sunrise_core::random::LegacyRandom::new(0);
                parent.extra.age = 6000;
                let child = game.breed(
                    lp,
                    base + 1,
                    base + 2,
                    None,
                    None,
                    None,
                    sunrise_sim::mobs::BreedExperience::Deferred,
                    true,
                );
                assert_eq!(child, Some(base + 3));
                assert_eq!(mob_body(lp, base + 3).extra.age, -24000);
                assert_eq!(mob_body(lp, base + 1).extra.age, 6000);
                assert_eq!(mob_body(lp, base + 2).extra.age, 6000);
                assert_eq!(
                    *joins.lock().unwrap(),
                    vec![
                        (base + 4, "minecraft:experience_orb".into()),
                        (base + 3, "minecraft:cow".into())
                    ]
                );
                let child_key = entity_key(lp, base + 3).unwrap();
                assert_eq!(
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, child_key)
                        .unwrap()
                        .species()
                        .and_then(|s| s.cow_variant()),
                    Some(warm)
                );
                assert_eq!(mob_body(lp, base + 1).random.state(), 234_029_835_660_143);
                joins.lock().unwrap().clear();
                let fox = game.res.mob_types().get("minecraft:fox").unwrap().clone();
                let fox_base = game.server.next_entity;
                game.server.next_entity += 2;
                admit_mob(
                    game,
                    lp,
                    fox_base + 1,
                    Mob::new(fox.clone(), 0.0),
                    Vec3::new(0.0, 64.0, 0.0),
                );
                admit_mob(
                    game,
                    lp,
                    fox_base + 2,
                    Mob::new(fox, 0.0),
                    Vec3::new(1.0, 64.0, 0.0),
                );
                game.native_joins_skip(lp);
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::ZERO,
                    ));
                let feeder = sunrise_sim::lan::playerdata::uuid_ints(game.native_acting_id(lp));
                let fox_key = entity_key(lp, fox_base + 1).unwrap();
                lp.common.lv.bodies.ensure_living_mut(fox_key).love = Some(None);
                let fox_child = game.breed(
                    lp,
                    fox_base + 1,
                    fox_base + 2,
                    None,
                    None,
                    None,
                    sunrise_sim::mobs::BreedExperience::Deferred,
                    true,
                );
                assert_eq!(fox_child, Some(fox_base + 3));
                let fox_child = entity_key(lp, fox_base + 3).unwrap();
                let fox_child =
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, fox_child).unwrap();
                assert!(sunrise_sim::mobs::fox::trusts(fox_child, feeder));
                assert_eq!(
                    *joins.lock().unwrap(),
                    vec![
                        (fox_base + 3, "minecraft:fox".into()),
                        (fox_base + 4, "minecraft:experience_orb".into())
                    ]
                );
                joins.lock().unwrap().clear();
                let next = game.server.next_entity;
                let parent = mob_body_mut(lp, base + 1);
                let mut expected = parent.random.clone();
                let choice = parent.random.next_boolean();
                assert_eq!(choice, expected.next_boolean());
                let random = expected.state();
                cancel.store(true, Ordering::SeqCst);
                let child = game.breed(
                    lp,
                    base + 1,
                    base + 2,
                    None,
                    Some(choice),
                    None,
                    sunrise_sim::mobs::BreedExperience::Deferred,
                    true,
                );
                assert_eq!(child, None);
                // A veto keeps the entity number vanilla's constructor took, but spawns nothing.
                assert_eq!(game.server.next_entity, next + 1);
                assert_eq!(mob_body(lp, base + 1).random.state(), random);
                assert!(joins.lock().unwrap().is_empty());
            });
        });
    });
}

pub(crate) fn tick_breeding(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    parent_kind: &str,
    partner_kind: &str,
    seed: i64,
    mob_drops: bool,
) -> Bred {
    lp.common.lv.bodies.mobs = Default::default();
    game.ui.rules.set(
        "mob_drops",
        sunrise_game_data::gamerules::Value::Bool(mob_drops),
    );
    let base = game.server.next_entity;
    game.server.next_entity += 2;
    let mut parent = Mob::new(game.res.mob_types().get(parent_kind).unwrap().clone(), 0.0);
    let mut partner = Mob::new(game.res.mob_types().get(partner_kind).unwrap().clone(), 0.0);
    let mut parent_base = mob_base(base + 1, &parent, Vec3::new(0.0, 64.0, 0.0));
    let partner_base = mob_base(base + 2, &partner, Vec3::new(1.0, 64.0, 0.0));
    parent.persistent = true;
    parent.extra.in_love = 600;
    partner.extra.in_love = 600;
    parent.extra.tame = true;
    partner.extra.tame = true;
    parent.extra.variant = 1;
    partner.extra.variant = 2;
    parent.extra.variant2 = 1;
    partner.extra.variant2 = if sunrise_sim::mobs::llama::is_llama(partner.species()) {
        4
    } else {
        2
    };
    set_base(&mut parent, Attr::MaxHealth, 20.0);
    set_base(&mut partner, Attr::MaxHealth, 28.0);
    set_base(&mut parent, Attr::MovementSpeed, 0.2);
    set_base(&mut partner, Attr::MovementSpeed, 0.3);
    let mut parent_synced = MobSyncedWork::for_mob(&parent, None);
    let mut partner_synced = MobSyncedWork::for_mob(&partner, None);
    if parent.species() == Species::Wolf {
        let coats = &game.world_variants().wolf;
        parent_synced
            .species_mut()
            .map(|s| s.set_wolf_variant(coats.lookup("minecraft:ashen").unwrap()));
        partner_synced
            .species_mut()
            .map(|s| s.set_wolf_variant(coats.lookup("minecraft:black").unwrap()));
    }
    parent_synced.set_health(20.0);
    partner_synced.set_health(28.0);
    parent.extra.vector[0] = 0.5;
    partner.extra.vector[0] = 0.9;
    // The camel's client animation delay must not add an unrelated draw.
    parent.extra.ints[0] = 1000;
    parent.ai.targets.clear();
    parent.ai.goals.clear();
    parent.ai.goals.add(
        2,
        SeededBreed {
            goal: Breed::new(1.0),
            seed,
        },
    );
    let others = [partner.seen(
        &partner_base,
        partner_synced.read(),
        &EmptyRides,
        None,
        game.items(),
    )];
    let mut events = Vec::new();
    let mut test_level = sunrise_sim::health::TestLevel::new(321);
    let mut experience = None;
    {
        let at = sunrise_gameplay::game::server_side::ServerAtRef {
            g: &*game,
            lp: &*lp,
        };
        let world = MobWorld {
            others: &others,
            mob_drops,
            ..at.mob_world_base(&[])
        };
        assert!(!world.asks_baby_spawn);
        for _ in 0..200 {
            // No floor in this fixture: keep the pair in breeding range.
            sunrise_sim::mobs::living::teleports::set_pos(
                &mut parent,
                &mut parent_base,
                Vec3::new(0.0, 64.0, 0.0),
            );
            parent.tick(
                &mut parent_base,
                &mut parent_synced,
                &world,
                &mut test_level.level(),
                &mut events,
            );
            experience = events.iter().find_map(|event| match event {
                MobEvent::Breed { experience, .. } => Some(*experience),
                _ => None,
            });
            if experience.is_some() {
                break;
            }
            events.clear();
        }
    }
    let experience = experience.expect("the goal must breed");
    let tick_random = parent.random.state();
    game.admit_new_mob_with_synced(lp, parent_base, ColdBase::new(), parent, &parent_synced);
    game.admit_new_mob_with_synced(lp, partner_base, ColdBase::new(), partner, &partner_synced);
    game.handle_mob_events(lp, events).unwrap();
    let parent = mob_body_mut(lp, base + 1);
    assert_eq!(
        parent.random.state(),
        tick_random,
        "Game must not redraw inheritance"
    );
    let next_random = parent.random.next_int();
    let (child_key, child) = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .find(|(_, m)| m.extra.age < 0)
        .map(|(key, m)| (key, m.clone()))
        .unwrap();
    let store = &lp.common.lv.store;
    let child_synced = MobSyncedWork::lend(
        store.base(child_key).unwrap(),
        store.cold(child_key).unwrap(),
        store.body(child_key).unwrap(),
    )
    .unwrap();
    Bred {
        child,
        child_synced,
        next_random,
        experience,
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;
