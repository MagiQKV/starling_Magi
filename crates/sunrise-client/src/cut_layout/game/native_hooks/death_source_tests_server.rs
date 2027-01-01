use crate::game::native_hooks::death_source_tests::bow;
use crate::game::native_hooks::death_source_tests::finish_projectile_death;
use crate::game::native_hooks::death_source_tests::mob;
use crate::game::native_hooks::death_source_tests::observed;
use crate::game::native_hooks::death_source_tests::player_arrow;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::bind_local_player;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_items::items::ItemStack;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::{mobs::Who, motion::PlayerMotion};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

#[test]
#[ignore = "daily"]
fn guest_player_bow_death_keeps_the_connected_shooter_without_a_local_player() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::native_hooks_server::death_source_tests::guest_player_bow_death_keeps_the_connected_shooter_without_a_local_player",
        || {
            observed(false, false, |game, seen| {
                game.with_turn(|game, lp| {
                    lp.common.pl.player.clear();
                    sunrise_gameplay::game::native_player_death::tests::add_guest(game, lp);
                    game.server.next_entity = 100;
                    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                    game.server
                        .players
                        .get_mut(key)
                        .unwrap()
                        .body_parts()
                        .body
                        .set_position([4.5, 80.0, 4.5]);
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
                    mob(game, lp, 41, "minecraft:zombie", Vec3::new(6.0, 80.0, 4.5));
                    let key = entity_key(lp, 41).unwrap();
                    game.with_mob_synced(lp, key, |w| w.set_health(1.0));
                    let weapon = bow();
                    let expected = weapon.try_into_api().unwrap();
                    let arrow = game
                        .as_player(lp, 1, |game, lp| player_arrow(game, lp, &weapon))
                        .unwrap();
                    assert!(
                        lp.common.pl.player.is_none(),
                        "the impact runs in the dedicated-server context"
                    );
                    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                    let record = game.server.players.get_mut(key).unwrap();
                    let selected = record.common.selected;
                    record.common.inventory[selected] = Some(ItemStack::new("minecraft:stick", 1));
                    finish_projectile_death(game, lp, 41);
                    let seen = seen.lock().unwrap();
                    assert_eq!(seen.deaths.len(), 1);
                    assert_eq!(seen.incoming.len(), 1);
                    assert_eq!(seen.deaths[0], seen.incoming[0]);
                    let hit = &seen.deaths[0];
                    assert_eq!((hit.causing, hit.direct), (20, arrow as i32));
                    assert_eq!(hit.weapon.as_ref(), Some(&expected));
                    assert!(hit.position.is_some());
                });
            })
        },
    );
}

pub(crate) fn player(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    lp.common
        .pl
        .player
        .set_live(PlayerMotion::new(game.motion, Vec3::new(4.5, 80.0, 4.5)));
    bind_local_player(game, lp, 11, 123);
    game.set_mode_id(lp, 0);
    game.server.next_entity = 100;
}

#[test]
#[ignore = "daily"]
fn zombie_ai_melee_armor_hurt_retains_the_real_source() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::native_hooks_server::death_source_tests::zombie_ai_melee_armor_hurt_retains_the_real_source",
        || {
            observed(false, false, |game, seen| {
                game.with_turn(|game, lp| {
                    player(game, lp);
                    Arc::make_mut(lp.common.lv.world.chunks.get_mut(&(0, 0)).unwrap()).lit = true;
                    game.set_day_time(&lp.common.lv, 18_000); // An open-air zombie must not burn during the melee scene.
                    assert!(game.run_command(lp, "difficulty normal"));
                    assert!(game.run_command(lp, "forceload add 0 0"));
                    game.update_chunk_tickets(lp);
                    assert!(lp.lv.chunk_ticking.tickets.levels().entity_ticking_at(5, 4));
                    assert!(lp.common.pl.player.as_ref().unwrap().client_loaded);
                    lp.common.pl.armor[1] = Some(ItemStack::new("minecraft:iron_chestplate", 1));
                    game.apply_equipment(lp);
                    mob(game, lp, 45, "minecraft:zombie", Vec3::new(5.0, 80.0, 4.5));
                    let key = entity_key(lp, 45).unwrap();
                    game.with_mob_synced(lp, key, |w| w.set_no_ai(false));
                    let zombie = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                    zombie.ai.speed = 0.2;
                    zombie.ai.target = Some(Who::Player);
                    for _ in 0..40 {
                        // MeleeAttackGoal.canUse admits a new attempt once game time reaches 20.
                        game.level_data.game_time += 1;
                        game.tick_creature_entities(lp).unwrap();
                        if !seen.lock().unwrap().armor.is_empty() {
                            break;
                        }
                    }
                    let seen = seen.lock().unwrap();
                    assert!(
                        !seen.armor.is_empty(),
                        "real zombie AI must land its melee hit"
                    );
                    let hit = &seen.armor[0];
                    assert_eq!((hit.entity, hit.kind.as_str()), (11, "minecraft:player"));
                    assert_eq!(
                        (hit.damage_type.as_str(), hit.causing, hit.direct),
                        ("minecraft:mob_attack", 45, 45)
                    );
                    let incoming = seen.incoming.iter().find(|hit| hit.entity == 11).unwrap();
                    assert_eq!(
                        (hit.causing, hit.direct, hit.position),
                        (incoming.causing, incoming.direct, incoming.position)
                    );
                    assert!(lp.common.pl.armor[1].as_ref().unwrap().damage > 0);
                });
            })
        },
    );
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
