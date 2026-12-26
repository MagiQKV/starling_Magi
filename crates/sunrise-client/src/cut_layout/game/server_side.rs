#![cfg(any(test, feature = "parity-fixtures"))]

#[cfg(test)]
#[path = "entities/armor_stand_refind_tests.rs"]
pub(crate) mod armor_stand_refind_tests;
#[cfg(test)]
#[path = "blocks/block_drops_pops_tests.rs"]
pub(crate) mod block_drops_pops_tests;
#[cfg(test)]
#[path = "modding/block_entity_part_state_tests.rs"]
pub(crate) mod block_entity_part_state_tests;
#[cfg(test)]
#[path = "modding/block_use_completion_tests.rs"]
pub(crate) mod block_use_completion_tests;
#[cfg(test)]
#[path = "blocks/cauldron_underwater_tests.rs"]
pub(crate) mod cauldron_underwater_tests;
#[cfg(test)]
#[path = "administration/clone_dimensions_tests.rs"]
pub(crate) mod clone_dimensions_tests;
#[cfg(test)]
#[path = "runtime/core_tests_server.rs"]
pub(crate) mod core_tests_server;
#[cfg(test)]
#[path = "modding/crafting_recipe_kind_tests_server.rs"]
pub(crate) mod crafting_recipe_kind_tests_server;
#[cfg(test)]
#[path = "items/damage_item_tests.rs"]
pub(crate) mod damage_item_tests;
#[cfg(test)]
#[path = "items/damage_resistant_tests.rs"]
pub(crate) mod damage_resistant_tests;
#[cfg(test)]
#[path = "modding/disabled_block_tests.rs"]
pub(crate) mod disabled_block_tests;
#[cfg(test)]
#[path = "mobs/dragon_fireball_motion_tests.rs"]
pub(crate) mod dragon_fireball_motion_tests;
#[cfg(test)]
#[path = "items/enchant_pick_parts_tests.rs"]
pub(crate) mod enchant_pick_parts_tests;
#[cfg(test)]
#[path = "mobs/enderman_hurt_teleport_tests.rs"]
pub(crate) mod enderman_hurt_teleport_tests;
#[cfg(test)]
#[path = "entities/entity_die_tests.rs"]
pub(crate) mod entity_die_tests;
#[cfg(test)]
#[path = "modding/entity_part_state_tests.rs"]
pub(crate) mod entity_part_state_tests;
#[cfg(test)]
#[path = "mobs/fence_leash_force_tests.rs"]
pub(crate) mod fence_leash_force_tests;
#[cfg(test)]
#[path = "blocks/first_tick_registration_tests.rs"]
pub(crate) mod first_tick_registration_tests;
#[cfg(test)]
#[path = "mobs/golem_defense_tests.rs"]
pub(crate) mod golem_defense_tests;
#[cfg(test)]
#[path = "modding/grindstone_decisions_tests.rs"]
pub(crate) mod grindstone_decisions_tests;
#[cfg(test)]
#[path = "mobs/hoglin_repeat_attack_tests.rs"]
pub(crate) mod hoglin_repeat_attack_tests;
#[cfg(test)]
#[path = "modding/hook_meddler_tests.rs"]
pub(crate) mod hook_meddler_tests;
#[cfg(test)]
#[path = "world/infiniburn_tests.rs"]
pub(crate) mod infiniburn_tests;
#[cfg(test)]
#[path = "administration/inline_feature_parse_tests.rs"]
pub(crate) mod inline_feature_parse_tests;
#[cfg(test)]
#[path = "administration/inline_loot_reference_tests.rs"]
pub(crate) mod inline_loot_reference_tests;
#[cfg(test)]
#[path = "entities/interaction_data_tests.rs"]
pub(crate) mod interaction_data_tests;
#[cfg(test)]
#[path = "items/item_abilities_tests.rs"]
pub(crate) mod item_abilities_tests;
#[cfg(test)]
#[path = "entities/item_contact_tests.rs"]
pub(crate) mod item_contact_tests;
#[cfg(test)]
#[path = "modding/item_drop_state_tests.rs"]
pub(crate) mod item_drop_state_tests;
#[cfg(test)]
#[path = "items/item_pickup_shape_tests.rs"]
pub(crate) mod item_pickup_shape_tests;
#[cfg(test)]
#[path = "entities/item_void_tests.rs"]
pub(crate) mod item_void_tests;
#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "entities/kill_die_vibration_tests.rs"]
pub(crate) mod kill_die_vibration_tests;
#[cfg(test)]
#[path = "entities/knot_residency_tests.rs"]
pub(crate) mod knot_residency_tests;
#[cfg(test)]
#[path = "network/lan_menus_tests.rs"]
pub(crate) mod lan_menus_tests;
#[cfg(test)]
#[path = "network/lan_trade_decisions_tests.rs"]
pub(crate) mod lan_trade_decisions_tests;
#[cfg(test)]
#[path = "administration/loot_kill_guest_tests.rs"]
pub(crate) mod loot_kill_guest_tests;
#[cfg(test)]
#[path = "items/mending_pick_tests.rs"]
pub(crate) mod mending_pick_tests;
#[cfg(test)]
#[path = "runtime/mining_component_tests.rs"]
pub(crate) mod mining_component_tests;
#[cfg(test)]
#[path = "modding/mod_container_openers_tests.rs"]
pub(crate) mod mod_container_openers_tests;
#[cfg(test)]
#[path = "modding/native_biome_keys_tests.rs"]
pub(crate) mod native_biome_keys_tests;
#[cfg(test)]
#[path = "modding/native_block_entity_item_tests.rs"]
pub(crate) mod native_block_entity_item_tests;
#[cfg(test)]
#[path = "modding/native_chat_recipients_tests.rs"]
pub(crate) mod native_chat_recipients_tests;
#[cfg(test)]
#[path = "modding/native_colliders_tests.rs"]
pub(crate) mod native_colliders_tests;
#[cfg(test)]
#[path = "modding/native_console_tests.rs"]
pub(crate) mod native_console_tests;
#[cfg(test)]
#[path = "modding/native_damage_tests.rs"]
pub(crate) mod native_damage_tests;
#[cfg(test)]
#[path = "modding/native_entity_extinguish_tests.rs"]
pub(crate) mod native_entity_extinguish_tests;
#[cfg(test)]
#[path = "modding/native_entity_index_parity_tests.rs"]
pub(crate) mod native_entity_index_parity_tests;
#[cfg(test)]
#[path = "modding/native_entity_move_correction_tests.rs"]
pub(crate) mod native_entity_move_correction_tests;
#[cfg(test)]
#[path = "modding/native_entity_move_player_tests.rs"]
pub(crate) mod native_entity_move_player_tests;
#[cfg(test)]
#[path = "modding/native_entity_move_sweep_tests.rs"]
pub(crate) mod native_entity_move_sweep_tests;
#[cfg(test)]
#[path = "modding/native_explosions_tests.rs"]
pub(crate) mod native_explosions_tests;
#[cfg(test)]
#[path = "modding/native_fake_disconnect_tests.rs"]
pub(crate) mod native_fake_disconnect_tests;
#[cfg(test)]
#[path = "modding/native_game_event_keys_tests.rs"]
pub(crate) mod native_game_event_keys_tests;
#[cfg(test)]
#[path = "modding/native_guest_turn_tests.rs"]
pub(crate) mod native_guest_turn_tests;
#[cfg(test)]
#[path = "modding/native_hanging_tests.rs"]
pub(crate) mod native_hanging_tests;
#[cfg(test)]
#[path = "modding/native_hit_attempt_tests.rs"]
pub(crate) mod native_hit_attempt_tests;
#[cfg(test)]
#[path = "modding/native_hit_causer_tests.rs"]
pub(crate) mod native_hit_causer_tests;
#[cfg(test)]
#[path = "modding/native_hit_sounds_tests.rs"]
pub(crate) mod native_hit_sounds_tests;
#[cfg(test)]
#[path = "modding/native_hit_view_tests.rs"]
pub(crate) mod native_hit_view_tests;
#[cfg(test)]
#[path = "modding/native_invulnerability_check_tests.rs"]
pub(crate) mod native_invulnerability_check_tests;
#[cfg(test)]
#[path = "modding/native_knockback_tests.rs"]
pub(crate) mod native_knockback_tests;
#[cfg(test)]
#[path = "modding/native_level_placement_tests.rs"]
pub(crate) mod native_level_placement_tests;
#[cfg(test)]
#[path = "modding/native_menu_inventory_tests.rs"]
pub(crate) mod native_menu_inventory_tests;
#[cfg(test)]
#[path = "modding/native_mob_wanted_position_tests.rs"]
pub(crate) mod native_mob_wanted_position_tests;
#[cfg(test)]
#[path = "modding/native_move_by_tests.rs"]
pub(crate) mod native_move_by_tests;
#[cfg(test)]
#[path = "modding/native_movement_writes_server_tests.rs"]
pub(crate) mod native_movement_writes_server_tests;
#[cfg(test)]
#[path = "modding/native_path_types_tests.rs"]
pub(crate) mod native_path_types_tests;
#[cfg(test)]
#[path = "modding/native_placement_state_tests.rs"]
pub(crate) mod native_placement_state_tests;
#[cfg(test)]
#[path = "modding/native_player_destroyed_block_tests.rs"]
pub(crate) mod native_player_destroyed_block_tests;
#[cfg(test)]
#[path = "modding/native_player_ender_chest_tests.rs"]
pub(crate) mod native_player_ender_chest_tests;
#[cfg(test)]
#[path = "modding/native_player_level_tests.rs"]
pub(crate) mod native_player_level_tests;
#[cfg(test)]
#[path = "modding/native_player_move_tests.rs"]
pub(crate) mod native_player_move_tests;
#[cfg(test)]
#[path = "modding/native_player_spectating_tests.rs"]
pub(crate) mod native_player_spectating_tests;
#[cfg(test)]
#[path = "modding/native_player_visibility_tests.rs"]
pub(crate) mod native_player_visibility_tests;
#[cfg(test)]
#[path = "modding/native_projectile_launch_tests.rs"]
pub(crate) mod native_projectile_launch_tests;
#[cfg(test)]
#[path = "modding/native_recipe_sync_tests.rs"]
pub(crate) mod native_recipe_sync_tests;
#[cfg(test)]
#[path = "modding/native_registry_ids_tests.rs"]
pub(crate) mod native_registry_ids_tests;
#[cfg(test)]
#[path = "modding/native_shield_totem_tests.rs"]
pub(crate) mod native_shield_totem_tests;
#[cfg(test)]
#[path = "modding/native_singleplayer_owner_tests.rs"]
pub(crate) mod native_singleplayer_owner_tests;
#[cfg(test)]
#[path = "modding/native_success_broadcast_tests.rs"]
pub(crate) mod native_success_broadcast_tests;
#[cfg(test)]
#[path = "entities/orb_data_tests.rs"]
pub(crate) mod orb_data_tests;
#[cfg(test)]
#[path = "mobs/piglin_admire_tests.rs"]
pub(crate) mod piglin_admire_tests;
#[cfg(test)]
#[path = "mobs/piglin_conversion_tests.rs"]
pub(crate) mod piglin_conversion_tests;
#[cfg(test)]
#[path = "blocks/place_feature_tests.rs"]
pub(crate) mod place_feature_tests;
#[cfg(test)]
#[path = "interface/play_ping_tests.rs"]
pub(crate) mod play_ping_tests;
#[cfg(test)]
#[path = "blocks/player_destroy_tests.rs"]
pub(crate) mod player_destroy_tests;
#[cfg(test)]
#[path = "entities/player_residency_tests.rs"]
pub(crate) mod player_residency_tests;
#[cfg(test)]
#[path = "world/player_save_projection_tests.rs"]
pub(crate) mod player_save_projection_tests;
#[cfg(test)]
#[path = "items/projectile_spawned_tests.rs"]
pub(crate) mod projectile_spawned_tests;
#[cfg(test)]
#[path = "entities/rail_parts_tests.rs"]
pub(crate) mod rail_parts_tests;
#[cfg(test)]
#[path = "interface/recipe_book_variants_tests.rs"]
pub(crate) mod recipe_book_variants_tests;
#[cfg(test)]
#[path = "modding/rectangular_recipe_remainder_tests.rs"]
pub(crate) mod rectangular_recipe_remainder_tests;
#[cfg(test)]
#[path = "world/runtime_levels_tests.rs"]
pub(crate) mod runtime_levels_tests;
#[cfg(test)]
#[path = "world/save_load_pass_tests.rs"]
pub(crate) mod save_load_pass_tests;
#[cfg(test)]
#[path = "world/save_pass_tests.rs"]
pub(crate) mod save_pass_tests;
#[cfg(test)]
#[path = "mobs/shear_refind_tests.rs"]
pub(crate) mod shear_refind_tests;
#[cfg(test)]
#[path = "modding/slot_take_tests.rs"]
pub(crate) mod slot_take_tests;
#[cfg(test)]
#[path = "world/spawn_save_tests.rs"]
pub(crate) mod spawn_save_tests;
#[cfg(test)]
#[path = "modding/stacked_on_other_tests_server.rs"]
pub(crate) mod stacked_on_other_tests_server;
#[cfg(test)]
#[path = "entities/stand_break_loot_tests.rs"]
pub(crate) mod stand_break_loot_tests;
#[cfg(test)]
#[path = "entities/stand_command_hurt_tests.rs"]
pub(crate) mod stand_command_hurt_tests;
#[cfg(test)]
#[path = "runtime/storage_alias_tests.rs"]
pub(crate) mod storage_alias_tests;
#[cfg(test)]
#[path = "runtime/test_pos_guest_tests.rs"]
pub(crate) mod test_pos_guest_tests;
#[cfg(test)]
#[path = "mobs/trial_spawner_ominous_tests.rs"]
mod trial_spawner_ominous_tests;
#[cfg(test)]
#[path = "items/use_stop_tests.rs"]
pub(crate) mod use_stop_tests;
#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "entities/vehicle_removal_tests.rs"]
pub(crate) mod vehicle_removal_tests;
#[cfg(test)]
#[path = "blocks/vibration_source_tests.rs"]
pub(crate) mod vibration_source_tests;
#[cfg(test)]
#[path = "blocks/vibration_tests.rs"]
pub(crate) mod vibration_tests;
#[cfg(test)]
#[path = "world/visibility_unwind_tests.rs"]
pub(crate) mod visibility_unwind_tests;
#[cfg(test)]
#[path = "mobs/wither_star_tests.rs"]
pub(crate) mod wither_star_tests;
#[cfg(test)]
#[path = "blocks/world_fluids_tests.rs"]
pub(crate) mod world_fluids_tests;
#[path = "world/world_loading.rs"]
pub(crate) mod world_loading;
#[cfg(test)]
#[path = "blocks/world_test_def_tests.rs"]
pub(crate) mod world_test_def_tests;
#[cfg(test)]
#[path = "items/xp_repair_ratio_tests.rs"]
pub(crate) mod xp_repair_ratio_tests;

