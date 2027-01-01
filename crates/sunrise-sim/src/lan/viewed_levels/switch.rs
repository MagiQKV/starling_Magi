//! A travel into a viewed level (#3716, 9e): `ServerPlayer.teleport(TeleportTransition)`'s
//! Respawn (keep 3) into a level the player's client views swaps the two on both sides, as
//! Immersive Portals moves the client's world reference with no loading screen. The chunks of the
//! level entered that its client was sent stay sent, now as its own; the level left becomes a
//! viewed level that keeps every chunk sent, lingering until an area covers it again. The client
//! keeps both worlds, but their entities are re-sent and the promoted world's weather is synced
//! from what the view last received.
//!
//! It is negotiated: only a client that answered revision 2 of `sunrise:levels`
//! (`viewed_levels::REVISION_2`) swaps. Such a client swaps on that Respawn exactly when it holds
//! the level entered as a viewed world, which is when this server has its view open. A travel of
//! a revision-1 client or into a level the client does not view, and a death's or an End exit's
//! Respawn (`PlayerList.respawn`), drops every view instead, and the client every viewed world.
//! So does a travel out of a level opened after the client's Login when the client is older than
//! revision 4, which cannot name that level. From revision 4 the server sends `swap` right after
//! the Respawn: the slot of the level entered and the next epoch, which the level left is bound
//! to. A client that did not swap refuses it, so the two sides never disagree in silence. With
//! the epochs spent, the view of the level entered is closed before the travel
//! (`Hub::before_travel`), which then swaps nothing (`sunrise_protocol::viewed_levels`).
use super::super::{
    PlayerBodies,
    chunk_watch::ChunkWatchKind,
    hub::{AttachmentSnapshot, Hub, levels::HubLevelId, tracked},
    player_parts::NO_RECORD,
    view_transition::{RoleBinding, RoleSet, ViewEpoch, ViewRole, ViewTransition},
    weather,
};
use super::view::View;
use smallvec::smallvec;
use sunrise_core::LevelKey;
use sunrise_mod_runtime::attachments::Holder;
use sunrise_protocol::viewed_levels::{self, Level};

/// The role a viewed level's client name binds: its slot or Login index; none past 31.
fn viewed_role(level: Level) -> Option<ViewRole> {
    let slot = u8::try_from(level.number()).ok().filter(|&slot| slot < 31);
    slot.map(ViewRole::Viewed)
}

/// A swap rebuilds only the own level and the slot of the level left; any other travel resets all.
pub(in crate::lan) fn travel_transition(
    entered: LevelKey,
    left: LevelKey,
    swap: Option<Level>,
    open: RoleSet,
    epoch: ViewEpoch,
) -> ViewTransition {
    let swapped = swap.and_then(|named| Some((named, viewed_role(named)?)));
    let Some((named, role)) = swapped else {
        return ViewTransition::Reset {
            retire: open.with(ViewRole::Active),
            reopen: smallvec![RoleBinding {
                role: ViewRole::Active,
                epoch,
                level: entered,
            }],
        };
    };
    let epoch = match named {
        Level::Bound { epoch, .. } => ViewEpoch::new(u64::from(epoch.unsigned_abs())),
        Level::Index(_) => epoch,
    };
    ViewTransition::Swap {
        a: RoleBinding {
            role: ViewRole::Active,
            epoch,
            level: entered,
        },
        b: RoleBinding {
            role,
            epoch,
            level: left,
        },
    }
}

impl Hub {
    /// Name the view of the level left, if the client will swap worlds. With the epochs spent,
    /// close the destination view before Respawn so the client takes it as an ordinary travel.
    pub(in crate::lan) fn before_travel(&mut self, level: HubLevelId, i: usize) -> Option<Level> {
        let entered = self.row(level).key.id();
        self.guests.update(i, |g| {
            let answer = g.sender.viewed_levels;
            if answer.bindings()
                && g.viewed.epochs_spent()
                && let Some(view) = g.viewed.views.remove(entered)
            {
                g.sender.send(viewed_levels::close(view.level));
            }
            if !answer.switches() {
                return None;
            }
            let destination = g.viewed.view(entered)?.level;
            g.viewed.name_left(&g.dimension, destination, answer)
        })
    }

