//! `AbstractMountInventoryMenu.stillValid` asks
//! `player.isWithinEntityInteractionRange(mount, 4.0)`, the player's eyes to
//! the mount's box against the entity interaction range plus 4: a donkey's
//! menu stays open at 6.5 blocks and closes past 7, not at the 4.5 a
//! centre-to-centre check gives. A server's guest is checked by
//! `Game::lan_mount_valid`, the window's own copy by `Game::tick_mount_menu`.
#[cfg(test)]
use crate::game::load_resources;
use mod_api::EntityId;
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_client::audio::Audio;
use sunrise_client::settings::Settings;
use sunrise_core::geometry::Vec3;
use sunrise_game_data::tags::{TagGeneration, TagSources};
use sunrise_gameplay_common::game::Options;
use sunrise_gameplay_common::game::Screen;
#[cfg(test)]
use sunrise_gameplay_common::game::execution_role;
use sunrise_gameplay_common::game::resource_load::Progress;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;
use sunrise_sim::{
    lan::{Joined, PlayerSender, guest::Guest},
    mobs::{Mob, MobSyncedWork, Species},
    motion::PlayerMotion,
};

const DONKEY: u32 = 7;

/// A player at `(8.5, 64, 8.5)` with a tamed, chested donkey's menu open, its
/// box `gap` blocks from the eyes along +x.
fn game_with_open_donkey<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
    gap: f64,
) -> sunrise_client_gameplay::game::ClientGame<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::Client;
    let res = &*resources.insert(loaded.resources);
    let mut game = sunrise_client_gameplay::game::ClientGame::new(
        res,
        loaded.client_res.unwrap(),
        loaded.pack,
        loaded.client_pack.unwrap(),
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&sunrise_assets::resource_source::ResourceSource::directory(
            root,
        )),
        None,
        sunrise_gameplay::game::server_side::integrated::serve,
        sunrise_gameplay::game::server_side::integrated::run_component_harness_on_server,
        crate::game::session_verifier(),
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_here(|game, lp| {
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)));
        let kind = game
            .res
            .mob_types()
            .get("minecraft:donkey")
            .expect("a donkey type")
            .clone();
        let width = f64::from(Mob::new(kind, 0.0).width());
        game.spawn_entity(
            lp,
            DONKEY as i32,
            "minecraft:donkey",
            [8.5 + gap + width / 2.0, 64.0, 8.5],
            [0.0; 3],
        );
        let key = game.client.replicas.key_by_wire_i32(DONKEY as i32).unwrap();
        let mut work = MobSyncedWork::lend(
            game.client.replica_store.base(key).unwrap(),
            game.client.replica_store.cold(key).unwrap(),
            game.client.replica_store.body(key).unwrap(),
        )
        .unwrap();
        work.species_mut().unwrap().set_chested(true);
        let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
        mob.extra.tame = true;
        assert_eq!(mob.species(), Species::Donkey);
        let base = *game.client.replica_store.base(key).unwrap();
        let mut edit = game.client.replica_store.edit();
        let mut synced = edit.synced(ClientOccupant(key)).unwrap();
        work.write_back(mob, &base, &mut synced);
        edit.flush();
        drop(edit);
        let tags = TagGeneration::bind_with_rows(std::iter::empty(), &TagSources::default());
        game.open_mount_menu(lp, key, &tags);
        assert_eq!(
            game.client.mount_menu.opened_mob(),
            Some(DONKEY),
            "the donkey's menu did not open"
        );
    });
    game
}

/// `Player.isWithinEntityInteractionRange(mount, 4.0)`: 3 + 4 blocks from the
/// eyes to the box, so a mount moved 5 blocks and then 6.5 blocks away keeps
/// its menu open.
#[test]
#[ignore = "daily"]
fn a_mount_moved_five_blocks_away_keeps_its_menu_open() {
    let mut resources = None;
    let mut game = game_with_open_donkey(&mut resources, 5.0);
    game.with_here(|game, lp| {
        game.tick_mount_menu(lp);
        assert_eq!(
            game.client.mount_menu.opened_mob(),
            Some(DONKEY),
            "the menu closed 5 blocks from the donkey's box"
        );
        let key = game.client.replicas.key_by_wire_i32(DONKEY as i32).unwrap();
        let at = game.client.replica_store.base(key).unwrap().position();
        let mut edit = game.client.replica_store.edit();
        let _ = edit.set_position(ClientOccupant(key), Vec3::new(at.x + 1.5, at.y, at.z));
        edit.flush();
        drop(edit);
        game.tick_mount_menu(lp);
        assert_eq!(
            game.client.mount_menu.opened_mob(),
            Some(DONKEY),
            "the menu closed 6.5 blocks from the donkey's box"
        );
        assert!(
            game.client.screen == Screen::Inventory,
            "the screen left the menu"
        );
    });
}

