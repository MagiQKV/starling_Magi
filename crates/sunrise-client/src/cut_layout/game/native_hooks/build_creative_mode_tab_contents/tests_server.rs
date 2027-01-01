use crate::game::native_hooks::build_creative_mode_tab_contents::tests::definition;
use std::sync::Arc;
use sunrise_core::identifier::Identifier;
use sunrise_sim::lan::{
    Lan, NetConfig,
    chunks::ChunkEncoder,
    data::SyncData,
    hub::{Hub, HubConfig},
};
use sunrise_world::{
    loot::{
        PackOverlay,
        bind::{GenerationSources, LootRegistry},
        kinds::RegistryKind,
    },
    rows::{RegistryRows, RowRegistry},
};

struct NoSources;

impl RegistryRows for NoSources {
    fn row(&self, _: RowRegistry, _: &Identifier) -> Option<u32> {
        None
    }
    fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}

impl GenerationSources for NoSources {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }
    fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_row_tag(&self, _: RowRegistry, _: &Identifier) -> bool {
        false
    }
    fn has_param_set(&self, _: &Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

pub(crate) fn install_dedicated_holders(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    max_level: i32,
) {
    let files = vec![(
        "enchantment/test:levels".into(),
        vec![definition(max_level).to_string().into_bytes()],
    )];
    let sync = Arc::new(
        SyncData::load(
            &game.options.resources,
            &PackOverlay::new(&files),
            game.res.item_defaults(),
            &sunrise_sim::crafting::ResolvedSources::default(),
            game.res.items().loot_generation_arc(),
            &NoSources,
        )
        .unwrap(),
    );
    let net = NetConfig {
        listen: false,
        ..NetConfig::loopback(0, String::new(), 2)
    };
    let lan = Lan::start_with(sync.clone(), net).unwrap();
    let encoder = ChunkEncoder::new(
        [] as [(Arc<str>, bool); 0],
        &sync.builtin,
        &[],
        &[],
        Default::default(),
    );
    let config = HubConfig {
        default_game_mode: 0,
        guest_commands: false,
        force_game_mode: false,
        hardcore: false,
        view_distance: 2,
        simulation_distance: 2,
        allow_flight: false,
        seed: 0,
        max_players: 2,
        integrated: false,
        levels: game.server.level_shapes.clone(),
        level_seeds: game.server.levels.0.runtime.seeds(),
    };
    game.install_test_hub(
        lp,
        Hub::new(lan, sync, encoder, config, game.loop_context.clone()),
    );
    game.native_lifecycle_open_started(lp);
    game.native_lifecycle.world_open_ready();
}

use sunrise_gameplay_common::game::native_lifecycle_common::NativeLifecycleCommonGameExt1 as _;
