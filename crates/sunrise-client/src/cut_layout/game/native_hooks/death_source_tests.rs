//! Prepared-resource regressions through real projectile collision, mob AI and server death.
use mod_api::{
    ArmorHurtEvent, Flow, HitHost, Hooks, HurtSource, LivingDeathEvent, LivingDropsEvent,
    LivingIncomingDamageEvent, ModEntry, ServerHost,
};
use std::sync::{Arc, Mutex};
use sunrise_core::{geometry::Vec3, nbt::Tag, position::ChunkPos};
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::{
    mobs::{Mob, Who},
    projectiles::{Projectile, ProjectileKind},
};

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
                game.build_registries();
                game.load_server_loot();
                game.set_allow_commands(true);
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                game.block_ticks
                    .add_empty_chunk(ChunkPos::new(0, 0))
                    .unwrap();
                assert!(game.run_command("fill 0 79 0 15 79 15 stone"));
                check(game, &seen);
            })
        },
    );
}

#[allow(unused_imports)]
pub(crate) use crate::game::server_side::native_hooks_server::death_source_tests::player;

pub(crate) fn mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    id: u32,
    name: &str,
    position: Vec3,
) {
    let kind = game.res.mob_types().get(name).unwrap().clone();
    let mut mob = Mob::new(id, kind, position, 0.0);
    mob.persistent = true;
    mob.no_ai = true;
    mob.ground.on_ground = true;
    game.entities.mobs.push(mob);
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
    weapon: &ItemStack,
) -> u32 {
    let selected = game.selected;
    game.inventory[selected] = Some(weapon.clone());
    game.inventory[9] = Some(ItemStack::new("minecraft:arrow", 8));
    game.release_bow(weapon, 20);
    assert_eq!(
        game.entities.projectiles.len(),
        1,
        "actual bow release spawned an arrow"
    );
    game.entities.projectiles.update(0, |arrow| {
        arrow.core.position = Vec3::new(4.5, 80.5, 4.5);
        arrow.previous = arrow.core.position;
        arrow.core.velocity = Vec3::new(4.0, 0.0, 0.0);
        arrow.core.id
    })
}

pub(crate) fn finish_projectile_death(game: &mut sunrise_gameplay::game::ServerGame<'_>, id: u32) {
    game.tick_projectiles().unwrap();
    assert!(
        game.entities
            .mobs
            .iter()
            .find(|mob| mob.core.id == id)
            .unwrap()
            .health
            <= 0.0
    );
    game.tick_creature_entities().unwrap();
}

#[test]
#[ignore = "daily"]
fn player_bow_death_retains_the_incoming_source_and_full_weapon() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::player_bow_death_retains_the_incoming_source_and_full_weapon",
        || {
            observed(false, false, |game, seen| {
                player(game);
                mob(game, 41, "minecraft:zombie", Vec3::new(6.0, 80.0, 4.5));
                game.entities.mobs[0].health = 1.0;
                let weapon = bow();
                let expected = weapon.try_into_api().unwrap();
                let arrow = player_arrow(game, &weapon);
                // Death must not reconstruct the bow from the shooter's current hand.
                let selected = game.selected;
                game.inventory[selected] = Some(ItemStack::new("minecraft:stick", 1));
                finish_projectile_death(game, 41);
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
                player(game);
                game.player.as_mut().unwrap().position = Vec3::new(12.0, 80.0, 12.0);
                mob(game, 42, "minecraft:skeleton", Vec3::new(2.5, 80.0, 4.5));
                mob(game, 43, "minecraft:zombie", Vec3::new(6.0, 80.0, 4.5));
                game.entities.mobs[1].health = 1.0;
                let weapon = bow();
                game.entities.mobs[0]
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
                shot.core.velocity = Vec3::new(4.0, 0.0, 0.0);
                shot.arrow.as_mut().unwrap().fired_from_weapon = Some(weapon.clone());
                game.add_projectile(shot);
                let arrow = game.entities.projectiles[0].core.id;
                finish_projectile_death(game, 43);
                let seen = seen.lock().unwrap();
                assert_eq!(seen.deaths.len(), 1);
                assert_eq!(seen.deaths[0], seen.incoming[0]);
                assert_eq!(
                    (seen.deaths[0].causing, seen.deaths[0].direct),
                    (42, arrow as i32)
                );
                assert_eq!(seen.deaths[0].weapon, Some(weapon.try_into_api().unwrap()));
            })
        },
    );
}