/// Past the entity interaction range plus 4 (7 blocks from the box) the menu
/// closes.
#[test]
#[ignore = "daily"]
fn a_mount_past_seven_blocks_closes_its_menu() {
    let mut resources = None;
    let mut game = game_with_open_donkey(&mut resources, 7.5);
    game.with_here(|game, lp| {
        game.tick_mount_menu(lp);
        assert_eq!(
            game.client.mount_menu.opened_mob(),
            None,
            "the menu stayed open 7.5 blocks from the donkey's box"
        );
        assert!(
            game.client.screen == Screen::Playing,
            "the menu's screen stayed"
        );
    });
}

/// A tamed, chested donkey at `(8.5, 64, 8.5)` and a guest whose eyes are
/// `gap` blocks east of its box (the box's east face is at 8.5 + its half
/// width, and the eyes sit inside its height).
fn guest_beside_a_donkey<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
    gap: f64,
) -> (
    sunrise_gameplay::game::game_tests::tests::TestServerGame<'a>,
    Guest,
) {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    let guest = fixture.game_mut().with_turn(|game, lp| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:donkey")
            .expect("a donkey type")
            .clone();
        let mut mob = Mob::new(kind, 0.0);
        mob.extra.tame = true;
        let mut synced = MobSyncedWork::for_mob(&mob, Some(game.res.variants()));
        synced.species_mut().unwrap().set_chested(true);
        let base = EntityBase::new(
            EntityId::new(DONKEY).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, DONKEY as i32],
            Vec3::new(8.5, 64.0, 8.5),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
        let (tx, _rx) = mpsc::channel();
        let key = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: 2,
                uuid: 2,
                entity_id: 2,
                fake: false,
                name: "ReachGuest".into(),
            },
        )
        .unwrap();
        let mut guest = Guest::new(
            key,
            Joined {
                conn: 2,
                uuid: 2,
                name: "ReachGuest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [8.5, 64.0, 8.5],
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        let at = [box_face(&*game, lp) + gap, 64.0, 8.5];
        game.server
            .players
            .get_mut(key)
            .unwrap()
            .body_parts()
            .seed(at);
        guest
    });
    (fixture, guest)
}

/// Puts the guest's eyes `gap` blocks east of the donkey's box.
fn move_guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    guest: &Guest,
    gap: f64,
) {
    let at = [box_face(&*game, lp) + gap, 64.0, 8.5];
    game.server
        .players
        .get_mut(guest.player)
        .unwrap()
        .body_parts()
        .body
        .set_position(at);
}

/// The east face of the donkey's box at `(8.5, 64, 8.5)`.
fn box_face(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> f64 {
    let key = entity_key(lp, DONKEY).unwrap();
    8.5 + f64::from(lp.common.lv.bodies.mobs.get(key).unwrap().width()) / 2.0
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

/// A server checks its guest's mount menu against the guest's own entity
/// interaction range (`Player.isWithinEntityInteractionRange(mount, 4.0)`):
/// 3 + 4 blocks in survival, 5 + 4 in creative.
#[test]
#[ignore = "daily"]
fn a_guests_mount_menu_holds_to_its_own_entity_interaction_range_plus_four() {
    let mut resources = None;
    let (mut fixture, guest) = guest_beside_a_donkey(&mut resources, 6.5);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        assert!(
            game.lan_mount_valid(lp, &guest, DONKEY),
            "the menu closed 6.5 blocks from the donkey's box"
        );
        move_guest(game, lp, &guest, 7.5);
        assert!(
            !game.lan_mount_valid(lp, &guest, DONKEY),
            "the menu stayed open 7.5 blocks from the donkey's box"
        );
        // Creative's entity interaction range is 5, so the menu holds to 9.
        game.server
            .players
            .get_mut(guest.player)
            .unwrap()
            .mode_parts()
            .set_mode(sunrise_core::game_mode::GameMode::Creative);
        move_guest(game, lp, &guest, 8.0);
        assert!(
            game.lan_mount_valid(lp, &guest, DONKEY),
            "a creative guest's menu closed 8 blocks from the donkey's box"
        );
        move_guest(game, lp, &guest, 9.5);
        assert!(
            !game.lan_mount_valid(lp, &guest, DONKEY),
            "a creative guest's menu stayed open 9.5 blocks from the donkey's box"
        );
    });
}
