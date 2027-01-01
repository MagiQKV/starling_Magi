#![cfg(test)]
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_sim::entities::ArmorStand;
use sunrise_sim::store::key::EntityKey;

fn stand_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> EntityKey {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id).unwrap())
        .unwrap()
        .entity_key()
        .unwrap()
}

fn stand(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &ArmorStand {
    lp.common
        .lv
        .bodies
        .armor_stands
        .get(stand_key(lp, id))
        .unwrap()
}

fn stand_pos(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Vec3 {
    lp.common
        .lv
        .store
        .base(stand_key(lp, id))
        .unwrap()
        .position()
}

fn stand_id_by_uuid(lp: &sunrise_gameplay::game::server_side::ServerTurn, n: i32) -> u32 {
    let key = lp
        .common
        .lv
        .store
        .by_uuid(sunrise_sim::store::base::uuid_to_u128([42321, 0, 0, n]))
        .and_then(sunrise_sim::store::occupant::ServerOccupant::entity_key)
        .unwrap();
    lp.common.lv.store.base(key).unwrap().id.get()
}

#[cfg(test)]
pub(crate) mod pumpkin_equippable_use_tests {
    use super::*;
    use std::sync::{atomic::AtomicI32, mpsc};
    use sunrise_core::position::ChunkPos;
    use sunrise_protocol::packets::{
        configuration::ClientInformation,
        play::{Serverbound, UseItem},
    };
    use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};

    #[test]
    #[ignore = "daily"]
    fn h207_connected_use_item_adopts_actual_pumpkin_equippable_and_preserves_controls() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            lp.common.lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command(lp, "fill 0 199 0 15 199 15 stone"));
            assert!(lp.common.lv.world.loaded(8, 8));
            game.lan_host(
                lp, sunrise_gameplay::game::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                NetConfig {
                    announce: false,
                    ..NetConfig::loopback(0, "pumpkin-use-test".into(), 2)
                },
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: true,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    allow_flight: false,
                    seed: 0,
                    max_players: 2,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            let (tx, _rx) = mpsc::channel();
            let guest_key = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: 2,
                    uuid: 207,
                    entity_id: 2,
                    fake: false,
                    name: "PumpkinGuest".into(),
                },
            ).unwrap();
            let mut guest = Guest::new(
                guest_key,
                Joined {
                    conn: 2,
                    uuid: 207,
                    name: "PumpkinGuest".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                2,
                [8.5, 200.0, 8.5],
                2,
            );
            guest.dimension = "minecraft:overworld".into();
            guest.placed = true;
            game.server.players.get_mut(guest_key).unwrap().body_parts().seed([8.5, 200.0, 8.5]);
            guest.loaded = true;
            game.server.players.get_mut(guest_key).unwrap().server.permission = 2;
            game.server.lan.as_mut().unwrap().hub.guests.push(guest, &mut game.server.players);
            let clock = game.level_data.game_time;
            let eq = "minecraft:equippable={slot:\"head\"}";
            let marker = "minecraft:custom_data={h207:207}";
            let helmet = "minecraft:diamond_helmet[minecraft:custom_data={old:1}]";
            let mut failures = Vec::new();
            for (i, (label, mode, component, count, old, changed)) in [
            ("empty", "survival", Some(eq), 3, None, true),
            ("swap", "survival", Some(eq), 1, Some(helmet), true),
            ("creative", "creative", Some(eq), 3, None, true),
            ("prototype", "survival", None, 3, None, false),
            ("false", "survival", Some("minecraft:equippable={slot:\"head\",swappable:0b}"), 3, None, false),
            ("binding", "survival", Some(eq), 3, Some("minecraft:diamond_helmet[minecraft:enchantments={\"minecraft:binding_curse\":1},minecraft:custom_data={old:1}]"), false),
            ("same", "survival", Some(eq), 3, Some("minecraft:carved_pumpkin[minecraft:equippable={slot:\"head\"},minecraft:custom_data={h207:207}]"), false),
        ].into_iter().enumerate() {
            let held = format!("minecraft:carved_pumpkin[{}{}{}]", component.unwrap_or(""), if component.is_some() { "," } else { "" }, marker);
            let before = game.as_player(lp, 2, |g, lp| {
                assert_eq!(g.ui.registries.permission, 2);
                assert!(g.run_command(lp, "clear @s") || lp.common.pl.inventory.iter().all(Option::is_none));
                g.run_command(lp, "item replace entity @s armor.head with air");
                g.run_command(lp, &format!("gamemode {mode}"));
                assert!(g.run_command(lp, &format!("item replace entity @s weapon.mainhand with {held} {count}")));
                if let Some(old) = old { assert!(g.run_command(lp, &format!("item replace entity @s armor.head with {old}"))); }
                assert_eq!(lp.common.pl.player.as_ref().unwrap().position, Vec3::new(8.5, 200.0, 8.5));
                let hand = g.held(&lp.common).unwrap().clone();
                assert_eq!(hand.item.as_ref(), "minecraft:carved_pumpkin");
                assert_eq!(hand.count, count);
                assert!(hand.data().unwrap().other("minecraft:custom_data").is_some());
                let actual = hand.data().unwrap().other("minecraft:equippable");
                assert_eq!(actual.is_some(), component.is_some());
                if let Some(actual) = actual {
                    assert_eq!(actual.get("slot"), Some(&sunrise_core::nbt::Tag::String("head".into())));
                    assert_eq!(actual.get("swappable").and_then(sunrise_items::item_data::component_bool), if label == "false" { Some(false) } else { None });
                }
                if label == "binding" { assert_eq!(lp.common.pl.armor[0].as_ref().unwrap().enchantment_level("minecraft:binding_curse"), 1); }
                if label == "same" { assert!(lp.common.pl.armor[0].as_ref().unwrap().same_item_same_components(&hand)); }
                (lp.common.pl.inventory.clone(), lp.common.pl.armor.clone(), hand)
            }).unwrap();
            let sequence = 207 + i as i32;
            game.lan_guest_packet(lp, 2, Serverbound::UseItem(UseItem { hand: 0, yaw: 0.0, pitch: 0.0, sequence }));
            assert!(game.server.lan.as_ref().unwrap().hub.guest(2).unwrap().ack_up_to.get() >= sequence);
            game.as_player(lp, 2, |g, lp| {
                let mut expected_inventory = before.0.clone();
                let mut expected_armor = before.1.clone();
                if changed {
                    let mut worn = before.2.clone();
                    worn.count = 1;
                    expected_armor[0] = Some(worn);
                    if label == "swap" { expected_inventory[0] = before.1[0].clone(); }
                    else if label == "empty" { expected_inventory[0].as_mut().unwrap().count = 2; }
                }
                if lp.common.pl.inventory != expected_inventory || lp.common.pl.armor != expected_armor {
                    failures.push((label, lp.common.pl.inventory.clone(), lp.common.pl.armor.clone()));
                }
                assert_eq!(g.level_data.game_time, clock);
            }).unwrap();
        }
            assert!(
                failures.is_empty(),
                "actual connected UseItem Equippable adoption failures: {failures:?}"
            );
        });
        });
    }
}

