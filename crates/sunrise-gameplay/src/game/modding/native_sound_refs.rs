//! Sounds to one player and sounds that follow an entity, for native server
//! mods, through a `PlayerRef` and an `EntityRef` (docs/modding/src/how-to/native-mods.md):
//! `StopSoundCommand`'s packet, a `ClientboundSoundPacket` for one player
//! (`PlaySoundCommand`) and `Level.playSound(null, entity, ...)`, which
//! sends a `ClientboundSoundEntityPacket` to the players in range. They
//! return false for an unavailable target or malformed event key. Recipients resolve
//! the event in their sound resources; packet delivery does not imply playback.
use super::{commands::Target, journal_level_effects::PendingWrite};
use mod_api::{EntityRef, PlayerRef, SoundSource};
use sunrise_core::random::RandomSource;
use sunrise_gameplay_common::game::{
    native_hooks::sound_id,
    transactions::{After, BodyGuard, WindowGuard},
};

impl crate::game::ServerGame<'_> {
    /// Where `player` is reached now: the window's own player or a guest.
    pub(in crate::game::server_side) fn native_player_sound_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<Target> {
        let body = self.server_player_body(lp, player)?;
        match self.native_entity_target(lp, body.entity())? {
            t @ (Target::Player | Target::Guest(_)) => Some(t),
            _ => None,
        }
    }
    /// The body and open window `player`'s sound is bound to, as they are now.
    pub(in crate::game::server_side) fn native_player_sound_guards(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        target: Target,
    ) -> Option<(BodyGuard, Option<WindowGuard>)> {
        let body = self.side_player_capture(lp, player.uuid())?.body;
        let window = match target {
            Target::Guest(conn) => self.command_guest(conn).and_then(|g| {
                g.menu.as_ref().map(|menu| WindowGuard {
                    conn,
                    window: menu.window,
                    generation: g.menu_generation,
                })
            }),
            _ => None,
        };
        Some((body, window))
    }
    /// `StopSoundCommand` for one player: their client stops the playing
    /// sounds that match `sound` (an event id) and `source`; `None` matches
    /// any. True means accepted, not delivered.
    pub fn player_stop_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        sound: Option<&str>,
        source: Option<SoundSource>,
    ) -> bool {
        let Some(target) = self.native_player_sound_target(lp, player) else {
            return false;
        };
        if sound.is_some_and(|s| !sound_id(s)) {
            return false;
        }
        let source = source.map(SoundSource::index);
        if !self.has_open_transaction() {
            self.stop_sound_for(lp, &[target], sound, source);
        } else {
            let Some((body, window)) = self.native_player_sound_guards(lp, player, target) else {
                return false;
            };
            self.after_commit(
                lp,
                After::LevelWrite(Box::new(PendingWrite::PlayerStopSound {
                    level: lp.common.lv.dim(),
                    player,
                    body,
                    window,
                    sound: sound.map(str::to_owned),
                    source,
                })),
            );
        }
        true
    }
    /// `PlaySoundCommand` for one player: plays sound event `sound` at the
    /// player, for them only, under `source`'s volume slider. The seed is the
    /// level random's `nextLong`, drawn when the sound publishes. True means
    /// accepted, not delivered.
    pub fn player_play_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool {
        let Some(target) = self.native_player_sound_target(lp, player) else {
            return false;
        };
        let Some(at) = self.target_position(lp, target) else {
            return false;
        };
        if !sound_id(sound) {
            return false;
        }
        if !self.has_open_transaction() {
            let seed = lp.common.lv.world.random.get_mut().next_long();
            self.play_sound_to(lp, target, sound, at, volume, pitch, source.index(), seed);
        } else {
            let Some((body, window)) = self.native_player_sound_guards(lp, player, target) else {
                return false;
            };
            self.after_commit(
                lp,
                After::LevelWrite(Box::new(PendingWrite::PlayerSound {
                    level: lp.common.lv.dim(),
                    player,
                    body,
                    window,
                    sound: sound.to_owned(),
                    at,
                    source: source.index(),
                    volume,
                    pitch,
                })),
            );
        }
        true
    }
    /// `Level.playSound(null, entity, sound, source, volume, pitch)`: plays
    /// sound event `sound` bound to the entity, so that it follows it, for
    /// the players within range (16 blocks, times the volume above 1) of
    /// where it is now, the entity's own player too. True means queued, not
    /// heard; false for an entity outside the level in place.
    pub fn entity_play_bound_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool {
        self.native_bound_sound(lp, entity, sound, source, volume, pitch, None, None)
    }
    /// `ServerLevel.playSeededSound(except, entity, sound, source, volume, pitch, seed)`:
    /// [`Self::entity_play_bound_sound`] leaving out `except`'s client, with the caller's seed.
    pub(in crate::game) fn entity_play_seeded_bound_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
        except: Option<PlayerRef>,
        seed: i64,
    ) -> bool {
        let Some(except) = self.native_sound_except(lp, except) else {
            return false;
        };
        self.native_bound_sound(lp, entity, sound, source, volume, pitch, except, Some(seed))
    }
    /// A sound bound to `entity` from where it is now, leaving out connection `except`, with
    /// `seed` as [`NativeSoundRequest`](super::native_level_effects::NativeSoundRequest) says.
    fn native_bound_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
        except: Option<u32>,
        seed: Option<i64>,
    ) -> bool {
        let Some(target) = self.native_entity_target(lp, entity) else {
            return false;
        };
        let (Some(level), Some(at), id) = (
            self.entity_level(lp, entity),
            self.target_position(lp, target),
            entity.wire_id(),
        ) else {
            return false;
        };
        self.native_queue_sound(
            lp,
            super::native_level_effects::NativeSoundRequest {
                level,
                sound,
                at,
                source,
                volume,
                pitch,
                except,
                entity: Some(id),
                inline_range: None,
                seed,
            },
        )
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::side_ops::modapi_hooks::ModapiHooksSideGameExt as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
