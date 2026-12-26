use crate::game::remote::native_entity_tests::spawn;
use mod_api::EquipmentSlot;
use sunrise_core::nbt::Tag;
use sunrise_protocol::entity_data::Value;
use sunrise_protocol::item::{Component, Stack, component};
use sunrise_protocol::packets::play::{self, Clientbound as C};
use {
    crate::game::load_resources, crate::settings::Settings, sunrise_client_lib::audio::Audio,
    sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    sunrise_gameplay_common::game::execution_role::ExecutionRole,
};

#[test]
#[ignore = "daily"]
fn a_client_reads_the_entities_and_menu_the_server_shows_it() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    // Populate the same Parts registry epoch that the resource fixture will use.
    crate::game::api_values::register_game_keys([]);
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    let mut game = sunrise_client_gameplay::game::ClientGame::new(
        &loaded.resources,
        loaded.client_res.unwrap(),
        loaded.pack,
        loaded.client_pack.unwrap(),
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&sunrise_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
        sunrise_gameplay::game::server_side::integrated::serve,
        sunrise_gameplay::game::server_side::integrated::run_component_harness_on_server,
        crate::game::session_verifier(),
        crate::game::profile_resolver,
    )
    .unwrap();
    assert_eq!(
        mod_api::prelude::ClientViewClientHost::local_item_use(&game),
        None
    );
    let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
    game.connect_local(pipe, "Steve").unwrap();
    let builtin = game.client.remote.as_ref().unwrap().builtin.clone();
    let id = |registry: &str, name: &str| builtin.get(registry).unwrap().id(name).unwrap();
    let item = |name: &str| id("minecraft:item", name);
    let add = |entity: i32, uuid: u128, kind: &str, position: [f64; 3]| {
        C::AddEntity(play::AddEntity {
            id: entity,
            uuid,
            kind: id("minecraft:entity_type", kind),
            position,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 64,
            head_yaw: 64,
            data: 0,
        })
    };
    // No client level yet: no handle.
    assert_eq!(game.entity(20), None);
    game.handle_packet(C::Login(play::Login {
        player_id: 7,
        hardcore: false,
        levels: vec!["minecraft:overworld".into(), "minecraft:the_nether".into()],
        max_players: 20,
        chunk_radius: 8,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: spawn("minecraft:overworld"),
        online_mode: false,
        enforces_secure_chat: false,
    }))
    .unwrap();

    // The window's own player, once the server's first teleport made it.
    game.handle_packet(C::PlayerPosition(play::PlayerPosition {
        teleport: 1,
        position: [0.5, 65.0, 0.5],
        delta: [0.0; 3],
        yaw: 45.0,
        pitch: 10.0,
        relatives: 0,
    }))
    .unwrap();
    let me = game.entity(7).expect("the own player");
    assert_eq!(
        game.entity_kind(me)
            .and_then(|kind| kind.id(&game))
            .as_deref(),
        Some("minecraft:player")
    );
    assert_eq!(game.entity_position(me), Some([0.5, 65.0, 0.5]));
    assert_eq!(game.entity_rotation(me), Some([45.0, 10.0]));
    // The profile the login named (the net thread's `Joined`).
    game.client.remote.as_mut().unwrap().profile_name = "Steve".into();
    assert_eq!(
        me.name(&game as &dyn mod_api::ClientHost).as_deref(),
        Some("Steve")
    );

    // An armor stand with a custom name and a helmet.
    let uuid = 0x0011_2233_4455_6677_8899_aabb_ccdd_eeff;
    game.handle_packet(add(20, uuid, "minecraft:armor_stand", [1.5, 64.0, 2.5]))
        .unwrap();
    game.handle_packet(C::SetEntityData(play::SetEntityData {
        id: 20,
        values: vec![(2, 6, Value::OptText(Some(Tag::String("Greeter".into()))))],
    }))
    .unwrap();
    game.handle_packet(C::SetEquipment(play::SetEquipment {
        id: 20,
        slots: vec![(5, Some(Stack::new(item("minecraft:diamond_helmet"), 1)))],
    }))
    .unwrap();
    let stand = game.entity(20).expect("the stand is tracked");
    assert_eq!(
        game.entity_kind(stand)
            .and_then(|kind| kind.id(&game))
            .as_deref(),
        Some("minecraft:armor_stand")
    );
    assert_eq!(game.entity_position(stand), Some([1.5, 64.0, 2.5]));
    assert_eq!(game.entity_block_position(stand), Some([1, 64, 2]));
    assert_eq!(game.entity_rotation(stand), Some([90.0, 0.0]));
    let uuid_from_words = |words: [i32; 4]| -> u128 {
        words
            .iter()
            .fold(0, |uuid, w| (uuid << 32) | u128::from(*w as u32))
    };
    assert_eq!(
        game.persist.uuids.get(&20).copied().map(uuid_from_words),
        Some(uuid)
    );
    assert_eq!(
        stand.name(&game as &dyn mod_api::ClientHost).as_deref(),
        Some("Greeter")
    );
    // The client keeps the stand's equipment for rendering, but only its own
    // player is exposed as a LivingRef.
    assert_eq!(game.living(stand), None);
    let head = &game
        .entities
        .armor_stands
        .iter()
        .find(|a| a.core.id == 20)
        .unwrap()
        .equipment[EquipmentSlot::Head as usize];
    assert_eq!(
        head.as_ref().map(|s| &*s.item),
        Some("minecraft:diamond_helmet")
    );

    // An entity the client keeps no list of its own for: its type and
    // where the server put it.
    game.handle_packet(add(21, 5, "minecraft:text_display", [4.0, 70.0, -3.0]))
        .unwrap();
    let display = game.entity(21).expect("the display is tracked");
    assert_eq!(
        game.entity_kind(display)
            .and_then(|kind| kind.id(&game))
            .as_deref(),
        Some("minecraft:text_display")
    );
    assert_eq!(game.entity_position(display), Some([4.0, 70.0, -3.0]));
    assert_eq!(
        game.persist.uuids.get(&21).copied().map(uuid_from_words),
        Some(5)
    );
    assert_eq!(game.entity(99), None);

    // Before the chest opens, the player's inventory menu is current.
    let player = game.local_player().unwrap();
    let inventory = game.player_container_menu(player).unwrap();
    assert_eq!(game.menu_slot_count(inventory), Some(46));
    // A chest the server opened, by its slot numbers: the chest's 9,
    // then the inventory's 27, then the hotbar's 9.
    game.handle_packet(C::OpenScreen(play::OpenScreen {
        container: 3,
        menu: id("minecraft:menu", "minecraft:generic_9x1"),
        title: Tag::String("Loot".into()),
    }))
    .unwrap();
    let mut named = Stack::new(item("minecraft:diamond"), 2);
    named.added.push((
        component::CUSTOM_NAME,
        Component::Text(Tag::String("Gem".into())),
    ));
    let mut items = vec![None; 45];
    items[0] = Some(named);
    items[36] = Some(Stack::new(item("minecraft:stone"), 5));
    game.handle_packet(C::ContainerSetContent(play::ContainerSetContent {
        container: 3,
        state: 1,
        items,
        carried: None,
    }))
    .unwrap();
    let menu = game
        .player_container_menu(player)
        .expect("a server menu is open");
    assert_eq!(game.menu_slot_count(inventory), None);
    assert_eq!(game.menu_slot_count(menu), Some(45));
    let gem = game
        .menu_slot(menu, 0)
        .flatten()
        .expect("the chest's first slot");
    assert_eq!((&*gem.item, gem.count), ("minecraft:diamond", 2));
    assert_eq!(gem.custom_name().as_deref(), Some("Gem"));
    assert_eq!(game.menu_slot(menu, 1), Some(None));
    let stone = game
        .menu_slot(menu, 36)
        .flatten()
        .expect("the hotbar's first slot");
    assert_eq!((&*stone.item, stone.count), ("minecraft:stone", 5));
    // The hotbar's first slot is the player's inventory slot 0.
    assert_eq!(game.inventory[0].as_ref().map(|s| s.count), Some(5));

    // SynchedEntityData.assignValues invokes each accessor callback before
    // applying the next value. The enderman only plays its stare sound when
    // the stared-at flag is already set at the DATA_CREEPY callback.
    use sunrise_protocol::entity_data::serializer;
    game.handle_packet(add(31, 31, "minecraft:enderman", [3.0, 64.0, 0.0]))
        .unwrap();
    game.handle_packet(add(32, 32, "minecraft:enderman", [4.0, 64.0, 0.0]))
        .unwrap();
    game.client.audio.0.heard.clear();
    game.client.audio.0.capture = Some(Vec::new());
    let metadata = |id, values| C::SetEntityData(play::SetEntityData { id, values });
    let creepy = |value| (17, serializer::BOOLEAN, Value::Bool(value));
    let stared = |value| (18, serializer::BOOLEAN, Value::Bool(value));
    game.handle_packet(metadata(31, vec![creepy(true), stared(true)]))
        .unwrap();
    assert_eq!(
        game.client
            .audio
            .0
            .heard
            .get("minecraft:entity.enderman.stare"),
        None
    );
    game.handle_packet(metadata(32, vec![stared(true), creepy(true)]))
        .unwrap();
    assert_eq!(
        game.client
            .audio
            .0
            .heard
            .get("minecraft:entity.enderman.stare"),
        Some(&1)
    );
    game.handle_packet(metadata(32, vec![creepy(false), stared(false)]))
        .unwrap();
    assert_eq!(
        game.client
            .audio
            .0
            .heard
            .get("minecraft:entity.enderman.stare"),
        Some(&1)
    );
    game.entities
        .mobs
        .iter_mut()
        .find(|mob| mob.core.id == 31)
        .unwrap()
        .age = 400;
    game.handle_packet(metadata(31, vec![creepy(false), stared(false)]))
        .unwrap();
    assert_eq!(
        game.client
            .audio
            .0
            .heard
            .get("minecraft:entity.enderman.stare"),
        Some(&2)
    );
    assert!(game.client.audio.0.capture.as_ref().unwrap().is_empty());

    // A new client level: the handles of the old one read as None.
    game.handle_packet(C::Respawn(play::Respawn {
        spawn: spawn("minecraft:the_nether"),
        keep: 0,
    }))
    .unwrap();
    assert_eq!(game.entity_position(stand), None);
    assert_eq!(game.entity_kind(display), None);
}

