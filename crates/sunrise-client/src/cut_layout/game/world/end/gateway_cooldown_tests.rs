//! Production gateway counters and direct phases over a silent, empty Game.
use mod_api::EntityId;
use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_sim::{
    end_gateway::Traveller,
    projectiles::{Projectile, ProjectileKind},
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        entity_store::FamilyBody,
    },
};
use {
    sunrise_gameplay_common::game::boats_common::Boat,
    sunrise_gameplay_common::game::minecarts::CartKind,
    sunrise_gameplay_common::game::minecarts::Minecart,
};

#[test]
#[ignore = "needs explicit SUNRISE_TEST_RESOURCES and SUNRISE_PORTAL_REFERENCE"]
fn gateway_counters_match_actual_vanilla_methods() {
    run_gateway_counters_match_actual_vanilla_methods();
}

pub(crate) fn run_gateway_counters_match_actual_vanilla_methods() {
    let reference: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(std::env::var_os("SUNRISE_PORTAL_REFERENCE").unwrap()).unwrap(),
    )
    .unwrap();
    let boat = Boat::new("oak".into(), Vec3::ZERO, 0.0);
    let cart = Minecart::new(CartKind::Rideable, Vec3::ZERO);
    let arrow = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Vec3::ZERO,
        None,
    );
    let mut delays = [0; 4];
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let boat_base = EntityBase::new(
                EntityId::new(1).unwrap(),
                mod_api::__private::resolved_entity_type_key("minecraft:oak_boat").unwrap(),
                [0, 0, 0, 1],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            game.admit_new_boat(lp, boat_base, ColdBase::new(), boat);
            let cart_base = EntityBase::new(
                EntityId::new(2).unwrap(),
                mod_api::__private::resolved_entity_type_key("minecraft:minecart").unwrap(),
                [0, 0, 0, 2],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            game.admit_new_cart(lp, cart_base, ColdBase::new(), cart);
            let kind = mod_api::__private::resolved_entity_type_key(arrow.entity_type()).unwrap();
            let base = EntityBase::new(
                EntityId::new(3).unwrap(),
                kind,
                [0, 0, 0, 3],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            let bounds = arrow.bounds_at(Vec3::ZERO);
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
                    bodies.projectiles.insert(key, arrow);
                },
            )
            .unwrap();
            delays = [
                game.dimension_changing_delay(lp, 1),
                game.dimension_changing_delay(lp, 2),
                game.dimension_changing_delay(lp, 3),
                game.dimension_changing_delay(lp, 999),
            ];
        });
    });
    assert_eq!(serde_json::json!(delays), reference["delays"]);
    let mut travellers: [Traveller; 4] = std::array::from_fn(|_| Traveller::default());
    let entry = BlockPos::new(0, 100, 0);
    for (traveller, delay) in travellers.iter_mut().zip(delays) {
        traveller.enter_with_delay(entry, delay);
        assert_eq!(traveller.travel_with_delay(true, delay), Some(entry));
        assert_eq!(traveller.cooldown(), delay);
        traveller.set_cooldown(5);
    }
    let mut rows = Vec::new();
    for (step, ticks) in [1, 3, 1, 1, 8].into_iter().enumerate() {
        for _ in 0..ticks {
            for (i, (traveller, delay)) in travellers.iter_mut().zip(delays).enumerate() {
                if step < 2 && i == 2 {
                    traveller.enter_with_delay(entry, delay);
                }
                traveller.travel_with_delay(true, delay);
                if step < 2 && i != 2 {
                    traveller.enter_with_delay(entry, delay);
                }
            }
        }
        rows.push(
            travellers
                .iter()
                .map(Traveller::cooldown)
                .collect::<Vec<_>>(),
        );
    }
    let phases = game_gateway_phases();
    let report = serde_json::json!({"contact":rows,"phases":phases});
    assert_eq!(report["contact"], reference["contact"]);
    if let Some(path) = std::env::var_os("SUNRISE_PORTAL_REPORT") {
        std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
}

// Exercise the real dispatch with cooldown-only states, so no teleport destination is resolved.
fn game_gateway_phases() -> [[i32; 2]; 4] {
    use std::sync::Arc;
    use sunrise_core::nbt::Tag;
    use sunrise_level::chunk::Chunk;
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };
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
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.headless = true;
    options.game_dir = Some(std::env::current_dir().unwrap());
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.options.dedicated = Some(Vec::new());
        game.replace_world_for_test(
            lp,
            sunrise_level::world::World::new(game.res.facts().air, 1),
        );
        for z in -2..=2 {
            for x in -2..=2 {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        sunrise_gameplay_common::game::CommonLevel::replace_lifetime_for_test(
            &mut lp.common.lv,
            sunrise_gameplay_common::game::Dim::End,
            sunrise_gameplay_common::game::clocks::ClockId::END,
        );
        let mut ids = Vec::new();
        for (index, kind) in ["minecraft:oak_boat", "minecraft:ender_pearl"]
            .into_iter()
            .enumerate()
        {
            let uuid = [11318, 20, 0, index as i32];
            let tag = Tag::compound([
                ("id", Tag::String(kind.into())),
                ("UUID", Tag::IntArray(uuid.to_vec())),
                (
                    "Pos",
                    Tag::List(vec![
                        Tag::Double(4.5f64.to_bits()),
                        Tag::Double(210.0f64.to_bits()),
                        Tag::Double(4.5f64.to_bits()),
                    ]),
                ),
                ("NoGravity", Tag::Byte(1)),
            ]);
            game.load_listed(lp, kind, Some(uuid), None, tag).unwrap();
            ids.push(game.server.next_entity);
        }
        assert_eq!(lp.common.lv.bodies.boats.iter().len(), 1);
        assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), 1);
        let (_, pearl) = lp.common.lv.bodies.projectiles.iter().next().unwrap();
        assert!(matches!(pearl.kind, ProjectileKind::EnderPearl));
        lp.lv
            .chunk_ticking
            .tickets
            .update(Some(sunrise_sim::ticket_levels::Sources {
                forced: vec![(0, 0)],
                ..Default::default()
            }));
        assert!(game.entity_ticking_area(lp)(4, 4));
        for &id in &ids {
            let mut state = Traveller::default();
            state.set_cooldown(5);
            game.end.gateways.insert(id, state);
        }
        let counters = |game: &sunrise_gameplay::game::ServerGame<'_>| {
            [
                game.end.gateways[&ids[0]].cooldown(),
                game.end.gateways[&ids[1]].cooldown(),
            ]
        };
        let mut rows = [[0; 2]; 4];
        for tick in 0..2 {
            game.handle_end_gateway_portals(lp);
            rows[tick * 2] = counters(game);
            assert_eq!(rows[tick * 2], [4 - tick as i32, 5 - tick as i32]);
            game.handle_end_gateway_portals_phase(lp, true);
            rows[tick * 2 + 1] = counters(game);
            assert_eq!(rows[tick * 2 + 1], [4 - tick as i32, 4 - tick as i32]);
        }
        assert!(game.end.arrivals.is_empty());
        assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), 1);
        rows
    })
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
