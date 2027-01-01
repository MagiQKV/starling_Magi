use super::commands::Target;
use crate::game::server_side::sculk_server::PlayerSource;
use sunrise_gameplay_common::game::api_values::TryIntoEngine;
use sunrise_gameplay_common::game::journal_level_effects::{DeferredGameEventPlayer, PendingWrite};
use sunrise_gameplay_common::game::transactions::After;
use sunrise_level::sculk::Context;

/// A game event's validated source and the facts listeners ask of it, captured before the event's cause can change.
#[derive(Clone, Copy)]
pub(in crate::game) struct GameEventCause {
    pub entity: mod_api::EntityRef,
    context: Context,
    player: Option<DeferredGameEventPlayer>,
    // The hook cause as it stood in the source's own turn, never the caller's.
    hook: Option<u32>,
}

impl crate::game::ServerGame<'_> {
    /// `entity` as the source of an event with no affected state, frozen now; None when it may not source one.
    pub(in crate::game::server_side) fn capture_game_event_cause(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: mod_api::EntityRef,
    ) -> Option<GameEventCause> {
        let target = self.game_event_actor_target(lp, entity)?;
        let frozen = |game: &Self, context: Context, player| GameEventCause {
            entity,
            context,
            player,
            hook: Self::game_event_cause(game.server.players.actor_entity(), &context),
        };
        if let Target::Guest(conn) = target {
            return self.as_player(lp, conn, |game, lp| {
                let context = game.player_context(lp, None);
                let player = game.deferred_player_source(lp);
                frozen(game, context, player)
            });
        }
        Some(match target {
            Target::Player => {
                let context = self.player_context(lp, None);
                let player = self.deferred_player_source(lp);
                frozen(self, context, player)
            }
            Target::Mob(id) => {
                let context = self.mob_context(lp, id, None);
                frozen(self, context, None)
            }
            _ => {
                let context = self.entity_event_context(lp, entity.id().get(), None);
                frozen(self, context, None)
            }
        })
    }

    /// Posts the event for a cause captured earlier, even if its source has since left the level; a player source resolves by its captured body lock, never as the caller.
    pub(in crate::game::server_side) fn post_captured_game_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        at: [f64; 3],
        cause: GameEventCause,
    ) {
        if self.has_open_transaction() {
            let level = lp.common.lv.dim();
            self.after_commit(
                lp,
                After::LevelWrite(Box::new(PendingWrite::GameEvent {
                    level,
                    event,
                    at,
                    context: cause.context,
                    cause: cause.hook,
                    player: cause.player,
                })),
            );
            return;
        }
        self.post_deferred_game_event(lp, event, at, cause.context, cause.hook, cause.player);
    }

    /// Posts `Level.gameEvent` for a mod after validating its source; inside a transaction the event waits for the commit with the source's facts frozen now.
    pub(in crate::game::server_side) fn post_contextual_game_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        at: [f64; 3],
        context: mod_api::GameEventContext,
    ) -> bool {
        let state = match context
            .affected_state
            .map(|state| state.try_into_engine(&()))
            .transpose()
        {
            Ok(state) => state,
            Err(_) => return false,
        };
        let Some(entity) = context.source_entity else {
            let context = self.who_context(lp, None, state);
            self.deliver_game_event(lp, event, at, context, None);
            return true;
        };
        let Some(target) = self.game_event_actor_target(lp, entity) else {
            return false;
        };
        if let Target::Guest(conn) = target {
            // Capture inside that exact guest's turn so cause and identity bind to its body.
            return self
                .as_player(lp, conn, |game, lp| {
                    let context = game.player_context(lp, state);
                    let player = game.deferred_player_source(lp);
                    game.deliver_game_event(lp, event, at, context, player);
                })
                .is_some();
        }
        let (context, player) = match target {
            Target::Player => (
                self.player_context(lp, state),
                self.deferred_player_source(lp),
            ),
            Target::Mob(id) => (self.mob_context(lp, id, state), None),
            _ => (
                self.entity_event_context(lp, entity.id().get(), state),
                None,
            ),
        };
        self.deliver_game_event(lp, event, at, context, player);
        true
    }

    /// The actor's target when it may source a game event now: resident in the installed level and, for a LAN guest, alive.
    pub(in crate::game::server_side) fn game_event_actor_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: mod_api::EntityRef,
    ) -> Option<Target> {
        let target = self.native_entity_target(lp, entity)?;
        if !self.native_entity_here(lp, entity) {
            return None;
        }
        if let Target::Guest(conn) = target {
            let alive = self
                .command_guest(conn)
                .is_some_and(|guest| !self.parked_guest_read(guest).body.death.dead);
            if !alive {
                return None;
            }
        }
        Some(target)
    }

    /// The installed actor as a deferred event's source: its exact lock and facts, never reduced to a record or a connection.
    fn deferred_player_source(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<DeferredGameEventPlayer> {
        self.capture_player_source(lp).map(PlayerSource::deferred)
    }

    /// Posts the event now, or queues it for the root commit with its context, hook cause and source player frozen while a transaction is open.
    fn deliver_game_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        event: &'static str,
        at: [f64; 3],
        context: Context,
        player: Option<DeferredGameEventPlayer>,
    ) {
        if !self.has_open_transaction() {
            self.post_game_event(lp, event, at, context);
            return;
        }
        let level = lp.common.lv.dim();
        let cause = Self::game_event_cause(self.server.players.actor_entity(), &context);
        self.after_commit(
            lp,
            After::LevelWrite(Box::new(PendingWrite::GameEvent {
                level,
                event,
                at,
                context,
                cause,
                player,
            })),
        );
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