#[path = "world/wake_time.rs"]
pub(crate) mod wake_time;

#[path = "world/villager_professions.rs"]
pub(crate) mod villager_professions;

#[path = "world/view_pass.rs"]
pub(crate) mod view_pass;

#[path = "world/storage_server.rs"]
pub(crate) mod storage_server;

#[path = "world/server_travel.rs"]
pub(crate) mod server_travel;

#[path = "world/server_reload/mod.rs"]
pub(crate) mod server_reload;

#[path = "world/server_lifecycle/mod.rs"]
pub(crate) mod server_lifecycle;

#[path = "world/saving_server.rs"]
pub(crate) mod saving_server;

#[path = "world/persist.rs"]
pub(crate) mod persist;

#[path = "world/ordered_tick.rs"]
pub(crate) mod ordered_tick;

#[path = "world/levels.rs"]
pub(crate) mod levels;

#[path = "world/integrated.rs"]
pub(crate) mod integrated;

#[path = "world/end.rs"]
pub(crate) mod end;

#[path = "world/container_loot.rs"]
pub(crate) mod container_loot;

#[path = "world/carrier_transfers.rs"]
pub(crate) mod carrier_transfers;

#[path = "network/remote_tags_server.rs"]
pub(crate) mod remote_tags_server;

#[path = "network/remote/mod_server.rs"]
pub(crate) mod remote_server;

