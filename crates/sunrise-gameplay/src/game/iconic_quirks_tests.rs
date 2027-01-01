//! Iconic vanilla 26.3 quirks pinned on the server: blue-ice boats, boat landings, attribute swapping, mace swaps, the looting swap, held Thorns, rocket boosts, hopper minecarts, hopper cooldowns, wither roses and projectile weapons.
use super::{
    ServerGame,
    native_entity_refs::tests::{
        bind_local_player, prepare_entity_ticking_neighborhood, with_game, with_game_at,
        with_resident_game,
    },
    server_side::ServerTurn,
};
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use mod_api::EntityId;
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_gameplay_common::game::{
    chat_common::ChatCommonGameExt1 as _,
    fireworks::FireworksGameExt1 as _,
    mace_common::{can_smash, smash_damage},
    server_side::native_item_places::tests::guest,
};
use sunrise_items::{enchant::EffectContext, equipment::SLOT_NAMES, items::ItemStack};
use sunrise_level::{chunk::Chunk, containers::BlockEntity};
use sunrise_protocol::packets::play::{self, Serverbound as S};
use sunrise_sim::{
    mobs::{Damage, DamageKind, Mob, MobType, Species, Who, mob_read},
    motion::PlayerMotion,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    },
};

/// A server level with chunk (0, 0) forceloaded and entity-ticking around it, and no player.
fn with_level(test: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn)) {
    let root = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::SERVER_INPUTS,
        sunrise_core::prepared_test_support::WORLDGEN_INPUTS,
    ]);
    with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.with_turn(|game, lp| {
            prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
            game.build_registries();
            run(game, lp, "forceload add 0 0");
            game.sync_tick_chunks(lp);
            assert!(game.entity_ticking_area(lp)(8, 8));
            game.server.next_entity = 1000;
            test(game, lp);
        });
    });
}

/// Run `command` as the console, which must succeed.
fn run(game: &mut ServerGame<'_>, lp: &mut ServerTurn, command: &str) {
    assert!(
        game.as_console(lp, |g, lp| g.run_command(lp, command)),
        "{command}"
    );
}

/// Summon `kind` at `at` with `nbt`.
fn summon(game: &mut ServerGame<'_>, lp: &mut ServerTurn, kind: &str, at: [f64; 3], nbt: &str) {
    game.summon_with_nbt(lp, kind, at, nbt)
        .unwrap()
        .unwrap_or_else(|| panic!("summon {kind}"));
}

/// Whether the entity `key` is in the level and not removed.
fn live(lp: &ServerTurn, key: EntityKey) -> bool {
    lp.common
        .lv
        .store
        .base(key)
        .is_some_and(|base| !base.is_removed())
}

/// The store's base of the live entity `key`.
fn base_of(lp: &ServerTurn, key: EntityKey) -> &EntityBase {
    lp.common.lv.store.base(key).unwrap()
}

/// The live boats, in the order they were added.
fn boat_keys(lp: &ServerTurn) -> Vec<EntityKey> {
    let keys = lp.common.lv.bodies.boats.iter().map(|(key, _)| key);
    keys.filter(|&key| live(lp, key)).collect()
}

/// The live minecarts, in the order they were added.
fn cart_keys(lp: &ServerTurn) -> Vec<EntityKey> {
    let keys = lp.common.lv.bodies.carts.iter().map(|(key, _)| key);
    keys.filter(|&key| live(lp, key)).collect()
}

/// The live mobs, in the order they were added.
fn mob_keys(lp: &ServerTurn) -> Vec<EntityKey> {
    let keys = lp.common.lv.bodies.mobs.iter().map(|(key, _)| key);
    keys.filter(|&key| live(lp, key)).collect()
}

/// The live projectiles, in the order they were added.
fn projectile_keys(lp: &ServerTurn) -> Vec<EntityKey> {
    let keys = lp.common.lv.bodies.projectiles.iter().map(|(key, _)| key);
    keys.filter(|&key| live(lp, key)).collect()
}