#[cfg(test)]
pub(crate) mod stand_lodestone_inventory_tick_tests {
    use sunrise_core::{geometry::Vec3, position::BlockPos};
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_sim::motion::PlayerMotion;

    use super::{stand, stand_id_by_uuid, stand_key, stand_pos};

    #[test]
    #[ignore = "daily"]
    fn actual_stand_equipment_compasses_tick_after_loaded_lodestone_removal() {
        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {game.build_registries();
        game.set_allow_commands(true);
        game.level.health = 20.0;
        lp.common.pl.player.set_live(PlayerMotion::new(
            game.motion,
            Vec3::new(14.5, 200.0, 14.5),
        ));
        lp.common.lv
            .block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command(lp, "forceload add 0 0"));
        assert!(game.run_command(lp, "fill 0 199 0 15 199 15 stone"));
        assert!(game.run_command(lp, "setblock 12 200 12 lodestone"));
        assert!(lp.common.lv.world.loaded(12, 12));
        let mut ids = Vec::new();
        for (n, dim, tracked, target) in [
            (1, "minecraft:overworld", true, true),
            (2, "minecraft:overworld", false, true),
            (3, "minecraft:the_nether", true, true),
            (4, "minecraft:overworld", true, false),
        ] {
            let who = format!("0000a551-0000-0000-0000-{n:012x}");
            let x = f64::from(n * 2) + 0.5;
            assert!(game.run_command(lp, &format!("summon armor_stand {x} 200.0 4.5 {{UUID:[I;42321,0,0,{n}],Health:20f,NoGravity:1b}}")));
            let id = stand_id_by_uuid(lp, n);
            let tracker = format!(
                "{}tracked:{tracked}",
                if target {
                    format!("target:{{dimension:\"{dim}\",pos:[I;12,200,12]}},")
                } else {
                    String::new()
                }
            );
            for hand in ["mainhand", "offhand"] {
                assert!(game.run_command(lp, &format!("item replace entity {who} weapon.{hand} with compass[minecraft:lodestone_tracker={{{tracker}}},minecraft:custom_data={{marker:{n}}}] 1")));
            }
            let a = stand(lp, id);
            assert_eq!(stand_pos(lp, id), Vec3::new(x, 200.0, 4.5));
            assert!(a.no_gravity);
            assert!(a.first_tick, "fresh actual stand has not ticked yet");
            assert_eq!(a.health, 20.0);
            for stack in a.equipment.iter().take(2).flatten() {
                assert_eq!(&*stack.item, "minecraft:compass");
                assert_eq!(stack.count, 1);
                assert_eq!(
                    stack
                        .data()
                        .unwrap()
                        .other("minecraft:lodestone_tracker")
                        .unwrap()
                        .get("target")
                        .is_some(),
                    target
                );
            }
            assert!(game.replace_persist_raw(lp, id, None).is_some());
            ids.push((id, n, target));
        }
        for hand in ["mainhand", "offhand"] {
            assert!(game.run_command(lp, &format!("item replace entity @s weapon.{hand} with compass[minecraft:lodestone_tracker={{target:{{dimension:\"minecraft:overworld\",pos:[I;12,200,12]}},tracked:true}}] 1")));
        }
        assert!(game.run_command(lp, "setblock 12 200 12 air"));
        assert_eq!(
            &*game.res.facts().get(lp.common.lv.world.block(12, 200, 12)).name,
            "minecraft:air"
        );
        game.level_data.game_time += 1;
        game.tick_lodestone_compasses(lp);
        for slot in [0, sunrise_gameplay::game::shield::OFFHAND_SLOT] {
            assert!(
                game.stack_in(&lp.common, slot)
                    .unwrap()
                    .data()
                    .unwrap()
                    .other("minecraft:lodestone_tracker")
                    .unwrap()
                    .get("target")
                    .is_none(),
                "actual player tick positive control"
            );
        }
        assert!(
            game.entity_ticking_area(lp)(2, 4),
            "actual entity-ticking chunk admission"
        );
        game.tick_armor_stands(lp).unwrap();
        let mut mismatches = Vec::new();
        for (id, n, target) in ids {
            let a = stand(lp, id);
            assert_eq!(
                stand_pos(lp, id),
                Vec3::new(f64::from(n * 2) + 0.5, 200.0, 4.5)
            );
            assert_eq!(a.health, 20.0);
            assert!(a.no_gravity);
            for (slot, stack) in a.equipment.iter().take(2).enumerate() {
                let stack = stack.as_ref().unwrap();
                assert_eq!(stack.count, 1);
                let data = stack.data().unwrap();
                assert_eq!(
                    data.other("minecraft:custom_data").unwrap().get("marker"),
                    Some(&sunrise_core::nbt::Tag::Int(n))
                );
                let present = data
                    .other("minecraft:lodestone_tracker")
                    .unwrap()
                    .get("target")
                    .is_some();
                if present != (target && n != 1) {
                    mismatches.push((n, slot, present));
                }
            }
            let saved = sunrise_sim::entity_nbt::armor_stand_to_nbt(
                a,
                lp.common.lv.store.base(stand_key(lp, id)).unwrap(),
                None,
                &Default::default(),
            );
            assert!(
                saved.get("equipment").is_some(),
                "actual no-raw model writer"
            );
            for slot in 0..2 {
                let key = sunrise_sim::entities::ArmorStand::SLOTS[slot];
                let saved_target = saved
                    .get("equipment")
                    .unwrap()
                    .get(key)
                    .unwrap()
                    .get("components")
                    .unwrap()
                    .get("minecraft:lodestone_tracker")
                    .unwrap()
                    .get("target")
                    .is_some();
                let modeled_target = a.equipment[slot]
                    .as_ref()
                    .unwrap()
                    .data()
                    .unwrap()
                    .other("minecraft:lodestone_tracker")
                    .unwrap()
                    .get("target")
                    .is_some();
                assert_eq!(
                    saved_target, modeled_target,
                    "no-raw writer preserves actual tracker state"
                );
            }
        }
        assert!(
            mismatches.is_empty(),
            "actual stand equipment inventory tick mismatches: {mismatches:?}"
        );});
    }
}

