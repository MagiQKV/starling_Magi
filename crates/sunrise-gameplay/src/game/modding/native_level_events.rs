//! Events, explosions and lightning in a level for native server mods,
//! through a `LevelRef` (docs/modding/src/how-to/native-mods.md, "Entity and level handles"):
//! `Level.levelEvent`, `Level.gameEvent`, `ServerLevel.blockEvent`,
//! `Level.explode` and a summoned lightning bolt, in the handle's level, installed or parked.
use crate::game::ServerGame;
use mod_api::{
    BlockKey, EntityRef, ExplodeError, ExplosionInteraction, ExplosionSettings, LevelRef,
};
use sunrise_gameplay_common::game::journal_level_effects::PendingWrite;
use sunrise_gameplay_common::game::mod_api_host::{in_bounds, level_event_data_ok};
use sunrise_gameplay_common::game::transactions::After;
use sunrise_world::{level::BlockEventData, registry::BlockStateId};

impl ServerGame<'_> {
    /// Plays level event `id` at `pos` with `data` for the players near it
    /// (`Level.levelEvent(null, id, pos, data)`): `1000`s are sounds, `2000`s
    /// particles, as vanilla's `LevelEvent` numbers them (`2001` breaks a
    /// block with state id `data`). No player is left out, the acting one
    /// included. False for an event that carries a block state (2001, 2014,
    /// 3008) when `data` isn't one.
    pub fn level_level_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        id: i32,
        pos: [i32; 3],
        data: i32,
    ) -> bool {
        if !level_event_data_ok(id, data, self.common.res.facts().states.len()) {
            return false;
        }
        self.in_handle_level(lp, level, (), (), |game, lp| {
            let level = lp.common.lv.dim();
            game.emit_level_effect(
                lp,
                PendingWrite::Event {
                    level,
                    id,
                    pos,
                    data,
                },
            );
            Ok(())
        })
        .is_ok()
    }
    /// Plays the break effect of `state` at `pos` (`Level.levelEvent(2001, pos,
    /// Block.getId(state))`); the state's id is resolved here, never by the mod.
    pub fn level_block_break_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> bool {
        self.level_level_event(lp, level, 2001, pos, state.0 as i32)
    }
    /// Plays level event `id` for every player on the server
    /// (`ServerLevel.globalLevelEvent`), or for the players near `pos` when the
    /// `global_sound_events` rule is off. Refuses what `level_level_event` refuses.
    pub fn level_global_level_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        id: i32,
        pos: [i32; 3],
        data: i32,
    ) -> bool {
        if !level_event_data_ok(id, data, self.common.res.facts().states.len()) {
            return false;
        }
        self.in_handle_level(lp, level, (), (), |game, lp| {
            let level = lp.common.lv.dim();
            game.emit_level_effect(
                lp,
                PendingWrite::GlobalEvent {
                    level,
                    id,
                    pos,
                    data,
                },
            );
            Ok(())
        })
        .is_ok()
    }
    /// Sends game event `event` (`minecraft:block_change`...) from `at`, as
    /// `Level.gameEvent(event, at, context)`, with validated source and state.
    pub fn level_game_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        event: &str,
        at: [f64; 3],
        context: mod_api::GameEventContext,
    ) -> bool {
        let Some(event) = sunrise_level::sculk::intern(event) else {
            return false;
        };
        if !in_bounds(at) {
            return false;
        }
        self.in_handle_level(lp, level, (), (), |game, lp| {
            game.post_contextual_game_event(lp, event, at, context)
                .then_some(())
                .ok_or(())
        })
        .is_ok()
    }
    /// Queues block event `a`, `b` for `block` at `pos` in the handle's level
    /// (`ServerLevel.blockEvent`): `run_block_events` hands it to the block's
    /// `triggerEvent` after this tick's scheduled ticks if `pos` still holds
    /// `block`; inside a transaction it is queued when the root commits. False
    /// for an unresolved block key, a position outside the build height (it
    /// could never reach a block), a stale handle or a client.
    pub(in crate::game) fn level_block_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        block: BlockKey,
        a: i32,
        b: i32,
    ) -> bool {
        let Some(block) = sunrise_gameplay_common::game::api_values::behavior_block(
            block,
            self.common.res.behaviours(),
        ) else {
            return false;
        };
        let event = BlockEventData {
            pos: sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
            block,
            param_a: a,
            param_b: b,
            note_override: None,
        };
        self.in_handle_level(lp, level, (), (), |game, lp| {
            if !lp.common.lv.world.shape.contains_y(pos[1]) {
                return Err(());
            }
            if game.has_open_transaction() {
                let level = lp.common.lv.dim();
                game.after_commit(
                    lp,
                    After::LevelWrite(Box::new(PendingWrite::BlockEvent { level, event })),
                );
            } else {
                lp.common.lv.block_ticks.queue_block_event(event);
            }
            Ok(())
        })
        .is_ok()
    }
    /// Irrevocable: runs at once; refused with `Unsettled` while an open transaction holds state it could touch. Explodes at `center` as vanilla's full `Level.explode(source,
    /// damageSource, calculator, x, y, z, radius, fire, interaction, particles...,
    /// sound)` does (`native_explode`), the causing entity derived from
    /// `source`. Refused, with nothing exploded, for a stale
    /// `source` or one in another level, once the entity ids are exhausted, and as
    /// `native_explode` refuses.
    pub fn level_explode(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        source: Option<EntityRef>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: ExplosionInteraction,
        settings: ExplosionSettings,
    ) -> Result<(), ExplodeError> {
        if self.entity_ids_exhausted() {
            return Err(ExplodeError::Unavailable);
        }
        self.in_handle_level(
            lp,
            level,
            ExplodeError::Unavailable,
            ExplodeError::Unavailable,
            |game, lp| {
                if game.common.transactions.overlaps(lp.common.lv.dim()) {
                    return Err(ExplodeError::Unsettled);
                }
                let source = match source {
                    Some(entity) => Some(
                        game.native_explosion_source(lp, entity)
                            .ok_or(ExplodeError::Unavailable)?,
                    ),
                    None => None,
                };
                game.while_suspended(lp, |game, lp| {
                    game.native_explode(lp, source, center, radius, fire, interaction, settings)
                })
            },
        )
    }
    /// Strikes lightning at `at`, as summoning a `minecraft:lightning_bolt`
    /// does: it sets fire, hurts and converts what it hits (a pig to a
    /// zombified piglin...) and every player hears the thunder. With
    /// `visual_only` it only flashes and sounds (`setVisualOnly`). The
    /// `lightning_strike` hook hears it first with the cause `mod` and may
    /// cancel it. False for a chunk that isn't loaded or a canceled strike.
    pub(in crate::game) fn level_strike_lightning(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        at: [f64; 3],
        visual_only: bool,
    ) -> bool {
        if !in_bounds(at) {
            return false;
        }
        self.in_handle_level(lp, level, (), (), |game, lp| {
            let chunk = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
            if !lp.common.lv.world.chunks.contains_key(&chunk) {
                return Err(());
            }
            let block = [
                at[0].floor() as i32,
                at[1].floor() as i32,
                at[2].floor() as i32,
            ];
            if !game.lightning_strike_allowed(lp, None, block, "mod") {
                return Err(());
            }
            game.spawn_bolt(lp, at, visual_only);
            Ok(())
        })
        .is_ok()
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
