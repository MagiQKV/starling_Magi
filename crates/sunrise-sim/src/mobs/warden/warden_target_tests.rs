//! `Warden.tick`'s dig cooldown for a persistence-required warden and
//! `Warden.canTargetEntity`, which leaves its allies and invulnerable
//! entities alone.

use super::*;
use crate::mobs::teams::{NoActors, TeamHolder};
use crate::mobs::world::{test_player, with_prepared_test_world, with_test_world};
use crate::mobs::{ActorTeams, Seen, TestMob, leash};
use crate::save::uuid_text;
use crate::scoreboard::Scoreboard;
use std::sync::Arc;

const WARDEN_UUID: [i32; 4] = [1, 2, 3, 4];
const ZOMBIE_UUID: [i32; 4] = [5, 6, 7, 8];

/// The live identities a team query resolves through: the warden is entity 1 and the zombie entity 2.
struct Actors;

impl ActorTeams for Actors {
    fn acting_player_name(&self) -> &str {
        "Steve"
    }
    fn player_name(&self, _id: u32) -> Option<&str> {
        None
    }
    fn entity_uuid(&self, id: u32) -> Option<[i32; 4]> {
        match id {
            1 => Some(WARDEN_UUID),
            2 => Some(ZOMBIE_UUID),
            _ => None,
        }
    }
    fn tame_owner(&self, _id: u32) -> Option<[i32; 4]> {
        None
    }
    fn holder_by_uuid(&self, _uuid: [i32; 4]) -> Option<TeamHolder<'_>> {
        None
    }
}

