//! Prepared-resource regressions through real projectile collision, mob AI and server death.
use mod_api::{
    ArmorHurtEvent, EntityId, Flow, HitHost, Hooks, HurtSource, LivingDeathEvent, LivingDropsEvent,
    LivingIncomingDamageEvent, ModEntry, ServerHost,
};
use std::sync::{Arc, Mutex};
use sunrise_core::{geometry::Vec3, nbt::Tag, position::ChunkPos};
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::{
    mobs::{Mob, MobSyncedWork, Who},
    projectiles::{Projectile, ProjectileKind},
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    },
};

fn read<'a>(
    game: &'a sunrise_gameplay::game::ServerGame<'_>,
    index: usize,
) -> sunrise_sim::lan::GuestRead<'a> {
    let host = game.server.lan.as_ref().unwrap();
    host.hub
        .guest_read(host.hub.guests[index].conn, &game.server.players)
        .unwrap()
}

fn death_state(game: &sunrise_gameplay::game::ServerGame<'_>) -> (f32, u32, bool) {
    let body = read(game, 0).body;
    (
        body.body.health(),
        body.death.death_time,
        body.death.death_canceled,
    )
}

fn parts<'a>(
    game: &'a mut sunrise_gameplay::game::ServerGame<'_>,
    index: usize,
) -> sunrise_sim::lan::BodyParts<'a> {
    let key = game.server.lan.as_ref().unwrap().hub.guests[index].player;
    game.server.players.get_mut(key).unwrap().body_parts()
}

/// The live entity `id` names in this level.
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::game) struct Hit {
    pub entity: u32,
    pub(in crate::game) kind: String,
    pub(in crate::game) damage_type: String,
    pub(in crate::game) causing: i32,
    pub(in crate::game) direct: i32,
    pub(in crate::game) position: Option<[f64; 3]>,
    pub(in crate::game) weapon: Option<mod_api::ItemStack>,
}
impl Hit {
    pub(crate) fn new(
        entity: u32,
        kind: &str,
        source: &HurtSource<'_>,
        weapon: Option<&mod_api::ItemStack>,
    ) -> Self {
        Self {
            entity,
            kind: kind.into(),
            damage_type: source.damage_type.into(),
            causing: source.causing,
            direct: source.direct,
            position: source.position,
            weapon: weapon.cloned(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Seen {
    pub(in crate::game) incoming: Vec<Hit>,
    pub(in crate::game) deaths: Vec<Hit>,
    pub(in crate::game) armor: Vec<Hit>,
    pub(in crate::game) kinds: Vec<(String, String)>,
    pub(in crate::game) drops: Vec<(Hit, Vec<String>)>,
}
pub(crate) struct Probe {
    pub seen: Arc<Mutex<Seen>>,
    pub(crate) cancel: bool,
    pub(crate) heal: bool,
}
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn living_incoming_damage(
        &self,
        _: &mut dyn HitHost,
        event: &mut LivingIncomingDamageEvent<'_>,
    ) -> Flow {
        self.seen.lock().unwrap().incoming.push(Hit::new(
            event.entity as u32,
            event.kind,
            event.source,
            event
                .weapon
                .and_then(mod_api::ItemStackView::project)
                .as_ref(),
        ));
        Flow::Continue
    }
    fn living_death(&self, host: &mut dyn ServerHost, event: &mut LivingDeathEvent<'_>) -> Flow {
        self.seen.lock().unwrap().deaths.push(Hit::new(
            event.entity,
            event.kind,
            event.source,
            event.weapon,
        ));
        let entity = host.entity(event.entity).expect("dying mob still resolves");
        let kind = entity
            .kind(host)
            .expect("dying entity has a type")
            .id(host)
            .expect("dying entity type is registered")
            .as_str()
            .to_owned();
        self.seen
            .lock()
            .unwrap()
            .kinds
            .push((event.kind.to_owned(), kind));
        if self.heal {
            let entity = host
                .entity(event.entity)
                .expect("dying entity still resolves");
            let living = host.living(entity).expect("dying body is living");
            assert!(living.set_health(host, 5.0));
            assert_eq!(living.health(host), Some(5.0));
        }
        if self.cancel && self.seen.lock().unwrap().deaths.len() == 1 {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
    fn living_drops(&self, _: &mut dyn ServerHost, event: &mut LivingDropsEvent<'_>) -> Flow {
        let items = event
            .drops
            .iter()
            .map(|drop| {
                mod_api::__private::item_key_id(drop.stack.item())
                    .unwrap()
                    .to_string()
            })
            .collect();
        self.seen.lock().unwrap().drops.push((
            Hit::new(event.entity, event.kind, event.source, None),
            items,
        ));
        Flow::Continue
    }
    fn armor_hurt(&self, _: &mut dyn ServerHost, event: &mut ArmorHurtEvent<'_>) -> Flow {
        assert!(!event.entries.is_empty());
        assert!(event.entries.iter().any(|entry| entry.damage > 0.0));
        self.seen.lock().unwrap().armor.push(Hit::new(
            event.entity,
            event.kind,
            event.source,
            None,
        ));
        Flow::Continue
    }
}

pub(crate) fn observed(
    cancel: bool,
    heal: bool,
    check: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Arc<Mutex<Seen>>),
) {
    crate::entry::install_client_hooks();
    let seen = Arc::new(Mutex::new(Seen::default()));
    mod_platform::testing::with_mods(
        vec![ModEntry::new(
            "death-source",
            Box::new(Probe {
                seen: seen.clone(),
                cancel,
                heal,
            }),
        )]
        .into(),
        || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.build_registries();
                    game.load_server_loot();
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
                    assert!(game.run_command(lp, "fill 0 79 0 15 79 15 stone"));
                });
                check(game, &seen);
            })
        },
    );
}

