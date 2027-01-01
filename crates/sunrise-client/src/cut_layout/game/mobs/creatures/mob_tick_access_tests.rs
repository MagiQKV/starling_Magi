//! #795, the mob slice: a handle fired inside a mob's own tick resolves the
//! mob the tick holds out of the game, without a copy or a placeholder.
use mod_api::{Despawn, EntityId, EntityTickPreEvent, HostSide, ModEntry, ServerHost};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::{TryIntoApi as _, chat_common::ChatCommonGameExt1 as _};
use sunrise_sim::mobs::{Mob, MobSyncedWork};
use sunrise_sim::store::{
    base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

/// The `mob_despawn` facts a listener reads through its handle: its own
/// position, and another mob's through a nested lookup.
#[derive(Debug, Default)]
pub(crate) struct DespawnRecords(
    pub(in crate::game) Vec<(u32, Option<[f64; 3]>, Option<[f64; 3]>)>,
);

pub(crate) struct DespawnProbe {
    pub(crate) records: Arc<Mutex<DespawnRecords>>,
    pub(crate) allow: Arc<AtomicU32>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for DespawnProbe {
    fn mob_despawn(&self, host: &dyn mod_api::Host, event: &mut mod_api::MobDespawnEvent<'_>) {
        let id = event.mob.entity().id().get();
        let own = event.mob.entity().position(host);
        let other_id = if id == 71 { 72 } else { 71 };
        let other = host
            .entity(other_id)
            .and_then(|entity| entity.position(host));
        self.records.lock().unwrap().0.push((id, own, other));
        if id == self.allow.load(Ordering::Relaxed) {
            *event.result = Despawn::Allow;
        }
    }
}

/// Reads and moves the mob in its `entity_tick_pre`, through its handle.
pub(crate) struct MoveOnPre {
    pub(crate) id: u32,
    pub(crate) seen: Arc<Mutex<Vec<Option<[f64; 3]>>>>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for MoveOnPre {
    fn entity_tick_pre(
        &self,
        host: HostSide<'_>,
        event: &mut EntityTickPreEvent<'_>,
    ) -> mod_api::Flow {
        let HostSide::Server(host) = host else {
            panic!("server fixture");
        };
        if event.entity == self.id {
            let entity = host.entity(self.id).expect("a live handle in its own Pre");
            let at = entity
                .position(host)
                .expect("the tick view reads its position");
            self.seen.lock().unwrap().push(Some(at));
            assert!(
                entity.teleport_to(host, [at[0], at[1] + 10.0, at[2]], None),
                "the tick view writes its position"
            );
        }
        mod_api::Flow::Continue
    }
}

#[allow(unused_imports)]
pub(crate) use crate::game::server_side::creatures_server::borrowed_tick::mob_tick_access_tests::with_two_pigs;

/// Removes the mob it names, and records what every despawn callback reads of
/// that mob's handle: the victim's own callback runs before the removal, a
/// later callback after it.
pub(crate) struct RemovedPeerProbe {
    pub(crate) victim: u32,
    pub(crate) records: Arc<Mutex<Vec<(u32, Option<[f64; 3]>)>>>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for RemovedPeerProbe {
    fn mob_despawn(&self, host: &dyn mod_api::Host, event: &mut mod_api::MobDespawnEvent<'_>) {
        let id = event.mob.entity().id().get();
        let victim = host
            .entity(self.victim)
            .and_then(|entity| entity.position(host));
        self.records.lock().unwrap().push((id, victim));
        if id == self.victim {
            *event.result = Despawn::Allow;
        }
    }
}

/// The view's removed state is authoritative: once the first mob is removed by
/// its own callback, a later callback asking for its handle gets nothing, even
/// though the removed row stays indexed with its old position.
#[test]
#[ignore = "daily"]
fn a_removed_mob_handle_resolves_nothing_in_a_later_callback() {
    let records = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "mob-tick-removed-peer",
        Box::new(RemovedPeerProbe {
            victim: 71,
            records: records.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_two_pigs(|game| {
            game.with_turn(|game, lp| {
                game.tick_creature_entities(lp).unwrap();
                let records = records.lock().unwrap();
                assert_eq!(records.len(), 2, "both mobs heard their despawn check");
                // 71 runs first and is removed only after its own answer.
                assert_eq!(records[0].0, 71);
                assert_eq!(
                    records[0].1,
                    Some([1.0, 80.0, 0.5]),
                    "the victim still resolves inside its own callback"
                );
                // 72 runs after 71's removal: its row is indexed but marked removed.
                assert_eq!(records[1].0, 72);
                assert_eq!(
                    records[1].1, None,
                    "a removed mob's handle resolves nothing"
                );
                assert!(entity_key(lp, 71).is_none(), "the allowed mob was removed");
                assert!(entity_key(lp, 72).is_some(), "the denied mob stayed");
            });
        });
    });
}

/// The mob the pass holds out of the game answers its own handle, and the
/// handle of the other mob (the tick snapshot) too; `Allow` removes the
/// mob and its handle then resolves nothing.
#[test]
#[ignore = "daily"]
fn mob_despawn_handles_resolve_the_ticking_mob_and_its_peers() {
    let records = Arc::new(Mutex::new(DespawnRecords::default()));
    let allow = Arc::new(AtomicU32::new(72));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "mob-tick-access",
        Box::new(DespawnProbe {
            records: records.clone(),
            allow: allow.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_two_pigs(|game| {
            game.with_turn(|game, lp| {
                game.tick_creature_entities(lp).unwrap();
                let records = records.lock().unwrap();
                assert_eq!(records.0.len(), 2, "both mobs heard their despawn check");
                for (id, own, peer) in &records.0 {
                    let (expected_own, expected_peer) = match id {
                        71 => ([1.0, 80.0, 0.5], [2.0, 80.0, 0.5]),
                        72 => ([2.0, 80.0, 0.5], [1.0, 80.0, 0.5]),
                        _ => panic!("unexpected mob {id}"),
                    };
                    assert_eq!(*own, Some(expected_own), "own position, mob {id}");
                    assert_eq!(*peer, Some(expected_peer), "different peer, mob {id}");
                }
                // `Allow` removed 72 during the pass; 71 is still there.
                assert!(entity_key(lp, 71).is_some(), "the denied mob stayed");
                assert!(entity_key(lp, 72).is_none(), "the allowed mob was removed");
            });
        });
    });
}

/// A mob's own `entity_tick_pre` handle reads where it stands and moves it;
/// the real tick then starts from the position the handle wrote.
#[test]
#[ignore = "daily"]
fn entity_tick_pre_reads_and_moves_the_ticking_mob() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "mob-tick-pre-access",
        Box::new(MoveOnPre {
            id: 71,
            seen: seen.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_two_pigs(|game| {
            game.with_turn(|game, lp| {
                game.tick_creature_entities(lp).unwrap();
                assert_eq!(
                    seen.lock().unwrap().as_slice(),
                    &[Some([1.0, 80.0, 0.5])],
                    "the Pre handle read the mob's position once"
                );
                let mob = lp
                    .common
                    .lv
                    .store
                    .base(entity_key(lp, 71).unwrap())
                    .unwrap();
                assert_eq!(
                    mob.position().y,
                    90.0,
                    "the tick started from the position the handle wrote"
                );
            });
        });
    });
}

/// Extends the lifetime of the dropped item it names, through `extra_life`.
pub(crate) struct ExtendLife {
    pub(crate) id: Arc<AtomicU32>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for ExtendLife {
    fn item_expire(&self, _: &mut dyn ServerHost, event: &mut mod_api::ItemExpireEvent) {
        if event.item.entity().id().get() == self.id.load(Ordering::Relaxed) {
            event.extra_life += 100;
        }
    }
}

/// Discards another mob from the first mob's `entity_tick_pre`: a hook that
/// re-enters the entity handles while a tick is running.
pub(crate) struct DiscardOnPre {
    pub(crate) id: u32,
    pub(crate) victim: u32,
    pub(crate) seen: Arc<Mutex<Vec<(u32, bool, bool)>>>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for DiscardOnPre {
    fn entity_tick_pre(
        &self,
        host: HostSide<'_>,
        event: &mut EntityTickPreEvent<'_>,
    ) -> mod_api::Flow {
        let HostSide::Server(host) = host else {
            panic!("server fixture");
        };
        if event.entity == self.id {
            let victim = host
                .entity(self.victim)
                .expect("the other mob is live at the Pre");
            let discarded = victim.discard(host);
            let self_live = host.entity(self.id).is_some();
            self.seen
                .lock()
                .unwrap()
                .push((self.victim, discarded, self_live));
        }
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn a_tick_hook_discards_another_mob_nested() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "mob-tick-nested-discard",
        Box::new(DiscardOnPre {
            id: 71,
            victim: 72,
            seen: seen.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_two_pigs(|game| {
            game.with_turn(|game, lp| {
                game.tick_creature_entities(lp).unwrap();
                assert_eq!(
                    seen.lock().unwrap().as_slice(),
                    &[(72, true, true)],
                    "the nested discard ran, and the actor's handle still resolved"
                );
                assert!(entity_key(lp, 71).is_some());
                assert!(entity_key(lp, 72).is_none());
            });
        });
    });
}

/// A tick listener that records the phase, entity and position at Post.
pub(crate) struct TickTiming {
    pub(crate) replace_cancels: bool,
    pub(crate) heard: Arc<Mutex<TickCalls>>,
}

/// A tick listener's calls, in order: (phase, entities, the first one's position at a Post).
pub(crate) type TickCalls = Vec<(&'static str, Vec<u32>, Option<[f64; 3]>)>;

#[mod_api::__subscriptions]
impl mod_api::Hooks for TickTiming {
    fn entity_tick_pre(
        &self,
        _: HostSide<'_>,
        event: &mut EntityTickPreEvent<'_>,
    ) -> mod_api::Flow {
        let mut heard = self.heard.lock().unwrap();
        heard.push(("pre", vec![event.entity], None));
        if self.replace_cancels && event.entity == 71 {
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }
    fn entity_tick_post(&self, host: HostSide<'_>, event: &mut mod_api::EntityTickPostEvent<'_>) {
        let HostSide::Server(host) = host else {
            panic!("server fixture");
        };
        let at = host
            .entity(event.entity)
            .and_then(|entity| entity.position(host));
        let mut heard = self.heard.lock().unwrap();
        heard.push(("post", vec![event.entity], at));
    }
}

/// The two pigs' tick hooks through the real creature pass; the first pig falls in its tick.
pub(crate) fn pig_ticks(replace_cancels: bool) -> TickCalls {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "mob-tick-timing",
        Box::new(TickTiming {
            replace_cancels,
            heard: heard.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_two_pigs(|game| {
            game.with_turn(|game, lp| {
                let first = entity_key(lp, 71).unwrap();
                game.with_mob_synced(lp, first, |w| {
                    w.set_no_ai(false);
                    w.set_no_gravity(false);
                });
                // Already falling, so the first tick moves it.
                let mut base = *lp.common.lv.store.base(first).unwrap();
                base.flags.set(BaseFlags::ON_GROUND, false);
                base.velocity = Vec3::new(0.0, -0.5, 0.0);
                game.commit_base(lp, first, &base);
                game.tick_creature_entities(lp).unwrap();
            });
        });
    });
    std::mem::take(&mut *heard.lock().unwrap())
}

#[test]
#[ignore = "daily"]
fn lethal_burning_applies_totem_effects_before_the_effect_pass() {
    with_two_pigs(|game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            let key = entity_key(lp, 71).unwrap();
            let mut base = *lp.common.lv.store.base(key).unwrap();
            base.fire_ticks = 20;
            game.commit_base(lp, key, &base);
            game.with_mob_turn(lp, key, |t| {
                t.synced.set_health(1.0);
                t.mob.add_effect(t.synced, "minecraft:poison", 25, 0);
            });
            let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
            mob.extra
                .set_main_hand_stack(Some(sunrise_items::items::ItemStack::new(
                    "minecraft:totem_of_undying",
                    1,
                )));
            game.tick_creature_entities(lp).unwrap();
            let mob = lp
                .common
                .lv
                .bodies
                .mobs
                .get(entity_key(lp, 71).unwrap())
                .unwrap();
            assert!(
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, 71).unwrap())
                    .unwrap()
                    .alive()
            );
            assert!(mob.extra.main_hand_stack().is_none());
            assert!(!mob.has_effect("minecraft:poison"));
            assert_eq!(
                mob.extra
                    .effects
                    .iter()
                    .find(|e| e.id == "minecraft:regeneration")
                    .map(|e| e.duration),
                Some(899),
                "the new regeneration, not the pre-hit effects, gets this tick"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn trader_milk_finishes_before_its_own_entity_tick_post() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "trader-drink-post",
        Box::new(TraderDrinkPost(seen.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_two_pigs(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                game.set_day_time(&lp.common.lv, 6000);
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:wandering_trader")
                    .unwrap()
                    .clone();
                let pig_key = entity_key(lp, 71).unwrap();
                let at = lp.common.lv.store.base(pig_key).unwrap().position();
                let pig = game.entity(lp, 71).unwrap();
                game.entity_discard(lp, pig);
                game.native_removals_flush(lp);
                let mut trader = Mob::new(kind, 0.0);
                let mut trader_synced = MobSyncedWork::for_mob(&trader, None);
                trader_synced.set_no_gravity(true);
                trader.add_effect(&mut trader_synced, "minecraft:invisibility", 3600, 0);
                let mut base = EntityBase::new(
                    EntityId::new(71).unwrap(),
                    trader.kind.type_key,
                    [0, 0, 0, 71],
                    at,
                    DEFAULT_MAX_AIR,
                );
                base.flags.set(BaseFlags::ON_GROUND, true);
                game.admit_new_mob_with_synced(lp, base, ColdBase::new(), trader, &trader_synced);
                // Start the actual daylight drink goal, whose first tick still precedes completion.
                game.tick_creature_entities(lp).unwrap();
                let trader_key = entity_key(lp, 71).unwrap();
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(trader_key)
                        .unwrap()
                        .extra
                        .main_hand_id(),
                    Some("minecraft:milk_bucket")
                );
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(trader_key)
                    .unwrap()
                    .extra
                    .using_item = 32;
                game.tick_creature_entities(lp).unwrap();
            });
        });
    });
    assert_eq!(*seen.lock().unwrap(), [(true, true), (false, false)]);
}

/// A type a mod names is told at NeoForge's moment: each pig alone, its Post right after its
/// own tick and before the next pig's Pre, and a Post handle reads where its tick took it.
#[test]
#[ignore = "daily"]
fn a_named_type_hears_each_entitys_own_pre_and_post() {
    let heard = pig_ticks(false);
    let phases: Vec<_> = heard
        .iter()
        .map(|(phase, entities, _)| (*phase, entities.clone()))
        .collect();
    assert_eq!(
        phases,
        [
            ("pre", vec![71]),
            ("post", vec![71]),
            ("pre", vec![72]),
            ("post", vec![72]),
        ]
    );
    let first = heard[1].2.expect("the Post reads the first pig");
    assert!(first[1] < 80.0, "the first pig fell in its tick: {first:?}");
    assert_eq!(heard[3].2, Some([2.0, 80.0, 0.5]), "the second pig stayed");
}

#[test]
#[ignore = "daily"]
fn a_named_pre_cannot_clear_an_earlier_turns_cancellation() {
    let phases: Vec<_> = pig_ticks(true)
        .into_iter()
        .map(|(phase, entities, _)| (phase, entities))
        .collect();
    assert_eq!(
        phases,
        [("pre", vec![71]), ("pre", vec![72]), ("post", vec![72])]
    );
}

/// Any subscribed listener hears each mob's own Pre and Post without any opt-in flag.
#[test]
#[ignore = "daily"]
fn an_unnamed_family_hears_one_pre_and_one_post() {
    let phases: Vec<_> = pig_ticks(false)
        .into_iter()
        .map(|(phase, entities, _)| (phase, entities))
        .collect();
    assert_eq!(
        phases,
        [
            ("pre", vec![71]),
            ("post", vec![71]),
            ("pre", vec![72]),
            ("post", vec![72]),
        ]
    );
}

/// Moves pig 72 into a second arrow's path in the Post of the arrow `first` (an arrow named to
/// `entity_tick_each`, so told alone).
pub(crate) struct MoveOnArrowPost {
    pub(crate) first: Arc<AtomicU32>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for MoveOnArrowPost {
    fn entity_tick_post(&self, host: HostSide<'_>, event: &mut mod_api::EntityTickPostEvent<'_>) {
        let HostSide::Server(host) = host else {
            panic!("server fixture");
        };
        if event.entity == self.first.load(Ordering::Relaxed) {
            let pig = host.entity(72).expect("the pig");
            assert!(pig.teleport_to(host, [4.0, 80.0, 5.5], None));
        }
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

struct TraderDrinkPost(Arc<Mutex<Vec<(bool, bool)>>>);

#[mod_api::__subscriptions]
impl mod_api::Hooks for TraderDrinkPost {
    fn entity_tick_post(&self, host: HostSide<'_>, event: &mut mod_api::EntityTickPostEvent<'_>) {
        let HostSide::Server(host) = host else {
            panic!("server fixture");
        };
        if event.entity == 71 {
            let living = host.living(host.entity(71).unwrap()).unwrap();
            let invisibility = host.effect_key("minecraft:invisibility").unwrap();
            let invisible = living.effect(host, invisibility).is_some();
            let holding_drink = living
                .with_hand_item(host, mod_api::Hand::Main, |_| ())
                .is_some();
            self.0.lock().unwrap().push((invisible, holding_drink));
        }
    }
}

#[test]
#[ignore = "daily"]
fn named_mobs_and_projectiles_yield_only_for_subscribed_phase() {
    type Recorded = Arc<Mutex<Vec<(&'static str, Vec<u32>, Option<[f64; 3]>)>>>;

    fn record(heard: &Recorded, host: &HostSide<'_>, phase: &'static str, entities: &[u32]) {
        let HostSide::Server(host) = host else {
            panic!("server fixture");
        };
        let pos = entities
            .first()
            .and_then(|&id| host.entity(id))
            .and_then(|entity| entity.position(*host));
        heard.lock().unwrap().push((phase, entities.to_vec(), pos));
    }

    struct PreOnly(Recorded);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for PreOnly {
        fn entity_tick_pre(
            &self,
            host: HostSide<'_>,
            event: &mut EntityTickPreEvent<'_>,
        ) -> mod_api::Flow {
            record(&self.0, &host, "pre", std::slice::from_ref(&event.entity));
            mod_api::Flow::Continue
        }
    }

    struct PostOnly(Recorded);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for PostOnly {
        fn entity_tick_post(
            &self,
            host: HostSide<'_>,
            event: &mut mod_api::EntityTickPostEvent<'_>,
        ) {
            record(&self.0, &host, "post", std::slice::from_ref(&event.entity));
        }
    }

    for pre_only in [true, false] {
        let heard: Recorded = Arc::default();
        let entry = if pre_only {
            ModEntry::new("server-pre-only", Box::new(PreOnly(heard.clone())))
        } else {
            ModEntry::new("server-post-only", Box::new(PostOnly(heard.clone())))
        };
        let mods: mod_api::Mods = vec![entry].into();
        let mut arrow_id = 0;
        let mut mob_yields = 0;
        let mut projectile_handbacks = 0;
        mod_platform::testing::with_mods(mods, || {
            with_two_pigs(|game| {
                game.with_turn(|game, lp| {
                    game.build_registries();
                    game.set_allow_commands(true);
                    assert!(game.run_command(
                        lp,
                        "summon minecraft:arrow 1.5 80.5 5.5 {NoGravity:1b,Motion:[1.0d,0.0d,0.0d]}"
                    ));
                    let (arrow, _) = lp.common.lv.bodies.projectiles.iter().next().unwrap();
                    arrow_id = lp.common.lv.store.base(arrow).unwrap().id.get();
                    game.server.ticked_entities_through = u32::MAX;
                    BORROWED_MOB_YIELDS.with(|count| count.set(0));
                    PROJECTILE_HANDBACKS.with(|count| count.set(0));
                    game.tick_mobs(lp).unwrap();
                    mob_yields = BORROWED_MOB_YIELDS.with(std::cell::Cell::get);
                    projectile_handbacks = PROJECTILE_HANDBACKS.with(std::cell::Cell::get);
                });
            });
        });
        assert_eq!(
            mob_yields, 2,
            "one yield per named pig, none for the absent phase"
        );
        assert_eq!(
            projectile_handbacks, 1,
            "one handback for the named arrow, none for the absent phase"
        );
        let heard = heard.lock().unwrap();
        let phase = if pre_only { "pre" } else { "post" };
        let phases: Vec<_> = heard
            .iter()
            .map(|(p, entities, _)| (*p, entities.clone()))
            .collect();
        assert_eq!(
            phases,
            [
                (phase, vec![71]),
                (phase, vec![72]),
                (phase, vec![arrow_id]),
            ]
        );
        let arrow_pos = heard[2].2.expect("arrow handle resolves during its hook");
        if pre_only {
            assert_eq!(arrow_pos, [1.5, 80.5, 5.5]);
        } else {
            assert!(arrow_pos[0] > 1.5);
        }
    }
}

#[test]
#[ignore = "daily"]
fn mob_equipment_change_fires_before_post_and_skips_canceled_ticks() {
    use std::sync::atomic::AtomicBool;

    type Log = Arc<
        Mutex<
            Vec<(
                &'static str,
                u32,
                Option<mod_api::EquipmentSlot>,
                Option<mod_api::ItemStack>,
            )>,
        >,
    >;

    struct OrderProbe {
        cancel_72: Arc<AtomicBool>,
        log: Log,
    }

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for OrderProbe {
        fn entity_tick_pre(
            &self,
            _: HostSide<'_>,
            event: &mut EntityTickPreEvent<'_>,
        ) -> mod_api::Flow {
            let id = event.entity;
            self.log.lock().unwrap().push(("pre", id, None, None));
            if id == 72 && self.cancel_72.load(Ordering::Relaxed) {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
        fn living_equipment_change(
            &self,
            _: &mut dyn ServerHost,
            event: &mut mod_api::LivingEquipmentChangeEvent<'_>,
        ) {
            self.log.lock().unwrap().push((
                "equip",
                event.entity.id().get(),
                Some(event.slot),
                event.to.as_ref().and_then(|stack| stack.project()),
            ));
        }
        fn entity_tick_post(&self, _: HostSide<'_>, event: &mut mod_api::EntityTickPostEvent<'_>) {
            self.log
                .lock()
                .unwrap()
                .push(("post", event.entity, None, None));
        }
    }

    let helmet = sunrise_items::items::ItemStack::new("minecraft:iron_helmet", 1);
    let cancel_72 = Arc::new(AtomicBool::new(true));
    let log: Log = Arc::default();
    let mods: mod_api::Mods = vec![ModEntry::new(
        "mob-equip-order",
        Box::new(OrderProbe {
            cancel_72: cancel_72.clone(),
            log: log.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_two_pigs(|game| {
            game.with_turn(|game, lp| {
                let api_helmet = Some(helmet.try_into_api().unwrap());
                for (_, mob) in lp.common.lv.bodies.mobs.iter_mut() {
                    assert!(
                        mob.set_equipment_stack(
                            sunrise_items::equipment::HEAD,
                            Some(helmet.clone()),
                        )
                    );
                }
                game.tick_mobs(lp).unwrap();
                assert_eq!(
                    std::mem::take(&mut *log.lock().unwrap()),
                    [
                        ("pre", 71, None, None),
                        (
                            "equip",
                            71,
                            Some(mod_api::EquipmentSlot::Head),
                            api_helmet.clone()
                        ),
                        ("post", 71, None, None),
                        ("pre", 72, None, None),
                    ]
                );
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 71).unwrap())
                        .unwrap()
                        .extra
                        .live
                        .has_worn()
                );
                assert!(
                    !lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 72).unwrap())
                        .unwrap()
                        .extra
                        .live
                        .has_worn(),
                    "a canceled mob tick must not prepare or fire living_equipment_change"
                );

                // Once pig 72 is allowed to tick, it fires its own equipment change before its Post,
                // while pig 71 does not re-fire an unchanged slot.
                cancel_72.store(false, Ordering::Relaxed);
                game.tick_mobs(lp).unwrap();
                assert_eq!(
                    std::mem::take(&mut *log.lock().unwrap()),
                    [
                        ("pre", 71, None, None),
                        ("post", 71, None, None),
                        ("pre", 72, None, None),
                        (
                            "equip",
                            72,
                            Some(mod_api::EquipmentSlot::Head),
                            api_helmet.clone()
                        ),
                        ("post", 72, None, None),
                    ]
                );
            });
        });
    });

    // An unsubscribed tick still advances vanilla history without yielding to the owning game.
    mod_platform::testing::with_mods(mod_api::Mods::default(), || {
        with_two_pigs(|game| {
            game.with_turn(|game, lp| {
                let key = entity_key(lp, 71).unwrap();
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(key)
                        .unwrap()
                        .set_equipment_stack(sunrise_items::equipment::HEAD, Some(helmet.clone()),)
                );
                BORROWED_MOB_YIELDS.with(|count| count.set(0));
                game.tick_mobs(lp).unwrap();
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(key)
                        .unwrap()
                        .extra
                        .live
                        .has_worn()
                );
                assert_eq!(BORROWED_MOB_YIELDS.with(std::cell::Cell::get), 0);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_equipped_mob_discarded_by_despawn_does_not_report_equipment() {
    struct EquipmentProbe(Arc<Mutex<Vec<u32>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for EquipmentProbe {
        fn living_equipment_change(
            &self,
            _: &mut dyn ServerHost,
            event: &mut mod_api::LivingEquipmentChangeEvent<'_>,
        ) {
            self.0.lock().unwrap().push(event.entity.id().get());
        }
    }

    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![
        ModEntry::new(
            "mob-equip-despawn",
            Box::new(DespawnProbe {
                records: Arc::default(),
                allow: Arc::new(AtomicU32::new(71)),
            }),
        ),
        ModEntry::new("mob-equip-observe", Box::new(EquipmentProbe(heard.clone()))),
    ]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_two_pigs(|game| {
            game.with_turn(|game, lp| {
                for (_, mob) in lp.common.lv.bodies.mobs.iter_mut() {
                    assert!(mob.set_equipment_stack(
                        sunrise_items::equipment::HEAD,
                        Some(sunrise_items::items::ItemStack::new(
                            "minecraft:iron_helmet",
                            1
                        )),
                    ));
                }
                game.tick_creature_entities(lp).unwrap();
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .iter()
                        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
                        .collect::<Vec<_>>(),
                    [72]
                );
                assert_eq!(*heard.lock().unwrap(), [72]);
            });
        });
    });
}

use sunrise_gameplay::game::server_side::creatures_server::{
    BORROWED_MOB_YIELDS, PROJECTILE_HANDBACKS,
};
