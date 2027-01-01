//! `Entity.getTeam` answered live: board definitions and membership, actor identity at query time.
use super::Who;
use crate::scoreboard::{Scoreboard, Team};

/// Who a UUID names in the level now, as far as teams care.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamHolder<'a> {
    /// A real player's body: the host or a LAN guest, by profile name.
    Player(&'a str),
    /// Any other loaded entity, by wire id.
    Entity(u32),
}

/// The game's live identity facts a [`TeamsView`] resolves through; nothing here is cached.
pub trait ActorTeams {
    /// `Player.getScoreboardName` of the acting player's installed body.
    fn acting_player_name(&self) -> &str;
    /// The profile name of the real player whose body has this entity id.
    fn player_name(&self, id: u32) -> Option<&str>;
    /// The UUID of the loaded entity with this id.
    fn entity_uuid(&self, id: u32) -> Option<[i32; 4]>;
    /// `TamableAnimal.getOwnerReference` while `isTame`.
    fn tame_owner(&self, id: u32) -> Option<[i32; 4]>;
    /// `Level.getEntity(UUID)` for an owner reference: the player or entity that UUID names now.
    fn holder_by_uuid(&self, uuid: [i32; 4]) -> Option<TeamHolder<'_>>;
}

/// An [`ActorTeams`] with nobody in it: only the board's own names answer.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoActors;

impl ActorTeams for NoActors {
    fn acting_player_name(&self) -> &str {
        ""
    }
    fn player_name(&self, _id: u32) -> Option<&str> {
        None
    }
    fn entity_uuid(&self, _id: u32) -> Option<[i32; 4]> {
        None
    }
    fn tame_owner(&self, _id: u32) -> Option<[i32; 4]> {
        None
    }
    fn holder_by_uuid(&self, _uuid: [i32; 4]) -> Option<TeamHolder<'_>> {
        None
    }
}

/// `Entity.getTeam` of the player, other players and mobs, borrowed and resolved per query.
#[derive(Clone, Copy)]
pub struct TeamsView<'a> {
    pub board: &'a Scoreboard,
    pub actors: &'a dyn ActorTeams,
}

impl std::fmt::Debug for TeamsView<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TeamsView")
            .field("team_revision", &self.board.team_revision())
            .finish_non_exhaustive()
    }
}

/// `TamableAnimal.getRootOwner` has no cycle check; this bound stops a loop only `/data` can make.
const ROOT_OWNER_HOPS: usize = 64;

impl<'a> TeamsView<'a> {
    pub fn new(board: &'a Scoreboard, actors: &'a dyn ActorTeams) -> Self {
        Self { board, actors }
    }

