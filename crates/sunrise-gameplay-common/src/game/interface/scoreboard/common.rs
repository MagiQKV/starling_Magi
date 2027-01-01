use crate::game::commands_common::Target;
use sunrise_game_data::scoreboard::{self as sb, Scoreboard};
use sunrise_sim::turn_changes::{CheckedRevision, RevisionStamp};
use sunrise_sim::{lan::playerdata::ints_uuid, save::uuid_text, store::base::EntityBase};

/// What `ServerPlayer` last recorded for the criteria that follow the player.
#[derive(Default)]
pub struct Recorded {
    /// `lastRecordedHealthAndAbsorption` (compared as a float).
    pub health_and_absorption: Option<f32>,
    pub(in crate::game) food: Option<i32>,
    pub(in crate::game) air: Option<i32>,
    pub(in crate::game) armor: Option<i32>,
    pub(in crate::game) xp: Option<i32>,
    pub(in crate::game) level: Option<i32>,
}
impl Recorded {
    /// The food, air, armor, xp and level criteria whose value differs from the last
    /// recorded one, recorded as they are returned (`ServerPlayer.doTick`).
    pub fn changed_scores(
        &mut self,
        food: i32,
        air: i32,
        armor: i32,
        xp: i32,
        level: i32,
    ) -> Vec<(&'static str, i32)> {
        let mut out = Vec::new();
        for (criteria, last, value) in [
            (sb::CRITERIA_FOOD, &mut self.food, food),
            (sb::CRITERIA_AIR, &mut self.air, air),
            (sb::CRITERIA_ARMOR, &mut self.armor, armor),
            (sb::CRITERIA_XP, &mut self.xp, xp),
            (sb::CRITERIA_LEVEL, &mut self.level, level),
        ] {
            if *last != Some(value) {
                *last = Some(value);
                out.push((criteria, value));
            }
        }
        out
    }
}
#[derive(Default)]
pub struct ScoreState {
    pub board: Scoreboard,
    /// `/data ... storage`.
    pub storage: sunrise_sim::command_storage::CommandStorage,
    pub stopwatches: sunrise_sim::stopwatches::Stopwatches,
    pub loaded: bool,
    pub recorded: Recorded,
    /// The team revision as of the last settlement; it opens a new epoch instead of wrapping and never goes back.
    committed_team_revision: CheckedRevision,
    /// The board team revision at the last settlement.
    committed_board_team_rev: u64,
    /// Moves on every aborted board restore, for derived caches that saw the discarded board.
    rollback_revision: CheckedRevision,
    /// Counts full board replacements so suspended frames rebase onto the replaced board.
    replace_count: u64,
    /// One entry per open transaction, innermost last.
    tx_frames: Vec<ScoreFrame>,
    #[cfg(test)]
    rev_base: u64,
}

/// Scoreboard transaction frames parked while a suspension runs outside them.
#[must_use = "the suspended scoreboard frames stay parked until they are resumed"]
pub struct SuspendedScoreFrames {
    frames: Vec<ScoreFrame>,
    before_board: Option<Scoreboard>,
    replace_count: u64,
}

/// The board team steps an open transaction made, counted in board revision differences so a wrap costs nothing.
struct ScoreFrame {
    /// The board team revision this frame counts its own steps from.
    start_board_rev: u64,
    /// Steps counted before `start_board_rev`: its own earlier ones and those of its committed children.
    accumulated: u128,
}

impl ScoreFrame {
    /// Moves the steps made since `start_board_rev` into `accumulated` and counts on from `now`.
    fn take_steps(&mut self, now: u64) {
        let steps = u128::from(now.wrapping_sub(self.start_board_rev));
        self.accumulated = self.accumulated.saturating_add(steps);
        self.start_board_rev = now;
    }
}

impl ScoreState {
    /// The committed team revision: frozen while a transaction is open, else moved on by every team change since the last settlement.
    pub fn team_revision(&self) -> RevisionStamp {
        let committed = self.committed_team_revision.stamp();
        if self.tx_frames.is_empty() {
            advanced(committed, self.at_rest_changes())
        } else {
            committed
        }
    }

    /// Moves on every aborted board restore, so a cache keyed on it drops what a discarded transaction showed.
    pub fn rollback_revision(&self) -> RevisionStamp {
        self.rollback_revision.stamp()
    }