#[allow(unused_imports)]
pub(crate) use crate::game::server_side::native_hooks_server::death_source_tests::player;

pub(crate) fn mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    name: &str,
    position: Vec3,
) {
    let kind = game.res.mob_types().get(name).unwrap().clone();
    let mut mob = Mob::new(kind, 0.0);
    mob.persistent = true;
    let mut base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        position,
        DEFAULT_MAX_AIR,
    );
    base.flags
        .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
    let mut synced = MobSyncedWork::for_mob(&mob, None);
    synced.set_no_ai(true);
    game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
}

pub(crate) fn bow() -> ItemStack {
    let mut bow = ItemStack::new("minecraft:bow", 1);
    bow.damage = 7;
    bow.data_mut().set_other(
        "minecraft:custom_data",
        Some(Tag::Compound(
            [("death_source_marker".into(), Tag::Int(3414))].into(),
        )),
    );
    bow.data_mut().set_other(
        "minecraft:custom_name",
        Some(Tag::String("Killing bow".into())),
    );
    bow
}

/// Reuse BowItem.releaseUsing, then make its collision deterministic (not its random spread).
pub(crate) fn player_arrow(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    weapon: &ItemStack,
) -> u32 {
    let selected = lp.common.pl.selected;
    lp.common.pl.inventory[selected] = Some(weapon.clone());
    lp.common.pl.inventory[9] = Some(ItemStack::new("minecraft:arrow", 8));
    game.release_bow(lp, weapon, 20);
    assert_eq!(
        lp.common.lv.bodies.projectiles.iter().len(),
        1,
        "actual bow release spawned an arrow"
    );
    let (key, _) = lp.common.lv.bodies.projectiles.iter().next().unwrap();
    let id = lp.common.lv.store.base(key).unwrap().id.get();
    let position = Vec3::new(4.5, 80.5, 4.5);
    lp.common
        .lv
        .bodies
        .projectiles
        .get_mut(key)
        .unwrap()
        .previous = position;
    game.entity(lp, id)
        .unwrap()
        .set_pos(
            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
            [4.5, 80.5, 4.5],
        )
        .unwrap();
    game.entity(lp, id)
        .unwrap()
        .set_delta_movement(
            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
            [4.0, 0.0, 0.0],
        )
        .unwrap();
    id
}

pub(crate) fn finish_projectile_death(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) {
    game.tick_projectiles(lp).unwrap();
    let key = entity_key(lp, id).unwrap();
    assert!(
        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
            .unwrap()
            .health()
            <= 0.0
    );
    game.tick_creature_entities(lp).unwrap();
}

