#[cfg(test)]
pub(crate) mod borrowed_panic_tests;
#[cfg(test)]
pub(crate) mod retained_limits_tests;
#[cfg(test)]
#[path = "../../creatures/spawn_egg_mob_tests.rs"]
pub(crate) mod spawn_egg_mob_tests;
#[cfg(test)]
#[path = "../../creatures/spectator_view_tests.rs"]
pub(crate) mod spectator_view_tests;

#[cfg(test)]
pub(crate) mod control_mobs_sitting_tests;

#[cfg(test)]
pub(crate) mod living_visibility_tests;

#[cfg(test)]
pub(crate) mod enchanted_entity_loot_tests;

#[cfg(test)]
pub(crate) mod enderman_anger_tests;

#[cfg(test)]
pub(crate) mod mob_subscription_tests;

#[cfg(test)]
pub(crate) mod breeding_tests;

#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) mod projectile_batch_tests;

#[cfg(test)]
pub(crate) mod breeze_random_tests;

#[cfg(test)]
pub(crate) mod armor_destroy_tests;

#[cfg(test)]
pub(crate) mod conversion_tag_tests;

#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) mod mob_pearl_hook_tests;

#[cfg(test)]
pub(crate) mod breeding_orb_tests;

#[cfg(test)]
pub(crate) mod enchanted_block_loot_breaker_tests;

#[cfg(test)]
pub(crate) mod chorus_projectile_drop_tests;

#[cfg(test)]
pub(crate) mod loaded_arrow_shot_tests;

#[cfg(test)]
mod mod_arrow_tests;

#[cfg(test)]
pub(crate) mod loaded_mob_arrow_permission_tests;

#[cfg(test)]
pub(crate) mod h169_glide_travel_tests;
#[cfg(test)]
pub(crate) mod pending_birth_matrix_tests;
#[cfg(test)]
pub(crate) mod pending_birth_tests;

#[cfg(test)]
#[path = "../tests/revenge_home_tests.rs"]
pub(crate) mod revenge_home_tests;

#[cfg(test)]
pub(crate) mod breeding_heart_tests;

#[cfg(test)]
#[path = "frame_projectile_tests.rs"]
pub(crate) mod frame_projectile_tests;

#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "projectile_targets_tests.rs"]
pub(crate) mod projectile_targets_tests;

#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "projectiles_120_124_tests.rs"]
pub(crate) mod projectiles_120_124_tests;
pub(crate) mod pufferfish_player;

pub(crate) mod death_weapon;

pub(crate) mod borrowed_tick;