#[path = "network/lan_vehicles.rs"]
pub(crate) mod lan_vehicles;

#[path = "network/lan_trading.rs"]
pub(crate) mod lan_trading;

#[path = "network/lan_stations.rs"]
pub(crate) mod lan_stations;

#[path = "network/lan_pvp.rs"]
pub(crate) mod lan_pvp;

#[path = "network/lan_mount_menu.rs"]
pub(crate) mod lan_mount_menu;

#[path = "network/lan_entities.rs"]
pub(crate) mod lan_entities;

#[path = "network/lan_crafting.rs"]
pub(crate) mod lan_crafting;

#[path = "network/lan_attributes.rs"]
pub(crate) mod lan_attributes;

#[path = "network/lan_actions/mod_server.rs"]
pub(crate) mod lan_actions_server;

#[path = "network/lan/mod.rs"]
pub(crate) mod lan;

#[path = "native_hooks/mod_server.rs"]
pub(crate) mod native_hooks_server;

#[path = "modding/original_player.rs"]
pub(crate) mod original_player;

#[path = "modding/native_world_columns_server.rs"]
pub(crate) mod native_world_columns_server;

#[path = "modding/native_unspawned_mob.rs"]
pub(crate) mod native_unspawned_mob;

#[path = "modding/native_tick_time.rs"]
pub(crate) mod native_tick_time;

