pub use crate::game_facade::*;

#[cfg(feature = "parity-fixtures")]
include!(concat!(env!("OUT_DIR"), "/parity_fixtures.rs"));
#[cfg(test)]
pub(crate) use resource_load::load_resources_skip_lang;
#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) use resource_load::{load_resources, load_resources_uncached};
#[cfg(all(test, feature = "client"))]
pub(crate) use sunrise_client_gameplay::game::client_side::test_key_codes::{
    drop_held_behind_dialog, gameplay_has_keyboard, glfw_button, glfw_modifiers, keyboard_button,
};
#[cfg(all(test, feature = "client"))]
pub(crate) use sunrise_client_gameplay::hud_gates::{block_outline_drawn, debug_crosshair_drawn};
#[path = "../benchmark_retention.rs"]
pub(crate) mod benchmark_retention;
#[cfg(test)]
#[path = "game/modding/container_loot_table_tests.rs"]
mod container_loot_table_tests;
#[cfg(all(test, feature = "client"))]
#[path = "game/network/remote_mob_data/frog_variant_meta_tests.rs"]
mod frog_variant_meta_tests;
#[cfg(all(test, feature = "client"))]
#[path = "game/modding/inventory_menu_parts_tests.rs"]
mod inventory_menu_parts_tests;
#[cfg(all(test, feature = "client"))]
#[path = "game/modding/native_datapack_values_tests.rs"]
mod native_datapack_values_tests;
#[cfg(all(test, feature = "client"))]
#[path = "game/modding/native_living_model_posed_tests.rs"]
mod native_living_model_posed_tests;
#[cfg(all(test, feature = "client"))]
#[path = "game/modding/native_player_post_effects_tests.rs"]
mod native_player_post_effects_tests;
#[cfg(all(test, feature = "client"))]
#[path = "game/interface/pack_layer_frame_tests.rs"]
mod pack_layer_frame_tests;
#[cfg(all(test, feature = "client"))]
#[path = "game/interface/pack_tag_id_frame_tests.rs"]
mod pack_tag_id_frame_tests;
#[cfg(test)]
#[path = "game/modding/quiet_write_tests.rs"]
mod quiet_write_tests;
#[path = "../server_startup_settings.rs"]
mod server_startup_settings;
#[cfg(any(test, feature = "client"))]
use crate::settings::Settings;
#[cfg(feature = "client")]
use sunrise_client_gameplay::game::client_side::activity;
#[cfg(feature = "client")]
use sunrise_client_gameplay::game::client_side::launch_options_client::read_client_auth;
#[cfg(feature = "client")]
use sunrise_client_gameplay::game::client_side::loading_screen::run_event_loop;
#[cfg(feature = "client")]
use sunrise_client_gameplay::game::client_side::loading_screen::unclean_start_recovery;
#[cfg(feature = "client")]
use sunrise_client_gameplay::game::client_side::loading_window::start_client_game;
#[cfg(feature = "client")]
use sunrise_client_gameplay::game::client_side::narrator;
// Starling: Android asks for the game files on its setup screen (no preflight there).
#[cfg(all(feature = "client", not(target_os = "android")))]
use sunrise_client_gameplay::game::client_side::no_resources;
#[cfg(feature = "client")]
use sunrise_client_gameplay::game::client_side::resource_load_client::StartupLoadContext;
#[cfg(feature = "client")]
use sunrise_client_gameplay::game::client_side::resource_load_client::load_resources_sync;
#[cfg(feature = "client")]
use sunrise_client_gameplay::game::client_side::resource_loader::run_loading;
#[cfg(feature = "client")]
use sunrise_client_gameplay::game::client_side::{mods_client, packs::startup_root};
#[cfg(feature = "client")]
use sunrise_client_lib::audio::Audio;
#[cfg(feature = "client")]
use sunrise_gameplay::game::server_side::integrated::{
    run_component_harness_on_server, serve_with_ticket_activation,
};
use sunrise_gameplay::game::server_side::{
    loading_server::{configure_launch_spans, start_dedicated_game},
    resource_load_server::load_resources_server,
};
use sunrise_gameplay_common::game::api_values::package_snapshot;
use sunrise_gameplay_common::game::native_hooks::bounce_restitution::install_block_contact_hooks;
use sunrise_gameplay_common::game::pack_discovery::data_packs;