pub(crate) fn cancelled_mob(heal: bool) {
    observed(true, heal, |game, seen| {
        player(game);
        // Sheep's guaranteed mutton makes the absence of loot non-probabilistic.
        mob(game, 44, "minecraft:sheep", Vec3::new(6.0, 80.0, 4.5));
        game.entities.mobs[0].health = 1.0;
        player_arrow(game, &bow());
        game.tick_projectiles().unwrap();
        game.tick_creature_entities().unwrap();
        assert_eq!(seen.lock().unwrap().deaths.len(), 1);
        assert_eq!(game.entities.mobs[0].health, if heal { 5.0 } else { 0.0 });
        assert!(game.entities.dropped.is_empty());
        let elapsed = game.entities.mobs[0].death_time;
        if !heal {
            assert!(elapsed < 20);
            for _ in elapsed..19 {
                game.tick_creature_entities().unwrap();
                assert!(
                    game.entities
                        .mobs
                        .iter()
                        .any(|mob| mob.core.id == 44 && !mob.removed)
                );
            }
            game.tick_creature_entities().unwrap();
            assert!(
                !game
                    .entities
                    .mobs
                    .iter()
                    .any(|mob| mob.core.id == 44 && !mob.removed),
                "body removed at tick 20"
            );
        } else {
            for _ in 0..25 {
                game.tick_creature_entities().unwrap();
            }
            let mob = game
                .entities
                .mobs
                .iter()
                .find(|mob| mob.core.id == 44)
                .unwrap();
            assert_eq!((mob.health, mob.death_time, mob.removed), (5.0, 0, false));
        }
        for _ in 0..5 {
            game.tick_creature_entities().unwrap();
        }
        assert_eq!(seen.lock().unwrap().deaths.len(), 1, "no death redispatch");
        assert!(
            game.entities.dropped.is_empty(),
            "a cancelled death never rolls loot"
        );
        assert!(game.entities.orbs.is_empty());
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
        sunrise_gameplay::game::native_player_death::tests::add_guest(game);
        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |guest| {
                guest.health = 0.0;
                guest.loaded = true;
                guest.load_timeout = 0;
                guest.inventory[0] = Some(ItemStack::new("minecraft:diamond", 3));
                guest.vehicle = Some(99);
            });
        game.guest_die(0, 1);
        assert_eq!(seen.lock().unwrap().deaths.len(), 1);
        assert_eq!(
            game.server.lan.as_ref().unwrap().hub.guests[0].health,
            if heal { 5.0 } else { 0.0 }
        );
        let entity = game.server.lan.as_ref().unwrap().hub.guests[0].entity_id as u32;
        for tick in 1..=20 {
            // The ordinary server loop asks each tick; cancellation must not redispatch.
            game.guest_die(0, 1);
            if !heal {
                game.tick_guests();
            }
            if heal || tick < 20 {
                let host: &dyn mod_api::Host = game;
                assert!(
                    host.entity(entity).is_some(),
                    "body remains before tickDeath removal"
                );
            }
        }
        let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
        assert_eq!(guest.health, if heal { 5.0 } else { 0.0 });
        assert_eq!(
            guest.inventory[0],
            Some(ItemStack::new("minecraft:diamond", 3))
        );
        if !heal {
            assert_eq!(guest.death_time, 20);
            assert!(
                guest.vehicle.is_none(),
                "tickDeath removed the unhealed body from its vehicle"
            );
            let host: &dyn mod_api::Host = game;
            assert!(
                host.entity(guest.entity_id as u32).is_none(),
                "tickDeath removed the body from entity lookup"
            );
        } else {
            assert!(!guest.dead);
            assert_eq!(guest.death_time, 0);
        }
        assert_eq!(seen.lock().unwrap().deaths.len(), 1);
        assert!(game.entities.dropped.is_empty());
        assert!(game.entities.orbs.is_empty());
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
fn cancelled_body_reconstruction_keeps_the_hit_and_original_twenty_tick_deadline() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::cancelled_body_reconstruction_keeps_the_hit_and_original_twenty_tick_deadline",
        || {
            observed(true, false, |game, seen| {
                player(game);
                mob(game, 44, "minecraft:sheep", Vec3::new(6.0, 80.0, 4.5));
                game.entities.mobs[0].health = 1.0;
                player_arrow(game, &bow());
                game.tick_projectiles().unwrap();
                game.tick_creature_entities().unwrap();
                while game.mob_object(44).unwrap().death_time < 19 {
                    game.tick_creature_entities().unwrap();
                }
                let original = game.mob_object(44).unwrap().accepted_hit.clone().unwrap();
                // This is the exact NBT + non-Clone runtime-token reconstruction
                // used by teleport_vehicle_across, not a copied in-memory Mob.
                let tag = game.vehicle_tree_nbt(44).unwrap();
                let state = game.capture_vehicle_tree_state(44).unwrap();
                assert!(game.mob_object(44).unwrap().accepted_hit.is_none());
                game.entities.mobs.retain(|body| body.core.id != 44);
                game.detach_entity(44);
                game.native_leaves_flush();
                let restored = game.restore_vehicle_tree_state(tag, state).unwrap().root;
                game.native_joins_flush(false, 0);
                assert_ne!(
                    restored, 44,
                    "the destination reconstructs under a fresh ID"
                );
                let body = game.mob_object(restored).unwrap();
                assert_eq!(
                    body.death_time, 19,
                    "DeathTime survives the actual NBT codec"
                );
                assert_eq!(body.last_damage, original.committed);
                assert!(Arc::ptr_eq(body.accepted_hit.as_ref().unwrap(), &original));
                assert_eq!(seen.lock().unwrap().deaths.len(), 1);
                game.tick_creature_entities().unwrap();
                assert!(
                    game.mob_object(restored).is_none(),
                    "the next tick is the original twentieth tick"
                );
                assert_eq!(
                    seen.lock().unwrap().deaths.len(),
                    1,
                    "a transfer does not retry a cancelled die"
                );
                assert!(game.entities.dropped.is_empty());
                assert!(game.entities.orbs.is_empty());
            })
        },
    );
}