#[path = "modding/native_sound_refs.rs"]
pub(crate) mod native_sound_refs;

#[path = "modding/native_server_server.rs"]
pub(crate) mod native_server_server;

#[path = "modding/native_server_distances.rs"]
pub(crate) mod native_server_distances;

#[path = "modding/native_scoreboard.rs"]
pub(crate) mod native_scoreboard;

#[path = "modding/native_ride_player.rs"]
pub(crate) mod native_ride_player;

#[path = "modding/native_recipes_server.rs"]
pub(crate) mod native_recipes_server;

#[path = "modding/native_raid_refs.rs"]
pub(crate) mod native_raid_refs;

#[path = "modding/native_projectiles.rs"]
pub(crate) mod native_projectiles;

#[path = "modding/native_projectile_refs.rs"]
pub(crate) mod native_projectile_refs;

#[path = "modding/native_profiles.rs"]
pub(crate) mod native_profiles;

#[path = "modding/native_portal_destination.rs"]
pub(crate) mod native_portal_destination;

#[path = "modding/native_player_stats.rs"]
pub(crate) mod native_player_stats;

#[path = "modding/native_player_modes.rs"]
pub(crate) mod native_player_modes;

#[path = "modding/native_player_food_server.rs"]
pub(crate) mod native_player_food_server;

