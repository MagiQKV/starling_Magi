//! Shared save-game fixture for the disk regressions.
use super::*;
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::server_side::dedicated;
use sunrise_gameplay_common::game::chat_common;
use sunrise_gameplay_common::game::execution_role;
use sunrise_level::chunk::Chunk;
use sunrise_server_files::user_lists::{BanList, IpBanList, OpList, WhiteList};
use sunrise_sim::{
    motion::PlayerMotion,
    save::{LevelShape, SaveDir},
};

pub(crate) fn with_save_game(
    root: &std::path::Path,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    native_guest_turn_tests::with_guests(|game| {
        game.with_turn(|game, lp| {
            game.server.session.install_fixture_root(root);
            lp.lv.save.0 = Arc::new(SaveDir::new(
                root.to_path_buf(),
                LevelShape::OVERWORLD,
                Some(Default::default()),
            ));
            game.options.dedicated = Some(Vec::new());
            game.options.execution_role = execution_role::ExecutionRole::DedicatedServer;
            game.server.server_lists.0 = Some(Arc::new(Mutex::new(dedicated::Lists {
                ops: OpList::new(root.join("ops.json")),
                white: WhiteList::new(root.join("whitelist.json")),
                bans: BanList::new(root.join("bans.json")),
                ip_bans: IpBanList::new(root.join("ip-bans.json")),
                use_whitelist: false,
                enforce_whitelist: false,
                op_level: 4,
                player_idle_timeout: 0,
                stop: false,
                autosave: true,
            })));
            game.build_registries();
            game.ui.dispatcher = chat_common::SessionDispatcher(Arc::new(
                sunrise_command::vanilla::build_for(false, true),
            ));
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            lp.common.lv.world.modified.insert((0, 0));
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::new(2.0, 64.0, 2.0)));
            game.level.player_uuid = Some([0, 0, 0, 99]);
        });
        test(game);
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