#[cfg(test)]
#[path = "game/mobs/allay_jukebox_source_tests.rs"]
mod allay_jukebox_source_tests;
#[cfg(test)]
#[path = "game/mobs/allay_pickup_cooldown_tests.rs"]
mod allay_pickup_cooldown_tests;
#[cfg(test)]
#[path = "game/modding/attachment_instruction_bench.rs"]
mod attachment_instruction_bench;
#[cfg(test)]
#[path = "game/modding/baked_model_keys_tests.rs"]
mod baked_model_keys_tests;
#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "game/blocks/block_entity_reach_draw_tests.rs"]
pub(crate) mod block_entity_reach_draw_tests;
#[cfg(test)]
#[path = "game/blocks/block_part_tool_tests.rs"]
mod block_part_tool_tests;
#[cfg(test)]
#[path = "game/entities/boat_refind_tests.rs"]
mod boat_refind_tests;
#[cfg(test)]
#[path = "game/items/bundle_use_tests.rs"]
mod bundle_use_tests;
#[cfg(test)]
#[path = "game/interface/camera_submersion_tests.rs"]
mod camera_submersion_tests;
#[cfg(test)]
#[path = "game/blocks/clone_block_ticks_tests.rs"]
mod clone_block_ticks_tests;
#[cfg(test)]
#[path = "game/modding/consume_effect_dispatch_tests.rs"]
mod consume_effect_dispatch_tests;
#[cfg(test)]
#[path = "game/modding/consume_effect_incarnation_tests.rs"]
mod consume_effect_incarnation_tests;
#[cfg(test)]
#[path = "game/interface/contained_fluid_tests.rs"]
mod contained_fluid_tests;
#[cfg(test)]
#[path = "game/mobs/conversion_place_tests.rs"]
mod conversion_place_tests;
#[cfg(test)]
#[path = "game/runtime/core_tests.rs"]
mod core_tests;
#[cfg(test)]
#[path = "game/modding/crafting_recipe_kind_tests.rs"]
mod crafting_recipe_kind_tests;
#[cfg(test)]
#[path = "game/interface/create_fluid_source_tests.rs"]
mod create_fluid_source_tests;
#[cfg(test)]
#[path = "game/items/creator_mod_id_tests.rs"]
mod creator_mod_id_tests;
#[cfg(test)]
#[path = "game/interface/crop_grow_tests.rs"]
mod crop_grow_tests;
#[cfg(test)]
#[path = "game/entities/cushion_refind_tests.rs"]
mod cushion_refind_tests;
#[cfg(test)]
#[path = "game/modding/data_map_daily_proofs_tests.rs"]
mod data_map_daily_proofs_tests;
#[cfg(test)]
#[path = "game/modding/declared_vegetation_tests.rs"]
mod declared_vegetation_tests;
#[cfg(test)]
#[path = "game/blocks/dispense_container_tests.rs"]
mod dispense_container_tests;
#[cfg(test)]
#[path = "game/items/dropped_by_player_tests.rs"]
mod dropped_by_player_tests;
#[cfg(test)]
#[path = "game/world/dynamic_light_emission_tests.rs"]
mod dynamic_light_emission_tests;
#[cfg(test)]
#[path = "game/world/early_game_rules_tests.rs"]
mod early_game_rules_tests;
#[cfg(test)]
#[path = "game/blocks/empty_contents_tests.rs"]
mod empty_contents_tests;
#[cfg(test)]
#[path = "game/interface/enderman_placement_tests.rs"]
mod enderman_placement_tests;
#[cfg(test)]
#[path = "game/entities/entity_inside_tests.rs"]
mod entity_inside_tests;
#[cfg(test)]
#[path = "game/mobs/equipment_tick_tests.rs"]
mod equipment_tick_tests;
#[cfg(test)]
#[path = "game/interface/experience_points_tests.rs"]
mod experience_points_tests;
#[cfg(test)]
#[path = "game/runtime/falling_air_tick_tests.rs"]
mod falling_air_tick_tests;
#[cfg(test)]
#[path = "game/entities/falling_tick_tests.rs"]
mod falling_tick_tests;
#[cfg(test)]
#[path = "game/blocks/fertile_part_tests.rs"]
mod fertile_part_tests;
#[cfg(test)]
#[path = "game/interface/fluid_interaction_tests.rs"]
mod fluid_interaction_tests;
#[cfg(all(test, feature = "client"))]
#[path = "game/network/remote/frozen_screen_effects_tests.rs"]
mod frozen_screen_effects_tests;
#[cfg(test)]
#[path = "game/items/glide_wear_tests.rs"]
mod glide_wear_tests;
#[cfg(test)]
#[path = "game/modding/gui_gradient_tests.rs"]
mod gui_gradient_tests;
#[cfg(test)]
#[path = "game/entities/hanging_refind_tests.rs"]
mod hanging_refind_tests;
#[cfg(test)]
#[path = "game/modding/initial_client_models_tests.rs"]
mod initial_client_models_tests;
#[cfg(test)]
#[path = "game/mobs/invulnerable_time_tests.rs"]
mod invulnerable_time_tests;
#[cfg(test)]
#[path = "game/items/item_attack_tests.rs"]
mod item_attack_tests;
#[cfg(test)]
#[path = "game/items/item_interact_mob_tests.rs"]
mod item_interact_mob_tests;
#[cfg(test)]
#[path = "game/items/item_menu_parts_tests.rs"]
mod item_menu_parts_tests;
#[cfg(all(test, feature = "client"))]
#[path = "game/items/item_name_tests.rs"]
mod item_name_tests;
#[cfg(test)]
#[path = "game/modding/item_particle_send_tests.rs"]
mod item_particle_send_tests;
#[cfg(test)]
#[path = "game/interface/item_slot_command_tests.rs"]
mod item_slot_command_tests;
#[cfg(test)]
#[path = "game/entities/kill_die_cancel_tests.rs"]
mod kill_die_cancel_tests;
#[cfg(test)]
#[path = "game/mobs/last_hurt_by_mob_tests.rs"]
mod last_hurt_by_mob_tests;
#[cfg(test)]
#[path = "game/entities/lightning_bolt_uniform_tests.rs"]
mod lightning_bolt_uniform_tests;
#[cfg(test)]
#[path = "game/entities/lightning_item_tests.rs"]
mod lightning_item_tests;
#[cfg(test)]
#[path = "game/entities/mannequin_save_tests.rs"]
mod mannequin_save_tests;
#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "game/mobs/mob_discard_tests.rs"]
mod mob_discard_tests;
#[cfg(test)]
#[path = "game/world/mob_hurt_cooldown_tests.rs"]
mod mob_hurt_cooldown_tests;
#[cfg(test)]
#[path = "game/mobs/mob_landing_support_tests.rs"]
mod mob_landing_support_tests;
#[cfg(test)]
#[path = "game/modding/native_biome_tag_tests.rs"]
mod native_biome_tag_tests;
#[cfg(test)]
#[path = "game/modding/native_block_class_tests.rs"]
mod native_block_class_tests;
#[cfg(test)]
#[path = "game/modding/native_block_use_criteria_tests.rs"]
mod native_block_use_criteria_tests;
#[cfg(test)]
#[path = "game/modding/native_capability_cache_tests.rs"]
mod native_capability_cache_tests;
#[cfg(test)]
#[path = "game/modding/native_chunk_relight_tests.rs"]
mod native_chunk_relight_tests;
#[cfg(test)]
#[path = "game/modding/native_command_completion_tests.rs"]
mod native_command_completion_tests;
#[cfg(test)]
#[path = "game/modding/native_datafix_tests.rs"]
mod native_datafix_tests;
#[cfg(test)]
#[path = "game/modding/native_dynamic_textures_tests.rs"]
mod native_dynamic_textures_tests;
#[cfg(test)]
#[path = "game/modding/native_entity_layers_tests.rs"]
mod native_entity_layers_tests;
#[cfg(test)]
#[path = "game/modding/native_entity_renderers_tests.rs"]
mod native_entity_renderers_tests;
#[cfg(test)]
#[path = "game/modding/native_explosion_destroy_tests.rs"]
mod native_explosion_destroy_tests;
#[cfg(test)]
#[path = "game/modding/native_explosion_resistance_tests.rs"]
mod native_explosion_resistance_tests;
#[cfg(all(test, feature = "client"))]
#[path = "game/modding/native_falling_tests.rs"]
mod native_falling_tests;
#[cfg(test)]
#[path = "game/modding/native_fire_odds_tests.rs"]
mod native_fire_odds_tests;
#[cfg(test)]
#[path = "game/modding/native_give_stack_tests.rs"]
mod native_give_stack_tests;
#[cfg(test)]
#[path = "game/modding/native_held_out_tests.rs"]
mod native_held_out_tests;
#[cfg(test)]
#[path = "game/modding/native_hover_name_tests.rs"]
mod native_hover_name_tests;
#[cfg(test)]
#[path = "game/modding/native_humanoid_setup_anim_tests.rs"]
mod native_humanoid_setup_anim_tests;
#[cfg(test)]
#[path = "game/modding/native_ignited_by_lava_tests.rs"]
mod native_ignited_by_lava_tests;
#[cfg(test)]
#[path = "game/modding/native_is_fire_source_tests.rs"]
mod native_is_fire_source_tests;
#[cfg(test)]
#[path = "game/modding/native_is_piglin_currency_tests.rs"]
mod native_is_piglin_currency_tests;
#[cfg(test)]
#[path = "game/modding/native_item_bundle_tests.rs"]
mod native_item_bundle_tests;
#[cfg(test)]
#[path = "game/modding/native_knockback_credit_site_tests.rs"]
mod native_knockback_credit_site_tests;
#[cfg(test)]
#[path = "game/modding/native_level_block_states_tests.rs"]
mod native_level_block_states_tests;
#[cfg(test)]
#[path = "game/modding/native_level_bonemeal_tests.rs"]
mod native_level_bonemeal_tests;
#[cfg(test)]
#[path = "game/modding/native_level_move_entities_tests.rs"]
mod native_level_move_entities_tests;
#[cfg(test)]
#[path = "game/modding/native_live_holder_tests.rs"]
mod native_live_holder_tests;
#[cfg(test)]
#[path = "game/modding/native_living_renderers_tests.rs"]
mod native_living_renderers_tests;
#[cfg(test)]
#[path = "game/modding/native_push_entities_up_tests.rs"]
mod native_push_entities_up_tests;

