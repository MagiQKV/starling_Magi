//! A test mod whose listeners change the world while the game is inside a hook, for the tests of
//! the game's check after a hook that can change the world: once armed, it runs one action at the
//! first of the hooks it listens to, and does not cancel.
use super::native_entity_refs::tests::{with_game, with_game_at};
use mod_api::{
    ArmorStandManipulateEvent, CompostItemEvent, EntityMountEvent, Flow, HangingBreakEvent, Hooks,
    PlayerItemFrameChangeEvent, PlayerShearEntityEvent, ServerHost,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

type Action = Box<dyn Fn(&mut dyn ServerHost) + Send + Sync>;

/// Whether the meddler acts at the next hook it hears (`armed`), and whether it has (`fired`). A
/// test sets its scene up unarmed: the commands that do it fire hooks too.
#[derive(Default)]
pub(crate) struct Gate {
    armed: AtomicBool,
    fired: AtomicBool,
    cancel: AtomicBool,
}
impl Gate {
    pub(crate) fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }
    /// Arms the meddler to refuse the composting it acts on as well.
    pub(crate) fn arm_to_cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.arm();
    }
    pub(crate) fn fired(&self) -> bool {
        self.fired.load(Ordering::SeqCst)
    }
}

struct Meddler {
    act: Action,
    gate: Arc<Gate>,
}
impl Meddler {
    fn meddle(&self, host: &mut dyn ServerHost) -> Flow {
        if self.gate.armed.load(Ordering::SeqCst) && !self.gate.fired.swap(true, Ordering::SeqCst) {
            (self.act)(host);
        }
        Flow::Continue
    }
}
#[mod_api::__subscriptions]
impl Hooks for Meddler {
    fn armor_stand_manipulate(
        &self,
        host: &mut dyn ServerHost,
        _: &mut ArmorStandManipulateEvent<'_>,
    ) -> Flow {
        self.meddle(host)
    }
    fn player_shear_entity(
        &self,
        host: &mut dyn ServerHost,
        _: &mut PlayerShearEntityEvent<'_>,
    ) -> Flow {
        self.meddle(host)
    }
    fn hanging_break(&self, host: &mut dyn ServerHost, _: &mut HangingBreakEvent<'_>) -> Flow {
        self.meddle(host)
    }
    fn player_item_frame_change(
        &self,
        host: &mut dyn ServerHost,
        _: &mut PlayerItemFrameChangeEvent<'_>,
    ) -> Flow {
        self.meddle(host)
    }
    fn compost_item(&self, host: &mut dyn ServerHost, event: &mut CompostItemEvent<'_>) -> Flow {
        event.cancelled = self.gate.cancel.load(Ordering::SeqCst);
        self.meddle(host)
    }
    fn entity_mount(&self, host: &mut dyn ServerHost, _: &mut EntityMountEvent<'_>) -> Flow {
        self.meddle(host)
    }
}

/// The meddling mod, which does `act` the first time a hook it listens to fires once armed.
fn meddling(
    act: impl Fn(&mut dyn ServerHost) + Send + Sync + 'static,
) -> (mod_api::Mods, Arc<Gate>) {
    let gate = Arc::new(Gate::default());
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "meddler",
        Box::new(Meddler {
            act: Box::new(act),
            gate: gate.clone(),
        }),
    )]
    .into();
    (mods, gate)
}

/// Opens `game` as a server that hears the hooks and takes the scene-building commands.
fn open_for_meddling(game: &mut sunrise_gameplay::game::ServerGame<'_>) {
    game.with_turn(|game, lp| {
        // A server hears these hooks.
        game.options.dedicated = Some(Vec::new());
        // The command service requires an open server, not just dedicated options.
        game.lan_host(
            lp,
            sunrise_gameplay::game::lan::LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            },
            sunrise_sim::lan::NetConfig {
                listen: false,
                announce: false,
                ..sunrise_sim::lan::NetConfig::lan(0, String::new(), 2)
            },
            sunrise_sim::lan::hub::HubConfig {
                default_game_mode: 0,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                allow_flight: true,
                seed: 0,
                max_players: 2,
                integrated: true,
                levels: game.server.level_shapes.clone(),
                level_seeds: game.server.levels.0.runtime.seeds(),
            },
        )
        .unwrap();
        // Scene-building commands need operator permission because this fixture has no Allow Commands world.
        game.set_allow_commands(true);
        game.build_registries();
    });
}

/// Runs `test` on a server game with the meddling mod, which does `act` at the first hook it hears once armed.
pub(crate) fn with_meddler(
    act: impl Fn(&mut dyn ServerHost) + Send + Sync + 'static,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Gate),
) {
    let (mods, gate) = meddling(act);
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            open_for_meddling(game);
            test(game, &gate);
        })
    });
}

/// [`with_meddler`] on the prepared data at `root`.
pub(crate) fn with_meddler_at(
    root: std::path::PathBuf,
    act: impl Fn(&mut dyn ServerHost) + Send + Sync + 'static,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Gate),
) {
    let (mods, gate) = meddling(act);
    mod_platform::testing::with_mods(mods, || {
        with_game_at(root, |server| {
            open_for_meddling(server);
            test(server, &gate);
        })
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