#[path = "modding/native_player_cooldowns.rs"]
pub(crate) mod native_player_cooldowns;

#[path = "modding/native_player_break.rs"]
pub(crate) mod native_player_break;

#[path = "modding/native_pending_children.rs"]
pub(crate) mod native_pending_children;

#[path = "modding/native_mob_refs.rs"]
pub(crate) mod native_mob_refs;

#[path = "modding/native_mob_navigation.rs"]
pub(crate) mod native_mob_navigation;

#[path = "modding/native_mob_goals.rs"]
pub(crate) mod native_mob_goals;

#[path = "modding/native_minecart_refs.rs"]
pub(crate) mod native_minecart_refs;

#[path = "modding/native_merchant_refs.rs"]
pub(crate) mod native_merchant_refs;

#[path = "modding/native_menus.rs"]
pub(crate) mod native_menus;

#[path = "modding/native_menu_refs_server.rs"]
pub(crate) mod native_menu_refs_server;

#[path = "modding/native_menu_places.rs"]
pub(crate) mod native_menu_places;

#[path = "modding/native_living_writes.rs"]
pub(crate) mod native_living_writes;

#[path = "modding/native_living_refs.rs"]
pub(crate) mod native_living_refs;

#[path = "modding/native_living_position.rs"]
pub(crate) mod native_living_position;

#[path = "modding/native_living_flags.rs"]
pub(crate) mod native_living_flags;

#[path = "modding/native_living_effects.rs"]
pub(crate) mod native_living_effects;

#[path = "modding/native_living_absorption_server.rs"]
pub(crate) mod native_living_absorption_server;

#[path = "modding/native_lifecycle.rs"]
pub(crate) mod native_lifecycle;

#[path = "modding/native_level_world.rs"]
pub(crate) mod native_level_world;

#[path = "modding/native_level_weather.rs"]
pub(crate) mod native_level_weather;

#[path = "modding/native_level_ticking.rs"]
pub(crate) mod native_level_ticking;