    /// Exchange the views and chunks after the player moves, or drop all views when the client
    /// didn't swap worlds. Either way the player leaves `left`'s queues and entities.
    /// Returns the last weather sent to the promoted view, if any.
    pub(in crate::lan) fn leave_level(
        &mut self,
        level: HubLevelId,
        i: usize,
        left: &str,
        swap: Option<Level>,
        players: &mut impl PlayerBodies,
    ) -> Option<weather::State> {
        let entered_key = self.row(level).key;
        let entered = entered_key.id();
        let left_key = LevelKey::parse(left).expect("the level left has a valid id");
        let watching = self.chunk_watches.recording();
        let (kept, weather) = self.guests.update(i, |g| {
            let own = std::mem::take(&mut g.sent_chunks);
            g.pending_chunks.remove_all();
            g.recheck_chunks.clear();
            g.tracked_view = None;
            // Its client keeps nothing of the level entered past its view yet.
            g.viewed.own.reset();
            let open = (g.viewed.views.values())
                .filter_map(|view| viewed_role(view.level))
                .fold(RoleSet::EMPTY, RoleSet::with);
            let epoch = ViewEpoch::new(g.viewed.epochs.unsigned_abs());
            let transition = travel_transition(entered_key, left_key, swap, open, epoch);
            // The client drops the entities of the levels the transition retires: sent again.
            if transition.retires(ViewRole::Active) {
                g.tracker.clear();
            }
            let (Some(level), ViewTransition::Swap { .. }) = (swap, &transition) else {
                g.viewed.views.retain(|_, view| {
                    viewed_role(view.level).is_some_and(|r| !transition.retires(r))
                });
                return (Vec::new(), None);
            };
            let view = g
                .viewed
                .views
                .remove(entered)
                .expect("planned destination view");
            // The level left keeps what its client holds; the next pass starts its linger.
            let mut old = View::new(level);
            old.sent = own;
            g.viewed.views.insert(left.to_owned(), old);
            // What the view sent is the player's own now. The tracked view starts afresh, so
            // `update_view` forgets the chunks it doesn't track and queues the ones not yet sent.
            g.sent_chunks = view.sent;
            let mut kept: Vec<_> = g.sent_chunks.iter().copied().collect();
            kept.sort_unstable();
            if watching {
                let body = players.body_view(g.player).expect(NO_RECORD);
                let ((cx, cz), r) = (g.chunk(body), g.view_distance);
                for &key in kept.iter().filter(|&&(x, z)| tracked(cx, cz, r, x, z)) {
                    if g.watched.insert(key) {
                        self.chunk_watches.push(g, ChunkWatchKind::Watch, key);
                    }
                }
            }
            (kept, Some(view.weather))
        });
        // A viewed level's chunks went without their synced attachments.
        if self.sync_attachments {
            let player = self.guests[i].uuid;
            self.attachment_snapshots
                .extend(kept.into_iter().map(|(x, z)| AttachmentSnapshot {
                    player,
                    holder: Holder::Chunk([x, z]),
                    paired_sync_from: None,
                }));
        }
        weather
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(set: RoleSet) -> Vec<ViewRole> {
        set.roles().collect()
    }

    #[test]
    fn a_swap_keeps_a_third_open_view_out_of_both_scopes_and_a_reset_retires_all() {
        let open = RoleSet::of(&[ViewRole::Viewed(0), ViewRole::Viewed(1)]);
        let epoch = ViewEpoch::new(7);
        let named = Some(Level::Bound { slot: 0, epoch: 9 });
        let swap = travel_transition(LevelKey::NETHER, LevelKey::OVERWORLD, named, open, epoch);
        assert_eq!(swap.validate(), Ok(()));
        let expected = vec![ViewRole::Active, ViewRole::Viewed(0)];
        assert_eq!(roles(swap.client_retirement_scope()), expected);
        let resent: Vec<_> = swap.server_resend_scope().iter().map(|b| b.role).collect();
        assert_eq!(resent, expected);
        assert!(!swap.retires(ViewRole::Viewed(1)));
        let reset = travel_transition(LevelKey::NETHER, LevelKey::OVERWORLD, None, open, epoch);
        assert_eq!(reset.validate(), Ok(()));
        let all = [ViewRole::Active, ViewRole::Viewed(0), ViewRole::Viewed(1)];
        assert_eq!(roles(reset.client_retirement_scope()), all);
    }

    #[test]
    fn a_swap_into_a_slot_past_the_role_set_resets_every_view() {
        let open = RoleSet::of(&[ViewRole::Viewed(1)]);
        let named = Some(Level::Index(40));
        let epoch = ViewEpoch::FIRST;
        let travel = travel_transition(LevelKey::NETHER, LevelKey::END, named, open, epoch);
        assert!(matches!(travel, ViewTransition::Reset { .. }));
        assert!(travel.retires(ViewRole::Viewed(1)));
    }
}