#[cfg(test)]
pub(crate) mod postbaseline_lodestone_controls {
    //! Added after baseline: source-backed slots and preservation, not new runtime breadth.

    use std::sync::Arc;
    use sunrise_core::position::BlockPos;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_items::items::ItemStack;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::entities::ArmorStand;

    use super::{stand, stand_id_by_uuid};

    fn stack(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        slot: usize,
    ) -> &ItemStack {
        stand(lp, id).equipment[slot].as_ref().unwrap()
    }
    fn has_target(stack: &ItemStack) -> bool {
        stack
            .data()
            .unwrap()
            .other("minecraft:lodestone_tracker")
            .unwrap()
            .get("target")
            .is_some()
    }
    fn item(id: &str, tracker: &str, marker: usize, count: usize) -> String {
        format!(
            "{{id:\"{id}\",count:{count},components:{{\"minecraft:lodestone_tracker\":{{{tracker}}},\"minecraft:custom_data\":{{marker:{marker}}}}}}}"
        )
    }

    #[test]
    #[ignore = "daily"]
    fn postbaseline_six_slots_noncompass_guard_and_dimension_preservation() {
        let mut resources = None;
        let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {game.build_registries();
        game.set_allow_commands(true);
        lp.common.lv
            .block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command(lp, "forceload add 0 0"));
        assert!(game.run_command(lp, "fill 0 199 0 15 199 15 stone"));
        assert!(game.run_command(lp, "setblock 12 200 12 lodestone"));
        let tracked = "target:{dimension:\"minecraft:overworld\",pos:[I;12,200,12]},tracked:true";
        let slots = ArmorStand::SLOTS
            .iter()
            .enumerate()
            .map(|(slot, key)| format!("{key}:{}", item("minecraft:compass", tracked, slot, 1)))
            .collect::<Vec<_>>()
            .join(",");
        assert!(game.run_command(lp, &format!("summon armor_stand 4.5 200.0 4.5 {{UUID:[I;42321,0,0,100],Health:20f,NoGravity:1b,equipment:{{{slots}}}}}")));
        let mixed = format!(
            "mainhand:{},offhand:{},head:{},feet:{}",
            item("minecraft:stone", tracked, 66, 3),
            item(
                "minecraft:compass",
                "target:{dimension:\"minecraft:the_nether\",pos:[I;12,200,12]},tracked:true",
                77,
                1
            ),
            item(
                "minecraft:compass",
                "target:{dimension:\"minecraft:overworld\",pos:[I;12,200,12]},tracked:false",
                88,
                1
            ),
            item("minecraft:compass", "tracked:true", 99, 1)
        );
        assert!(game.run_command(lp, &format!("summon armor_stand 8.5 200.0 8.5 {{UUID:[I;42321,0,0,101],Health:20f,NoGravity:1b,equipment:{{{mixed}}}}}")));
        lp.common.lv
            .world
            .chunks
            .insert((4, 4), Arc::new(Chunk::empty(4, 4)));
        lp.common.lv
            .block_ticks
            .add_empty_chunk(BlockPos::new(64, 0, 64).chunk())
            .unwrap();
        lp.common.load_ticking_neighbourhood(0, 0);
        assert!(game.run_command(lp, "fill 64 199 64 79 199 79 stone"));
        assert!(game.run_command(lp, &format!("summon armor_stand 65.5 200.0 65.5 {{UUID:[I;42321,0,0,102],Health:20f,NoGravity:1b,equipment:{{mainhand:{}}}}}",item("minecraft:compass",tracked,100,1))));
        let id = |n| stand_id_by_uuid(lp, n);
        let (all, mixed, inactive) = (id(100), id(101), id(102));
        // Direct class ticks do not refresh the headless fixture's tickets.
        // Use the existing ticket model: only chunk zero is forced to tick.
        lp.lv
            .chunk_ticking
            .tickets
            .update(Some(sunrise_sim::ticket_levels::Sources {
                forced: vec![(0, 0)],
                ..Default::default()
            }));
        assert!(game.entity_ticking_area(lp)(4, 4));
        assert!(!game.entity_ticking_area(lp)(65, 65));
        assert!(lp.common.lv.world.loaded(65, 65));
        let before: Vec<_> = (0..6)
            .map(|slot| {
                stand(lp, mixed)
                    .equipment[slot]
                    .as_ref()
                    .map(sunrise_core::nbt::Tag::from)
            })
            .collect();
        assert!(has_target(stack(&*lp,mixed, 0)));
        assert!(has_target(stack(&*lp,mixed, 1)));
        assert!(has_target(stack(&*lp,mixed, 5)));
        assert!(!has_target(stack(&*lp,mixed, 2)));
        assert!(has_target(stack(&*lp,inactive, 0)));
        for slot in 0..6 {
            assert!(has_target(stack(&*lp,all, slot)));
        }
        let dimension = lp.common.lv.dim();
        let chunks: std::collections::HashSet<_> = lp.common.lv.world.chunks.keys().copied().collect();
        assert!(game.run_command(lp, "setblock 12 200 12 air"));
        game.level_data.game_time += 1;
        game.tick_armor_stands(lp).unwrap();
        assert!(
            !stand(lp, all).first_tick,
            "active stand really ticked"
        );
        assert!(
            stand(lp, inactive).first_tick,
            "non-ticking guard unchanged"
        );
        for slot in 0..6 {
            let s = stack(&*lp,all, slot);
            assert!(!has_target(s), "source-backed equipment slot {slot}");
            assert_eq!(s.count, 1);
            assert_eq!(
                s.data()
                    .unwrap()
                    .other("minecraft:custom_data")
                    .unwrap()
                    .get("marker"),
                Some(&sunrise_core::nbt::Tag::Int(slot as i32))
            );
        }
        let after: Vec<_> = (0..6)
            .map(|slot| {
                stand(lp, mixed)
                    .equipment[slot]
                    .as_ref()
                    .map(sunrise_core::nbt::Tag::from)
            })
            .collect();
        assert_eq!(
            before, after,
            "actual non-compass/untracked/other-dimension/targetless stacks preserved"
        );
        assert!(has_target(stack(&*lp,inactive, 0)));
        assert_eq!(lp.common.lv.dim(), dimension);
        assert_eq!(
            lp.common.lv
                .world
                .chunks
                .keys()
                .copied()
                .collect::<std::collections::HashSet<_>>(),
            chunks
        );});
    }
}
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