/// #8589: the server sends entity event 42 (the raid sweat) for a villager;
/// the client must draw the particles, as it does for the events it let
/// through before. An event with no particle table row (2) draws nothing.
#[test]
#[ignore = "daily"]
fn a_villager_raid_sweat_event_draws_particles() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    let mut game = sunrise_client_gameplay::game::ClientGame::new(
        &loaded.resources,
        loaded.client_res.unwrap(),
        loaded.pack,
        loaded.client_pack.unwrap(),
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&sunrise_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
        sunrise_gameplay::game::server_side::integrated::serve,
        sunrise_gameplay::game::server_side::integrated::run_component_harness_on_server,
        crate::game::session_verifier(),
        crate::game::profile_resolver,
    )
    .unwrap();
    let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
    game.connect_local(pipe, "Steve").unwrap();
    let builtin = game.client.remote.as_ref().unwrap().builtin.clone();
    let kind = builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id("minecraft:villager")
        .unwrap();
    game.handle_packet(C::Login(play::Login {
        player_id: 7,
        hardcore: false,
        levels: vec!["minecraft:overworld".into()],
        max_players: 20,
        chunk_radius: 8,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: spawn("minecraft:overworld"),
        online_mode: false,
        enforces_secure_chat: false,
    }))
    .unwrap();
    game.handle_packet(C::PlayerPosition(play::PlayerPosition {
        teleport: 1,
        position: [0.5, 65.0, 0.5],
        delta: [0.0; 3],
        yaw: 45.0,
        pitch: 10.0,
        relatives: 0,
    }))
    .unwrap();
    game.handle_packet(C::AddEntity(play::AddEntity {
        id: 21,
        uuid: 0x0011_2233_4455_6677_8899_aabb_ccdd_eeff,
        kind,
        // Within 32 blocks of the camera, which starts at the origin: the
        // particle engine drops a particle farther away than that.
        position: [1.5, 1.0, 2.5],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 64,
        head_yaw: 64,
        data: 0,
    }))
    .unwrap();
    // `len` counts only particles already ticked in; `made` counts every
    // particle created, which is what the event handler does at once.
    let made = |g: &sunrise_client_gameplay::game::ClientGame<'_>| {
        g.client.particles.0.made().values().sum::<u64>()
    };
    let before = made(&game);
    game.handle_packet(C::EntityEvent(play::EntityEvent { id: 21, event: 2 }))
        .unwrap();
    assert_eq!(made(&game), before, "event 2 has no particle row");
    game.handle_packet(C::EntityEvent(play::EntityEvent { id: 21, event: 42 }))
        .unwrap();
    assert!(made(&game) > before, "event 42 draws the sweat");
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::native_menu_refs_common::NativeMenuRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