#[test]
#[ignore = "daily"]
fn player_bow_death_retains_the_incoming_source_and_full_weapon() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::player_bow_death_retains_the_incoming_source_and_full_weapon",
        || {
            observed(false, false, |game, seen| {
                game.with_turn(|game, lp| {
                    player(game, lp);
                    mob(game, lp, 41, "minecraft:zombie", Vec3::new(6.0, 80.0, 4.5));
                    let key = entity_key(lp, 41).unwrap();
                    game.with_mob_synced(lp, key, |w| w.set_health(1.0));
                    let weapon = bow();
                    let expected = weapon.try_into_api().unwrap();
                    let arrow = player_arrow(game, lp, &weapon);
                    // Death must not reconstruct the bow from the shooter's current hand.
                    let selected = lp.common.pl.selected;
                    lp.common.pl.inventory[selected] = Some(ItemStack::new("minecraft:stick", 1));
                    finish_projectile_death(game, lp, 41);
                    let seen = seen.lock().unwrap();
                    assert_eq!(seen.deaths.len(), 1);
                    assert_eq!(seen.incoming.len(), 1);
                    assert_eq!(seen.deaths[0], seen.incoming[0]);
                    let hit = &seen.deaths[0];
                    assert_eq!((hit.entity, hit.kind.as_str()), (41, "minecraft:zombie"));
                    assert_eq!(
                        (hit.damage_type.as_str(), hit.causing, hit.direct),
                        ("minecraft:arrow", 11, arrow as i32)
                    );
                    assert!(
                        hit.position.is_some(),
                        "the arrow's original source position survives"
                    );
                    assert_eq!(
                        hit.weapon.as_ref(),
                        Some(&expected),
                        "all bow components and damage survive"
                    );
                    assert!(expected.components().is_some());
                });
            })
        },
    );
}

#[test]
#[ignore = "daily"]
fn skeleton_arrow_death_credits_the_skeleton_not_the_player() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::skeleton_arrow_death_credits_the_skeleton_not_the_player",
        || {
            observed(false, false, |game, seen| {
                game.with_turn(|game, lp| {
                    player(game, lp);
                    lp.common.pl.player.as_mut().unwrap().position = Vec3::new(12.0, 80.0, 12.0);
                    mob(
                        game,
                        lp,
                        42,
                        "minecraft:skeleton",
                        Vec3::new(2.5, 80.0, 4.5),
                    );
                    mob(game, lp, 43, "minecraft:zombie", Vec3::new(6.0, 80.0, 4.5));
                    let zombie = entity_key(lp, 43).unwrap();
                    game.with_mob_synced(lp, zombie, |w| w.set_health(1.0));
                    let weapon = bow();
                    let skeleton = entity_key(lp, 42).unwrap();
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(skeleton)
                        .unwrap()
                        .extra
                        .set_main_hand_stack(Some(weapon.clone()));
                    let mut shot = Projectile::new(
                        ProjectileKind::Arrow {
                            base_damage: 2.0,
                            critical: false,
                            effect: None,
                        },
                        Vec3::new(4.5, 80.5, 4.5),
                        Some(Who::Mob(42)),
                    );
                    shot.left_owner = true;
                    shot.arrow.as_mut().unwrap().fired_from_weapon = Some(weapon.clone());
                    let (_, arrow) = game
                        .add_projectile(
                            lp,
                            shot,
                            Vec3::new(4.0, 0.0, 0.0),
                            sunrise_sim::save::Constructed::from_random(
                                sunrise_core::random::EntityRandom::own(
                                    sunrise_core::random::LegacyRandom::new(0),
                                ),
                            ),
                        )
                        .unwrap();
                    finish_projectile_death(game, lp, 43);
                    let seen = seen.lock().unwrap();
                    assert_eq!(seen.deaths.len(), 1);
                    assert_eq!(seen.deaths[0], seen.incoming[0]);
                    assert_eq!(
                        (seen.deaths[0].causing, seen.deaths[0].direct),
                        (42, arrow as i32)
                    );
                    assert_eq!(seen.deaths[0].weapon, Some(weapon.try_into_api().unwrap()));
                });
            })
        },
    );
}