    /// Installs `board` in place of the current one at a settled boundary, opening a new team revision epoch.
    pub fn replace_board(&mut self, board: Scoreboard) {
        assert!(
            self.tx_frames.is_empty(),
            "ScoreState::replace_board requires a settled boundary"
        );
        self.board = board;
        self.replace_count = self.replace_count.wrapping_add(1);
        self.committed_team_revision.reset_epoch();
        self.committed_board_team_rev = self.board_rev();
    }

    /// World open: everything goes back to a fresh world's state while every revision keeps moving forward.
    pub fn reset_for_world_open(&mut self) {
        self.storage = Default::default();
        self.stopwatches = Default::default();
        self.loaded = false;
        self.recorded = Recorded::default();
        self.replace_board(Scoreboard::default());
    }

    /// Settles every team change since the last settlement into the committed revision; does nothing while a transaction is open.
    pub fn settle_at_rest(&mut self) {
        if self.tx_frames.is_empty() {
            let pending = self.at_rest_changes();
            self.fold(u128::from(pending));
            self.committed_board_team_rev = self.board_rev();
        }
    }

    /// A transaction opens: the steps before it stay with the committed revision or its parent.
    pub fn open_frame(&mut self) {
        let now = self.board_rev();
        match self.tx_frames.last_mut() {
            Some(parent) => parent.take_steps(now),
            None => self.settle_at_rest(),
        }
        self.tx_frames.push(ScoreFrame {
            start_board_rev: now,
            accumulated: 0,
        });
    }

    /// The innermost transaction commits: its steps pass to its parent, or into the committed revision at the root.
    pub fn commit_frame(&mut self) {
        let now = self.board_rev();
        let Some(mut frame) = self.tx_frames.pop() else {
            self.settle_at_rest();
            return;
        };
        frame.take_steps(now);
        self.hand_up(frame.accumulated, now);
    }

    /// The innermost transaction aborts; with the board it `saved`, every step it made is discarded with the board.
    pub fn abort_frame(&mut self, saved: Option<Scoreboard>) {
        let Some(saved) = saved else {
            // Nothing was put back, so the steps it made are still on the board.
            self.commit_frame();
            return;
        };
        self.board.restore(saved);
        self.rollback_revision.bump();
        self.tx_frames.pop();
        let now = self.board_rev();
        self.hand_up(0, now);
    }

    /// Parks every open transaction frame so writes inside a suspension settle immediately.
    pub fn suspend_frames(&mut self, has_saved_boards: bool) -> SuspendedScoreFrames {
        let now = self.board_rev();
        match self.tx_frames.last_mut() {
            Some(top) => {
                top.take_steps(now);
                self.committed_board_team_rev = now;
            }
            None => self.settle_at_rest(),
        }
        SuspendedScoreFrames {
            frames: std::mem::take(&mut self.tx_frames),
            before_board: has_saved_boards.then(|| self.board.clone()),
            replace_count: self.replace_count,
        }
    }

    /// Re-bases parked transaction board snapshots with every edit committed during suspension.
    fn rebase_suspended_boards<'a>(
        &self,
        parked: &SuspendedScoreFrames,
        parked_boards: impl IntoIterator<Item = &'a mut Option<Scoreboard>>,
        committed_after: &Scoreboard,
    ) {
        if self.replace_count != parked.replace_count {
            for saved in parked_boards {
                if saved.is_some() {
                    *saved = Some(committed_after.clone());
                }
            }
        } else if let Some(before) = &parked.before_board
            && !committed_after.same_identities_and_content(before)
        {
            for saved in parked_boards {
                if let Some(board) = saved.as_mut() {
                    board.apply_delta_from(before, committed_after);
                }
            }
        }
    }

    /// Restores parked frames after a suspension whose own stack is empty again.
    pub fn resume_frames<'a>(
        &mut self,
        mut parked: SuspendedScoreFrames,
        parked_boards: impl IntoIterator<Item = &'a mut Option<Scoreboard>>,
    ) {
        self.settle_at_rest();
        self.rebase_suspended_boards(&parked, parked_boards, &self.board);
        let now = self.board_rev();
        if let Some(top) = parked.frames.last_mut() {
            top.start_board_rev = now;
        }
        self.tx_frames = parked.frames;
    }

    /// Restores parked frames, nesting any frames left open inside the suspension on top.
    pub fn resume_frames_extending<'a>(
        &mut self,
        parked: SuspendedScoreFrames,
        parked_boards: impl IntoIterator<Item = &'a mut Option<Scoreboard>>,
        committed_board: Option<&Scoreboard>,
    ) {
        if self.tx_frames.is_empty() {
            self.resume_frames(parked, parked_boards);
            return;
        }
        let after = committed_board.unwrap_or(&self.board);
        self.rebase_suspended_boards(&parked, parked_boards, after);
        let inner = std::mem::replace(&mut self.tx_frames, parked.frames);
        self.tx_frames.extend(inner);
    }

    /// Truncates open frames during panic recovery so score frames never outlive transaction frames.
    pub fn truncate_frames(&mut self, len: usize) {
        if self.tx_frames.len() > len {
            self.tx_frames.truncate(len);
            let now = self.board_rev();
            if let Some(top) = self.tx_frames.last_mut() {
                top.start_board_rev = now;
            } else {
                self.committed_board_team_rev = now;
            }
        }
    }

    /// Gives a closed frame's kept `steps` to its parent, or folds them at the root.
    fn hand_up(&mut self, steps: u128, now: u64) {
        match self.tx_frames.last_mut() {
            Some(parent) => {
                parent.accumulated = parent.accumulated.saturating_add(steps);
                parent.start_board_rev = now;
            }
            None => {
                self.fold(steps);
                self.committed_board_team_rev = now;
            }
        }
    }

    fn at_rest_changes(&self) -> u64 {
        self.board_rev().wrapping_sub(self.committed_board_team_rev)
    }

    #[cfg(not(test))]
    fn board_rev(&self) -> u64 {
        self.board.team_revision()
    }

    // Tests shift the revision ScoreState sees so it wraps without 2^64 board writes.
    #[cfg(test)]
    fn board_rev(&self) -> u64 {
        self.board.team_revision().wrapping_add(self.rev_base)
    }

    fn fold(&mut self, mut steps: u128) {
        while steps > 0 {
            let chunk = u64::try_from(steps).unwrap_or(u64::MAX);
            self.committed_team_revision.advance(chunk);
            steps -= u128::from(chunk);
        }
    }
}

