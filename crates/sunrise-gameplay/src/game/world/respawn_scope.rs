//! The one owning transit scope (§3.2) for respawn and level teleport: exact actor, source and destination, revalidated at every callback boundary, and the removed player kept until its placement commits.
use super::Dim;
use super::level_life::LevelPin;
use super::levels::level_entry::LevelLocator;
use super::levels::{LevelId, NotEntered};
use super::respawn_position::Respawn;
use super::server_travel::{SpawnAction, Trip};
use crate::game::ServerGame;
use crate::game::server_side::ServerTurn;
use crate::game::server_side::players::RetainedAttachments;
use sunrise_gameplay_common::game::transactions::{BodyGuard, LevelKey};
use sunrise_sim::lan::PlayerKey;

/// What a revalidation after a hook found changed; nothing was removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum StaleWhich {
    Actor,
    Source,
    Dest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct RespawnStale {
    pub(in crate::game) which: StaleWhich,
}

/// How a respawn ended once it passed revalidation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum RespawnOutcome {
    Placed,
    PlacedRaw,
    EndExit,
}

/// The player a trip or teleport acts on: the record and the exact body it had at capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct ActorLock {
    pub(in crate::game) key: PlayerKey,
    pub(in crate::game) body: BodyGuard,
}

/// The old player between the irreversible removal and its placement; never cloned.
pub(in crate::game) struct RemovedPlayer {
    pub(in crate::game) conn: u32,
    pub(in crate::game) to: Respawn,
    pub(in crate::game) was_death: bool,
    pub(in crate::game) copy: bool,
    pub(in crate::game) missing: bool,
    pub(in crate::game) attachments: Option<RetainedAttachments>,
    /// The replacement is installed and its respawn packets went out; recovery only finishes the placement.
    pub(in crate::game) begun: bool,
}

/// The exact actor, source and destination one transit captured at its ingress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct Transit {
    pub(in crate::game) actor: ActorLock,
    pub(in crate::game) source: LevelId,
    pub(in crate::game) dest: LevelId,
}

/// Why a transit's arrival did not run: the destination refused entry, or the actor changed on the way in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum ArrivalRefused {
    Entry(NotEntered),
    Stale(RespawnStale),
}

/// One player transit, respawn or level teleport: it owns the actor, source, pinned destination and recovery operand until placement commits.
pub(in crate::game) struct TransitScope<'s, 'g> {
    game: &'s mut ServerGame<'g>,
    lp: &'s mut ServerTurn,
    transit: Transit,
    conn: u32,
    dest: LevelPin,
    /// `Some` only between the irreversible removal and the point where placement commits.
    removed: Option<RemovedPlayer>,
}

impl ServerGame<'_> {
    /// The lock for the player on `conn` as it is now.
    pub(in crate::game) fn lock_actor(&self, conn: u32) -> Option<ActorLock> {
        let (key, body) = self.record_of_conn(conn)?;
        Some(ActorLock { key, body })
    }

    /// The connection of the locked player while its record and body are the ones captured.
    pub(in crate::game) fn resolve_lock(&self, lock: &ActorLock) -> Option<u32> {
        let conn = self.server.players.identity(lock.key)?.conn;
        let (key, body) = self.record_of_conn(conn)?;
        (key == lock.key && body == lock.body).then_some(conn)
    }

    /// Moves the old header's map and claim out for the removal and gives the header a fresh empty claim.
    fn retain_attachments(&mut self, actor: &ActorLock) -> Option<RetainedAttachments> {
        let players = &mut self.server.players;
        let current = players.header(actor.key)?.registration;
        let claim = match current {
            Some(claim) => claim,
            None => players.claim_attachments(actor.key, actor.body)?,
        };
        let mut map = std::mem::take(&mut players.header_mut(actor.key)?.attachments);
        map.retire();
        map.unbind_index();
        players.claim_attachments(actor.key, actor.body)?;
        Some(RetainedAttachments { claim, map })
    }

    /// Copies the retained original's eligible entries over the replacement's header map, retires the retained claim and hands back the original's map.
    pub(in crate::game) fn place_retained_attachments(
        &mut self,
        lp: &ServerTurn,
        removed: &mut RemovedPlayer,
        key: PlayerKey,
        uuid: u128,
    ) -> mod_api::Attachments {
        let Some(mut retained) = removed.attachments.take() else {
            return mod_api::Attachments::default();
        };
        let context = self.attachment_codec_context(lp);
        let Some(header) = self.server.players.header_mut(key) else {
            return std::mem::take(&mut *retained.map);
        };
        header.attachments.copy_clone_attachments_from(
            &retained.map,
            removed.was_death,
            context.as_ref(),
            mod_api::__private::registered_clone_attachment_policy,
            |owner, namespace, name, error| {
                mod_api::__private::report_attachment_clone_error(
                    mod_api::Holder::Player(uuid),
                    owner,
                    namespace,
                    name,
                    error,
                );
            },
        );
        std::mem::take(&mut *retained.map)
    }

    /// The actor's connection while `transit` is still what was captured: same record and body, still home in the installed source, destination open.
    pub(in crate::game) fn transit_stale(
        &self,
        lp: &ServerTurn,
        transit: &Transit,
    ) -> Result<u32, RespawnStale> {
        let stale = |which| RespawnStale { which };
        let conn = self
            .resolve_lock(&transit.actor)
            .ok_or(stale(StaleWhich::Actor))?;
        let home = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .and_then(|guest| Dim::try_from_id(&guest.dimension));
        if LevelKey::of(&lp.common.lv) != transit.source.key || home != Some(transit.source.key.dim)
        {
            return Err(stale(StaleWhich::Source));
        }
        if LevelLocator::check(&self.server.levels.0, lp, transit.dest).is_err() {
            return Err(stale(StaleWhich::Dest));
        }
        Ok(conn)
    }
}