    /// A view of a board with no teams and no actors: nobody has a team.
    pub fn empty() -> TeamsView<'static> {
        static EMPTY_BOARD: std::sync::LazyLock<Scoreboard> =
            std::sync::LazyLock::new(Scoreboard::default);
        TeamsView {
            board: &EMPTY_BOARD,
            actors: &NoActors,
        }
    }

    /// `getTeam` of the acting player or of a mob.
    pub fn of(&self, who: Who) -> Option<&'a Team> {
        if self.board.teams().is_empty() {
            return None;
        }
        match who {
            Who::Player => self.board.players_team(self.actors.acting_player_name()),
            Who::Mob(id) => self.entity(id),
        }
    }

    /// The team of the real player, host or guest, whose body has this entity id.
    pub fn of_player(&self, id: u32) -> Option<&'a Team> {
        if self.board.teams().is_empty() {
            return None;
        }
        self.board.players_team(self.actors.player_name(id)?)
    }

    /// `isAlliedTo` between a mob and the real player whose body has `player_id`, either direction.
    pub fn player_allied(&self, mob_id: u32, player_id: u32) -> bool {
        if mob_id == player_id {
            return true;
        }
        let player_name = self.actors.player_name(player_id);
        let player_team = self.of_player(player_id);
        let mob_considers_player = match self
            .actors
            .tame_owner(mob_id)
            .and_then(|owner| self.root_owner(owner))
        {
            Some(TeamHolder::Player(name)) => {
                player_name == Some(name)
                    || crate::scoreboard::teams_allied(self.board.players_team(name), player_team)
            }
            Some(TeamHolder::Entity(root)) => {
                root == player_id || crate::scoreboard::teams_allied(self.own(root), player_team)
            }
            None => crate::scoreboard::teams_allied(self.own(mob_id), player_team),
        };
        mob_considers_player || crate::scoreboard::teams_allied(player_team, self.entity(mob_id))
    }

    /// `TamableAnimal.getTeam`: the entity's own team, else, while tamed, its root owner's.
    fn entity(&self, id: u32) -> Option<&'a Team> {
        if let Some(team) = self.own(id) {
            return Some(team);
        }
        let owner = self.actors.tame_owner(id)?;
        match self.root_owner(owner)? {
            TeamHolder::Player(name) => self.board.players_team(name),
            TeamHolder::Entity(root) => self.own(root),
        }
    }

    /// `Entity.getTeam` by scoreboard name: a player's profile name, any other entity's UUID.
    fn own(&self, id: u32) -> Option<&'a Team> {
        if let Some(name) = self.actors.player_name(id) {
            return self.board.players_team(name);
        }
        let uuid = self.actors.entity_uuid(id)?;
        self.board.players_team(UuidName::new(uuid).as_str())
    }

    /// `TamableAnimal.getRootOwner`: the loaded owner, through owners that are tamed pets themselves.
    fn root_owner(&self, owner: [i32; 4]) -> Option<TeamHolder<'a>> {
        let mut holder = self.actors.holder_by_uuid(owner)?;
        for _ in 0..ROOT_OWNER_HOPS {
            let TeamHolder::Entity(id) = holder else {
                break;
            };
            let Some(next) = self
                .actors
                .tame_owner(id)
                .and_then(|uuid| self.actors.holder_by_uuid(uuid))
            else {
                break;
            };
            holder = next;
        }
        Some(holder)
    }
}

/// `UUID.toString` of an entity's scoreboard name, formatted without allocating.
struct UuidName([u8; 36]);