#[cfg(test)]
#[path = "game/modding/native_living_travel_sweep_tests.rs"]
mod native_living_travel_sweep_tests;
#[cfg(test)]
#[path = "game/modding/native_makes_piglins_neutral_tests.rs"]
mod native_makes_piglins_neutral_tests;
#[cfg(test)]
#[path = "game/modding/native_mob_navigation_flags_tests.rs"]
mod native_mob_navigation_flags_tests;
#[cfg(test)]
#[path = "game/modding/native_on_caught_fire_tests.rs"]
mod native_on_caught_fire_tests;
#[cfg(test)]
#[path = "game/modding/native_part_tables_tests.rs"]
mod native_part_tables_tests;
#[cfg(test)]
#[path = "game/modding/native_place_feature_tests.rs"]
mod native_place_feature_tests;
#[cfg(test)]
#[path = "game/modding/native_player_disconnect_tests.rs"]
mod native_player_disconnect_tests;
#[cfg(test)]
#[path = "game/modding/native_player_persistent_data_tests.rs"]
mod native_player_persistent_data_tests;
#[cfg(test)]
#[path = "game/modding/native_player_place_tests.rs"]
mod native_player_place_tests;
#[cfg(test)]
#[path = "game/modding/native_player_respawn_tests.rs"]
mod native_player_respawn_tests;
#[cfg(test)]
#[path = "game/modding/native_registry_entries_tests.rs"]
mod native_registry_entries_tests;
#[cfg(test)]
#[path = "game/modding/native_registry_history_tests.rs"]
mod native_registry_history_tests;
#[cfg(test)]
#[path = "game/modding/native_registry_processor_tests.rs"]
mod native_registry_processor_tests;
#[cfg(test)]
#[path = "game/modding/native_requires_tool_tests.rs"]
mod native_requires_tool_tests;
#[cfg(test)]
#[path = "game/modding/native_server_max_players_tests.rs"]
mod native_server_max_players_tests;
#[cfg(test)]
#[path = "game/modding/native_smoke_source_tests.rs"]
mod native_smoke_source_tests;
#[cfg(test)]
#[path = "game/modding/native_sound_seed_tests.rs"]
mod native_sound_seed_tests;
#[cfg(test)]
#[path = "game/modding/native_text_json_tests.rs"]
mod native_text_json_tests;
#[cfg(test)]
#[path = "game/modding/native_tnt_renderers_tests.rs"]
mod native_tnt_renderers_tests;
#[cfg(test)]
#[path = "game/interface/neighbor_notify_tests.rs"]
mod neighbor_notify_tests;
#[cfg(test)]
#[path = "game/modding/orb_merge_tests.rs"]
mod orb_merge_tests;
#[cfg(test)]
#[path = "game/entities/orb_score_store_tests.rs"]
mod orb_score_store_tests;
#[cfg(test)]
#[path = "game/modding/payload_bundle_end_to_end_tests.rs"]
mod payload_bundle_end_to_end_tests;
#[cfg(test)]
#[path = "game/items/player_destroy_item_tests.rs"]
mod player_destroy_item_tests;
#[cfg(test)]
#[path = "game/modding/player_equipment_change_tests.rs"]
mod player_equipment_change_tests;
#[cfg(test)]
#[path = "game/network/player_kill_credit_tests.rs"]
mod player_kill_credit_tests;
#[cfg(test)]
#[path = "game/world/portal_ticking_tests.rs"]
mod portal_ticking_tests;
#[cfg(test)]
#[path = "game/modding/published_collision_mob_tests.rs"]
mod published_collision_mob_tests;
#[cfg(test)]
#[path = "game/modding/published_shape_game_tests.rs"]
mod published_shape_game_tests;
#[cfg(test)]
#[path = "game/blocks/random_order_tests.rs"]
mod random_order_tests;
#[cfg(test)]
#[path = "game/network/remote_mob_use_tests.rs"]
mod remote_mob_use_tests;
#[cfg(test)]
#[path = "game/blocks/respawn_position_tests.rs"]
mod respawn_position_tests;
#[cfg(test)]
#[path = "game/world/save_format_tests.rs"]
mod save_format_tests;
#[cfg(test)]
#[path = "game/administration/setblock_order_tests.rs"]
mod setblock_order_tests;
#[cfg(test)]
#[path = "game/modding/slot_pickup_tests.rs"]
mod slot_pickup_tests;
#[cfg(test)]
#[path = "game/modding/soil_query_guard_tests.rs"]
mod soil_query_guard_tests;
#[cfg(test)]
#[path = "game/mobs/spawn_yaw_tests.rs"]
mod spawn_yaw_tests;
#[cfg(test)]
#[path = "game/interface/stand_equipment_change_tests.rs"]
mod stand_equipment_change_tests;
#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "game/entities/stand_low_health_tests.rs"]
mod stand_low_health_tests;
#[cfg(test)]
#[path = "game/modding/start_riding_refusal_tests.rs"]
mod start_riding_refusal_tests;
#[cfg(test)]
#[path = "game/interface/state_at_viewpoint_tests.rs"]
mod state_at_viewpoint_tests;
#[cfg(test)]
#[path = "game/runtime/stateful_block_entity_tests.rs"]
mod stateful_block_entity_tests;
#[cfg(test)]
#[path = "game/mobs/sulfur_prime_phase_tests.rs"]
mod sulfur_prime_phase_tests;
#[cfg(test)]
#[path = "game/blocks/waxing_tests.rs"]
mod waxing_tests;
#[cfg(test)]
#[path = "game/interface/world_fluid_tests.rs"]
mod world_fluid_tests;