/// The one key of `after` that `before` lacks.
fn added(before: &[EntityKey], after: Vec<EntityKey>) -> EntityKey {
    let mut fresh = after.into_iter().filter(|key| !before.contains(key));
    let key = fresh.next().expect("one new entity");
    assert!(fresh.next().is_none(), "exactly one new entity");
    key
}

/// Summon an oak boat at `at` with `nbt`; its store key.
fn new_boat(game: &mut ServerGame<'_>, lp: &mut ServerTurn, at: [f64; 3], nbt: &str) -> EntityKey {
    let before = boat_keys(lp);
    summon(game, lp, "minecraft:oak_boat", at, nbt);
    added(&before, boat_keys(lp))
}

/// How many `item` items lie in the level as item entities.
fn dropped(lp: &ServerTurn, item: &str) -> u32 {
    let items = lp.common.lv.bodies.items.iter();
    items
        .filter(|&(key, entity)| live(lp, key) && &*entity.stack.item == item)
        .map(|(_, entity)| entity.stack.count)
        .sum()
}

/// The container block entity at `pos`, slot by slot, as (item, count).
fn slots(lp: &ServerTurn, pos: (i32, i32, i32)) -> Vec<Option<(String, u32)>> {
    match lp.common.lv.world.block_entities.get(&pos) {
        Some(BlockEntity::Chest(items)) => items
            .iter()
            .map(|slot| slot.as_ref().map(|s| (s.item.to_string(), s.count)))
            .collect(),
        _ => panic!("no container at {pos:?}"),
    }
}

/// How many items the container at `pos` holds.
fn held_count(lp: &ServerTurn, pos: (i32, i32, i32)) -> u32 {
    slots(lp, pos).into_iter().flatten().map(|(_, n)| n).sum()
}

/// Put `count` of `item` in slot `slot` of the container at `pos`.
fn put(lp: &mut ServerTurn, pos: (i32, i32, i32), slot: usize, item: &str, count: u32) {
    match lp.common.lv.world.block_entities.get_mut(&pos) {
        Some(BlockEntity::Chest(items)) => items[slot] = Some(ItemStack::new(item, count)),
        _ => panic!("no container at {pos:?}"),
    }
}

/// The transfer cooldown of the hopper at `pos`.
fn cooldown(lp: &ServerTurn, pos: (i32, i32, i32)) -> i32 {
    lp.lv.hoppers.get(&pos).expect("a hopper state").cooldown
}

/// The name of the block at `pos`.
fn block_name(game: &ServerGame<'_>, lp: &ServerTurn, pos: [i32; 3]) -> String {
    let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
    game.res.facts().get(state).name.to_string()
}

#[test]
#[ignore = "daily"]
fn blue_ice_keeps_a_boat_gliding_far_past_ice_and_stone() {
    with_level(|game, lp| {
        let floors = [
            ("minecraft:blue_ice", 2, 0.989_f32),
            ("minecraft:ice", 7, 0.98_f32),
            ("minecraft:stone", 12, 0.6_f32),
        ];
        let mut boats = Vec::new();
        for (floor, z, _) in floors {
            run(
                game,
                lp,
                &format!("fill 0 63 {} 15 63 {} {floor}", z - 1, z + 1),
            );
            let at = [1.5, 64.0, f64::from(z) + 0.5];
            boats.push(new_boat(game, lp, at, "{Motion:[0.5d,0.0d,0.0d]}"));
        }
        for &key in &boats {
            game.tick_boat_body(lp, key).unwrap();
        }
        let mut factors = Vec::new();
        for (&key, (floor, _, friction)) in boats.iter().zip(floors) {
            let factor = base_of(lp, key).velocity.x / 0.5;
            // AbstractBoat.getGroundFriction sums the 9 floor blocks under the hull in float, then divides.
            let averaged = (0..9).fold(0.0_f32, |sum, _| sum + friction) / 9.0;
            assert!(
                (factor - f64::from(averaged)).abs() < 1e-9,
                "{floor}: an uncontrolled boat keeps {factor} of its speed a tick"
            );
            factors.push(factor);
        }
        let top = |factor: f64| 0.04 / (1.0 - factor);
        assert!(
            top(factors[0]) > 3.6,
            "paddling's 0.04 a tick tops out past 3.6 b/t on blue ice"
        );
        assert!((top(factors[1]) - 2.0).abs() < 0.01);
        assert!((top(factors[2]) - 0.1).abs() < 0.001);
        for _ in 0..19 {
            for &key in &boats {
                game.tick_boat_body(lp, key).unwrap();
            }
        }
        let speed = |lp: &ServerTurn, n: usize| base_of(lp, boats[n]).velocity.x;
        let travel = |lp: &ServerTurn, n: usize| base_of(lp, boats[n]).position().x - 1.5;
        assert!(speed(lp, 0) > 0.39, "blue ice: {}", speed(lp, 0));
        assert!(
            speed(lp, 1) < 0.34 && speed(lp, 1) > 0.32,
            "ice: {}",
            speed(lp, 1)
        );
        assert!(speed(lp, 2) < 1e-3, "stone: {}", speed(lp, 2));
        assert!(travel(lp, 0) > travel(lp, 1) && travel(lp, 1) > 10.0 * travel(lp, 2));
    });
}