pub(crate) fn cancelled_mob(heal: bool) {
    observed(true, heal, |game, seen| {
        game.with_turn(|game, lp| {
            player(game, lp);
            // Sheep's guaranteed mutton makes the absence of loot non-probabilistic.
            mob(game, lp, 44, "minecraft:sheep", Vec3::new(6.0, 80.0, 4.5));
            let key = entity_key(lp, 44).unwrap();
            game.with_mob_synced(lp, key, |w| w.set_health(1.0));
            player_arrow(game, lp, &bow());
            game.tick_projectiles(lp).unwrap();
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(seen.lock().unwrap().deaths.len(), 1);
            assert_eq!(
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                    .unwrap()
                    .health(),
                if heal { 5.0 } else { 0.0 }
            );
            assert!(lp.common.lv.bodies.items.iter().len() == 0);
            let elapsed = lp.common.lv.bodies.mobs.get(key).unwrap().death_time;
            if !heal {
                assert!(elapsed < 20);
                for _ in elapsed..19 {
                    game.tick_creature_entities(lp).unwrap();
                    assert!(
                        lp.common
                            .lv
                            .store
                            .base(key)
                            .is_some_and(|base| !base.is_removed())
                    );
                }
                game.tick_creature_entities(lp).unwrap();
                assert!(
                    !lp.common
                        .lv
                        .store
                        .base(key)
                        .is_some_and(|base| !base.is_removed()),
                    "body removed at tick 20"
                );
            } else {
                for _ in 0..25 {
                    game.tick_creature_entities(lp).unwrap();
                }
                let mob = lp.common.lv.bodies.mobs.get(key).unwrap();
                let health = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                    .unwrap()
                    .health();
                let removed = lp.common.lv.store.base(key).unwrap().is_removed();
                assert_eq!((health, mob.death_time, removed), (5.0, 0, false));
            }
            for _ in 0..5 {
                game.tick_creature_entities(lp).unwrap();
            }
            assert_eq!(seen.lock().unwrap().deaths.len(), 1, "no death redispatch");
            assert!(
                lp.common.lv.bodies.items.iter().len() == 0,
                "a cancelled death never rolls loot"
            );
            assert!(lp.common.lv.bodies.orbs.iter().len() == 0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn cancelled_mob_death_preserves_listener_health_five_without_loot() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::cancelled_mob_death_preserves_listener_health_five_without_loot",
        || cancelled_mob(true),
    );
}

#[test]
#[ignore = "daily"]
fn cancelled_unhealed_mob_is_removed_at_twenty_ticks_without_loot_or_redispatch() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::cancelled_unhealed_mob_is_removed_at_twenty_ticks_without_loot_or_redispatch",
        || cancelled_mob(false),
    );
}

pub(crate) fn cancelled_player(heal: bool) {
    observed(true, heal, |game, seen| {
        game.with_turn(|game, lp| {
            sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
            let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
            game.server.players.get_mut(key).unwrap().common.inventory[0] =
                Some(ItemStack::new("minecraft:diamond", 3));
            mob(game, lp, 99, "minecraft:pig", Vec3::new(3.0, 64.0, 5.0));
            let conn = game.server.lan.as_ref().unwrap().hub.guests[0].conn;
            assert!(game.start_riding_target(lp, Target::Guest(conn), Target::Mob(99), true));
            {
                let mut body = parts(game, 0);
                body.body.set_health(0.0);
            }
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |guest| {
                    guest.loaded = true;
                    guest.load_timeout = 0;
                });
            game.guest_die(lp, 0, 1);
            assert_eq!(seen.lock().unwrap().deaths.len(), 1);
            assert_eq!(
                read(game, 0).body.body.health(),
                if heal { 5.0 } else { 0.0 }
            );
            let entity = game.server.lan.as_ref().unwrap().hub.guests[0].entity_id as u32;
            for tick in 1..=20 {
                // The ordinary server loop asks each tick; cancellation must not redispatch.
                game.guest_die(lp, 0, 1);
                if !heal {
                    game.tick_guests(lp);
                }
                if heal || tick < 20 {
                    let host: &dyn mod_api::Host =
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                    assert!(
                        host.entity(entity).is_some(),
                        "body remains before tickDeath removal"
                    );
                }
            }
            let guest = read(game, 0);
            assert_eq!(guest.body.body.health(), if heal { 5.0 } else { 0.0 });
            assert_eq!(
                game.server
                    .players
                    .get(guest.row.player)
                    .unwrap()
                    .common
                    .inventory[0],
                Some(ItemStack::new("minecraft:diamond", 3))
            );
            if !heal {
                assert_eq!(guest.body.death.death_time, 20);
                assert!(
                    game.side_guest_vehicle(&*lp, conn).is_none(),
                    "tickDeath removed the unhealed body from its vehicle"
                );
                let host: &dyn mod_api::Host =
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                assert!(
                    host.entity(guest.entity_id as u32).is_none(),
                    "tickDeath removed the body from entity lookup"
                );
            } else {
                assert!(!guest.body.death.dead);
                assert_eq!(guest.body.death.death_time, 0);
            }
            assert_eq!(seen.lock().unwrap().deaths.len(), 1);
            assert!(lp.common.lv.bodies.items.iter().len() == 0);
            assert!(lp.common.lv.bodies.orbs.iter().len() == 0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn cancelled_player_death_preserves_listener_health_five_and_inventory() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::cancelled_player_death_preserves_listener_health_five_and_inventory",
        || cancelled_player(true),
    );
}

#[test]
#[ignore = "daily"]
fn cancelled_unhealed_player_ticks_away_without_drops_or_redispatch() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::cancelled_unhealed_player_ticks_away_without_drops_or_redispatch",
        || cancelled_player(false),
    );
}

#[test]
#[ignore = "daily"]
fn later_cancelled_mob_revival_is_transactional_and_a_second_kill_drops_loot() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::later_cancelled_mob_revival_is_transactional_and_a_second_kill_drops_loot",
        || {
            observed(true, false, |game, seen| {
                game.with_turn(|game, lp| {
                    player(game, lp);
                    mob(game, lp, 44, "minecraft:sheep", Vec3::new(6.0, 80.0, 4.5));
                    let key = entity_key(lp, 44).unwrap();
                    game.with_mob_synced(lp, key, |w| w.set_health(1.0));
                    player_arrow(game, lp, &bow());
                    game.tick_projectiles(lp).unwrap();
                    game.tick_creature_entities(lp).unwrap();
                    let before = game.mob_object(lp, 44).unwrap().death_time;
                    let living = {
                        let host: &mut dyn ServerHost =
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                        host.living(host.entity(44).unwrap()).unwrap()
                    };
                    game.storage_scope(lp, |game, lp, _| {
                        assert!(living.set_health(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            5.0
                        ));
                        assert_eq!(game.mob_object(lp, 44).unwrap().death_time, 0);
                        ((), false)
                    });
                    let body = game.mob_object(lp, 44).unwrap();
                    assert_eq!(
                        (
                            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                                .unwrap()
                                .health(),
                            body.death_time,
                            body.death_canceled,
                        ),
                        (0.0, before, true)
                    );
                    game.tick_creature_entities(lp).unwrap();
                    assert_eq!(
                        seen.lock().unwrap().deaths.len(),
                        1,
                        "abort restored the processed attempt"
                    );
                    assert!(lp.common.lv.bodies.items.iter().len() == 0);
                    assert!(living.set_health(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        5.0
                    ));
                    let body = game.mob_object(lp, 44).unwrap();
                    assert_eq!(
                        (
                            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                                .unwrap()
                                .health(),
                            body.death_time,
                            body.death_canceled,
                        ),
                        (5.0, 0, false)
                    );
                    assert!(game.run_command(lp, "kill @e[type=minecraft:sheep]"));
                    assert_eq!(
                        seen.lock().unwrap().deaths.len(),
                        2,
                        "the genuine second death reaches its listener"
                    );
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .items
                            .iter()
                            .any(|(_, drop)| &*drop.stack.item == "minecraft:mutton")
                    );
                });
            })
        },
    );
}

