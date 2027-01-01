//! Server-side entity-bound player sound broadcast and entity sound state lookup.
use crate::game::ServerGame;
use mod_api::EntityId;
use sunrise_game_data::sound_source::SoundEntityState;
use sunrise_gameplay_common::game::entity_sounds_common::saved_silent;

impl ServerGame<'_> {
    pub(in crate::game) fn server_play_player_bound_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &str,
        source: usize,
        volume: f32,
        pitch: f32,
        except_actor: bool,
    ) {
        let id = self.native_acting_entity(lp);
        let Some(state) = self.server_sound_entity_state(lp, id) else {
            return;
        };
        let except = except_actor.then_some(id);
        self.server_play_bound_sound(
            event,
            source,
            state.position,
            volume,
            pitch,
            id,
            state.silent,
            except,
        );
    }

    pub(in crate::game::server_side) fn server_sound_entity_state(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<SoundEntityState> {
        if id == self.native_acting_entity(lp)
            && let Some(player) = lp.common.pl.player.as_ref()
        {
            return Some(SoundEntityState {
                position: [player.position.x, player.position.y, player.position.z],
                silent: saved_silent(lp.pl.data.persistent.as_ref()),
                removed: false,
            });
        }
        let records = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        if let Some(guest) = self.server.lan.as_ref().and_then(|host| {
            host.hub
                .guests
                .iter()
                .find(|g| {
                    g.entity_id as u32 == id && g.placed && g.dimension == lp.common.lv.dim().id()
                })
                .and_then(|g| sunrise_sim::lan::GuestRead::of(g, &records))
        }) {
            return Some(SoundEntityState {
                position: guest.position(),
                silent: saved_silent(guest.progress.data.persistent.as_ref()),
                removed: false,
            });
        }
        let lv = &lp.common.lv;
        let key = lv.store.by_id(EntityId::new(id)?)?.entity_key()?;
        let base = lv.store.base(key)?;
        let position = base.position().components();
        if lv.bodies.tridents.contains(key) {
            return Some(SoundEntityState {
                position,
                silent: false,
                removed: false,
            });
        }
        lv.bodies.mobs.get(key)?;
        Some(SoundEntityState {
            position,
            silent: sunrise_sim::mobs::mob_synced_ref(&lv.store, key)?.silent(),
            removed: base.is_removed(),
        })
    }
}