#[test]
#[ignore = "daily"]
fn a_falling_boat_lands_whole_with_its_rider_unhurt() {
    with_level(|game, lp| {
        run(game, lp, "fill 0 63 0 15 63 15 minecraft:stone");
        let nbt = r#"{Passengers:[{id:"minecraft:pig",NoAI:1b}]}"#;
        let boat = new_boat(game, lp, [8.5, 74.0, 8.5], nbt);
        let pig = *mob_keys(lp).first().expect("the pig rider");
        let mut peak = 0.0_f64;
        for _ in 0..80 {
            game.tick_entities_walk(lp, true).unwrap();
            let body = lp.common.lv.bodies.boats.get(boat).expect("the boat");
            peak = peak.max(body.fall_distance);
            if body.ground.on_ground {
                break;
            }
        }
        assert!(peak > 3.0, "the boat fell {peak} blocks");
        assert!(
            live(lp, boat),
            "AbstractBoat.checkFallDamage no longer breaks the boat"
        );
        let body = lp.common.lv.bodies.boats.get(boat).unwrap();
        assert!(body.ground.on_ground);
        assert_eq!(body.fall_distance, 0.0, "landing resets the fall");
        assert_eq!(body.damage, 0.0, "the landing does not hurt the boat");
        assert!(base_of(lp, boat).position().y < 64.1);
        let rider = mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, pig).unwrap();
        assert_eq!(
            rider.synced.health(),
            10.0,
            "the rider takes no fall damage"
        );
    });
}

/// A dedicated server open to LAN with guest 1 placed at (8.5, 64, 8.5), its hotbar holding `first` then `second`, `first` selected and ticked once.
fn with_armed_guest(
    first: ItemStack,
    second: ItemStack,
    test: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn),
) {
    with_game(|game| {
        game.with_turn(|game, lp| {
            crate::game::server_side::native_item_places::tests::open_to_lan(game, lp);
            let chunk = Arc::new(Chunk::empty(0, 0));
            lp.common.lv.world.chunks.insert((0, 0), chunk);
            let mut g = guest(1);
            g.loaded = true;
            g.player = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: g.conn,
                    uuid: g.uuid,
                    entity_id: g.entity_id,
                    fake: g.is_fake(),
                    name: g.name.as_str().into(),
                },
            )
            .unwrap();
            {
                let record = game.server.players.get_mut(g.player).unwrap();
                record.body_parts().seed([8.5, 64.0, 8.5]);
                record.common.inventory[0] = Some(first);
                record.common.inventory[1] = Some(second);
                record.common.selected = 0;
            }
            let server = &mut game.server;
            let hub = &mut server.lan.as_mut().unwrap().hub;
            hub.guests.extend([g], &mut server.players);
            game.tick_guests(lp);
            test(game, lp);
        });
    });
}