#[path = "modding/native_level_spawning.rs"]
pub(crate) mod native_level_spawning;

#[path = "modding/native_level_refs.rs"]
pub(crate) mod native_level_refs;

#[path = "modding/native_level_players.rs"]
pub(crate) mod native_level_players;

#[path = "modding/native_level_items.rs"]
pub(crate) mod native_level_items;

#[path = "modding/native_level_events.rs"]
pub(crate) mod native_level_events;

#[path = "modding/native_level_effects.rs"]
pub(crate) mod native_level_effects;

#[path = "modding/native_level_border.rs"]
pub(crate) mod native_level_border;

#[path = "modding/native_item_entity_refs_server.rs"]
pub(crate) mod native_item_entity_refs_server;

#[path = "modding/native_harvest_queries.rs"]
pub(crate) mod native_harvest_queries;

#[path = "modding/native_goal_ticks/mod.rs"]
pub(crate) mod native_goal_ticks;

#[path = "modding/native_game_event_context.rs"]
pub(crate) mod native_game_event_context;

#[path = "modding/native_fishing_hook_refs.rs"]
pub(crate) mod native_fishing_hook_refs;

#[path = "modding/native_entity_state.rs"]
pub(crate) mod native_entity_state;

#[path = "modding/native_entity_sounds.rs"]
pub(crate) mod native_entity_sounds;

#[path = "modding/native_entity_selectors_server.rs"]
pub(crate) mod native_entity_selectors_server;

#[path = "modding/native_entity_refs.rs"]
pub(crate) mod native_entity_refs;

#[path = "modding/native_entity_motion.rs"]
pub(crate) mod native_entity_motion;

#[path = "modding/native_entity_kind.rs"]
pub(crate) mod native_entity_kind;

#[path = "modding/native_entity_invulnerable.rs"]
pub(crate) mod native_entity_invulnerable;

#[path = "modding/native_entity_data.rs"]
pub(crate) mod native_entity_data;

#[path = "modding/native_entity_commands.rs"]
pub(crate) mod native_entity_commands;

#[path = "modding/native_entities.rs"]
pub(crate) mod native_entities;

#[path = "modding/native_dragon_refs.rs"]
pub(crate) mod native_dragon_refs;

#[path = "modding/native_display_refs.rs"]
pub(crate) mod native_display_refs;

#[path = "modding/native_config_files.rs"]
pub(crate) mod native_config_files;

#[path = "modding/native_components_server.rs"]
pub(crate) mod native_components_server;

#[path = "modding/native_command_reads.rs"]
pub(crate) mod native_command_reads;

#[path = "modding/native_collision_exclusions.rs"]
pub(crate) mod native_collision_exclusions;

#[path = "modding/native_chunk_save.rs"]
pub(crate) mod native_chunk_save;

#[path = "modding/native_chunk_queries.rs"]
pub(crate) mod native_chunk_queries;

#[path = "modding/native_chunk_areas.rs"]
pub(crate) mod native_chunk_areas;

#[path = "modding/native_boss_bar_refs.rs"]
pub(crate) mod native_boss_bar_refs;

#[path = "modding/native_book_apply.rs"]
pub(crate) mod native_book_apply;

#[path = "modding/native_block_entity_refs.rs"]
pub(crate) mod native_block_entity_refs;

#[path = "modding/native_ai_pause.rs"]
pub(crate) mod native_ai_pause;

#[path = "modding/mods/mod_server.rs"]
pub(crate) mod mods_server;

#[path = "modding/entity_initialization.rs"]
pub(crate) mod entity_initialization;

#[path = "modding/attachment_sync.rs"]
pub(crate) mod attachment_sync;

#[path = "modding/attachment_index/mod.rs"]
pub(crate) mod attachment_index;

#[path = "mobs/xp_orb_targeting.rs"]
pub(crate) mod xp_orb_targeting;

#[path = "mobs/villagers.rs"]
pub(crate) mod villagers;

#[path = "mobs/sulfur_cubes.rs"]
pub(crate) mod sulfur_cubes;

#[path = "mobs/spawner.rs"]
pub(crate) mod spawner;

#[path = "mobs/shoulders.rs"]
pub(crate) mod shoulders;

#[path = "mobs/raids/mod.rs"]
pub(crate) mod raids;

