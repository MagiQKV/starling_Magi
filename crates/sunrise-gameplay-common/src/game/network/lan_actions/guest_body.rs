//! Restore the guest's first body without borrowing another player's RNG.
use sunrise_core::geometry::Vec3;
#[allow(unused_imports)]
use sunrise_sim::{
    lan::{guest::Guest, hub::CommittedMove},
    motion::{MotionResources, PlayerMotion},
};

pub fn initialize(resources: &MotionResources, guest: &mut Guest) {
    let p = Vec3::new(guest.position[0], guest.position[1], guest.position[2]);
    let mut motion = PlayerMotion::new(resources, p);
    motion.body_yaw = guest.carried_body_yaw.take().unwrap_or_else(|| {
        // Entity.load initializes the joining player's body yaw from its saved view.
        if guest.saved.is_some() {
            guest.yaw
        } else {
            0.0
        }
    });
    let spectator = guest.spectator();
    motion.spectator = spectator;
    motion.local_spectator = spectator;
    if let Some(tick_count) = guest.carried_tick_count.take() {
        motion.health.tick_count = tick_count;
    }
    guest.motion = Some(Box::new(motion));
    let entity_id = guest.entity_id as u32;
    let accepted_hit = guest.carried_hit.take();
    if let Some(motion) = guest.motion.as_mut() {
        motion.health.accepted_hit = accepted_hit;
        motion.health.last_hurt_mob = guest.carried_last_hurt_mob.take();
        // The stream its saved data's load already drew from, or a fresh one.
        motion.random = guest.loaded_random.take().unwrap_or_else(|| {
            sunrise_core::random::EntityRandom::own(sunrise_sim::mobs::entity_random(entity_id, p))
        });
    }
    // The first body after joining burns, breathes and falls on as saved.
    let g = &mut *guest;
    if let Some(saved) = g.loaded_body.take()
        && let Some(m) = g.motion.as_mut()
    {
        saved.apply(m);
        m.set_walking_speed_base(g.abilities.walking_speed);
        // LivingEntity.readAdditionalSaveData: the saved attributes.
        m.apply_saved_attributes(g.saved.as_ref().and_then(|t| t.get("attributes")));
    }
    // ServerPlayer.restoreFrom: a body that follows another takes its
    // attributes (a scale of 0.1 stays 0.1 after a respawn or a trip
    // to another level).
    let g = &mut *guest;
    if let Some(carried) = g.carried_attributes.take()
        && let Some(m) = g.motion.as_mut()
    {
        m.apply_saved_attributes(Some(&carried));
    }
    // The saved golden hearts go on the first body of a player who
    // has been here before.
    let saved = guest.saved_absorption.take();
    if let (Some(m), Some(amount)) = (guest.motion.as_mut(), saved) {
        m.internal_set_absorption(amount);
    }
    let kept = guest.logs_kept.take();
    if let (Some(m), Some((hurts, attacks))) = (guest.motion.as_mut(), kept) {
        m.hurt_log = hurts;
        m.attack_log = attacks;
    }
}
