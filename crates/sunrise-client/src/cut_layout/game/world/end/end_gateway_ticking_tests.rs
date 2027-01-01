//! `EndGatewayBlock.entityInside` comes from the entity's own tick
//! (`Entity.applyEffectsFromBlocks`), and `ServerLevel.tick` ticks only the
//! entities in entity-ticking chunks: past the simulation distance an item in
//! an End gateway stays where it is, and only the ticking one goes in.

use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::entities::ItemEntity;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::entity_store::FamilyBody;

fn item(at: Vec3) -> ItemEntity {
    ItemEntity {
        size_answer: None,
        attachment_lifetime: Default::default(),
        no_gravity: true,
        thrower: None,
        target: None,
        stack: ItemStack {
            item: Arc::from("minecraft:white_carpet"),
            count: 1,
            damage: 0,
            extra: None,
        },
        health: 5,
        previous: at,
        ground: Default::default(),
        vertical_collision: false,
        age: 97,
        synced_fire: false,
        stack_revision: 0,
        lifespan: ItemEntity::LIFETIME,
        pickup_delay: 0,
        bob_offset: 0.0,
        sync_delta: Default::default(),
        stuck: Vec3::ZERO,
        was_touching_water: false,
    }
}

fn admit_item(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    at: Vec3,
) {
    let kind = mod_api::__private::entity_types::ITEM;
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    let body = item(at);
    let bounds = body.bounds_at(at);
    sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        move |bodies, key| {
            bodies.items.insert(key, body);
        },
    )
    .expect("the test's item id and UUID are free");
}

#[test]
#[ignore = "daily"]
fn items_past_the_simulation_distance_enter_no_end_gateway() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.adopt_level_dim(lp, Dim::End).unwrap();
        game.server.settings.simulation_distance = 4;
        game.server.settings.render_distance = 12;
        let gateway = game
            .pack
            .assets
            .registry
            .default_state("minecraft:end_gateway")
            .unwrap();
        // The player in chunk (0, 0); chunk (2, 0) is inside the simulation
        // distance, chunk (8, 0) loaded and in view but past it. In each, an item
        // lies in an End gateway block.
        lp.common
            .pl
            .player
            .set_live(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                Vec3::new(8.5, 65.0, 8.5),
            ));
        for (id, cx, x) in [(1, 2, 40), (2, 8, 136)] {
            lp.common
                .lv
                .world
                .chunks
                .insert((cx, 0), Arc::new(Chunk::empty(cx, 0)));
            lp.common.load_ticking_neighbourhood(cx, 0);
            lp.common.lv.world.set(x, 64, 8, gateway).unwrap();
            admit_item(game, lp, id, Vec3::new(f64::from(x) + 0.5, 64.2, 8.5));
        }
        game.update_chunk_tickets(lp);
        let ticking = game.entity_ticking_area(lp);
        assert!(ticking(40, 8), "chunk (2, 0) ticks entities");
        assert!(
            !ticking(136, 8),
            "chunk (8, 0) is past the simulation distance"
        );
        game.find_end_gateway_portals(lp);
        assert!(
            game.end.gateways.contains_key(&1),
            "the ticking item went into its gateway"
        );
        assert!(
            !game.end.gateways.contains_key(&2),
            "the item past the simulation distance never entered its gateway"
        );
        // It waits there: the gateways' pass leaves it alone.
        game.handle_end_gateway_portals(lp);
        assert!(
            lp.common.lv.bodies.items.iter().any(|(key, _)| lp
                .common
                .lv
                .store
                .base(key)
                .unwrap()
                .id
                .get()
                == 2)
        );
    });
}

/// `TheEndGatewayBlockEntity.portalTick` counts the Age up in the block entity
/// itself, so `/data get block` reads 0, then 5, then 25 (#13202), also far
/// from the player, where nothing draws the gateway.
#[test]
#[ignore = "daily"]
fn a_ticking_gateway_counts_its_age_in_its_block_entity() {
    use sunrise_level::containers::BlockEntity;
    let mut game_resources = None;
    let mut fixture = server_game(&mut game_resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        game.adopt_level_dim(lp, Dim::End).unwrap();
        lp.common
            .pl
            .player
            .set_live(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                Vec3::new(8.5, 65.0, 8.5),
            ));
        lp.common
            .lv
            .world
            .chunks
            .insert((2, 0), Arc::new(Chunk::empty(2, 0)));
        // A dedicated server with nobody on it: the console runs the command, on
        // the command registries (as block_entity_anims' gateway test does).
        game.build_registries();
        assert!(game.as_console(lp, |game, lp| {
            game.run_command(lp, "setblock 40 64 8 minecraft:end_gateway{Age:0L}")
        }));
        game.update_chunk_tickets(lp);
        assert!(game.block_ticking_area(lp)(40, 8));
        // What `/data get block` and the chunk save encode (`TheEndGatewayBlockEntity.saveAdditional`).
        let age = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                   lp: &sunrise_gameplay::game::server_side::ServerTurn| match lp
            .common
            .lv
            .world
            .block_entities
            .get(&(40, 64, 8))
        {
            Some(BlockEntity::EndGateway(g)) => Some(g.age),
            _ => None,
        };
        assert_eq!(age(&*game, &*lp), Some(0));
        for _ in 0..5 {
            game.tick_block_entities(lp).unwrap();
        }
        assert_eq!(age(&*game, &*lp), Some(5));
        for _ in 0..20 {
            game.tick_block_entities(lp).unwrap();
        }
        assert_eq!(age(&*game, &*lp), Some(25));
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