#[test]
#[ignore = "daily"]
fn cancelled_corpse_ordinary_saved_load_does_not_retry_death_or_restart_its_clock() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::cancelled_corpse_ordinary_saved_load_does_not_retry_death_or_restart_its_clock",
        || {
            observed(true, false, |game, seen| {
                game.with_turn(|game, lp| {
                    player(game, lp);
                    mob(game, lp, 44, "minecraft:sheep", Vec3::new(6.0, 80.0, 4.5));
                    let key = entity_key(lp, 44).unwrap();
                    game.with_mob_synced(lp, key, |w| w.set_health(1.0));
                    player_arrow(game, lp, &bow());
                    game.tick_projectiles(lp).unwrap();
                    game.tick_creature_entities(lp).unwrap();
                    while game.mob_object(lp, 44).unwrap().death_time < 19 {
                        game.tick_creature_entities(lp).unwrap();
                    }
                    let saved = game.vehicle_tree_nbt(lp, 44).unwrap();
                    lp.common.lv.bodies.mobs.remove(key);
                    game.forget_entity(lp, 44);
                    game.native_leaves_flush(lp);
                    // Ordinary disk reconstruction: deliberately no runtime transfer token.
                    let restored = game.load_mob(lp, saved, None).unwrap();
                    game.native_joins_flush(lp, false, 0);
                    let body = game.mob_object(lp, restored).unwrap();
                    assert_eq!(
                        (
                            sunrise_sim::mobs::mob_synced_ref(
                                &lp.common.lv.store,
                                entity_key(lp, restored).unwrap(),
                            )
                            .unwrap()
                            .health(),
                            body.death_time,
                            body.death_canceled,
                        ),
                        (0.0, 19, true)
                    );
                    game.tick_creature_entities(lp).unwrap();
                    assert!(
                        game.mob_object(lp, restored).is_none(),
                        "the twentieth tick remains the original deadline"
                    );
                    assert_eq!(
                        seen.lock().unwrap().deaths.len(),
                        1,
                        "ordinary loading never retries the cancelled die"
                    );
                    assert!(lp.common.lv.bodies.items.iter().len() == 0);
                    assert!(lp.common.lv.bodies.orbs.iter().len() == 0);
                });
            })
        },
    );
}