fn profile_resolver() -> Box<dyn sunrise_level::profile_lookup::ProfileResolver> {
    Box::new(sunrise_server_profiles_http::CachedProfileResolver::new())
}

fn session_verifier() -> sunrise_sim::lan::SessionVerifier {
    Arc::new(|name, digest, ip| {
        sunrise_server_profiles_http::has_joined(name, digest, ip)
            .map(|opt| {
                opt.map(|p| sunrise_sim::lan::VerifiedSession {
                    uuid: p.uuid,
                    properties: p.properties,
                })
            })
            .map_err(|_| sunrise_sim::lan::SessionVerifyError::Unavailable)
    })
}

fn dedicated_services() -> dedicated::Services {
    dedicated::Services {
        find_name: |name| {
            sunrise_server_profiles_http::find_by_name(
                &sunrise_server_files::profiles::discovery_url(),
                name,
            )
        },
        find_id: |id| {
            sunrise_server_profiles_http::find_by_id(
                &sunrise_server_files::profiles::discovery_url(),
                id,
            )
        },
        profile_keys: || {
            let discovery = sunrise_server_files::profiles::discovery_url();
            sunrise_server_profiles_http::fetch_profile_key_keys(&discovery)
                .map(|keys| keys.player_certificate_keys)
                .unwrap_or_else(|e| {
                    ::log::error!("{e}");
                    Vec::new()
                })
        },
        verify_session: session_verifier(),
    }
}

/// The settings a launch starts with, read once by its role's reader.
enum StartupSettings {
    /// A desktop game's (`Settings::load`).
    #[cfg(feature = "client")]
    Desktop(Box<Settings>),
    /// A dedicated server's, read as every server build reads them.
    Server(
        sunrise_level::sim_settings::SimSettings,
        server_startup_settings::Workers,
    ),
}

impl StartupSettings {
    /// A dedicated server reads them as a server build does, in every build; any other role as the desktop does.
    fn load(role: execution_role::ExecutionRole, path: &std::path::Path) -> Self {
        #[cfg(feature = "client")]
        if !role.is_dedicated_server() {
            return Self::Desktop(Box::new(Settings::load(path)));
        }
        #[cfg(not(feature = "client"))]
        let _ = role;
        let (settings, workers) = server_startup_settings::load(path);
        Self::Server(settings, workers)
    }

    fn mods(&self) -> &sunrise_mod_package::mod_list::ModList {
        match self {
            #[cfg(feature = "client")]
            Self::Desktop(settings) => &settings.mods,
            Self::Server(settings, _) => &settings.mods,
        }
    }
}