#[test]
#[ignore = "daily"]
fn later_cancelled_mob_revival_is_transactional_and_a_second_kill_drops_loot() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::death_source_tests::later_cancelled_mob_revival_is_transactional_and_a_second_kill_drops_loot",
        || {
            observed(true, false, |game, seen| {
                player(game);
                mob(game, 44, "minecraft:sheep", Vec3::new(6.0, 80.0, 4.5));
                game.entities.mobs[0].health = 1.0;
                player_arrow(game, &bow());
                game.tick_projectiles().unwrap();
                game.tick_creature_entities().unwrap();
                let before = game.mob_object(44).unwrap().death_time;
                let living = {
                    let host: &mut dyn ServerHost = game;
                    host.living(host.entity(44).unwrap()).unwrap()
                };
                game.storage_scope(|game, _| {
                    assert!(living.set_health(game, 5.0));
                    assert_eq!(game.mob_object(44).unwrap().death_time, 0);
                    ((), false)
                });
                let body = game.mob_object(44).unwrap();
                assert_eq!(
                    (body.health, body.death_time, body.death_canceled),
                    (0.0, before, true)
                );
                game.tick_creature_entities().unwrap();
                assert_eq!(
                    seen.lock().unwrap().deaths.len(),
                    1,
                    "abort restored the processed attempt"
                );
                assert!(game.entities.dropped.is_empty());
                assert!(living.set_health(game, 5.0));
                let body = game.mob_object(44).unwrap();
                assert_eq!(
                    (body.health, body.death_time, body.death_canceled),
                    (5.0, 0, false)
                );
                assert!(game.run_command("kill @e[type=minecraft:sheep]"));
                assert_eq!(
                    seen.lock().unwrap().deaths.len(),
                    2,
                    "the genuine second death reaches its listener"
                );
                assert!(
                    game.entities
                        .dropped
                        .iter()
                        .any(|drop| &*drop.stack.item == "minecraft:mutton")
                );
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
                player(game);
                mob(game, 44, "minecraft:sheep", Vec3::new(6.0, 80.0, 4.5));
                game.entities.mobs[0].health = 1.0;
                player_arrow(game, &bow());
                game.tick_projectiles().unwrap();
                game.tick_creature_entities().unwrap();
                while game.mob_object(44).unwrap().death_time < 19 {
                    game.tick_creature_entities().unwrap();
                }
                let saved = game.vehicle_tree_nbt(44).unwrap();
                game.entities.mobs.retain(|body| body.core.id != 44);
                game.forget_entity(44);
                game.native_leaves_flush();
                // Ordinary disk reconstruction: deliberately no runtime transfer token.
                let restored = game.load_mob(saved, None).unwrap();
                game.native_joins_flush(false, 0);
                let body = game.mob_object(restored).unwrap();
                assert_eq!(
                    (body.health, body.death_time, body.death_canceled),
                    (0.0, 19, true)
                );
                game.tick_creature_entities().unwrap();
                assert!(
                    game.mob_object(restored).is_none(),
                    "the twentieth tick remains the original deadline"
                );
                assert_eq!(
                    seen.lock().unwrap().deaths.len(),
                    1,
                    "ordinary loading never retries the cancelled die"
                );
                assert!(game.entities.dropped.is_empty());
                assert!(game.entities.orbs.is_empty());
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
                sunrise_gameplay::game::native_player_death::tests::add_guest(game);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| {
                        guest.health = 0.0;
                        guest.loaded = true;
                        guest.load_timeout = 0;
                        guest.inventory[0] = Some(ItemStack::new("minecraft:diamond", 3));
                        guest.carried = Some(ItemStack::new("minecraft:diamond", 2));
                    });
                game.guest_die(0, 1);
                game.tick_guests();
                let id = game.server.lan.as_ref().unwrap().hub.guests[0].entity_id as u32;
                let living = {
                    let host: &mut dyn ServerHost = game;
                    host.living(host.entity(id).unwrap()).unwrap()
                };
                game.storage_scope(|game, _| {
                    assert!(living.set_health(game, 5.0));
                    let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
                    assert_eq!(
                        (guest.health, guest.death_time, guest.death_canceled),
                        (5.0, 0, false)
                    );
                    ((), false)
                });
                let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
                assert_eq!(
                    (guest.health, guest.death_time, guest.death_canceled),
                    (0.0, 1, true)
                );
                game.guest_die(0, 1);
                assert_eq!(
                    seen.lock().unwrap().deaths.len(),
                    1,
                    "abort restored the cancelled attempt"
                );
                assert!(game.entities.dropped.is_empty());
                assert!(living.set_health(game, 5.0));
                let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
                assert_eq!(
                    (guest.health, guest.death_time, guest.death_canceled),
                    (5.0, 0, false)
                );
                assert!(!guest.motion.as_ref().unwrap().health.dead);
                assert!(game.run_command("kill @a"));
                game.guest_die(0, 1);
                assert_eq!(seen.lock().unwrap().deaths.len(), 2);
                assert!(game.server.lan.as_ref().unwrap().hub.guests[0].dead);
                // Inventory drops in die; the cursor belongs to tickDeath at the
                // ordinary twentieth tick, not to the earlier cancelled attempt.
                for tick in 1..20 {
                    game.world.game_time += 1;
                    game.tick_guests();
                    let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
                    assert_eq!(guest.death_time, tick);
                    assert!(guest.body_present());
                    assert_eq!(guest.carried, Some(ItemStack::new("minecraft:diamond", 2)));
                }
                game.world.game_time += 1;
                game.tick_guests();
                let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
                assert_eq!(guest.death_time, 20);
                assert!(!guest.body_present());
                assert!(guest.carried.is_none());
                assert_eq!(
                    game.entities
                        .dropped
                        .iter()
                        .filter(|drop| &*drop.stack.item == "minecraft:diamond")
                        .map(|drop| drop.stack.count)
                        .sum::<u32>(),
                    5
                );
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
                sunrise_gameplay::game::native_player_death::tests::add_guest(game);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| {
                        guest.loaded = true;
                        guest.load_timeout = 0;
                        guest.inventory[0] = Some(ItemStack::new("minecraft:diamond", 3));
                    });
                assert!(game.run_command("kill @a"));
                game.guest_die(0, 1);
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
            })
        },
    );
}