#[test]
#[ignore = "daily"]
fn later_cancelled_player_revival_is_transactional_and_a_second_kill_drops_inventory() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::later_cancelled_player_revival_is_transactional_and_a_second_kill_drops_inventory",
        || {
            observed(true, false, |game, seen| {
                game.with_turn(|game, lp| {
                    sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                    let record = game.server.players.get_mut(key).unwrap();
                    record.common.inventory[0] = Some(ItemStack::new("minecraft:diamond", 3));
                    record.common.carried = Some(ItemStack::new("minecraft:diamond", 2));
                    parts(game, 0).body.set_health(0.0);
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| {
                            guest.loaded = true;
                            guest.load_timeout = 0;
                        });
                    game.guest_die(lp, 0, 1);
                    game.tick_guests(lp);
                    let id = game.server.lan.as_ref().unwrap().hub.guests[0].entity_id as u32;
                    let living = {
                        let host: &mut dyn ServerHost =
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                        host.living(host.entity(id).unwrap()).unwrap()
                    };
                    game.storage_scope(lp, |game, lp, _| {
                        assert!(living.set_health(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            5.0
                        ));
                        assert_eq!(death_state(game), (5.0, 0, false));
                        ((), false)
                    });
                    assert_eq!(death_state(game), (0.0, 1, true));
                    game.guest_die(lp, 0, 1);
                    assert_eq!(
                        seen.lock().unwrap().deaths.len(),
                        1,
                        "abort restored the cancelled attempt"
                    );
                    assert!(lp.common.lv.bodies.items.iter().len() == 0);
                    assert!(living.set_health(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        5.0
                    ));
                    assert_eq!(death_state(game), (5.0, 0, false));
                    assert!(!read(game, 0).body.body.motion().unwrap().health.dead);
                    assert!(game.run_command(lp, "kill @a"));
                    game.guest_die(lp, 0, 1);
                    assert_eq!(seen.lock().unwrap().deaths.len(), 2);
                    assert!(read(game, 0).body.death.dead);
                    // Inventory drops in die; the cursor belongs to tickDeath at the
                    // ordinary twentieth tick, not to the earlier cancelled attempt.
                    for tick in 1..20 {
                        game.level_data.game_time += 1;
                        game.tick_guests(lp);
                        let guest = read(game, 0);
                        assert_eq!(guest.body.death.death_time, tick);
                        assert!(guest.body_present());
                        assert_eq!(
                            game.server
                                .players
                                .get(guest.row.player)
                                .unwrap()
                                .common
                                .carried,
                            Some(ItemStack::new("minecraft:diamond", 2))
                        );
                    }
                    game.level_data.game_time += 1;
                    game.tick_guests(lp);
                    let guest = read(game, 0);
                    assert_eq!(guest.body.death.death_time, 20);
                    assert!(!guest.body_present());
                    assert!(
                        game.server
                            .players
                            .get(guest.row.player)
                            .unwrap()
                            .common
                            .carried
                            .is_none()
                    );
                    assert_eq!(
                        lp.common
                            .lv
                            .bodies
                            .items
                            .iter()
                            .map(|(_, drop)| drop)
                            .filter(|drop| &*drop.stack.item == "minecraft:diamond")
                            .map(|drop| drop.stack.count)
                            .sum::<u32>(),
                        5
                    );
                });
            })
        },
    );
}