/// `stamp` moved on by `changes` single steps, opening the next epoch where `rev` would overflow.
fn advanced(stamp: RevisionStamp, changes: u64) -> RevisionStamp {
    match stamp.rev.checked_add(changes) {
        Some(rev) => RevisionStamp::new(stamp.epoch, rev),
        None => RevisionStamp::new(
            stamp
                .epoch
                .checked_add(1)
                .expect("revision epoch exhausted"),
            changes - (u64::MAX - stamp.rev) - 1,
        ),
    }
}

/// `TamableAnimal.getTeam`: a pet's own team, else, when it is tamed, its root
/// owner's, else none. An untamed pet has no owner to take one from.
pub fn pet_team<'a>(board: &'a Scoreboard, own: &str, owner: Option<&str>) -> Option<&'a sb::Team> {
    board
        .players_team(own)
        .or_else(|| board.players_team(owner?))
}
/// A tamed pet's owner (`TamableAnimal.getOwnerReference` while `isTame`).
pub fn tame_owner(m: &sunrise_sim::mobs::Mob) -> Option<[i32; 4]> {
    m.extra.tame.then_some(m.extra.owner).flatten()
}
/// `TamableAnimal.getRootOwner`: the owner, or that owner's own root owner
/// while it is a tamed pet itself. `pet_owner` is the owner of the tamed pet
/// with a UUID, if it has one.
pub fn root_owner(
    mut owner: [i32; 4],
    pet_owner: impl Fn([i32; 4]) -> Option<[i32; 4]>,
) -> [i32; 4] {
    // shortcut: vanilla has no cycle check, this bound stops a hand-made loop.
    for _ in 0..64 {
        match pet_owner(owner) {
            Some(next) => owner = next,
            None => break,
        }
    }
    owner
}

