use crate::prelude::PlayersHost;
use crate::testing::FakeHost;
use crate::{GameMode, PlayerRecord, PlayerRef, WorldEpoch};

#[test]
fn newly_joined_player_has_no_game_master_authority() {
    let mut host = FakeHost::new();
    host.join(1, 10);
    let player = host.player(1).unwrap();

    assert_eq!(player.game_mode(&host), Some(GameMode::Survival));
    assert_eq!(player.is_creative(&host), Some(false));
    assert_eq!(player.permission_level(&host), Some(0));
    assert_eq!(player.has_infinite_materials(&host), Some(false));
    assert_eq!(player.can_use_game_master_blocks(&host), Some(false));
}

#[test]
fn game_master_authority_reads_instabuild_and_permission_not_creative_mode() {
    use GameMode::{Creative, Survival};

    for (mode, permission, override_instabuild, instabuild, allowed) in [
        (Creative, 2, None, true, true),
        (Creative, 1, None, true, false),
        (Survival, 2, None, false, false),
        (Survival, 3, Some(true), true, true),
        (Creative, 2, Some(false), false, false),
    ] {
        let mut host = FakeHost::new();
        let fixture = host.join(1, 10);
        fixture.permission_level = permission;
        fixture.set_game_mode(mode);
        if let Some(value) = override_instabuild {
            fixture.infinite_materials = value;
        }
        let player = host.player(1).unwrap();

        assert_eq!(player.game_mode(&host), Some(mode));
        assert_eq!(player.is_creative(&host), Some(mode == Creative));
        assert_eq!(player.permission_level(&host), Some(permission));
        assert_eq!(player.has_infinite_materials(&host), Some(instabuild));
        assert_eq!(
            player.can_use_game_master_blocks(&host),
            Some(allowed),
            "{mode:?}, permission {permission}, instabuild {instabuild}"
        );
    }
}

#[test]
fn the_same_handle_observes_revocation_and_restoration_of_either_requirement() {
    let mut host = FakeHost::new();
    let fixture = host.join(1, 10);
    fixture.set_game_mode(GameMode::Creative);
    fixture.permission_level = 2;
    let player = host.player(1).unwrap();
    assert_eq!(player.can_use_game_master_blocks(&host), Some(true));

    host.players.get_mut(1).unwrap().infinite_materials = false;
    assert_eq!(player.can_use_game_master_blocks(&host), Some(false));
    host.players.get_mut(1).unwrap().infinite_materials = true;
    assert_eq!(player.can_use_game_master_blocks(&host), Some(true));

    host.players.get_mut(1).unwrap().permission_level = 1;
    assert_eq!(player.permission_level(&host), Some(1));
    assert_eq!(player.can_use_game_master_blocks(&host), Some(false));
    host.players.get_mut(1).unwrap().permission_level = 2;
    assert_eq!(player.permission_level(&host), Some(2));
    assert_eq!(player.can_use_game_master_blocks(&host), Some(true));
}

#[test]
fn stale_handles_cannot_read_player_authority_or_mode() {
    let mut host = FakeHost::new();
    let fixture = host.join(1, 10);
    fixture.set_game_mode(GameMode::Creative);
    fixture.permission_level = 2;
    let player = host.player(1).unwrap();
    let next_record = PlayerRecord::new(player.record().get() + 1).unwrap();

    for stale in [
        PlayerRef::new(
            WorldEpoch::new(player.epoch().get() + 1),
            player.record(),
            player.uuid(),
        ),
        PlayerRef::new(player.epoch(), next_record, player.uuid()),
        PlayerRef::new(player.epoch(), player.record(), 2),
    ] {
        assert_eq!(stale.can_use_game_master_blocks(&host), None);
        assert_eq!(stale.has_infinite_materials(&host), None);
        assert_eq!(stale.permission_level(&host), None);
        assert_eq!(stale.game_mode(&host), None);
        assert_eq!(stale.is_creative(&host), None);
    }
}

#[test]
fn aborted_transaction_restores_player_authority_and_mode() {
    let mut host = FakeHost::new();
    let fixture = host.join(1, 10);
    fixture.set_game_mode(GameMode::Creative);
    fixture.permission_level = 2;
    let player = host.player(1).unwrap();

    host.with_test_transaction(|host, _| {
        let fixture = host.players.get_mut(1).unwrap();
        fixture.set_game_mode(GameMode::Survival);
        fixture.permission_level = 1;
        assert_eq!(player.has_infinite_materials(host), Some(false));
        assert_eq!(player.can_use_game_master_blocks(host), Some(false));
        (false, ())
    });

    assert_eq!(player.game_mode(&host), Some(GameMode::Creative));
    assert_eq!(player.has_infinite_materials(&host), Some(true));
    assert_eq!(player.permission_level(&host), Some(2));
    assert_eq!(player.can_use_game_master_blocks(&host), Some(true));
}