pub(crate) fn run_with(
    options: Options,
    native: sunrise_mod_package::runtime::Runtime,
) -> Result<()> {
    #[cfg(feature = "client")]
    let read_auth = Some(read_client_auth as fn(&mut Options));
    #[cfg(not(feature = "client"))]
    let read_auth = None;
    // /pregen is an extra, so without `sunrise-extras` `--pregen` is ignored.
    #[cfg(not(feature = "sunrise-extras"))]
    let options = {
        let mut options = options;
        if options.pregen {
            eprintln!("Sunrise: --pregen is a Sunrise extra, and this build has none: ignored.");
            options.pregen = false;
        }
        options
    };
    let mut options = Options::read(options, read_auth)?;
    #[cfg(feature = "client")]
    {
        options.read_creation_packs =
            Some(sunrise_gameplay::game::creation_packs::read_creation_packs);
    }
    #[cfg(not(feature = "client"))]
    if !options.execution_role.is_dedicated_server() {
        return Err("this binary was built without the `client` feature; pass --dedicated".into());
    }
    options.mods.native = Arc::new(native);
    #[cfg(feature = "client")]
    if options.mods.installation_side != sunrise_mod_package::manifest::Side::Server {
        options.mods.content_materializer =
            Some(sunrise_client::mod_content_client::resolved_resources);
    }
    if options.execution_role == execution_role::ExecutionRole::DedicatedServer
        && !dedicated::preflight(&mut options)?
    {
        return Ok(());
    }
    install_block_contact_hooks();
    // Before any worker starts: on Linux they go behind the server thread
    // and the render thread.
    sunrise_threads::put_helpers_behind();
    if options.execution_role.is_client() {
        // The render thread, like the server thread, ahead of the workers on
        // macOS and Windows. While terrain loads, the workers
        // (sunrise_threads::jobs) and other programs outnumber the cores, and a frame that gave its core up (in a GPU submit) waited
        // 10 to 200 ms to get one back.
        sunrise_threads::favour_current();
    }
    // A dedicated server too: vanilla's "Server Shutdown Thread" (`DedicatedServer.initServer`'s
    // shutdown hook) halts the server and saves its players and levels on SIGTERM, SIGINT or SIGHUP.
    if options.execution_role.is_client()
        || options.execution_role == execution_role::ExecutionRole::DedicatedServer
    {
        sunrise_threads::catch_stop_signals();
    }
    let started = Instant::now();
    // A dedicated server times its spans always, so its slow ring holds the steps of a lag spike (microseconds a tick).
    if options.spikes.is_none()
        && options.execution_role == execution_role::ExecutionRole::DedicatedServer
    {
        options.spikes = Some(dedicated::SLOW_TICK_MS);
    }
    configure_launch_spans(options.spikes.is_some());
    // A player who allows performance statistics also says what their slow frames spent their
    // time in: this thread, which draws the frames, times its steps (wall time only).
    if options.execution_role.is_client()
        && sunrise_telemetry::Consent::load(&sunrise_level::logging::game_home())
            .allows(sunrise_telemetry::Kind::Perf)
    {
        sunrise_level::spans::record_here(true);
    }
    #[cfg(feature = "client")]
    let startup_capture = options
        .benchmark_profile
        .filter(|profile| profile.startup && options.execution_role.is_client())
        .map(|profile| {
            let mut capture = sunrise_client::client_perf::StartupCapture::start(
                &sunrise_gameplay_common::game::profile_capture_common::reports_dir(),
                options
                    .spikes
                    .unwrap_or(sunrise_client::client_perf::SLOW_FRAME_MS),
                profile.threads,
                sunrise_sim::perf_types::GpuSwitch::Off,
            )?;
            capture.mark("startup.resources.begin");
            Ok::<_, std::io::Error>(capture)
        })
        .transpose()?;
    let vanilla_root = options.resources.clone();
    // Saves from before 1.13 upgrade with vanilla's tables, prepared from the player's jar.
    sunrise_world::datafix::set_resources(
        &std::path::absolute(&vanilla_root).unwrap_or_else(|_| vanilla_root.clone()),
    );
    // Starling (#474): resources from an older preparer are prepared again, not half loaded.
    #[cfg(target_os = "android")]
    if options.execution_role.is_client() {
        sunrise_client_lib::preparer::set_aside_stale(&vanilla_root);
    }
    // Android has no launcher to start from: the setup screen asks for the game files instead.
    #[cfg(not(target_os = "android"))]
    let preparation = match preflight_resources(
        &vanilla_root,
        sunrise_hooks::engine::get_the_game(),
        options.execution_role.is_dedicated_server(),
    ) {
        Ok(profile) => profile,
        Err(error) => {
            // Keep the introductory GUI for an installation with no manifest.
            // A present but unusable preparation needs the exact re-prepare error.
            if !options.offscreen
                && !synchronous_startup(&options)
                && !vanilla_root
                    .join(sunrise_core::prepared_profile::MANIFEST)
                    .is_file()
            {
                log::error!("Sunrise: {error}");
                #[cfg(feature = "client")]
                {
                    let settings = Settings::load(&sunrise_gameplay_common::game::options_path());
                    return no_resources::show(&vanilla_root, &settings);
                }
            }
            return Err(error.into());
        }
    };
    // Starling: what Android's setup screen prepares is the full client's.
    #[cfg(target_os = "android")]
    let preparation = sunrise_core::prepared_profile::Profile::Full;
    // Bedrock's touch buttons, fetched from Mojang once (bedrock_touch.rs) where the resources
    // came without them (prepared on a computer, or no network then): drawn from the next start,
    // or this one's if they come before its GUI atlas.
    #[cfg(target_os = "android")]
    if options.execution_role.is_client()
        && vanilla_root.join("sunrise-resources.json").is_file()
        && let Err(e) = sunrise_client_lib::android_control_assets::fetch(&vanilla_root, |_, _| {})
    {
        log::warn!("Original Android control textures: {e}");
    }
    #[cfg(feature = "client")]
    if options.execution_role.is_client()
        && !sunrise_client_lib::bedrock_touch::present(&vanilla_root)
    {
        let root = vanilla_root.clone();
        let _ = std::thread::Builder::new()
            .name("bedrock touch".into())
            .spawn(move || sunrise_client_lib::bedrock_touch::fetch_logged(&root));
    }
    let options_txt = sunrise_gameplay_common::game::options_path();
    #[cfg(target_os = "android")]
    let first_start = !options_txt.exists();
    #[allow(unused_mut)]
    let mut startup = StartupSettings::load(options.execution_role, &options_txt);
    #[cfg(target_os = "android")]
    if let StartupSettings::Desktop(early_settings) = &mut startup {
        // A phone's first start: settings for what it can take, saved before anything reads them.
        #[cfg(target_os = "android")]
        if first_start && let Some(tier) = sunrise_client_lib::system_stats::Tier::here() {
            sunrise_client_lib::graphics::apply_mobile_defaults(tier, early_settings);
            early_settings.save(&options_txt);
            log::info!(
                "Sunrise: first start on a {} tier device: render distance {}, resolution {}%",
                tier.name(),
                early_settings.render_distance,
                early_settings.sunrise.resolution_scale
            );
        }
        // A phone that started before every tier began at the window's own size (graphics.rs
        // `apply_mobile_defaults`): the 70% or 85% its first start saved goes to 100, once. The marker
        // in the app's own files is written on a first start too, so a scale picked later stays.
        #[cfg(target_os = "android")]
        if let Some(private) = std::env::var_os("SUNRISE_PRIVATE") {
            let marker = std::path::Path::new(&private).join("resolution-scale-lifted");
            if !marker.exists() {
                if !first_start
                    && sunrise_client_lib::graphics::lift_old_mobile_resolution(early_settings)
                {
                    early_settings.save(&options_txt);
                    log::info!("Sunrise: resolution scale from an old phone default to 100%");
                }
                if let Err(e) = std::fs::write(&marker, b"") {
                    log::warn!("Sunrise: {}: {e}", marker.display());
                }
            }
        }
    }
    options.mods.capture_code_switches(&startup.mods().disabled);
    // Starling: the mods adding blocks or items are those of the world a restart was made for, or
    // the last world's (world_content.rs), so a world plays with the set it was made with.
    let game_dir = std::env::current_dir()?;
    let enabled = &startup.mods().enabled;
    #[cfg(feature = "client")]
    let content_set = if options.execution_role.is_dedicated_server() {
        enabled.clone()
    } else {
        sunrise_client_gameplay::game::client_side::world_content::start_set(
            &game_dir,
            enabled,
            &options.mods.dev,
        )
    };
    #[cfg(not(feature = "client"))]
    let content_set = enabled.clone();
    options.mods.select(&game_dir, &content_set);
    // Reconcile again once selected content packages are known so content dependents also keep
    // their required built-ins enabled during startup admission.
    options.mods.capture_code_switches(&startup.mods().disabled);
    mods::validate_startup_packages(&options.mods)?;
    let jar_store = sunrise_level::logging::game_home().join("jars");
    let admission = options.mods.admit_startup_packages(&jar_store)?;
    package_snapshot::install_packages(admission.native_packages(), admission.content_packages())?;
    let instance_dir = sunrise_gameplay_common::game::option_paths::game_dir();
    if let Err(error) = sunrise_gameplay_common::game::native_hooks::config_dir(&instance_dir) {
        log::warn!("Sunrise: config folder: {error}");
    }
    mods::install_registration_data(
        &vanilla_root,
        instance_dir,
        mods::runtime_files::sources(&options.mods),
        mods::package_files::sources(&admission),
    )?;
    {
        sunrise_gameplay_common::game::part_admission::admit_parts(mod_api::__private::mods())?;
        // The structure types those mods registered, handed to the engine before
        // any world opens, as its StructureRegistry reads them.
        if sunrise_world::worldgen::structure::mod_types::install_mod_structure_types(
            native_structure_types::installed_structure_types(),
        )
        .is_err()
        {
            log::warn!("Mod structure types already installed; keeping the first table");
        }
        // Their pool element types, before any world decodes its template pools.
        if sunrise_world::worldgen::structure::mod_elements::install_mod_pool_element_types(
            native_pool_elements::installed_pool_element_types(),
        )
        .is_err()
        {
            log::warn!("Mod pool element types already installed; keeping the first table");
        }
        if sunrise_world::worldgen::structure::mod_processors::install_mod_structure_processor_types(
            native_structure_processors::installed_structure_processor_types(),
        )
        .is_err()
        {
            log::warn!("Mod structure processor types already installed; keeping the first table");
        }
        if sunrise_world::worldgen::mod_rule_tests::install_mod_rule_test_types(
            native_rule_tests::installed_rule_test_types(),
        )
        .is_err()
        {
            log::warn!("Mod rule test types already installed; keeping the first table");
        }
        if sunrise_world::worldgen::mod_rule_tests::install_mod_pos_rule_test_types(
            native_rule_tests::installed_pos_rule_test_types(),
        )
        .is_err()
        {
            log::warn!("Mod position rule test types already installed; keeping the first table");
        }
        // Their feature types, before any world decodes its configured features.
        if sunrise_world::worldgen::mod_features::install_mod_feature_types(
            native_feature_types::installed_feature_types(),
        )
        .is_err()
        {
            log::warn!("Mod feature types already installed; keeping the first table");
        }
        if sunrise_world::worldgen::placement::mod_placements::install_mod_placement_modifier_types(
            native_placement_modifiers::installed_placement_modifier_types(),
        )
        .is_err()
        {
            log::warn!("Mod placement modifier types already installed; keeping the first table");
        }
        // The levels they registered, below the data packs of every world opened.
        if sunrise_world::worldgen::overrides::install_mod_dimensions(
            native_dimensions::installed_dimensions(),
        )
        .is_err()
        {
            log::warn!("Mod dimensions already installed; keeping the first table");
        }
        // Their chunk generators and biome sources, which those levels' and the packs' stems name.
        native_chunk_generator::install();
        native_biome_source::install();
        mods::register_components(&vanilla_root)?;
        sunrise_sim::item_sync::install_consume_effect_codecs()?;
        #[cfg(feature = "client")]
        mods_client::register_standalone_models(options.execution_role);
        #[cfg(feature = "client")]
        mods_client::register_layer_definitions(options.execution_role, &vanilla_root)?;
        #[cfg(feature = "client")]
        mods_client::register_debug_entries(options.execution_role);
        #[cfg(feature = "client")]
        mods_client::register_gui_layers(options.execution_role);
        #[cfg(feature = "client")]
        mods_client::register_client_tooltip_component_factories(options.execution_role);
        mods::register_map_decoration_types();
        #[cfg(feature = "client")]
        mods_client::register_range_select_item_model_properties(options.execution_role);
        #[cfg(feature = "client")]
        mods_client::register_select_item_model_properties(options.execution_role);
        #[cfg(feature = "client")]
        mods_client::register_resource_sources(options.execution_role);
        sunrise_gameplay::game::mods::register_enchantment_effects();
        #[cfg(feature = "client")]
        mods_client::register_client_presentations(options.execution_role, &vanilla_root)?;
        #[cfg(feature = "client")]
        mods_client::register_meshing(options.execution_role);
        #[cfg(feature = "client")]
        mods_client::register_particles(options.execution_role)?;
        mods::freeze_declarations();
    }
    // Starling keeps the graphics screen built in, so the saved graphics settings always apply:
    // a mod's render-controls registration is still collected, but gates nothing.
    #[cfg(feature = "client")]
    if let StartupSettings::Desktop(_) = &startup
        && options.execution_role.is_client()
    {
        let _ = mods_client::register_render_controls(options.execution_role);
    }
    // Minecraft.<init>: read the last start's flag, then mark this one as not
    // finished until onGameLoadFinished. A dedicated server has no options.txt.
    #[cfg(feature = "client")]
    if let StartupSettings::Desktop(early_settings) = &mut startup
        && options.execution_role.is_client()
    {
        if unclean_start_recovery(early_settings) {
            log::warn!(
                "Detected unexpected shutdown during last game startup: resetting fullscreen mode"
            );
        }
        early_settings.file.set(
            "startedCleanly",
            sunrise_client::options_file::V::Bool(false),
        );
        early_settings.save(&options_txt);
    }
    // Minecraft's constructor opens the narrator; a server has none.
    #[cfg(feature = "client")]
    if let StartupSettings::Desktop(early_settings) = &startup
        && options.execution_role.is_client()
    {
        narrator::start(early_settings);
    }
    // Someone is playing: the anonymous ping behind the launcher's "N playing now", and the
    // official server in their list (servers.dat in the game folder, the working directory). Not
    // for a server, a benchmark, a run that quits by itself, a harness's fixture or a run that
    // sunrise-ctl drives: those start in a source checkout and wrote the list there.
    if !options.offscreen && !synchronous_startup(&options) {
        let version = benchmark_retention::version();
        let game_dir = sunrise_level::logging::player_dir();
        sunrise_hooks::engine::started(&sunrise_hooks::Started::new(&version, &game_dir));
    }
    // A game window's hooks (Discord's presence): never for a server.
    #[cfg(feature = "client")]
    activity::client_started(&options);
    // Snapshots of derived tables live in the game folder (or its private
    // half), never beside the shared resources.
    Behaviours::set_cache_dir(sunrise_level::logging::cache_dir());
    let ticket_activation = crate::entry::ticket_activation();
    let (settings, workers) = match startup {
        #[cfg(feature = "client")]
        StartupSettings::Desktop(early_settings) => {
            return run_desktop(
                options,
                *early_settings,
                vanilla_root,
                started,
                startup_capture,
            );
        }
        StartupSettings::Server(settings, workers) => (settings, workers.count()),
    };
    let base = mods::content_root(&vanilla_root, &options.mods)?;
    let root = match preparation {
        sunrise_core::prepared_profile::Profile::Full => base,
        sunrise_core::prepared_profile::Profile::Server => base.with_server_profile(),
    };
    let prepared_root = root.prepared().to_path_buf();
    let (resources, pack) = load_resources_server(
        root,
        data_packs(&options.mods),
        &vanilla_root,
        &settings,
        workers,
        started,
        &options.mods,
        &Progress::new(),
        cfg!(feature = "client"),
    )?;
    options.resources = prepared_root;
    start_dedicated_game(
        &resources,
        pack,
        options,
        vanilla_root,
        settings,
        started,
        None,
        dedicated_services(),
        profile_resolver,
        benchmark_retention::keep_benchmark,
        ticket_activation,
    )
}