pub trait CommonGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// `Entity.getScoreboardName`: another player's profile name
    /// (`Player.getScoreboardName`), any other entity's UUID.
    fn scoreboard_name(&self, id: u32, uuid: [i32; 4]) -> String {
        crate::game::side_ops::player::SideOps::side_remote_player_name(self.side_state(), id)
            .map_or_else(|| uuid_text(uuid), str::to_owned)
    }

    /// `Entity.getTeam`: the team holding this entity's scoreboard name (its UUID).
    fn entity_team<'__loan>(
        &'__loan self,
        lp: &crate::game::Turn<Self::TurnSide>,
        id: u32,
    ) -> Option<&'__loan sb::Team>
    where
        '__sg: '__loan,
    {
        if self.score.board.teams.is_empty() {
            return None;
        }
        let key = self.side_entity_key_of_wire(lp, id)?;
        let uuid = self.side_entity_base(lp, key)?.uuid;
        let own = self.scoreboard_name(id, uuid);
        self.score.board.players_team(&own)
    }

    /// [`mob_team`](Self::mob_team) of a mob at hand, without looking it up.
    fn mob_team_of<'__loan>(
        &'__loan self,
        lp: &crate::game::Turn<Self::TurnSide>,
        m: &sunrise_sim::mobs::Mob,
        base: &EntityBase,
    ) -> Option<&'__loan sb::Team>
    where
        '__sg: '__loan,
    {
        if self.score.board.teams.is_empty() {
            return None;
        }
        self.team_with_owner(lp, base.id.get(), || tame_owner(m))
    }

    /// A mob's own team, else its tamed owner's (`owner` is asked only then).
    fn team_with_owner<'__loan>(
        &'__loan self,
        lp: &crate::game::Turn<Self::TurnSide>,
        id: u32,
        owner: impl FnOnce() -> Option<[i32; 4]>,
    ) -> Option<&'__loan sb::Team>
    where
        '__sg: '__loan,
    {
        let key = self.side_entity_key_of_wire(lp, id)?;
        let uuid = self.side_entity_base(lp, key)?.uuid;
        let own = self.scoreboard_name(id, uuid);
        if let Some(team) = self.score.board.players_team(&own) {
            return Some(team);
        }
        let owner = owner().and_then(|o| self.root_owner_name(lp, o));
        pet_team(&self.score.board, &own, owner.as_deref())
    }

    /// `TamableAnimal.getRootOwner().getScoreboardName`: a pet's owner, through
    /// owners that are tamed pets themselves.
    fn root_owner_name(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        owner: [i32; 4],
    ) -> Option<String> {
        let pet_owner = |uuid: [i32; 4]| {
            let Target::Mob(pet) = self.target_by_uuid(lp, ints_uuid(uuid))? else {
                return None;
            };
            let key = self.side_entity_key_of_wire(lp, pet)?;
            let pet = lp.common.lv.bodies.mobs.get(key).filter(|m| m.extra.tame)?;
            pet.extra.owner
        };
        let root = root_owner(owner, pet_owner);
        Some(match self.target_by_uuid(lp, ints_uuid(root))? {
            Target::Player => self.acting_player_name(lp).to_owned(),
            Target::Guest(conn) => self.command_guest(conn)?.name.clone(),
            Target::Mob(id) => self.scoreboard_name(id, root),
            _ => uuid_text(root),
        })
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> CommonGameExt1<'__sg> for G {}

use crate::game::commands_common::CommandsCommonGameExt2 as _;
use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;

#[cfg(test)]
mod tests {
    use super::*;

    fn settled_with_team() -> ScoreState {
        let mut score = ScoreState::default();
        score.board.add_team("red");
        score.settle_at_rest();
        score
    }

    fn settled_at_board_rev(rev: u64) -> ScoreState {
        let mut score = settled_with_team();
        score.rev_base = rev.wrapping_sub(score.board.team_revision());
        score.committed_board_team_rev = rev;
        assert_eq!(score.board_rev(), rev);
        score
    }

    fn write_objective(board: &mut Scoreboard) {
        board.score_mut("Steve", "kills").value += 1;
    }

    fn saved(score: &ScoreState) -> Option<Scoreboard> {
        Some(score.board.clone())
    }

    #[test]
    fn a_replaced_board_keeps_the_team_revision_moving_forward() {
        let mut score = ScoreState::default();
        score.board.add_team("red");
        let before = score.team_revision();
        score.replace_board(Scoreboard::default());
        assert_eq!(score.board.team_revision(), 0);
        assert!(score.team_revision() > before);
        score.board.add_to_team("Steve", "red");
        assert!(score.team_revision() > before);
    }

    #[test]
    fn a_wrapping_board_revision_still_moves_the_team_revision_forward() {
        let mut score = ScoreState {
            committed_board_team_rev: u64::MAX,
            ..Default::default()
        };
        let before = score.committed_team_revision.stamp();
        assert_eq!(score.board.team_revision(), 0);
        let wrapped = score.team_revision();
        assert!(wrapped > before);
        score.settle_at_rest();
        assert_eq!(score.team_revision(), wrapped);
        score.board.add_team("red");
        assert!(score.team_revision() > wrapped);
        assert_eq!(
            advanced(RevisionStamp::new(3, u64::MAX - 1), 3),
            RevisionStamp::new(4, 1)
        );
        let mut stepped = CheckedRevision::new();
        for _ in 0..5 {
            stepped.bump();
        }
        assert_eq!(advanced(RevisionStamp::ZERO, 5), stepped.stamp());
    }

    #[test]
    fn world_open_keeps_the_revisions_moving_forward() {
        let mut score = settled_with_team();
        score.loaded = true;
        let (team, rollback) = (score.team_revision(), score.rollback_revision());
        score.reset_for_world_open();
        assert!(score.team_revision() > team);
        assert_eq!(score.rollback_revision(), rollback);
        assert!(!score.loaded);
        assert!(score.board == Scoreboard::default());
    }

    #[test]
    fn the_team_revision_is_frozen_inside_a_transaction_and_never_goes_back_on_abort() {
        let mut score = settled_with_team();
        let (team, rollback) = (score.team_revision(), score.rollback_revision());
        score.open_frame();
        let root = saved(&score);
        score.board.add_team("blue");
        assert_eq!(score.team_revision(), team);
        score.open_frame();
        score.board.add_to_team("Steve", "blue");
        assert_eq!(score.team_revision(), team);
        score.commit_frame();
        assert_eq!(score.team_revision(), team);
        score.abort_frame(root);
        assert_eq!(score.team_revision(), team);
        score.settle_at_rest();
        assert_eq!(score.team_revision(), team);
        assert!(score.rollback_revision() > rollback);
        assert!(score.board.team("blue").is_none());
        score.open_frame();
        score.board.add_team("blue");
        assert_eq!(score.team_revision(), team);
        score.commit_frame();
        assert!(score.team_revision() > team);
    }

    #[test]
    fn a_root_abort_leaves_the_committed_revision_and_moves_the_rollback_revision() {
        for teams in [true, false] {
            let mut score = settled_with_team();
            let (team, rollback) = (score.team_revision(), score.rollback_revision());
            score.open_frame();
            let root = saved(&score);
            if teams {
                score.board.add_team("blue");
            } else {
                write_objective(&mut score.board);
            }
            score.abort_frame(root);
            score.settle_at_rest();
            assert_eq!(score.team_revision(), team, "teams written: {teams}");
            assert!(score.rollback_revision() > rollback);
            assert!(score.board.team("blue").is_none());
            assert!(score.board.score("Steve", "kills").is_none());
        }
    }

    #[test]
    fn a_root_commit_moves_the_committed_revision_only_for_team_changes() {
        let mut score = settled_with_team();
        let team = score.team_revision();
        score.open_frame();
        write_objective(&mut score.board);
        score.commit_frame();
        assert_eq!(score.team_revision(), team);
        score.open_frame();
        score.board.add_to_team("Steve", "red");
        score.commit_frame();
        assert!(score.team_revision() > team);
    }

    #[test]
    fn a_nested_abort_is_discarded_whatever_the_outer_frame_does() {
        for (outer_teams, outer_commits) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            let mut score = settled_with_team();
            let team = score.team_revision();
            score.open_frame();
            let outer = saved(&score);
            if outer_teams {
                score.board.add_team("blue");
            } else {
                write_objective(&mut score.board);
            }
            score.open_frame();
            let inner = saved(&score);
            score.board.add_to_team("Steve", "red");
            score.abort_frame(inner);
            assert_eq!(score.team_revision(), team);
            if outer_commits {
                score.commit_frame();
                assert_eq!(score.team_revision() > team, outer_teams);
            } else {
                score.abort_frame(outer);
                assert_eq!(score.team_revision(), team);
            }
            assert!(score.board.players_team("Steve").is_none());
        }
    }

    #[test]
    fn sibling_nested_aborts_leave_the_root_commit_unmoved() {
        let mut score = settled_with_team();
        let (team, rollback) = (score.team_revision(), score.rollback_revision());
        score.open_frame();
        for name in ["blue", "green"] {
            score.open_frame();
            let child = saved(&score);
            score.board.add_team(name);
            score.abort_frame(child);
        }
        score.commit_frame();
        assert_eq!(score.team_revision(), team);
        assert!(score.rollback_revision() > rollback);
        score.open_frame();
        score.board.add_team("blue");
        score.open_frame();
        let child = saved(&score);
        score.board.add_team("green");
        score.abort_frame(child);
        score.commit_frame();
        assert!(score.team_revision() > team);
        assert!(score.board.team("blue").is_some());
        assert!(score.board.team("green").is_none());
    }

    #[test]
    fn a_root_abort_keeps_team_changes_made_before_it_opened() {
        let mut score = settled_with_team();
        let settled = score.team_revision();
        score.board.add_team("blue");
        let at_rest = score.team_revision();
        assert!(at_rest > settled);
        score.open_frame();
        assert_eq!(score.team_revision(), at_rest);
        let root = saved(&score);
        score.open_frame();
        let sibling = saved(&score);
        score.board.add_team("green");
        score.abort_frame(sibling);
        score.board.add_to_team("Steve", "red");
        score.abort_frame(root);
        assert_eq!(score.team_revision(), at_rest);
        score.settle_at_rest();
        assert_eq!(score.team_revision(), at_rest);
        assert!(score.board.team("blue").is_some());
        assert!(score.board.team("green").is_none());
    }

    #[test]
    fn an_at_rest_team_edit_moves_on_at_once_and_opening_a_frame_keeps_it() {
        let mut score = settled_with_team();
        let settled = score.team_revision();
        score.board.add_team("blue");
        let at_rest = score.team_revision();
        assert_eq!(at_rest, advanced(settled, 1));
        score.board.add_to_team("Steve", "blue");
        let joined = score.team_revision();
        assert!(joined > at_rest);
        score.open_frame();
        assert_eq!(score.team_revision(), joined);
        score.commit_frame();
        assert_eq!(score.team_revision(), joined);
    }

    #[test]
    fn an_abort_without_a_saved_board_keeps_the_team_steps_it_left() {
        let mut score = settled_with_team();
        let (team, rollback) = (score.team_revision(), score.rollback_revision());
        score.open_frame();
        score.board.add_team("blue");
        score.abort_frame(None);
        assert_eq!(score.team_revision(), advanced(team, 1));
        assert_eq!(score.rollback_revision(), rollback);
        assert!(score.board.team("blue").is_some());
    }

    #[test]
    fn nested_and_root_aborts_across_the_board_revision_wrap_add_no_steps() {
        let mut score = settled_at_board_rev(u64::MAX - 1);
        let team = score.team_revision();
        score.open_frame();
        let root = saved(&score);
        score.board.add_to_team("Steve", "red");
        score.open_frame();
        let child = saved(&score);
        score.board.add_team("blue");
        score.board.add_to_team("Alex", "blue");
        assert!(
            score.board_rev() < u64::MAX - 1,
            "the board revision wrapped"
        );
        score.abort_frame(child);
        assert_eq!(score.team_revision(), team);
        score.abort_frame(root);
        assert_eq!(score.team_revision(), team);
        score.settle_at_rest();
        assert_eq!(score.team_revision(), team);
        score.board.add_team("green");
        assert_eq!(score.team_revision(), advanced(team, 1));
    }

    #[test]
    fn an_outer_commit_across_the_wrap_keeps_only_its_own_team_steps() {
        let mut score = settled_at_board_rev(u64::MAX - 1);
        let team = score.team_revision();
        score.open_frame();
        score.board.add_team("blue");
        score.open_frame();
        let inner = saved(&score);
        score.board.add_team("green");
        score.board.add_to_team("Steve", "green");
        assert!(
            score.board_rev() < u64::MAX - 1,
            "the board revision wrapped"
        );
        score.abort_frame(inner);
        let before_join = score.board_rev();
        score.board.add_to_team("Alex", "blue");
        let joined = score.board_rev().wrapping_sub(before_join);
        score.commit_frame();
        assert_eq!(score.team_revision(), advanced(team, 1 + joined));
        assert!(score.board.team("green").is_none());
        assert!(score.board.players_team("Alex").is_some());
    }

    #[test]
    fn suspended_commits_survive_outer_abort_for_pre_and_post_suspension_outer_writes() {
        let mut score = settled_with_team();
        let (team, rollback) = (score.team_revision(), score.rollback_revision());
        score.open_frame();
        let mut outer = saved(&score);
        score.board.add_team("outer_uncommitted");
        assert_eq!(score.team_revision(), team);

        let parked = score.suspend_frames(outer.is_some());
        assert_eq!(score.team_revision(), team);

        score.board.add_team("suspended_at_rest");
        let after_at_rest = score.team_revision();
        assert_eq!(after_at_rest, advanced(team, 1));

        score.open_frame();
        score.board.add_team("suspended_committed");
        assert_eq!(score.team_revision(), after_at_rest);
        score.commit_frame();
        let after_commit = score.team_revision();
        assert_eq!(after_commit, advanced(after_at_rest, 1));

        score.resume_frames(parked, std::iter::once(&mut outer));
        assert_eq!(score.team_revision(), after_commit);
        score.abort_frame(outer);
        assert!(score.board.team("outer_uncommitted").is_none());
        assert!(score.board.team("suspended_at_rest").is_some());
        assert!(score.board.team("suspended_committed").is_some());
        assert_eq!(score.team_revision(), after_commit);
        score.settle_at_rest();
        assert_eq!(score.team_revision(), after_commit);
        assert!(score.rollback_revision() > rollback);

        let rollback_2 = score.rollback_revision();
        score.open_frame();
        let mut outer_late: Option<Scoreboard> = None;
        let parked = score.suspend_frames(outer_late.is_some());
        score.board.add_team("suspended_second");
        let after_second = score.team_revision();
        assert_eq!(after_second, advanced(after_commit, 1));
        score.resume_frames(parked, std::iter::once(&mut outer_late));
        outer_late = saved(&score);
        score.board.add_team("outer_after_resume");
        score.abort_frame(outer_late);
        assert!(score.board.team("outer_after_resume").is_none());
        assert!(score.board.team("suspended_second").is_some());
        assert_eq!(score.team_revision(), after_second);
        assert!(score.rollback_revision() > rollback_2);

        let rollback_3 = score.rollback_revision();
        let orig_prefix = score.board.team("red").unwrap().prefix.clone();
        score.open_frame();
        let mut outer_overlap = saved(&score);
        score.board.team_mut("red").unwrap().prefix = sb::literal("[OUTER]");
        let parked = score.suspend_frames(outer_overlap.is_some());
        score.board.team_mut("red").unwrap().color = Some("gold".into());
        let after_color = score.team_revision();
        score.open_frame();
        let inner_open = saved(&score);
        score.board.add_team("inner_uncommitted");
        score.board.team_mut("red").unwrap().suffix = sb::literal("[INNER]");
        score.resume_frames_extending(
            parked,
            std::iter::once(&mut outer_overlap),
            inner_open.as_ref(),
        );
        score.abort_frame(inner_open);
        score.abort_frame(outer_overlap);
        let red = score.board.team("red").unwrap();
        assert_eq!(red.prefix, orig_prefix);
        assert_eq!(red.color.as_deref(), Some("gold"));
        assert_eq!(red.suffix, sb::literal(""));
        assert!(score.board.team("inner_uncommitted").is_none());
        assert_eq!(score.team_revision(), after_color);
        assert!(score.rollback_revision() > rollback_3);

        score.board.add_objective(
            "kills",
            sb::CRITERIA_DUMMY,
            sb::literal("Kills"),
            sb::RenderType::Integer,
            false,
            None,
        );
        score.board.set("Steve", "kills", 5);
        score.board.add_to_team("Steve", "red");
        let old_obj_id = score.board.objective("kills").unwrap().identity.0;
        let old_team_id = score.board.team("red").unwrap().identity.0;
        score.settle_at_rest();

        score.open_frame();
        let mut outer_replace = saved(&score);
        score.board.add_team("outer_temp");
        let parked = score.suspend_frames(outer_replace.is_some());
        score.board.remove_objective("kills");
        score.board.add_objective(
            "kills",
            sb::CRITERIA_DUMMY,
            sb::literal("Kills"),
            sb::RenderType::Integer,
            false,
            None,
        );
        score.board.set("Steve", "kills", 5);
        score.board.remove_team("red");
        score.board.add_team("red");
        score.board.add_to_team("Steve", "red");
        let new_obj_id = score.board.objective("kills").unwrap().identity.0;
        let new_team_id = score.board.team("red").unwrap().identity.0;
        assert_ne!(new_obj_id, old_obj_id);
        assert_ne!(new_team_id, old_team_id);
        score.resume_frames(parked, std::iter::once(&mut outer_replace));
        score.abort_frame(outer_replace);
        assert!(score.board.team("outer_temp").is_none());
        assert!(score.board.objective_by_identity(old_obj_id).is_none());
        assert_eq!(
            score.board.objective("kills").unwrap().identity.0,
            new_obj_id
        );
        assert_eq!(score.board.score("Steve", "kills").unwrap().value, 5);
        assert!(score.board.team_by_identity(old_team_id).is_none());
        assert_eq!(score.board.team("red").unwrap().identity.0, new_team_id);
        assert_eq!(score.board.players_team("Steve").unwrap().name, "red");

        score.board.set_display_objective("sidebar", Some("kills"));
        score.settle_at_rest();
        let prev_obj_id = score.board.objective("kills").unwrap().identity.0;
        let prev_team_id = score.board.team("red").unwrap().identity.0;
        score.open_frame();
        let mut outer_delete = saved(&score);
        score.board.remove_objective("kills");
        score.board.remove_team("red");
        let parked = score.suspend_frames(outer_delete.is_some());
        score.board.add_objective(
            "kills",
            sb::CRITERIA_DUMMY,
            sb::literal("Kills"),
            sb::RenderType::Integer,
            false,
            None,
        );
        score.board.add_team("red");
        let fresh_obj_id = score.board.objective("kills").unwrap().identity.0;
        let fresh_team_id = score.board.team("red").unwrap().identity.0;
        score.resume_frames(parked, std::iter::once(&mut outer_delete));
        score.abort_frame(outer_delete);
        assert!(score.board.objective_by_identity(prev_obj_id).is_none());
        assert_eq!(
            score.board.objective("kills").unwrap().identity.0,
            fresh_obj_id
        );
        assert!(score.board.score("Steve", "kills").is_none());
        assert!(score.board.display_objective("sidebar").is_none());
        assert!(score.board.team_by_identity(prev_team_id).is_none());
        assert_eq!(score.board.team("red").unwrap().identity.0, fresh_team_id);
        assert!(score.board.players_team("Steve").is_none());

        score.board.set("Steve", "kills", 9);
        score.board.set_display_objective("sidebar", Some("kills"));
        score.board.add_to_team("Steve", "red");
        score.settle_at_rest();
        let keep_obj_id = score.board.objective("kills").unwrap().identity.0;
        let keep_team_id = score.board.team("red").unwrap().identity.0;
        score.open_frame();
        let mut outer_recreate = saved(&score);
        score.board.remove_objective("kills");
        score.board.add_objective(
            "kills",
            sb::CRITERIA_DUMMY,
            sb::literal("Kills"),
            sb::RenderType::Integer,
            false,
            None,
        );
        score.board.remove_team("red");
        score.board.add_team("red");
        let parked = score.suspend_frames(outer_recreate.is_some());
        score.board.add_team("unrelated_suspended");
        score.resume_frames(parked, std::iter::once(&mut outer_recreate));
        score.abort_frame(outer_recreate);
        assert!(score.board.team("unrelated_suspended").is_some());
        assert_eq!(
            score.board.objective("kills").unwrap().identity.0,
            keep_obj_id
        );
        assert_eq!(score.board.score("Steve", "kills").unwrap().value, 9);
        assert_eq!(
            score.board.display_objective("sidebar").unwrap().name,
            "kills"
        );
        assert_eq!(score.board.team("red").unwrap().identity.0, keep_team_id);
        assert_eq!(score.board.players_team("Steve").unwrap().name, "red");
    }

    #[test]
    fn suspended_at_rest_edit_and_outer_commit_keep_both_step_counts() {
        let mut score = settled_with_team();
        let team = score.team_revision();
        score.open_frame();
        score.board.add_team("outer_before");
        let parked = score.suspend_frames(false);
        score.board.add_team("suspended_edit");
        let during = score.team_revision();
        assert_eq!(during, advanced(team, 1));
        score.resume_frames(parked, std::iter::empty());
        assert_eq!(score.team_revision(), during);
        score.board.add_team("outer_after");
        assert_eq!(score.team_revision(), during);
        score.commit_frame();
        assert_eq!(score.team_revision(), advanced(during, 2));
    }

    #[test]
    fn suspend_at_rest_preserves_unsettled_team_edits() {
        let mut score = settled_with_team();
        score.board.add_team("blue");
        let before = score.team_revision();
        let parked = score.suspend_frames(false);
        assert_eq!(score.team_revision(), before);
        score.resume_frames(parked, std::iter::empty());
        assert_eq!(score.team_revision(), before);
    }

    #[test]
    fn resume_frames_extending_and_truncate_frames_keep_stack_aligned() {
        let mut score = settled_with_team();
        let team = score.team_revision();
        score.open_frame();
        score.board.add_team("outer");
        let parked = score.suspend_frames(false);
        score.open_frame();
        score.board.add_team("inner");
        score.resume_frames_extending(parked, std::iter::empty(), None);
        score.commit_frame();
        assert_eq!(score.team_revision(), team);
        score.commit_frame();
        let after = score.team_revision();
        assert_eq!(after, advanced(team, 2));

        score.open_frame();
        score.board.add_team("orphaned");
        score.truncate_frames(0);
        assert_eq!(score.team_revision(), after);
        score.board.add_team("post_truncate");
        assert_eq!(score.team_revision(), advanced(after, 1));
    }

    #[test]
    #[should_panic(expected = "replace_board requires a settled boundary")]
    fn replace_board_refuses_an_open_transaction() {
        let mut score = settled_with_team();
        score.open_frame();
        score.replace_board(Scoreboard::default());
    }
}