fn warden_mob(types: &crate::mobs::MobTypes, id: u32) -> TestMob {
    let kind = Arc::new(types.types["minecraft:warden"].clone());
    TestMob::new(id, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
}

/// A zombie `id` as the mobs' snapshot sees it, invulnerable or not.
fn zombie(id: u32, invulnerable: bool) -> Seen {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.species = Species::Zombie;
    let mut m = TestMob::new(id, Arc::new(kind), Vec3::new(2.5, 64.0, 0.5), 0.0);
    m.base
        .flags
        .set(crate::store::base::BaseFlags::INVULNERABLE, invulnerable);
    m.seen(
        &crate::mobs::EmptyRides,
        None,
        &crate::items::Items::empty(),
    )
}

fn dig_cooldown(m: &mut Mob) -> i64 {
    warden_brain::mem(m).dig_cooldown.ttl()
}

/// A board with team `t` holding `members` by scoreboard name.
fn board_with(members: &[&str]) -> Scoreboard {
    let mut board = Scoreboard::default();
    board.add_team("t");
    for member in members {
        board.add_to_team(member, "t");
    }
    board
}

/// `Warden.tick`: `isPersistenceRequired() || requiresCustomPersistence()`
/// refreshes the dig cooldown, which is what keeps a warden from digging away.
/// A custom name is neither of the two (`Mob.requiresCustomPersistence` is
/// "passenger or leashed"), so a `/summon`ed warden called Bob digs down and
/// is gone.
#[test]
#[ignore = "daily"]
fn only_a_persistent_or_leashed_warden_keeps_its_dig_cooldown() {
    let ran = with_test_world(&[], |w, types| {
        // What a warden holds a few ticks into its dig cooldown.
        let cases: [(&str, fn(&mut TestMob), i64); 4] = [
            ("plain", |_| {}, 3),
            (
                "named",
                |m| {
                    m.synced
                        .set_custom_name(Some(crate::store::synced::types::SlotComponent(
                            sunrise_core::nbt::Tag::String("Bob".into()),
                        )))
                },
                3,
            ),
            ("persistent", |m| m.persistent = true, DIGGING_COOLDOWN),
            (
                "leashed",
                |m| m.extra.leash = Some(leash::Holder::Player),
                DIGGING_COOLDOWN,
            ),
        ];
        for (what, set, ttl) in cases {
            let mut m = warden_mob(types, 1);
            set(&mut m);
            warden_brain::mem(&mut m).dig_cooldown.set_ttl((), 3);
            pre_tick(&mut m.mob, &mut m.base, m.synced.read(), w, &mut Vec::new());
            assert_eq!(dig_cooldown(&mut m), ttl, "{what} warden");
        }
    });
    assert!(ran, "vanilla data is missing");
}

/// `Warden.canTargetEntity`: `!isAlliedTo(entity) && !entity.isInvulnerable()`.
/// A warden on a player's team leaves that player and its other allies alone,
/// and it never hunts an invulnerable mob.
#[test]
#[ignore = "daily"]
fn the_warden_leaves_its_allies_and_invulnerable_mobs_alone() {
    let warden_name = uuid_text(WARDEN_UUID);
    // The warden alone on "t", and with the player and the zombie 2 on it.
    let alone_board = board_with(&[&warden_name]);
    let allied_board = board_with(&["Steve", &warden_name, &uuid_text(ZOMBIE_UUID)]);
    // The zombie 3 is invulnerable and on no team.
    let others = [zombie(2, false), zombie(3, true)];
    let player = test_player(Vec3::new(0.5, 64.0, 2.5));

    let ran = with_test_world(&others, |w, types| {
        let warden = warden_mob(types, 1);
        let id = warden.base.id.get();
        let mut w = w.clone();
        w.player = Some(player.clone());
        w.teams = TeamsView::new(&allied_board, &Actors);
        assert!(!can_target(&w, id, Who::Player), "an allied player");
        assert!(!can_target(&w, id, Who::Mob(2)), "an allied mob");
        assert!(!can_target(&w, id, Who::Mob(3)), "an invulnerable mob");
    });
    // Nobody else on the warden's team: the same two are targetable.
    let ran = ran
        && with_test_world(&others, |w, types| {
            let warden = warden_mob(types, 1);
            let id = warden.base.id.get();
            let mut w = w.clone();
            w.player = Some(player);
            w.teams = TeamsView::new(&alone_board, &Actors);
            assert!(can_target(&w, id, Who::Player), "a stranger");
            assert!(can_target(&w, id, Who::Mob(2)), "a stranger mob");
            assert!(!can_target(&w, id, Who::Mob(3)), "an invulnerable mob");
        });
    assert!(ran, "vanilla data is missing");
}

/// `Warden.VibrationUser.canReceiveVibration` through `isAlliedTo`: a team
/// mate's vibration is not one the warden hears, so it never angers at it.
#[test]
#[ignore = "daily"]
fn an_allied_vibration_is_not_heard() {
    let board = board_with(&[&uuid_text(WARDEN_UUID), &uuid_text(ZOMBIE_UUID)]);
    let teams = TeamsView::new(&board, &Actors);
    let ran = with_test_world(&[], |w, types| {
        let m = warden_mob(types, 1);
        let id = m.base.id.get();
        let ctx = Context {
            source: Some(Who::Mob(2).into()),
            living: true,
            targetable: true,
            ..Context::default()
        };
        let ally = heard_by(ctx, teams, id);
        assert!(!ally.targetable, "the team mate is not one it may target");
        assert!(
            !can_receive_vibration(&m, m.synced.read(), 0, &ally),
            "an ally is unheard"
        );
        let stranger = heard_by(ctx, w.teams, id);
        assert!(stranger.targetable);
        assert!(
            can_receive_vibration(&m, m.synced.read(), 0, &stranger),
            "a stranger is heard"
        );
        // A source on no team at all: `teams_allied` needs both sides.
        let empty = Scoreboard::default();
        let none = heard_by(ctx, TeamsView::new(&empty, &NoActors), id);
        assert!(can_receive_vibration(&m, m.synced.read(), 0, &none));
    });
    assert!(ran, "vanilla data is missing");
}

/// #486: `Warden.increaseAngerAt` keys a player suspect by that player's own
/// UUID, the world's verified identity of the selected player; a view the
/// world can't name records none, so a save writes no pair for it.
#[test]
#[ignore = "daily"]
fn a_player_angers_the_warden_under_its_own_uuid() {
    let observer = [1100571785, 643185331, -1474652091, 687307347];
    let ran = with_test_world(&[], |w, types| {
        for (identity, expected) in [(Some((observer, 9)), Some(observer)), (None, None)] {
            let mut w = w.clone();
            w.player = Some(test_player(Vec3::new(0.5, 64.0, 2.5)));
            w.player_identity = identity;
            let mut m = warden_mob(types, 1);
            let TestMob {
                mob, base, synced, ..
            } = &mut m;
            increase_anger(
                mob,
                base,
                synced.read(),
                &w,
                Some(Who::Player),
                35,
                false,
                &mut Vec::new(),
            );
            let anger = &m.extra.warden.as_ref().unwrap().anger;
            assert_eq!(anger.anger_of(Who::Player), 35);
            assert_eq!(anger.player_uuid(), expected);
        }
    });
    assert!(ran, "vanilla data is missing");
}

#[test]
#[ignore = "daily"]
fn empty_teams_view_matches_a_fresh_empty_view() {
    let others = [zombie(2, false), zombie(3, true)];
    let player = test_player(Vec3::new(0.5, 64.0, 2.5));
    let empty = Scoreboard::default();
    with_prepared_test_world(&others, |w, types| {
        let warden = warden_mob(types, 1);
        let id = warden.base.id.get();
        let mut with_fresh = w.clone();
        with_fresh.player = Some(player.clone());
        with_fresh.teams = TeamsView::new(&empty, &NoActors);

        let mut with_world = w.clone();
        with_world.player = Some(player);

        for target in [Who::Player, Who::Mob(2), Who::Mob(3)] {
            assert_eq!(
                can_target(&with_world, id, target),
                can_target(&with_fresh, id, target),
                "{target:?}"
            );
        }
        let ctx = Context {
            source: Some(Who::Mob(2).into()),
            living: true,
            targetable: true,
            ..Context::default()
        };
        let fresh_heard = heard_by(ctx, with_fresh.teams, id);
        let world_heard = heard_by(ctx, with_world.teams, id);
        assert_eq!(world_heard.targetable, fresh_heard.targetable);
        assert_eq!(
            can_receive_vibration(&warden, warden.synced.read(), 0, &world_heard),
            can_receive_vibration(&warden, warden.synced.read(), 0, &fresh_heard)
        );
    });
}