#[path = "mobs/piglins.rs"]
pub(crate) mod piglins;

#[path = "mobs/pandas.rs"]
pub(crate) mod pandas;

#[path = "mobs/ominous_item_spawner/mod.rs"]
pub(crate) mod ominous_item_spawner;

#[path = "mobs/natural_spawning.rs"]
pub(crate) mod natural_spawning;

#[path = "mobs/mounts.rs"]
pub(crate) mod mounts;

#[path = "mobs/mob_looting.rs"]
pub(crate) mod mob_looting;

#[path = "mobs/mob_gear.rs"]
pub(crate) mod mob_gear;

#[path = "mobs/living_attributes.rs"]
pub(crate) mod living_attributes;

#[path = "mobs/ghasts.rs"]
pub(crate) mod ghasts;

#[path = "mobs/finalize_spawn.rs"]
pub(crate) mod finalize_spawn;

#[path = "mobs/fangs.rs"]
pub(crate) mod fangs;

#[path = "mobs/enderman.rs"]
pub(crate) mod enderman;

#[path = "mobs/dragon.rs"]
pub(crate) mod dragon;

#[path = "mobs/custom_spawners.rs"]
pub(crate) mod custom_spawners;

#[path = "mobs/creatures/mod_server.rs"]
pub(crate) mod creatures_server;

#[path = "mobs/creaking.rs"]
pub(crate) mod creaking;

#[path = "mobs/copper_golems_server.rs"]
pub(crate) mod copper_golems_server;

#[path = "mobs/cat_spawner.rs"]
pub(crate) mod cat_spawner;

#[path = "mobs/beehives.rs"]
pub(crate) mod beehives;

#[path = "items/use_hand.rs"]
pub(crate) mod use_hand;

#[path = "items/trident.rs"]
pub(crate) mod trident;

#[path = "items/special_attack_fixture.rs"]
pub(crate) mod special_attack_fixture;

#[path = "items/shield.rs"]
pub(crate) mod shield;

#[path = "items/potions_server.rs"]
pub(crate) mod potions_server;

#[path = "items/mace.rs"]
pub(crate) mod mace;

#[path = "items/item_use.rs"]
pub(crate) mod item_use;

#[cfg(test)]
#[path = "items/continue_using_tests.rs"]
mod continue_using_tests;

#[cfg(test)]
#[path = "items/stop_using_tests.rs"]
mod stop_using_tests;

#[cfg(test)]
#[path = "items/use_same_item_tests.rs"]
mod use_same_item_tests;

#[path = "items/item_entities.rs"]
pub(crate) mod item_entities;

#[path = "items/fishing.rs"]
pub(crate) mod fishing;

#[path = "items/enchant_effects.rs"]
pub(crate) mod enchant_effects;

#[path = "items/crossbow.rs"]
pub(crate) mod crossbow;

#[path = "items/consume.rs"]
pub(crate) mod consume;

#[path = "items/combat.rs"]
pub(crate) mod combat;

#[path = "items/buckets.rs"]
pub(crate) mod buckets;

#[path = "interface/wind.rs"]
pub(crate) mod wind;

#[path = "interface/stats.rs"]
pub(crate) mod stats;

#[path = "interface/shader_packs_server.rs"]
pub(crate) mod shader_packs_server;

#[path = "interface/scoreboard/mod.rs"]
pub(crate) mod scoreboard;

#[path = "interface/play_keys_server.rs"]
pub(crate) mod play_keys_server;

#[path = "interface/level_sounds.rs"]
pub(crate) mod level_sounds;

#[path = "interface/level_particles.rs"]
pub(crate) mod level_particles;

#[path = "interface/game_mode.rs"]
pub(crate) mod game_mode;

#[path = "interface/dedicated/mod.rs"]
pub(crate) mod dedicated;

#[path = "interface/chat_server.rs"]
pub(crate) mod chat_server;

#[path = "interface/building_players.rs"]
pub(crate) mod building_players;

#[path = "interface/bossbars.rs"]
pub(crate) mod bossbars;

#[path = "interface/books_server.rs"]
pub(crate) mod books_server;

#[path = "interface/advancements/mod.rs"]
pub(crate) mod advancements;

#[path = "game_server.rs"]
pub(crate) mod game_server;

