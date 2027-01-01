//! Restore the guest's first body without borrowing another player's RNG.
use sunrise_core::geometry::Vec3;
#[allow(unused_imports)]
use sunrise_sim::{
    lan::{BodyParts, ModePartsRef, ProgressPartsRef, guest::Guest, hub::CommittedMove},
    motion::{MotionResources, PlayerMotion},
};

/// Installs the first body; its Bodyless values stay pending until the next turn entry settles them.
pub fn initialize(
    resources: &MotionResources,
    _guest: &Guest,
    body: &mut BodyParts<'_>,
    progress: ProgressPartsRef<'_>,
    mode: ModePartsRef<'_>,
) {
    let [x, y, z] = body.body.view().position();
    let p = Vec3::new(x, y, z);
    let yaw = *body.yaw;
    // The stream its saved data's load already drew from, else the one fresh seed this body takes.
    let random = body
        .carry
        .loaded_random
        .take()
        .unwrap_or_else(sunrise_level::random_source::fresh_entity_random);
    let mut motion = PlayerMotion::new_with_random(resources, p, random);
    motion.body_yaw = body.carry.carried_body_yaw.take().unwrap_or_else(|| {
        // Entity.load initializes the joining player's body yaw from its saved view.
        if progress.data.persistent.is_some() {
            yaw
        } else {
            0.0
        }
    });
    let spectator = mode.spectator();
    motion.spectator = spectator;
    motion.local_spectator = spectator;
    if let Some(tick_count) = body.carry.carried_tick_count.take() {
        motion.health.tick_count = tick_count;
    }
    motion.health.accepted_hit = body.carry.carried_hit.take();
    motion.health.last_hurt_mob = body.carry.carried_last_hurt_mob.take();
    // The first body after joining burns, breathes and falls on as saved.
    if let Some(saved) = body.carry.loaded_body.take() {
        saved.apply(&mut motion);
        motion.set_walking_speed_base(mode.abilities.walking_speed);
        // LivingEntity.readAdditionalSaveData: the saved attributes.
        motion.apply_saved_attributes(
            progress
                .data
                .persistent
                .as_ref()
                .and_then(|t| t.get("attributes")),
        );
    }
    // ServerPlayer.restoreFrom: a body that follows another takes its
    // attributes (a scale of 0.1 stays 0.1 after a respawn or a trip
    // to another level).
    if let Some(carried) = body.carry.carried_attributes.take() {
        motion.apply_saved_attributes(Some(&carried));
    }
    // The saved golden hearts go on the first body of a player who
    // has been here before.
    if let Some(amount) = body.carry.saved_absorption.take() {
        motion.internal_set_absorption(amount);
    }
    if let Some((hurts, attacks)) = body.carry.logs_kept.take() {
        motion.hurt_log = hurts;
        motion.attack_log = attacks;
    }
    body.body.install(|_| Box::new(motion));
}