/// The guest's attack damage and main-hand attack speed as an attack would read them now.
fn guest_attack(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> (f32, f64) {
    game.as_player(lp, 1, |g, lp| {
        let damage = g.attack_damage(lp);
        (damage, g.server_main_hand_attack_speed(lp))
    })
    .unwrap()
}

#[test]
#[ignore = "daily"]
fn a_hotbar_swap_attacks_with_the_old_items_damage_and_speed_until_the_tick() {
    let sword = ItemStack::new("minecraft:diamond_sword", 1);
    let mace = ItemStack::new("minecraft:mace", 1);
    with_armed_guest(sword, mace, |game, lp| {
        let (damage, speed) = guest_attack(game, lp);
        assert_eq!(damage, 7.0, "the player's 1 and the sword's 6");
        assert!(
            (speed - 1.6).abs() < 1e-6,
            "4 and the sword's -2.4: {speed}"
        );
        game.lan_guest_packet(lp, 1, S::SetCarriedItem(play::SetCarriedItem { slot: 1 }));
        let held = game.as_player(lp, 1, |_, lp| {
            let selected = lp.common.pl.selected;
            lp.common.pl.inventory[selected]
                .as_ref()
                .map(|s| s.item.to_string())
        });
        assert_eq!(held.flatten().as_deref(), Some("minecraft:mace"));
        let (damage, speed) = guest_attack(game, lp);
        assert_eq!(
            damage, 7.0,
            "detectEquipmentUpdates has not run: the sword's damage"
        );
        assert!((speed - 1.6).abs() < 1e-6, "and the sword's speed: {speed}");
        game.tick_guests(lp);
        let (damage, speed) = guest_attack(game, lp);
        assert_eq!(damage, 6.0, "the mace's 5 after the tick");
        assert!(
            (speed - 0.6).abs() < 1e-6,
            "the mace's -3.4 after the tick: {speed}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_sword_to_mace_swap_smashes_with_the_swords_damage_and_the_maces_enchantments() {
    let sword = ItemStack::new("minecraft:diamond_sword", 1);
    let mut mace = ItemStack::new("minecraft:mace", 1);
    mace.enchant("minecraft:density", 5);
    mace.enchant("minecraft:breach", 4);
    with_armed_guest(sword, mace, |game, lp| {
        game.lan_guest_packet(lp, 1, S::SetCarriedItem(play::SetCarriedItem { slot: 1 }));
        let (damage, smash, armor) = game
            .as_player(lp, 1, |g, lp| {
                let body = lp.common.pl.player.as_mut().expect("the guest's body");
                body.fall_distance = 5.0;
                body.fall_flying = false;
                let damage = g.attack_damage(lp);
                let smash = g.smash_damage_bonus(lp, "minecraft:zombie", None);
                let selected = lp.common.pl.selected;
                let held = lp.common.pl.inventory[selected].clone().expect("the mace");
                let armor = g.evaluate_weapon_value(
                    lp,
                    &held,
                    "minecraft:armor_effectiveness",
                    None,
                    EffectContext::default(),
                    1.0,
                );
                (damage, smash, armor)
            })
            .unwrap();
        assert_eq!(
            damage, 7.0,
            "the sword's attack damage stays for the swap's attack"
        );
        assert_eq!(
            smash, 28.5,
            "5 blocks: 12 + 2 * 2, and Density V's 2.5 per block"
        );
        assert!(
            (armor - 0.4).abs() < 1e-5,
            "Breach IV leaves 40% of armor: {armor}"
        );
        let grounded = game
            .as_player(lp, 1, |g, lp| {
                lp.common.pl.player.as_mut().unwrap().fall_distance = 1.0;
                g.smash_damage_bonus(lp, "minecraft:zombie", None)
            })
            .unwrap();
        assert_eq!(
            grounded, 0.0,
            "no smash below MaceItem.SMASH_ATTACK_FALL_THRESHOLD"
        );
        game.tick_guests(lp);
        assert_eq!(
            guest_attack(game, lp).0,
            6.0,
            "the tick takes the mace's damage"
        );
    });
}

#[test]
fn mace_smash_damage_follows_the_fall_tiers() {
    assert!(
        !can_smash(1.5, false),
        "the threshold itself does not smash"
    );
    assert!(can_smash(1.6, false));
    assert!(!can_smash(10.0, true), "gliding never smashes");
    assert_eq!(smash_damage(2.0, 0.0), 8.0);
    assert_eq!(smash_damage(3.0, 0.0), 12.0);
    assert_eq!(smash_damage(5.0, 0.0), 16.0);
    assert_eq!(smash_damage(8.0, 0.0), 22.0);
    assert_eq!(smash_damage(10.0, 0.0), 24.0);
    assert_eq!(smash_damage(5.0, 2.5), 28.5);
}

/// The server loot tables of the fixture's vanilla data.
fn load_loot(game: &ServerGame<'_>) -> sunrise_world::loot::LootData {
    let tags = crate::game::server_side::world_entry_server::bind_tag_generation(
        game.res.items(),
        &game.health_resources.damage,
        &game.res.behaviours().table,
    )
    .unwrap();
    sunrise_world::loot::LootData::load(
        &game.options.resources,
        &Default::default(),
        game.res.item_defaults(),
        |_| {},
        &crate::game::loot_facts::generation_sources(&tags, game.res.items()),
    )
    .unwrap()
}

/// A zombie `id` the player shot dead with an arrow; how much rotten flesh its death dropped.
fn shot_zombie_flesh(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    ty: &Arc<MobType>,
    id: u32,
) -> u32 {
    let mut victim = Mob::new(ty.clone(), 0.0);
    victim.ai.last_hurt_by_player = 100;
    let mut damage = Damage::of(DamageKind::Arrow);
    damage.attacker = Some(Who::Player);
    victim.last_damage = Some((damage, 0));
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        ty.type_key,
        [0, 0, 0, id as i32],
        Vec3::ZERO,
        DEFAULT_MAX_AIR,
    );
    let key = game.admit_new_mob(lp, base, ColdBase::new(), victim);
    game.remember_mob_player_credit(lp, id);
    let body = lp.common.lv.bodies.mobs.get(key).unwrap().clone();
    let base = lp.common.lv.store.base(key).copied().unwrap();
    let synced = lend_mob_synced(&lp.common.lv.store, key).unwrap();
    let before = dropped(lp, "minecraft:rotten_flesh");
    game.mob_die(lp, &body, &base, synced.read());
    dropped(lp, "minecraft:rotten_flesh") - before
}

#[test]
#[ignore = "daily"]
fn a_looting_sword_swapped_into_the_main_hand_after_the_shot_raises_the_drops() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let loot = load_loot(game);
            game.server.server_loot.0.set(Some(Arc::new(loot)));
            let ty = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut looting = ItemStack::new("minecraft:diamond_sword", 1);
            looting.enchant("minecraft:looting", 3);
            let body = Box::new(PlayerMotion::new(game.motion, Vec3::ZERO));
            game.with_console_body(lp, body, |game, lp| {
                bind_local_player(game, lp, 11, 123);
                game.server.next_entity = 1000;
                let selected = lp.common.pl.selected;
                lp.common.pl.inventory[selected] = Some(looting.clone());
                lp.common.pl.offhand = None;
                let main: Vec<u32> = (200..240)
                    .map(|id| shot_zombie_flesh(game, lp, &ty, id))
                    .collect();
                lp.common.pl.inventory[selected] = None;
                lp.common.pl.offhand = Some(looting.clone());
                let off: Vec<u32> = (300..340)
                    .map(|id| shot_zombie_flesh(game, lp, &ty, id))
                    .collect();
                assert!(
                    main.iter().all(|&n| n <= 5),
                    "0-2 and Looting III's 0-3: {main:?}"
                );
                assert!(
                    main.iter().any(|&n| n > 2),
                    "the main hand's Looting at death raises the arrow kill's drops: {main:?}"
                );
                assert!(
                    off.iter().all(|&n| n <= 2),
                    "Looting acts in the main hand only: {off:?}"
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn thorns_acts_from_any_slot_while_fire_aspect_knockback_and_looting_need_the_main_hand() {
    with_game(|game| {
        let enchantments = &game.res.stations().enchantments;
        let slots_of = |id: &str| -> Vec<&'static str> {
            let enchantment = enchantments.get(id).unwrap_or_else(|| panic!("{id}"));
            let names = SLOT_NAMES.into_iter();
            names
                .filter(|slot| enchantment.matches_slot(slot))
                .collect()
        };
        assert_eq!(
            slots_of("minecraft:thorns"),
            SLOT_NAMES,
            "held Thorns still answers a hit"
        );
        for id in [
            "minecraft:fire_aspect",
            "minecraft:knockback",
            "minecraft:looting",
        ] {
            assert_eq!(slots_of(id), ["mainhand"], "{id}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn an_attached_rocket_drives_a_gliding_player_along_the_look() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let body = Box::new(PlayerMotion::new(game.motion, Vec3::new(0.5, 80.0, 0.5)));
            game.with_console_body(lp, body, |game, lp| {
                lp.common.pl.yaw = 0.0;
                lp.common.pl.pitch = 0.0;
                let still = Vec3::new(0.0, -0.5, 0.2);
                let player = lp.common.pl.player.as_mut().unwrap();
                player.fall_flying = false;
                player.velocity = still;
                let (mut pos, mut vel) = (Vec3::ZERO, Vec3::ZERO);
                game.follow_own_player(lp, &mut pos, &mut vel);
                let walking = lp.common.pl.player.as_ref().unwrap().velocity;
                assert_eq!((walking.x, walking.y, walking.z), (0.0, -0.5, 0.2));
                assert_eq!(
                    (vel.x, vel.y, vel.z),
                    (0.0, -0.5, 0.2),
                    "the rocket rides along"
                );
                let player = lp.common.pl.player.as_mut().unwrap();
                player.fall_flying = true;
                player.velocity = Vec3::ZERO;
                let mut speeds = Vec::new();
                for _ in 0..40 {
                    game.follow_own_player(lp, &mut pos, &mut vel);
                    let v = lp.common.pl.player.as_ref().unwrap().velocity;
                    assert!(v.x.abs() < 1e-9 && v.y.abs() < 1e-9, "{} {}", v.x, v.y);
                    speeds.push(v.z);
                }
                assert!(
                    (speeds[0] - 0.85).abs() < 1e-9,
                    "0.1 + (1.5 - 0) / 2: {}",
                    speeds[0]
                );
                assert!((speeds[1] - 1.275).abs() < 1e-9, "{}", speeds[1]);
                assert!(
                    (speeds[39] - 1.7).abs() < 1e-6,
                    "tops out at 1.7: {}",
                    speeds[39]
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_hopper_minecart_pulls_through_the_full_block_that_stops_a_hopper() {
    with_level(|game, lp| {
        run(game, lp, "fill 0 63 8 15 63 12 minecraft:stone");
        let (blocked, open) = ((2, 64, 10), (6, 64, 10));
        run(game, lp, "setblock 2 64 10 minecraft:hopper");
        run(game, lp, "setblock 2 65 10 minecraft:stone");
        run(game, lp, "setblock 6 64 10 minecraft:hopper");
        run(game, lp, "setblock 10 65 10 minecraft:stone");
        let before = cart_keys(lp);
        summon(
            game,
            lp,
            "minecraft:hopper_minecart",
            [10.5, 64.0, 10.5],
            "{NoGravity:1b}",
        );
        let cart = added(&before, cart_keys(lp));
        let item = r#"{Item:{id:"minecraft:diamond",count:1},NoGravity:1b,PickupDelay:32767}"#;
        for x in [2.5, 6.5, 10.5] {
            summon(game, lp, "minecraft:item", [x, 65.5, 10.5], item);
        }
        assert_eq!(dropped(lp, "minecraft:diamond"), 3);
        game.level_data.game_time = 300;
        game.tick_hopper(lp, blocked);
        game.tick_hopper(lp, open);
        game.tick_cart_body(lp, cart).unwrap();
        assert_eq!(
            held_count(lp, blocked),
            0,
            "a full block over a hopper stops its pull"
        );
        assert_eq!(
            held_count(lp, open),
            1,
            "the same item pulled with air above"
        );
        let carried: u32 = lp
            .common
            .lv
            .bodies
            .carts
            .get(cart)
            .unwrap()
            .items
            .iter()
            .flatten()
            .map(|s| s.count)
            .sum();
        assert_eq!(
            carried, 1,
            "MinecartHopper is not grid aligned: the block does not stop it"
        );
        assert_eq!(dropped(lp, "minecraft:diamond"), 1);
    });
}

#[test]
#[ignore = "daily"]
fn a_hopper_chain_pushes_before_it_pulls_and_waits_eight_ticks_in_either_order() {
    with_level(|game, lp| {
        let (feeder, late, late_chest) = ((2, 64, 2), (3, 64, 2), (3, 63, 2));
        let (early_feeder, early, early_chest) = ((2, 64, 6), (3, 64, 6), (3, 63, 6));
        for (from, to, chest) in [
            (feeder, late, late_chest),
            (early_feeder, early, early_chest),
        ] {
            run(
                game,
                lp,
                &format!(
                    "setblock {} {} {} minecraft:hopper[facing=east]",
                    from.0, from.1, from.2
                ),
            );
            run(
                game,
                lp,
                &format!("setblock {} {} {} minecraft:hopper", to.0, to.1, to.2),
            );
            run(
                game,
                lp,
                &format!(
                    "setblock {} {} {} minecraft:chest",
                    chest.0, chest.1, chest.2
                ),
            );
            put(lp, from, 0, "minecraft:diamond", 2);
        }
        game.level_data.game_time = 100;
        game.tick_hopper(lp, feeder);
        assert_eq!(
            cooldown(lp, late),
            8,
            "a receiver that has not ticked yet waits 8"
        );
        game.tick_hopper(lp, late);
        game.tick_hopper(lp, early);
        game.tick_hopper(lp, early_feeder);
        assert_eq!(
            cooldown(lp, early),
            7,
            "a receiver that already ticked waits 7"
        );
        assert_eq!(cooldown(lp, late), 7, "both count down from here alike");
        let mut arrivals = [None, None];
        for time in 101..=110_i64 {
            game.level_data.game_time = time;
            game.tick_hopper(lp, feeder);
            game.tick_hopper(lp, late);
            game.tick_hopper(lp, early);
            game.tick_hopper(lp, early_feeder);
            for (arrival, chest) in arrivals.iter_mut().zip([late_chest, early_chest]) {
                if arrival.is_none() && held_count(lp, chest) > 0 {
                    *arrival = Some(time);
                }
            }
        }
        assert_eq!(
            arrivals,
            [Some(107), Some(107)],
            "tick order does not change the delay"
        );
        let (middle, below, above) = ((8, 64, 2), (8, 63, 2), (8, 65, 2));
        run(game, lp, "setblock 8 63 2 minecraft:chest");
        run(game, lp, "setblock 8 64 2 minecraft:hopper");
        run(game, lp, "setblock 8 65 2 minecraft:chest");
        put(lp, middle, 4, "minecraft:diamond", 1);
        put(lp, above, 0, "minecraft:emerald", 1);
        game.level_data.game_time = 200;
        game.tick_hopper(lp, middle);
        let pushed: Vec<_> = slots(lp, below).into_iter().flatten().collect();
        assert_eq!(
            pushed,
            [("minecraft:diamond".to_owned(), 1)],
            "ejectItems before suckInItems"
        );
        let kept = slots(lp, middle);
        assert_eq!(kept[0], Some(("minecraft:emerald".to_owned(), 1)));
        assert_eq!(kept.iter().flatten().count(), 1);
        assert_eq!(held_count(lp, above), 0);
    });
}

#[test]
#[ignore = "daily"]
fn a_withers_kill_plants_a_wither_rose_or_drops_one() {
    with_level(|game, lp| {
        run(game, lp, "setblock 2 63 2 minecraft:grass_block");
        run(game, lp, "setblock 6 63 2 minecraft:stone");
        run(game, lp, "setblock 10 63 2 minecraft:grass_block");
        run(game, lp, "setblock 14 63 2 minecraft:grass_block");
        summon(game, lp, "minecraft:wither", [8.5, 70.0, 12.5], "{NoAI:1b}");
        let wither = mob_keys(lp)
            .into_iter()
            .find(|&key| {
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .is_some_and(|m| m.species() == Species::Wither)
            })
            .expect("the wither");
        let wither = base_of(lp, wither).id.get();
        let ty = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let victim = |player_credit: i32| {
            let mut m = Mob::new(ty.clone(), 0.0);
            m.ai.last_hurt_by = Some(Who::Mob(wither));
            m.ai.last_hurt_by_time = 0;
            m.ai.last_hurt_by_player = player_credit;
            m
        };
        game.create_wither_rose(lp, &victim(0), 10, [2.5, 64.0, 2.5]);
        assert_eq!(block_name(game, lp, [2, 64, 2]), "minecraft:wither_rose");
        assert_eq!(dropped(lp, "minecraft:wither_rose"), 0);
        game.create_wither_rose(lp, &victim(0), 10, [6.5, 64.0, 2.5]);
        assert_eq!(
            block_name(game, lp, [6, 64, 2]),
            "minecraft:air",
            "stone cannot hold a rose"
        );
        assert_eq!(
            dropped(lp, "minecraft:wither_rose"),
            1,
            "so it drops as an item"
        );
        game.create_wither_rose(lp, &victim(100), 10, [14.5, 64.0, 2.5]);
        assert_eq!(
            block_name(game, lp, [14, 64, 2]),
            "minecraft:air",
            "a player's kill credit wins"
        );
        assert_eq!(dropped(lp, "minecraft:wither_rose"), 1);
        run(game, lp, "gamerule mob_griefing false");
        game.create_wither_rose(lp, &victim(0), 10, [10.5, 64.0, 2.5]);
        assert_eq!(
            block_name(game, lp, [10, 64, 2]),
            "minecraft:air",
            "mobGriefing off places nothing"
        );
        assert_eq!(
            dropped(lp, "minecraft:wither_rose"),
            2,
            "and drops the rose instead"
        );
    });
}

/// The arrow `key`'s base damage against the zombie `victim`, shot by the player from `fired` while the player now holds `held`.
fn arrow_base_damage(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    key: EntityKey,
    victim: u32,
    fired: Option<&ItemStack>,
    held: Option<&ItemStack>,
) -> f64 {
    let shot = base_of(lp, key).id.get();
    let mut p = lp.common.lv.bodies.projectiles.get(key).unwrap().clone();
    p.owner = Some(Who::Player);
    p.arrow
        .as_mut()
        .expect("an arrow's state")
        .fired_from_weapon = fired.cloned();
    let selected = lp.common.pl.selected;
    lp.common.pl.inventory[selected] = held.cloned();
    game.shot_damage_base(lp, shot, &p, Some("minecraft:zombie"), Who::Mob(victim))
}

#[test]
#[ignore = "daily"]
fn an_arrow_hits_with_the_bow_it_left_not_the_item_swapped_in_after() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            let body = Box::new(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
            game.with_console_body(lp, body, |game, lp| {
                bind_local_player(game, lp, 11, 123);
                game.server.next_entity = 1000;
                let victim = crate::game::server_side::native_item_places::tests::zombie(game, lp);
                let before = projectile_keys(lp);
                run(game, lp, "summon minecraft:arrow 4.5 70 4.5 {NoGravity:1b}");
                let arrow = added(&before, projectile_keys(lp));
                let bow = ItemStack::new("minecraft:bow", 1);
                let mut power = bow.clone();
                power.enchant("minecraft:power", 5);
                let swapped = ItemStack::new("minecraft:diamond_sword", 1);
                let fired_power =
                    arrow_base_damage(game, lp, arrow, victim, Some(&power), Some(&swapped));
                assert_eq!(fired_power, 5.0, "Power V's 3 on the 2");
                let held_power =
                    arrow_base_damage(game, lp, arrow, victim, Some(&bow), Some(&power));
                assert_eq!(held_power, 2.0, "a Power bow swapped in later adds nothing");
                let unfired = arrow_base_damage(game, lp, arrow, victim, None, Some(&power));
                assert_eq!(
                    unfired, 2.0,
                    "nor does one held for an arrow fired from nothing"
                );
            });
        });
    });
}