/// A desktop launch after the shared startup steps: the loading screen, or the synchronous load and the game.
#[cfg(feature = "client")]
fn run_desktop(
    mut options: Options,
    mut early_settings: Settings,
    vanilla_root: std::path::PathBuf,
    started: Instant,
    mut startup_capture: Option<sunrise_client::client_perf::StartupCapture>,
) -> Result<()> {
    let serve_integrated: sunrise_gameplay_common::game::integrated_link::Serve =
        |res, pack, options, settings, launch, flags, tasks, ready, resolver| {
            serve_with_ticket_activation(
                res,
                pack,
                options,
                settings,
                launch,
                flags,
                tasks,
                ready,
                resolver,
                crate::entry::ticket_activation(),
            )
        };
    // Android's windowed harnesses need the same early adapter discovery as a
    // normal launch: packing before the window opens cannot know the GPU limit.
    let android_windowed = cfg!(target_os = "android")
        && options.execution_role.is_client()
        && !options.headless
        && !options.offscreen;
    if !synchronous_startup(&options) || android_windowed {
        return run_loading(
            options,
            early_settings,
            vanilla_root,
            None,
            started,
            serve_integrated,
            run_component_harness_on_server,
            session_verifier(),
            profile_resolver,
        );
    }
    let roots = startup_root(
        &vanilla_root,
        &early_settings.resource_packs,
        &[],
        &options.mods,
    )?;
    let mut loaded = load_resources_sync(
        roots,
        data_packs(&options.mods),
        StartupLoadContext {
            vanilla_root: &vanilla_root,
            launch_world: launch_world(&options),
            started,
        },
        &mut early_settings,
        mods::LoadRole::startup(options.execution_role),
        &Progress::new(),
        &options.mods,
    )?;
    if let Some(capture) = &mut startup_capture {
        capture.mark("startup.resources.end");
    }
    options.resources = loaded.root.clone();
    // Starling: a phone's setup before 0.1.6 left the sounds out.
    sunrise_client_lib::preparer::complete_sounds(&vanilla_root);
    // Starling: the prepared resources loaded, the files they came from can go.
    sunrise_client_lib::preparer::drop_downloads(&vanilla_root);
    let resources = loaded.resources;
    let audio = if !options.execution_role.is_client() || options.headless {
        Audio::silent(&loaded.pack.source)
    } else {
        Audio::with_device(&loaded.pack.source, &early_settings.sound_device)
    };
    let game = start_client_game(
        &resources,
        loaded.client_res.ok_or("missing client resource slot")?,
        loaded.pack,
        loaded.client_pack.ok_or("missing client pack")?,
        loaded.gui.ok_or("missing menu bundle")?,
        options,
        loaded.pack_error,
        audio,
        vanilla_root,
        started,
        loaded.rest_loader,
        early_settings,
        None,
        std::mem::take(&mut loaded.client_applies),
        loaded.entity_models,
        None,
        startup_capture,
        serve_integrated,
        run_component_harness_on_server,
        session_verifier(),
        profile_resolver,
    )?;
    if let Some(game) = game {
        run_event_loop(game)?;
    }
    Ok(())
}

