//! The looping sound instances of mobs: a bee's buzz
//! (`ClientPacketListener.postAddEntitySoundInstance`) and a guardian's
//! attack hum (entity event 21), and the riding sound of a happy ghast or nautilus. The
//! sound engine ticks them with what `start_mob_sounds` and
//! `start_riding_sound` read off the mobs.
use crate::game::ClientGame;
use sunrise_client::sound_engine::{MobSound, RiddenSound, SoundInstance};
use sunrise_level::random_source;
use sunrise_sim::mobs::{Species, bee, guardian, nautilus::is_nautilus, sniffer};
use sunrise_sim::store::{base::BaseFlags, key::EntityKey};

/// A species whose ridden mob carries a riding sound loop.
fn has_riding_loop(species: Species) -> bool {
    species == Species::HappyGhast || is_nautilus(species)
}

/// A guardian or its elder, whose attack hum an instance plays.
fn is_guardian(species: Species) -> bool {
    matches!(species, Species::Guardian | Species::ElderGuardian)
}

impl ClientGame<'_> {
    /// What a riding instance reads about the mob `key` the player rides.
    fn ridden_sound(
        &self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
    ) -> Option<(Species, RiddenSound)> {
        let base = self
            .client
            .replica_store
            .base(key)
            .filter(|b| !b.is_removed())?;
        let m = lp.common.lv.bodies.mobs.get(key)?;
        let sound = RiddenSound {
            id: base.id.get(),
            // Vec3.length.
            speed: base.velocity.length(),
            silent: base.synced().silent(),
            // Entity.isUnderWater: wasEyeInWater && isInWater.
            underwater: m.was_eye_in_water && base.flags.contains(BaseFlags::IN_WATER),
        };
        Some((m.species(), sound))
    }
    /// `LocalPlayer.startRiding`'s `RidingEntitySoundInstance` of a happy ghast or nautilus.
    fn play_riding_loop(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        species: Species,
        sound: &RiddenSound,
    ) {
        let instance = if is_nautilus(species) {
            SoundInstance::riding_nautilus(sound, random_source::create())
        } else {
            SoundInstance::riding_happy_ghast(sound, random_source::create())
        };
        self.play_audio_instance(lp, instance, false);
    }
    /// `startRiding` of the local player by `handleSetEntityPassengersPacket`: a riding loop layered on any playing one.
    pub(in crate::game::client_side) fn start_ridden_sound(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: EntityKey,
    ) {
        let Some((species, sound)) = self.ridden_sound(lp, vehicle) else {
            return;
        };
        if !has_riding_loop(species) || sound.silent {
            return;
        }
        self.play_riding_loop(lp, species, &sound);
        self.client.riding_sound = Some(sound.id);
    }
    /// `LocalPlayer.startRiding` on a happy ghast or an `AbstractNautilus`:
    /// its riding sound (a minecart's are `start_cart_sounds`'). Then what the
    /// instance reads about the mob the player rides.
    pub(in crate::game::client_side) fn start_riding_sound(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<RiddenSound> {
        let ridden = self
            .local_vehicle_key()
            .and_then(|key| self.ridden_sound(lp, key));
        let started = ridden.filter(|r| has_riding_loop(r.0));
        if let Some((species, sound)) = &started
            && self.client.riding_sound != Some(sound.id)
            && !sound.silent
        {
            self.play_riding_loop(lp, *species, sound);
        }
        self.client.riding_sound = started.as_ref().map(|r| r.1.id);
        ridden.map(|r| r.1)
    }
    /// `Armadillo.handleEntityEvent` 64: `ARMADILLO_PEEK` where it stands, heard here only.
    pub(in crate::game::client_side) fn remote_armadillo_peek(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
    ) {
        let Some(key) = self.client.replicas.key_by_wire_i32(id) else {
            return;
        };
        if lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)
            .is_none_or(|m| m.species() != Species::Armadillo)
        {
            return;
        }
        let Some(at) = self
            .client
            .replica_store
            .base(key)
            .filter(|b| !b.is_removed())
            .map(|b| b.position().components())
        else {
            return;
        };
        self.play_audio_unshared(lp, "minecraft:entity.armadillo.peek", Some(at), 1.0, 1.0);
    }
    /// Start the buzz of each bee that has none (or whose anger changed, which
    /// swaps the flying loop for the aggressive one and back), forget the mobs
    /// that are gone, and read what the instances follow.
    pub(in crate::game::client_side) fn start_mob_sounds(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Vec<MobSound> {
        let game_time = self.level_data.game_time;
        let mut mobs = Vec::new();
        let mut bee_indices = Vec::new();

        for (key, m) in lp.common.lv.bodies.mobs.iter() {
            let Some(base) = self.client.replica_store.base(key) else {
                continue;
            };
            if base.is_removed() {
                continue;
            }
            let species = m.species();
            let is_bee = species == Species::Bee;
            let guards = is_guardian(species);
            if !(is_bee || guards || species == Species::Sniffer) {
                continue;
            }
            let position = base.position();
            let sound = MobSound {
                id: base.id.get(),
                position: [position.x, position.y, position.z],
                // Vec3.horizontalDistance.
                speed: sunrise_core::geometry::length(base.velocity.x, base.velocity.z),
                baby: m.is_baby(),
                // NeutralMob.isAngry: the anger end time is ahead.
                angry: is_bee
                    && bee::get(m).is_some_and(|b| b.anger_end > 0 && b.anger_end - game_time > 0),
                silent: base.synced().silent(),
                attack_scale: guardian::attack_scale(m),
                guardian_has_target: guards && m.ai.target.is_some(),
                // SnifferSoundInstance.tick.
                sniffer_digging: species == Species::Sniffer
                    && m.ai.target.is_none()
                    && sniffer::can_play_digging_sound(m),
            };
            if is_bee {
                bee_indices.push(mobs.len());
            }
            mobs.push(sound);
        }
        self.client
            .bee_sounds
            .retain(|id, _| mobs.iter().any(|m| m.id == *id));
        for &idx in &bee_indices {
            let sound = &mobs[idx];
            if self.client.bee_sounds.get(&sound.id) != Some(&sound.angry) {
                self.client.bee_sounds.insert(sound.id, sound.angry);
                let instance = SoundInstance::bee(sound, sound.angry, random_source::create());
                self.queue_audio_ticking(lp, instance);
            }
        }
        mobs
    }

    /// `ClientPacketListener.handleEntityEvent` 21 starts a fresh instance
    /// for every guardian attack event, even while an earlier one plays.
    pub(in crate::game::client_side) fn start_guardian_sound(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        let Some(key) = self.client.replicas.key_by_wire_i32(id as i32) else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
            return;
        };
        let Some(base) = self.client.replica_store.base(key) else {
            return;
        };
        if base.is_removed() || !is_guardian(m.species()) {
            return;
        }
        let position = base.position();
        let sound = MobSound {
            id,
            position: [position.x, position.y, position.z],
            speed: 0.0,
            baby: false,
            angry: false,
            silent: base.synced().silent(),
            attack_scale: guardian::attack_scale(m),
            guardian_has_target: m.ai.target.is_some(),
            sniffer_digging: false,
        };
        let instance = SoundInstance::guardian_attack(&sound, random_source::create());
        self.play_audio_instance(lp, instance, false);
    }

    /// `ClientPacketListener.handleEntityEvent` 63: a sniffer's digging
    /// sound loop starts (`SnifferSoundInstance`).
    pub(in crate::game::client_side) fn start_sniffer_digging_sound(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        let Some(key) = self.client.replicas.key_by_wire_i32(id as i32) else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
            return;
        };
        let Some(base) = self.client.replica_store.base(key) else {
            return;
        };
        if m.species() != Species::Sniffer || base.synced().silent() {
            return;
        }
        let instance = SoundInstance::sniffer(id, random_source::create());
        self.play_audio_instance(lp, instance, false);
    }
}