/// `/kill` records no combat entry, yet the player's drops still reach
/// `living_drops`, with the `generic_kill` source `living_death` heard.
#[test]
#[ignore = "daily"]
fn a_killed_guest_with_no_combat_entry_reports_its_drops() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::a_killed_guest_with_no_combat_entry_reports_its_drops",
        || {
            observed(false, false, |game, seen| {
                game.with_turn(|game, lp| {
                    sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                    game.server.players.get_mut(key).unwrap().common.inventory[0] =
                        Some(ItemStack::new("minecraft:diamond", 3));
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| {
                            guest.loaded = true;
                            guest.load_timeout = 0;
                        });
                    assert!(game.run_command(lp, "kill @a"));
                    game.guest_die(lp, 0, 1);
                    let id = game.server.lan.as_ref().unwrap().hub.guests[0].entity_id as u32;
                    let kill = Hit {
                        entity: id,
                        kind: "minecraft:player".into(),
                        damage_type: "minecraft:generic_kill".into(),
                        causing: 0,
                        direct: 0,
                        position: None,
                        weapon: None,
                    };
                    let seen = seen.lock().unwrap();
                    assert_eq!(seen.deaths, vec![kill.clone()]);
                    assert_eq!(seen.drops, vec![(kill, vec!["minecraft:diamond".into()])]);
                });
            })
        },
    );
}

/// A loaded guest at `position` with `health` and a diamond to drop.
pub(crate) fn standing_guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    position: [f64; 3],
    health: f32,
) -> u32 {
    sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
    game.server.players.get_mut(key).unwrap().common.inventory[0] =
        Some(ItemStack::new("minecraft:diamond", 3));
    {
        let mut body = parts(game, 0);
        body.body.set_position(position);
        body.body.set_health(health);
    }
    game.server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |guest| {
            guest.loaded = true;
            guest.load_timeout = 0;
        });
    game.server.lan.as_ref().unwrap().hub.guests[0].entity_id as u32
}

/// A skeleton (42) at x 2.5 and its arrow from x 4.5 flying east along z 4.5, through a
/// guest standing at x 6.
pub(crate) fn skeleton_shot_at_guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> u32 {
    mob(
        game,
        lp,
        42,
        "minecraft:skeleton",
        Vec3::new(2.5, 80.0, 4.5),
    );
    let mut shot = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Vec3::new(4.5, 81.0, 4.5),
        Some(Who::Mob(42)),
    );
    shot.left_owner = true;
    let (_, id) = game
        .add_projectile(
            lp,
            shot,
            Vec3::new(4.0, 0.0, 0.0),
            sunrise_sim::save::Constructed::from_random(sunrise_core::random::EntityRandom::own(
                sunrise_core::random::LegacyRandom::new(0),
            )),
        )
        .unwrap();
    id
}

/// An arrow kills a guest: `living_drops` hears the source `living_death` heard (#4843): an
/// arrow's damage, the skeleton causing it, and the hit's position. (A projectile's id is
/// not kept on a player's hit, so `direct` is whatever both hooks were given; the hook's
/// notes say so.)
#[test]
#[ignore = "daily"]
fn an_arrow_killed_guest_reports_the_arrow_to_living_drops() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::an_arrow_killed_guest_reports_the_arrow_to_living_drops",
        || {
            observed(false, false, |game, seen| {
                game.with_turn(|game, lp| {
                    let id = standing_guest(game, lp, [6.0, 80.0, 4.5], 1.0);
                    skeleton_shot_at_guest(game, lp);
                    game.tick_projectiles(lp).unwrap();
                    assert!(read(game, 0).body.body.health() <= 0.0);
                    game.guest_die(lp, 0, 1);
                    let seen = seen.lock().unwrap();
                    assert_eq!(seen.deaths.len(), 1, "one death");
                    let death = &seen.deaths[0];
                    assert_eq!(death.entity, id);
                    assert_eq!(death.damage_type, "minecraft:arrow");
                    assert_eq!(death.causing, 42, "the skeleton caused it");
                    assert!(death.position.is_some(), "the hit's position is set");
                    let mut heard = death.clone();
                    heard.weapon = None;
                    assert_eq!(seen.drops, vec![(heard, vec!["minecraft:diamond".into()])]);
                });
            })
        },
    );
}