/// A loaded guest at `position` with `health` and a diamond to drop.
pub(crate) fn standing_guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    position: [f64; 3],
    health: f32,
) -> u32 {
    sunrise_gameplay::game::native_player_death::tests::add_guest(game);
    game.server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |guest| {
            guest.loaded = true;
            guest.load_timeout = 0;
            guest.position = position;
            guest.health = health;
            guest.inventory[0] = Some(ItemStack::new("minecraft:diamond", 3));
        });
    game.server.lan.as_ref().unwrap().hub.guests[0].entity_id as u32
}

/// A skeleton (42) at x 2.5 and its arrow from x 4.5 flying east along z 4.5, through a
/// guest standing at x 6.
pub(crate) fn skeleton_shot_at_guest(game: &mut sunrise_gameplay::game::ServerGame<'_>) -> u32 {
    mob(game, 42, "minecraft:skeleton", Vec3::new(2.5, 80.0, 4.5));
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
    shot.core.velocity = Vec3::new(4.0, 0.0, 0.0);
    game.add_projectile(shot);
    game.entities.projectiles[0].core.id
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
                let id = standing_guest(game, [6.0, 80.0, 4.5], 1.0);
                skeleton_shot_at_guest(game);
                game.tick_projectiles().unwrap();
                assert!(game.server.lan.as_ref().unwrap().hub.guests[0].health <= 0.0);
                game.guest_die(0, 1);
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
                let id = standing_guest(game, [6.0, 80.0, 4.5], 20.0);
                skeleton_shot_at_guest(game);
                game.tick_projectiles().unwrap();
                let health = game.server.lan.as_ref().unwrap().hub.guests[0].health;
                assert!(
                    health > 0.0 && health < 20.0,
                    "the arrow hurt the guest: {health}"
                );
                assert_eq!(seen.lock().unwrap().deaths.len(), 0);
                assert!(game.run_command("kill @a"));
                game.guest_die(0, 1);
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
                    ["vulture:vulture", "minecraft:sheep"],
                    |_| Some(true),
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
                    kind.type_key = mod_api::__private::resolved_entity_type_key(id);
                    let mut mob = Mob::new(
                        201 + index as u32,
                        Arc::new(kind),
                        Vec3::new(4.5, 80.0, 4.5),
                        0.0,
                    );
                    mob.persistent = true;
                    mob.no_ai = true;
                    game.entities.mobs.push(mob);
                }
                assert!(game.run_command("kill @e"));
                assert_eq!(
                    seen.lock().unwrap().kinds,
                    [
                        ("vulture:vulture".to_owned(), "vulture:vulture".to_owned()),
                        ("minecraft:sheep".to_owned(), "minecraft:sheep".to_owned()),
                        ("minecraft:sheep".to_owned(), "minecraft:sheep".to_owned()),
                    ]
                );
            })
        },
    );
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