#[cfg(all(test, feature = "client", not(feature = "test-support")))]
#[path = "game/modding/native_item_places_test_support.rs"]
pub(crate) mod native_item_places_test_support;

#[cfg(all(feature = "test-support", feature = "client"))]
#[path = "game/modding/native_item_places_test_support.rs"]
#[doc(hidden)]
pub mod native_item_places_test_support;

#[path = "game/server_side.rs"]
#[doc(hidden)]
pub mod server_side;
#[cfg(test)]
#[path = "game/interface/tests/sign_use_tests.rs"]
mod sign_use_tests;

#[cfg(test)]
pub(crate) use server_side::{game_tests, native_entity_refs, native_guest_turn_tests};

#[path = "game/runtime/transactions.rs"]
#[doc(hidden)]
pub mod transactions;

#[cfg(all(any(test, feature = "parity-fixtures"), feature = "client"))]
#[path = "game/runtime/resource_load.rs"]
#[doc(hidden)]
pub mod resource_load;
#[cfg(all(any(test, feature = "parity-fixtures"), not(feature = "client")))]
#[path = "game/runtime/resource_load_server_tests.rs"]
#[doc(hidden)]
pub mod resource_load;

#[path = "game/network/remote/mod.rs"]
#[doc(hidden)]
pub mod remote;

