//! The looping sound instances of mobs: a bee's buzz
//! (`ClientPacketListener.postAddEntitySoundInstance`) and a guardian's
//! attack hum (entity event 21), and the riding sound of a happy ghast or nautilus. The
//! sound engine ticks them with what `start_mob_sounds` and
//! `start_riding_sound` read off the mobs.
use crate::game::ClientGame;
use sunrise_client::sound_engine::{MobSound, RiddenSound, SoundInstance};
use sunrise_level::random_source;
use sunrise_sim::mobs::{Species, bee, guardian, sniffer};

impl ClientGame<'_> {
    /// `LocalPlayer.startRiding` on a happy ghast or an `AbstractNautilus`:
    /// its riding sound (a minecart's are `start_cart_sounds`'). Then what the
    /// instance reads about the mob the player rides.
    pub(in crate::game::client_side) fn start_riding_sound(&mut self) -> Option<RiddenSound> {
        let ridden = self
            .common
            .riding
            .and_then(|id| {
                self.common
                    .entities
                    .mobs
                    .iter()
                    .find(|m| m.core.id == id && !m.removed)
            })
            .map(|m| {
                let species = m.species();
                let sound = RiddenSound {
                    id: m.core.id,
                    // Vec3.length.
                    speed: m.core.velocity.length(),
                    silent: m.silent,
                    // Entity.isUnderWater: wasEyeInWater && isInWater.
                    underwater: m.was_eye_in_water && m.fluids.in_water,
                };
                (species, sound)
            });
        let started = ridden
            .filter(|r| {
                matches!(
                    r.0,
                    Species::HappyGhast | Species::Nautilus | Species::ZombieNautilus
                )
            })
            .map(|r| r.1);
        if let Some(sound) = started
            && self.client.riding_sound != Some(sound.id)
            && !sound.silent
        {
            let nautilus = matches!(
                ridden.map(|r| r.0),
                Some(Species::Nautilus | Species::ZombieNautilus)
            );
            let instance = if nautilus {
                SoundInstance::riding_nautilus(&sound, random_source::create())
            } else {
                SoundInstance::riding_happy_ghast(&sound, random_source::create())
            };
            self.play_audio_instance(instance, false);
        }
        self.client.riding_sound = started.map(|g| g.id);
        ridden.map(|r| r.1)
    }
    /// Start the buzz of each bee that has none (or whose anger changed, which
    /// swaps the flying loop for the aggressive one and back), forget the mobs
    /// that are gone, and read what the instances follow.
    pub(in crate::game::client_side) fn start_mob_sounds(&mut self) -> Vec<MobSound> {
        let game_time = self.common.world.game_time;
        let mut mobs = Vec::new();
        let mut bee_indices = Vec::new();

        for m in &self.common.entities.mobs {
            if m.removed {
                continue;
            }
            let species = m.species();
            if !matches!(
                species,
                Species::Bee | Species::Guardian | Species::ElderGuardian | Species::Sniffer
            ) {
                continue;
            }
            let is_bee = species == Species::Bee;
            let sound = MobSound {
                id: m.core.id,
                position: [m.core.position.x, m.core.position.y, m.core.position.z],
                // Vec3.horizontalDistance.
                speed: sunrise_core::geometry::length(m.core.velocity.x, m.core.velocity.z),
                baby: m.is_baby(),
                // NeutralMob.isAngry: the anger end time is ahead.
                angry: is_bee
                    && bee::get(m).is_some_and(|b| b.anger_end > 0 && b.anger_end - game_time > 0),
                silent: m.silent,
                attack_scale: guardian::attack_scale(m),
                guardian_has_target: matches!(species, Species::Guardian | Species::ElderGuardian)
                    && m.ai.target.is_some(),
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
                self.play_audio_instance(instance, false);
            }
        }
        mobs
    }

    /// `ClientPacketListener.handleEntityEvent` 21 starts a fresh instance
    /// for every guardian attack event, even while an earlier one plays.
    pub(in crate::game::client_side) fn start_guardian_sound(&mut self, id: u32) {
        let Some(m) = self.common.entities.mobs.iter().find(|m| {
            m.core.id == id
                && !m.removed
                && matches!(m.species(), Species::Guardian | Species::ElderGuardian)
        }) else {
            return;
        };
        let sound = MobSound {
            id,
            position: [m.core.position.x, m.core.position.y, m.core.position.z],
            speed: 0.0,
            baby: false,
            angry: false,
            silent: m.silent,
            attack_scale: guardian::attack_scale(m),
            guardian_has_target: m.ai.target.is_some(),
            sniffer_digging: false,
        };
        let instance = SoundInstance::guardian_attack(&sound, random_source::create());
        self.play_audio_instance(instance, false);
    }

    /// `ClientPacketListener.handleEntityEvent` 63: a sniffer's digging
    /// sound loop starts (`SnifferSoundInstance`).
    pub(in crate::game::client_side) fn start_sniffer_digging_sound(&mut self, id: u32) {
        let Some(m) = self
            .common
            .entities
            .mobs
            .iter()
            .find(|m| m.core.id == id && m.species() == Species::Sniffer)
        else {
            return;
        };
        if m.silent {
            return;
        }
        let instance = SoundInstance::sniffer(id, random_source::create());
        self.play_audio_instance(instance, false);
    }
}