#[path = "entities/vehicle_teleport.rs"]
pub(crate) mod vehicle_teleport;

#[path = "entities/tnt.rs"]
pub(crate) mod tnt;

#[path = "entities/pick_entity_server.rs"]
pub(crate) mod pick_entity_server;

#[path = "entities/passengers.rs"]
pub(crate) mod passengers;

#[path = "entities/minecarts_server.rs"]
pub(crate) mod minecarts_server;

#[path = "entities/melee.rs"]
pub(crate) mod melee;

#[path = "entities/lightning_server.rs"]
pub(crate) mod lightning_server;

#[path = "entities/leads.rs"]
pub(crate) mod leads;

#[path = "entities/frames.rs"]
pub(crate) mod frames;

#[path = "entities/fireworks_server.rs"]
pub(crate) mod fireworks_server;

#[path = "entities/falling_save.rs"]
pub(crate) mod falling_save;

#[path = "entities/falling_damage.rs"]
pub(crate) mod falling_damage;

#[path = "entities/extinguish.rs"]
pub(crate) mod extinguish;

#[path = "entities/explosion_detonate.rs"]
pub(crate) mod explosion_detonate;

#[path = "entities/explosion.rs"]
pub(crate) mod explosion;

#[path = "entities/entity_residency.rs"]
pub(crate) mod entity_residency;

#[path = "entities/entity.rs"]
pub(crate) mod entity_server;

#[path = "entities/cushions.rs"]
pub(crate) mod cushions;

#[path = "entities/boats/mod.rs"]
pub(crate) mod boats;

#[path = "entities/boat_passengers.rs"]
pub(crate) mod boat_passengers;

#[path = "entities/boat_leads.rs"]
pub(crate) mod boat_leads;

#[path = "entities/boarding.rs"]
pub(crate) mod boarding;

#[path = "entities/armor_stands.rs"]
pub(crate) mod armor_stands;

#[path = "entities/ahead.rs"]
pub(crate) mod ahead;

#[path = "blocks/splash_water.rs"]
pub(crate) mod splash_water;

#[path = "blocks/spill.rs"]
pub(crate) mod spill;

#[path = "blocks/sculk_server.rs"]
pub(crate) mod sculk_server;

#[path = "blocks/sculk_fixture.rs"]
pub(crate) mod sculk_fixture;

#[path = "blocks/respawn_anchor.rs"]
pub(crate) mod respawn_anchor;

#[path = "blocks/potent_sulfur.rs"]
pub(crate) mod potent_sulfur;

#[path = "blocks/piston_push_server.rs"]
pub(crate) mod piston_push_server;

#[path = "blocks/nether_portal.rs"]
pub(crate) mod nether_portal;

#[path = "blocks/maps/mod.rs"]
pub(crate) mod maps_server;

#[path = "blocks/machines/mod.rs"]
pub(crate) mod machines;

#[path = "blocks/jukebox_server.rs"]
pub(crate) mod jukebox_server;

#[path = "blocks/falling_blocks.rs"]
pub(crate) mod falling_blocks;

#[path = "blocks/dispenser.rs"]
pub(crate) mod dispenser;

#[path = "blocks/composter.rs"]
pub(crate) mod composter;

#[path = "blocks/chiseled_bookshelf.rs"]
pub(crate) mod chiseled_bookshelf;

#[path = "blocks/cartography_server.rs"]
pub(crate) mod cartography_server;

#[path = "blocks/campfire.rs"]
pub(crate) mod campfire;

#[path = "blocks/block_items_server.rs"]
pub(crate) mod block_items_server;

#[path = "blocks/block_entity_ticks.rs"]
pub(crate) mod block_entity_ticks;

#[path = "blocks/block_entity_anims.rs"]
pub(crate) mod block_entity_anims;

#[path = "blocks/block_edits.rs"]
pub(crate) mod block_edits;

#[path = "administration/jigsaw_blocks_server.rs"]
pub(crate) mod jigsaw_blocks_server;

#[path = "administration/game_tests.rs"]
pub(crate) mod game_tests;

#[path = "administration/functions.rs"]
pub(crate) mod functions;

#[path = "administration/commands/mod_server.rs"]
pub(crate) mod commands_server;

#[path = "administration/commands/mod.rs"]
pub(crate) mod commands;