impl<'s, 'g> TransitScope<'s, 'g> {
    /// Revalidates the captured transit with the source installed and pins its destination; nothing has happened yet.
    pub(in crate::game) fn open(
        game: &'s mut ServerGame<'g>,
        lp: &'s mut ServerTurn,
        transit: Transit,
    ) -> Result<Self, RespawnStale> {
        let conn = game.transit_stale(lp, &transit)?;
        let dest = game
            .server
            .levels
            .0
            .pin(lp, transit.dest)
            .map_err(|_| RespawnStale {
                which: StaleWhich::Dest,
            })?;
        Ok(Self {
            game,
            lp,
            transit,
            conn,
            dest,
            removed: None,
        })
    }

    pub(in crate::game) fn conn(&self) -> u32 {
        self.conn
    }

    /// Runs one step that may call back into mods and revalidates actor, source and destination; the output comes back either way so the caller can undo it.
    pub(in crate::game) fn step<R>(
        &mut self,
        f: impl FnOnce(&mut ServerGame<'g>, &mut ServerTurn, u32) -> R,
    ) -> (R, Result<(), RespawnStale>) {
        debug_assert!(self.removed.is_none(), "a step runs before the removal");
        let out = f(&mut *self.game, &mut *self.lp, self.conn);
        let fresh = match self.game.transit_stale(self.lp, &self.transit) {
            Ok(conn) if conn == self.conn => Ok(()),
            Ok(_) => Err(RespawnStale {
                which: StaleWhich::Actor,
            }),
            Err(stale) => Err(stale),
        };
        (out, fresh)
    }

    /// Unchecked access for recovery and for a final step nothing follows; never between a callback and the removal.
    pub(in crate::game) fn call<R>(
        &mut self,
        f: impl FnOnce(&mut ServerGame<'g>, &mut ServerTurn) -> R,
    ) -> R {
        f(&mut *self.game, &mut *self.lp)
    }

    /// The irreversible, callback-free removal: the scope owns the recovery operand from the same step that unlinks the body.
    pub(in crate::game) fn remove(&mut self, entity: Option<u32>, removed: RemovedPlayer) {
        self.game
            .remove_record_raw(self.lp, entity, removed, &mut self.removed);
    }

    /// Enters the pinned destination; the arrival borrows the operand the scope still owns and takes it only where placement commits.
    pub(in crate::game) fn arrive<R>(
        &mut self,
        f: impl FnOnce(&mut ServerGame<'g>, &mut ServerTurn, u32, &mut Option<RemovedPlayer>) -> R,
    ) -> Result<R, ArrivalRefused> {
        let Self {
            game,
            lp,
            transit,
            conn,
            removed,
            ..
        } = self;
        let (actor, conn, dest) = (transit.actor, *conn, transit.dest);
        let entered = game.run_in_level(lp, dest, |g, lp| {
            // After the removal the old body is gone by design; the record must still be the captured one on its connection.
            let same = if removed.is_some() {
                g.server
                    .players
                    .identity(actor.key)
                    .is_some_and(|identity| identity.conn == conn)
            } else {
                g.resolve_lock(&actor) == Some(conn)
            };
            if !same {
                return Err(ArrivalRefused::Stale(RespawnStale {
                    which: StaleWhich::Actor,
                }));
            }
            Ok(f(g, lp, conn, removed))
        });
        match entered {
            Ok(arrived) => arrived,
            Err(why) => Err(ArrivalRefused::Entry(why)),
        }
    }

    /// Whether the removed player still waits for its placement (the scope's drop places it raw).
    pub(in crate::game) fn holds_removed(&self) -> bool {
        self.removed.is_some()
    }

    /// The respawn route inside `run_in_level(trip.departure)`: the hook, the pre-removal callbacks, revalidation after each, one removal, placement.
    pub(in crate::game) fn respawn(
        game: &'s mut ServerGame<'g>,
        lp: &'s mut ServerTurn,
        trip: &Trip,
        action: SpawnAction,
        found: Respawn,
    ) -> Result<RespawnOutcome, RespawnStale> {
        let Some(conn) = game.resolve_lock(trip.actor()) else {
            return Err(RespawnStale {
                which: StaleWhich::Actor,
            });
        };
        let (dest, was_death, to, copy) = match action {
            SpawnAction::Replace { was_death } => {
                let decision = game.respawn_position(lp, conn, found, trip.missing(), !was_death);
                let (to, copy) =
                    decision.map_or((found, trip.missing().is_none()), |d| (d.to, d.copy));
                let dest = if to.dim == trip.arrival().key.dim {
                    trip.arrival()
                } else {
                    LevelId::loaded(lp, game, to.dim).ok_or(RespawnStale {
                        which: StaleWhich::Dest,
                    })?
                };
                (dest, was_death, to, copy)
            }
            SpawnAction::EndExit => (trip.arrival(), false, found, false),
        };
        let transit = Transit {
            actor: *trip.actor(),
            source: trip.departure(),
            dest,
        };
        let went_stale = |stale: &RespawnStale| {
            log::warn!("respawn of connection {conn} went stale: {:?}", stale.which);
        };
        if matches!(action, SpawnAction::EndExit) {
            // The End exit is a level teleport, which opens its own transit scope from this source.
            game.transit_stale(lp, &transit).inspect_err(went_stale)?;
            game.apply_end_exit(lp, trip, found);
            return Ok(RespawnOutcome::EndExit);
        }
        let mut scope = TransitScope::open(game, lp, transit).inspect_err(went_stale)?;
        let (entity, fresh) =
            scope.step(|g, lp, conn| g.prepare_old_player_removal(lp, conn, was_death));
        fresh.inspect_err(went_stale)?;
        let dest_instance = scope.dest.lifetime().instance;
        if let Some(refusal) =
            scope
                .game
                .player_respawn_home_refusal(scope.lp, trip.actor().key, dest_instance)
        {
            log::warn!("respawn of connection {conn} refused home admission: {refusal:?}");
            return Err(RespawnStale {
                which: StaleWhich::Dest,
            });
        }
        let attachments = scope.game.retain_attachments(trip.actor());
        let removed = RemovedPlayer {
            conn,
            to,
            was_death,
            copy,
            missing: trip.missing().is_some(),
            attachments,
            begun: false,
        };
        scope.remove(entity, removed);
        let placed = scope.arrive(|g, lp, _, removed| g.place_cloned_player(lp, removed));
        match placed {
            Ok(()) if !scope.holds_removed() => Ok(RespawnOutcome::Placed),
            Ok(()) => {
                log::error!(
                    "respawn of connection {conn} did not commit its placement; placing raw"
                );
                Ok(RespawnOutcome::PlacedRaw)
            }
            Err(refused) => {
                log::error!("respawn placement was refused ({refused:?}); placing raw");
                Ok(RespawnOutcome::PlacedRaw)
            }
        }
    }
}

impl Drop for TransitScope<'_, '_> {
    fn drop(&mut self) {
        // Unwind, refused entry or an uncommitted placement: callback-free raw placement at the pinned destination, else quarantine.
        if let Some(removed) = self.removed.take() {
            self.game
                .place_retained_raw(self.lp, removed, self.dest.key());
        }
    }
}