/// `/kill` after an earlier hit still dies of `generic_kill`, with no causing or direct
/// entity: the hit's record is not the fatal source.
#[test]
#[ignore = "daily"]
fn a_guest_killed_after_a_hit_reports_generic_kill() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::a_guest_killed_after_a_hit_reports_generic_kill",
        || {
            observed(false, false, |game, seen| {
                game.with_turn(|game, lp| {
                    let id = standing_guest(game, lp, [6.0, 80.0, 4.5], 20.0);
                    skeleton_shot_at_guest(game, lp);
                    game.tick_projectiles(lp).unwrap();
                    let health = read(game, 0).body.body.health();
                    assert!(
                        health > 0.0 && health < 20.0,
                        "the arrow hurt the guest: {health}"
                    );
                    assert_eq!(seen.lock().unwrap().deaths.len(), 0);
                    assert!(game.run_command(lp, "kill @a"));
                    game.guest_die(lp, 0, 1);
                    let kill = Hit {
                        entity: id,
                        kind: "minecraft:player".into(),
                        damage_type: "minecraft:generic_kill".into(),
                        causing: 0,
                        direct: 0,
                        position: None,
                        weapon: None,
                    };
                    let seen = seen.lock().unwrap();
                    assert_eq!(seen.deaths, vec![kill.clone()]);
                    assert_eq!(seen.drops, vec![(kill, vec!["minecraft:diamond".into()])]);
                });
            })
        },
    );
}

/// Hook payloads and entity handles preserve mod namespaces and qualify bare vanilla ids.
#[test]
#[ignore = "daily"]
fn mob_death_and_handle_preserve_namespaced_types() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::mob_death_and_handle_preserve_namespaced_types",
        || {
            observed(false, false, |game, seen| {
                game.with_turn(|game, lp| {
                    // Entity-type keys are frozen once per Parts snapshot. This
                    // fixture needs its synthetic type in that first publication.
                    let blocks = &game.pack.assets.registry;
                    crate::game::api_values::register_game_keys((0..blocks.len()).map(|i| {
                        blocks
                            .state(sunrise_world::registry::BlockStateId(i as u32))
                            .unwrap()
                            .name
                            .clone()
                    }));
                    mod_api::__private::resolve_entity_types(
                        mod_api::__private::entity_types::VANILLA_NAMES
                            .iter()
                            .copied()
                            .chain(["vulture:vulture"]),
                        |id| (id == "vulture:vulture" || id == "minecraft:sheep").then_some(true),
                    )
                    .unwrap();
                    let sheep = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
                    for (index, id) in ["vulture:vulture", "sheep", "minecraft:sheep"]
                        .into_iter()
                        .enumerate()
                    {
                        let mut kind = (*sheep).clone();
                        kind.id = id.to_owned();
                        // A type row keeps the key of its own name, as accepting the type table
                        // gives it (world_rest.rs); this fixture builds its rows after that.
                        kind.type_key = mod_api::__private::resolved_entity_type_key(id).unwrap();
                        let mut mob = Mob::new(Arc::new(kind), 0.0);
                        mob.persistent = true;
                        let base = EntityBase::new(
                            EntityId::new(201 + index as u32).unwrap(),
                            mob.kind.type_key,
                            [0, 0, 0, 201 + index as i32],
                            Vec3::new(4.5, 80.0, 4.5),
                            DEFAULT_MAX_AIR,
                        );
                        let mut synced = MobSyncedWork::for_mob(&mob, None);
                        synced.set_no_ai(true);
                        game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
                    }
                    assert!(game.run_command(lp, "kill @e"));
                    assert_eq!(
                        seen.lock().unwrap().kinds,
                        [
                            ("vulture:vulture".to_owned(), "vulture:vulture".to_owned()),
                            ("minecraft:sheep".to_owned(), "minecraft:sheep".to_owned()),
                            ("minecraft:sheep".to_owned(), "minecraft:sheep".to_owned()),
                        ]
                    );
                });
            })
        },
    );
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
