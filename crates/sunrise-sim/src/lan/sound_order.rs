//! Keep captured level sounds between an emitter's pairing and removal.
use super::{
    PlayerBodies,
    containers::captured_sound_range,
    entity::{RowKey, TrackSource},
    guest::Guest,
    hub::{Hub, levels::HubLevelId},
    player_parts::NO_RECORD,
};
use crate::fast_hash::FxHashSet;
use crate::store::{entity_store::EntityStore, occupant::ServerOccupant};
use mod_api::EntityId;
use sunrise_protocol::{
    buf::Reader,
    ids::play::clientbound as ids,
    packets::play::{self, Clientbound as C},
};

#[derive(Default)]
pub(super) struct SoundOrder {
    protected: FxHashSet<i32>, // LOOKUP
    removed: Vec<(u32, Vec<i32>)>,
}

impl Hub {
    /// Flush the ordered prefix whose emitters need no new pairing. A sound
    /// waiting for AddEntity holds the rest of the queue in order; removals of
    /// those later emitters wait until the remaining sounds have gone out.
    pub fn prepare_captured_sounds(
        &self,
        level: HubLevelId,
        sounds: &mut Vec<sunrise_game_data::sound_source::ServerSound>,
        entities: &[RowKey],
        source: &dyn TrackSource,
        players: &impl PlayerBodies,
    ) {
        // LOOKUP
        let present: FxHashSet<i32> = if sounds.iter().any(|sound| sound.entity.is_some()) {
            entities.iter().map(|&k| source.facts(k).id).collect()
        } else {
            FxHashSet::default()
        };
        self.prepare_captured_sounds_with(level, sounds, players, |id| present.contains(&id));
    }

    /// [`Self::prepare_captured_sounds`] after the entity walk: emitters are looked up live in `store`.
    pub fn prepare_captured_sounds_in_store(
        &self,
        level: HubLevelId,
        sounds: &mut Vec<sunrise_game_data::sound_source::ServerSound>,
        store: &EntityStore<ServerOccupant>,
        players: &impl PlayerBodies,
    ) {
        self.prepare_captured_sounds_with(level, sounds, players, |id| {
            let Some(id) = u32::try_from(id).ok().and_then(EntityId::new) else {
                return false;
            };
            match store.by_id(id) {
                Some(ServerOccupant::Entity(key)) => {
                    store.base(key).is_some_and(|b| !b.is_removed())
                }
                Some(ServerOccupant::Player(body)) => store.player_body(body).is_some(),
                None => false,
            }
        });
    }

    fn prepare_captured_sounds_with(
        &self,
        level: HubLevelId,
        sounds: &mut Vec<sunrise_game_data::sound_source::ServerSound>,
        players: &impl PlayerBodies,
        in_level: impl Fn(i32) -> bool,
    ) {
        let present = |id: i32| {
            in_level(id)
                || self
                    .guests
                    .iter()
                    .any(|g| g.entity_id == id && self.here(level, g))
        };
        let early = sounds
            .iter()
            .position(|sound| {
                sound.entity.is_some_and(|id| {
                    present(id as i32)
                        && self.guests.iter().any(|g| {
                            self.here(level, g)
                                && g.entity_id as u32 != id
                                && sound.except_entity != Some(g.entity_id as u32)
                                && !g.tracker.is_tracking(id as i32)
                                && super::containers::within_range(
                                    sound.position,
                                    players
                                        .body_view(g.player)
                                        .expect(NO_RECORD)
                                        .body
                                        .position(),
                                    captured_sound_range(sound),
                                )
                        })
                })
            })
            .unwrap_or(sounds.len());
        {
            let mut order = self.sound_order.lock().unwrap();
            debug_assert!(
                order.removed.is_empty(),
                "finish the preceding sound batch first"
            );
            order.protected = sounds[early..]
                .iter()
                .filter_map(|s| s.entity.map(|id| id as i32))
                .collect();
        }
        for sound in sounds.drain(..early) {
            self.captured_sound(level, &sound, None, players);
        }
    }

    /// Delay only protected ids, keeping every other removal at its usual point.
    pub(super) fn send_ordered_removal(&self, guest: &Guest, ids: &[i32]) {
        let mut now = Vec::new();
        let mut held = Vec::new();
        {
            let mut order = self.sound_order.lock().unwrap();
            for &id in ids {
                if order.protected.contains(&id) {
                    held.push(id);
                } else {
                    now.push(id);
                }
            }
            if !held.is_empty() {
                order.removed.push((guest.conn, held));
            }
        }
        if !now.is_empty() {
            guest.send(&C::RemoveEntities(play::RemoveEntities { ids: now }));
        }
    }

    /// Entity tracking already builds packet bodies. Split its removal batch
    /// without decoding or changing any of its pairing/movement packets. Gives
    /// back the ids whose removal now waits for `finish_captured_sounds`.
    pub(super) fn hold_sound_removals(
        &self,
        conn: u32,
        packets: &mut Vec<super::Body>,
    ) -> Vec<i32> {
        let mut order = self.sound_order.lock().unwrap();
        let mut waiting = Vec::new();
        if order.protected.is_empty() {
            return waiting;
        }
        packets.retain_mut(|body| {
            if body.is_prepared() {
                return true;
            }
            let mut reader = Reader::new(body);
            if reader.varint().unwrap() != ids::REMOVE_ENTITIES {
                return true;
            }
            let C::RemoveEntities(mut packet) =
                C::decode(ids::REMOVE_ENTITIES, reader.rest()).unwrap()
            else {
                unreachable!()
            };
            let original = packet.ids.len();
            let mut held = Vec::new();
            packet.ids.retain(|id| {
                if order.protected.contains(id) {
                    held.push(*id);
                    false
                } else {
                    true
                }
            });
            if held.is_empty() {
                return true;
            }
            waiting.extend_from_slice(&held);
            order.removed.push((conn, held));
            if packet.ids.is_empty() {
                return false;
            }
            debug_assert!(packet.ids.len() < original);
            *body = C::RemoveEntities(packet).encode().into();
            true
        });
        waiting
    }

    /// Called after the rest of the captured sounds, before the level changes.
    pub fn finish_captured_sounds(&self) {
        let order = std::mem::take(&mut *self.sound_order.lock().unwrap());
        for (conn, ids) in order.removed {
            if let Some(guest) = self.guest(conn) {
                guest.send(&C::RemoveEntities(play::RemoveEntities { ids }));
            }
        }
    }
}