#[path = "game/network/lan_actions/mod.rs"]
#[doc(hidden)]
pub mod lan_actions;

#[doc(hidden)]
pub mod native_hooks;

#[path = "game/modding/payload_transport.rs"]
#[doc(hidden)]
pub mod payload_transport;

#[path = "game/modding/pack_finders/mod.rs"]
#[doc(hidden)]
pub mod pack_discovery;

#[path = "game/modding/native_world_read.rs"]
#[doc(hidden)]
pub mod native_world_read_common;

#[path = "game/modding/native_tags.rs"]
#[doc(hidden)]
pub mod native_tags;

#[path = "game/modding/native_surface.rs"]
#[doc(hidden)]
pub mod native_surface;

#[path = "game/modding/native_state_shapes.rs"]
#[doc(hidden)]
pub mod native_state_shapes;

#[path = "game/modding/native_server.rs"]
#[doc(hidden)]
pub mod native_server;

#[path = "game/modding/native_rotate.rs"]
#[doc(hidden)]
pub mod native_rotate;

#[path = "game/modding/native_resources.rs"]
#[doc(hidden)]
pub mod native_resources;

#[path = "game/modding/native_player_reach.rs"]
#[doc(hidden)]
pub mod native_player_reach;

#[path = "game/modding/native_player_death.rs"]
#[doc(hidden)]
pub mod native_player_death;

#[path = "game/modding/native_passages.rs"]
#[doc(hidden)]
pub mod native_passages;

#[path = "game/modding/native_living_blocking.rs"]
#[doc(hidden)]
pub mod native_living_blocking;

#[path = "game/modding/native_item_registry.rs"]
#[doc(hidden)]
pub mod native_item_registry;

#[path = "game/modding/native_entity_selectors.rs"]
#[doc(hidden)]
pub mod native_entity_selectors;

#[path = "game/modding/native_effect_category.rs"]
#[doc(hidden)]
pub mod native_effect_category;

#[path = "game/modding/native_datapack_refs.rs"]
#[doc(hidden)]
pub mod native_datapack_refs;

#[path = "game/modding/native_data_bound.rs"]
#[doc(hidden)]
pub mod native_data_bound;

#[path = "game/modding/native_configs.rs"]
#[doc(hidden)]
pub mod native_configs;

#[path = "game/modding/native_components.rs"]
#[doc(hidden)]
pub mod native_components;

#[path = "game/modding/native_cauldron_contents.rs"]
#[doc(hidden)]
pub mod native_cauldron_contents;

#[path = "game/modding/native_block_states.rs"]
#[doc(hidden)]
pub mod native_block_states;

#[path = "game/modding/native_block_sounds.rs"]
#[doc(hidden)]
pub mod native_block_sounds;

#[path = "game/modding/native_block_extra_models.rs"]
#[doc(hidden)]
pub mod native_block_extra_models;

#[path = "game/modding/mod_api_host.rs"]
#[doc(hidden)]
pub mod mod_api_host;

#[path = "game/modding/load_conditions.rs"]
#[doc(hidden)]
pub mod load_conditions;

#[path = "game/modding/entity_sections.rs"]
#[doc(hidden)]
pub mod entity_sections;

#[path = "game/modding/api_values.rs"]
#[doc(hidden)]
pub mod api_values;

#[path = "game/mobs/creatures/mod.rs"]
#[doc(hidden)]
pub mod creatures;

#[path = "game/mobs/breezes.rs"]
#[doc(hidden)]
pub mod breezes;

#[path = "game/items/equip_answers.rs"]
#[doc(hidden)]
pub mod equip_answers;

#[path = "game/interface/chat_common.rs"]
#[doc(hidden)]
pub mod chat_common;

#[cfg(all(test, feature = "client"))]
#[doc(hidden)]
pub mod host;

#[path = "game/entities/residency_tick.rs"]
#[doc(hidden)]
pub mod residency_tick;

#[path = "game/entities/minecarts.rs"]
#[doc(hidden)]
pub mod minecarts;

#[path = "game/entities/general.rs"]
#[doc(hidden)]
pub mod general;

#[path = "game/entities/fireworks.rs"]
#[doc(hidden)]
pub mod fireworks;

#[path = "game/entities/closest_space.rs"]
#[doc(hidden)]
pub mod closest_space;

#[cfg(all(any(test, feature = "parity-fixtures"), feature = "client"))]
#[path = "game/client_side.rs"]
#[doc(hidden)]
pub mod client_side;

#[path = "game/blocks/piston_push.rs"]
#[doc(hidden)]
pub mod piston_push;

#[path = "game/blocks/piston_carry.rs"]
#[doc(hidden)]
pub mod piston_carry;

#[path = "game/blocks/cauldron_interactions.rs"]
#[doc(hidden)]
pub mod cauldron_interactions;

#[path = "game/blocks/block_items.rs"]
#[doc(hidden)]
pub mod block_items;

#[cfg(all(test, feature = "client"))]
#[path = "game/integrated_pair.rs"]
mod integrated_pair;