impl UuidName {
    fn new(uuid: [i32; 4]) -> Self {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let bits = uuid
            .iter()
            .fold(0u128, |acc, &i| acc << 32 | u128::from(i as u32));
        let mut out = [b'-'; 36];
        let mut nibble = 32;
        for (at, slot) in out.iter_mut().enumerate() {
            if matches!(at, 8 | 13 | 18 | 23) {
                continue;
            }
            nibble -= 1;
            *slot = HEX[((bits >> (nibble * 4)) & 0xF) as usize];
        }
        Self(out)
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fast_hash::FxHashMap;

    const WOLF: [i32; 4] = [1, 2, 3, 4];
    const CAT: [i32; 4] = [5, 6, 7, 8];
    const STEVE: [i32; 4] = [9, 10, 11, 12];
    const ALEX: [i32; 4] = [13, 14, 15, 16];
    const BOB: [i32; 4] = [17, 18, 19, 20];
    const WOLF_NAME: &str = "00000001-0000-0002-0000-000300000004";

    #[derive(Default)]
    struct Level {
        acting: &'static str,
        players: FxHashMap<u32, (&'static str, [i32; 4])>,
        entities: FxHashMap<u32, [i32; 4]>,
        owners: FxHashMap<u32, [i32; 4]>,
    }

    impl ActorTeams for Level {
        fn acting_player_name(&self) -> &str {
            self.acting
        }
        fn player_name(&self, id: u32) -> Option<&str> {
            self.players.get(&id).map(|(name, _)| *name)
        }
        fn entity_uuid(&self, id: u32) -> Option<[i32; 4]> {
            self.entities.get(&id).copied()
        }
        fn tame_owner(&self, id: u32) -> Option<[i32; 4]> {
            self.owners.get(&id).copied()
        }
        fn holder_by_uuid(&self, uuid: [i32; 4]) -> Option<TeamHolder<'_>> {
            if let Some((name, _)) = self.players.values().find(|(_, u)| *u == uuid) {
                return Some(TeamHolder::Player(name));
            }
            let (&id, _) = self.entities.iter().find(|(_, u)| **u == uuid)?;
            Some(TeamHolder::Entity(id))
        }
    }

    fn name(team: Option<&Team>) -> Option<&str> {
        team.map(|t| t.name.as_str())
    }

    // Steve is the host (id 1), Alex (id 4) and Bob (id 5) are guests, the wolf is id 2.
    fn level(acting: &'static str) -> Level {
        let mut level = Level {
            acting,
            ..Level::default()
        };
        level.players.insert(1, ("Steve", STEVE));
        level.players.insert(4, ("Alex", ALEX));
        level.players.insert(5, ("Bob", BOB));
        level.entities.insert(2, WOLF);
        level
    }

    #[test]
    fn host_and_guest_on_an_untamed_mobs_team_are_allied_to_it() {
        let mut board = Scoreboard::default();
        board.add_team("red");
        board.add_to_team("Steve", "red");
        board.add_to_team("Alex", "red");
        board.add_to_team(WOLF_NAME, "red");
        let level = level("Steve");
        let view = TeamsView::new(&board, &level);
        assert!(view.player_allied(2, 1));
        assert!(view.player_allied(2, 4));
        assert!(!view.player_allied(2, 5));
    }

    #[test]
    fn a_tamed_mob_is_allied_to_its_owner_with_no_teams_on_the_board() {
        let board = Scoreboard::default();
        let mut level = level("Steve");
        level.owners.insert(2, STEVE);
        let view = TeamsView::new(&board, &level);
        assert!(view.player_allied(2, 1));
        assert!(!view.player_allied(2, 4));
    }

    #[test]
    fn a_tamed_mob_is_allied_both_to_its_owners_team_and_to_its_own() {
        let mut board = Scoreboard::default();
        board.add_team("red");
        board.add_team("blue");
        board.add_to_team(WOLF_NAME, "red");
        board.add_to_team("Steve", "blue");
        board.add_to_team("Alex", "blue");
        board.add_to_team("Bob", "red");
        let mut level = level("Steve");
        level.owners.insert(2, STEVE);
        let view = TeamsView::new(&board, &level);
        assert!(
            view.player_allied(2, 4),
            "the owner's team, through the mob"
        );
        assert!(
            view.player_allied(2, 5),
            "the mob's own team, through the player"
        );
        level.players.insert(6, ("Carl", [21; 4]));
        assert!(!TeamsView::new(&board, &level).player_allied(2, 6));
    }

    #[test]
    fn a_tamed_mob_with_an_unloaded_owner_falls_back_to_its_own_team() {
        let mut board = Scoreboard::default();
        board.add_team("red");
        board.add_team("blue");
        board.add_to_team(WOLF_NAME, "red");
        board.add_to_team("Alex", "red");
        board.add_to_team("Bob", "blue");
        let mut level = level("Steve");
        level.owners.insert(2, [99; 4]);
        let view = TeamsView::new(&board, &level);
        assert!(view.player_allied(2, 4));
        assert!(!view.player_allied(2, 5));
    }

    #[test]
    fn a_guest_turn_asks_about_the_guest_and_not_the_acting_host() {
        let mut board = Scoreboard::default();
        board.add_team("red");
        board.add_to_team("Steve", "red");
        board.add_to_team(WOLF_NAME, "red");
        let level = level("Steve");
        let view = TeamsView::new(&board, &level);
        assert!(view.player_allied(2, 1));
        assert!(!view.player_allied(2, 4));
    }

    #[test]
    fn a_mob_reads_its_uuid_name_and_a_pet_its_live_root_owners_team() {
        let mut board = Scoreboard::default();
        board.add_team("red");
        board.add_to_team("Steve", "red");
        board.add_team("blue");
        board.add_to_team("00000005-0000-0006-0000-000700000008", "blue");
        let mut level = Level {
            acting: "Steve",
            ..Level::default()
        };
        level.players.insert(1, ("Steve", STEVE));
        level.entities.insert(2, WOLF);
        level.entities.insert(3, CAT);
        let view = |level: &Level| TeamsView::new(&board, level).of(Who::Mob(2)).cloned();
        assert_eq!(view(&level), None);
        level.owners.insert(2, CAT);
        assert_eq!(name(view(&level).as_ref()), Some("blue"));
        level.owners.insert(3, STEVE);
        assert_eq!(name(view(&level).as_ref()), Some("red"));
        level.players.clear();
        assert_eq!(name(view(&level).as_ref()), Some("blue"));
        let view = TeamsView::new(&board, &level);
        assert_eq!(name(view.of(Who::Player)), Some("red"));
        assert_eq!(name(view.of(Who::Mob(3))), Some("blue"));
    }
}
