use super::guest;
use crate::game::lan_actions::guest_body::tests::fall_reset::CRITERIA;
use std::{path::Path, sync::Arc};
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use sunrise_sim::{
    advancements::Tree,
    lan::{NetConfig, hub::HubConfig},
};

struct NoSources;

impl sunrise_world::rows::RegistryRows for NoSources {
    fn row(
        &self,
        _: sunrise_world::rows::RowRegistry,
        _: &sunrise_core::identifier::Identifier,
    ) -> Option<u32> {
        None
    }
    fn has_tag(
        &self,
        _: sunrise_world::rows::RowRegistry,
        _: &sunrise_core::identifier::Identifier,
        _: u32,
    ) -> bool {
        false
    }
}

impl sunrise_world::loot::bind::GenerationSources for NoSources {
    fn rows(&self) -> &dyn sunrise_world::rows::RegistryRows {
        self
    }
    fn has_entry(
        &self,
        _: sunrise_world::loot::kinds::RegistryKind,
        _: &sunrise_core::identifier::Identifier,
    ) -> bool {
        false
    }
    fn has_tag(
        &self,
        _: sunrise_world::loot::kinds::RegistryKind,
        _: &sunrise_core::identifier::Identifier,
    ) -> bool {
        false
    }
    fn has_row_tag(
        &self,
        _: sunrise_world::rows::RowRegistry,
        _: &sunrise_core::identifier::Identifier,
    ) -> bool {
        false
    }
    fn has_param_set(&self, _: &sunrise_core::identifier::Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn sunrise_world::loot::bind::LootRegistry> {
        None
    }
}

/// A server with one survival guest in the air at 12.5 110 12.5, over a stone floor at y 99.
pub(crate) fn scene<'a>(
    resources: &'a mut Option<Arc<sunrise_gameplay_common::game::Resources>>,
    scratch: &Path,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    fixture.game_mut().with_turn(|g, lp| {
        g.build_registries();
        g.set_allow_commands(true);
        let folder = scratch.join("data/fall/advancement");
        std::fs::create_dir_all(&folder).unwrap();
        g.server.session.install_fixture_root(scratch);
        for (name, distance) in CRITERIA.into_iter().zip([
            serde_json::Value::Null,
            serde_json::json!({"max": 1.0}),
            serde_json::json!({"min": 4.9, "max": 5.1}),
        ]) {
            let mut criterion = serde_json::json!({"trigger": "minecraft:fall_from_height"});
            if !distance.is_null() {
                criterion["conditions"] = serde_json::json!({"distance": {"y": distance}});
            }
            let advancement = serde_json::json!({"criteria": {name: criterion}});
            std::fs::write(folder.join(format!("{name}.json")), advancement.to_string()).unwrap();
        }
        g.adv.tree = Arc::new(Tree::load(
            &scratch.join("data"),
            sunrise_world::loot::default_generation(),
            &NoSources,
        ));
        assert_eq!(g.adv.tree.list.len(), CRITERIA.len());
        let stone = g.pack.assets.registry.default_state("minecraft:stone");
        let mut chunk = Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 99, z, stone.unwrap().0);
            }
        }
        lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(g.run_command(lp, "forceload add 0 0"));
        assert!(g.run_command(lp, "tick freeze"));
        g.lan_host(
            lp,
            sunrise_gameplay::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                listen: false,
                announce: false,
                ..NetConfig::loopback(0, "guest-fall-reset".into(), 2)
            },
            HubConfig {
                default_game_mode: 0,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let mut guest = guest(1);
        guest.placed = true;
        guest.loaded = true;
        guest.dimension = "minecraft:overworld".into();
        guest.load_timeout = 0;
        guest.player = sunrise_sim::lan::PlayerSlab::allocate(
            &mut g.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: guest.conn,
                uuid: guest.uuid,
                entity_id: guest.entity_id,
                fake: guest.is_fake(),
                name: guest.name.as_str().into(),
            },
        )
        .unwrap();
        g.server
            .players
            .get_mut(guest.player)
            .unwrap()
            .body_parts()
            .seed([12.5, 110.0, 12.5]);
        let server = &mut g.server;
        server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .push(guest, &mut server.players);
        g.sync_tick_chunks(lp);
        g.server.ticked_entities_through = g.server.next_entity;
    });
    fixture
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
