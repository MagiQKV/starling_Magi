#![cfg(feature = "client")]

use crate::game::integrated_pair::{IntegratedPair, with_integrated_pair};
use mod_api::{
    BlockUpdateFlags, HandlerThread, Hooks, MenuOpening, MenuRef, MenuSlotBacking, ModEntry,
    PayloadAccepted, PayloadId, Registrar, ToServer, Wire, prelude::BlockStatesHost,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::{
    lan_actions::MenuOpen, native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    native_server::NativeServerGameExt1 as _, player_identity::PlayerIdentityGameExt1 as _,
    transactions::TransactionsGameExt as _,
};
use sunrise_level::containers::BlockEntity;
use sunrise_protocol::menu_extra::{LIVE_DATA_REVISION, OPENING_REVISION};

const POS: (i32, i32, i32) = (1, 64, 1);

#[derive(Wire)]
struct Rename {
    opening: MenuOpening,
    name: String,
}

#[derive(Default)]
struct Witness {
    sender: Mutex<Option<ToServer<Rename>>>,
    resolved: Mutex<Vec<bool>>,
}

struct Register(Arc<Witness>);

#[mod_api::__subscriptions]
impl Hooks for Register {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let witness = self.0.clone();
        let token = r
            .payload_handlers()
            .registrar("1")
            .executes_on(HandlerThread::Main)
            .play_to_server_typed(
                PayloadId("opening_test:rename".into()),
                move |edit: Rename, cx| {
                    let player = cx.player().unwrap();
                    let host = cx.server_host().unwrap();
                    let menu = player.container_menu(host).filter(|menu| {
                        menu.opening(host) == Some(edit.opening)
                            && player.is_spectator(host) == Some(false)
                            && menu.still_valid(host) == Some(true)
                    });
                    if let Some(menu) = menu {
                        let Some(MenuSlotBacking::BlockEntity { level, pos, .. }) =
                            menu.slot_backing(host, 0)
                        else {
                            panic!("expected block-backed menu");
                        };
                        let entity = host.block_entity(level, pos).unwrap();
                        assert_eq!(entity.set_name(host, Some(&edit.name)), Ok(true));
                    }
                    witness.resolved.lock().unwrap().push(menu.is_some());
                    Ok(())
                },
            );
        *self.0.sender.lock().unwrap() = Some(token);
    }
}

fn until(
    pair: &mut IntegratedPair<'_, '_, '_>,
    mut ready: impl FnMut(&mut IntegratedPair<'_, '_, '_>) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready(pair) {
        assert!(Instant::now() < deadline, "menu traffic did not arrive");
        pair.tick_server(true);
        pair.pump_client();
        std::thread::yield_now();
    }
}

fn current(pair: &mut IntegratedPair<'_, '_, '_>) -> MenuRef {
    pair.client
        .local_player()
        .unwrap()
        .container_menu(&sunrise_client_gameplay::game::client_side::ClientAtRef {
            g: &*pair.client,
            lp: &*pair.client_turn,
        })
        .unwrap()
}

fn opening_of(pair: &mut IntegratedPair<'_, '_, '_>, menu: MenuRef) -> Option<MenuOpening> {
    menu.opening(&sunrise_client_gameplay::game::client_side::ClientAtRef {
        g: &*pair.client,
        lp: &*pair.client_turn,
    })
}

fn open(pair: &mut IntegratedPair<'_, '_, '_>, conn: u32) -> MenuRef {
    let previous = current(pair);
    pair.call(move |server, lp| {
        assert_eq!(server.open_block_menu(lp, conn, POS), MenuOpen::Opened)
    });
    until(pair, |pair| {
        let menu = current(pair);
        menu != previous
            && pair
                .client
                .client
                .remote
                .as_ref()
                .unwrap()
                .menu
                .as_ref()
                .is_some()
    });
    current(pair)
}

fn wait_for_edit(
    pair: &mut IntegratedPair<'_, '_, '_>,
    witness: &Witness,
    case: &'static str,
    accepted: bool,
    name: &'static str,
) {
    until(pair, |_| !witness.resolved.lock().unwrap().is_empty());
    assert_eq!(
        std::mem::take(&mut *witness.resolved.lock().unwrap()),
        [accepted],
        "{case}: unexpected edit resolution",
    );
    assert_eq!(
        pair.call(|_, lp| lp.common.lv.world.block_names.get(&POS).cloned()),
        Some(Tag::String(name.into())),
        "{case}: unexpected block entity name",
    );
}

#[test]
#[ignore = "daily"]
fn typed_menu_edits_resolve_only_the_current_valid_opening() {
    let witness = Arc::new(Witness::default());
    let mods = vec![ModEntry::new(
        "opening_test",
        Box::new(Register(witness.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_integrated_pair(|pair| {
            until(pair, |pair| {
                pair.client.client.remote.as_ref().unwrap().joined
            });
            let player = pair.client.local_player().unwrap();
            let uuid = player.uuid();
            let conn = pair.call(move |server, lp| {
                let level = server.level(lp, "minecraft:overworld").unwrap();
                let chest = BlockStatesHost::block_state_id(
                    &sunrise_gameplay::game::server_side::ServerAt { g: server, lp },
                    "minecraft:chest",
                )
                .unwrap();
                assert_eq!(
                    level.set_block(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: server, lp },
                        [POS.0, POS.1, POS.2],
                        chest,
                        BlockUpdateFlags::NONE
                    ),
                    Ok(true)
                );
                assert!(matches!(
                    lp.common.lv.world.block_entities.get(&POS),
                    Some(BlockEntity::Chest(_))
                ));
                let host = server.server.lan.as_ref().unwrap();
                let guest = host.hub.online_players().find(|g| g.uuid == uuid).unwrap();
                assert_eq!(guest.sender.menu_extra_rev, OPENING_REVISION);
                guest.conn
            });
            let inventory = current(pair);
            assert_eq!(opening_of(pair, inventory), None);

            // Use the negotiated rev-2 layout on both endpoints: an ordinary live menu, no token.
            let client_revision = |pair: &mut IntegratedPair<'_, '_, '_>, rev| {
                let remote = pair.client.client.remote.as_mut().unwrap();
                Arc::make_mut(&mut remote.registries).menu_extra_revision = rev;
            };
            let server_revision = |pair: &mut IntegratedPair<'_, '_, '_>, rev| {
                pair.call(move |server, _| {
                    server
                        .server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(conn, |g| g.sender.menu_extra_rev = rev)
                        .unwrap();
                });
            };
            assert_eq!(
                pair.client
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .registries
                    .menu_extra_revision,
                OPENING_REVISION
            );
            client_revision(pair, LIVE_DATA_REVISION);
            server_revision(pair, LIVE_DATA_REVISION);
            let legacy = open(pair, conn);
            assert_eq!(opening_of(pair, legacy), None);
            client_revision(pair, OPENING_REVISION);
            server_revision(pair, OPENING_REVISION);

            // Current typed input reaches the server and writes to the block entity.
            let menu = open(pair, conn);
            let opening = opening_of(pair, menu).unwrap();
            assert_eq!(opening_of(pair, legacy), None);
            let window = pair.call(move |server, lp| {
                let player = server.player(lp, uuid).unwrap();
                let menu = player
                    .container_menu(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp,
                    })
                    .unwrap();
                assert_eq!(
                    menu.opening(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp
                    }),
                    Some(opening)
                );
                menu.container_id(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: server,
                    lp: &*lp,
                })
                .unwrap()
            });
            let token = witness.sender.lock().unwrap().clone().unwrap();
            let send = |host: &mut dyn mod_api::ClientHost, opening, name: &str| {
                assert_eq!(
                    token.send(
                        host,
                        &Rename {
                            opening,
                            name: name.into()
                        }
                    ),
                    Ok(PayloadAccepted::Queued)
                );
            };
            let send_from = |pair: &mut IntegratedPair<'_, '_, '_>, opening, name: &str| {
                send(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: &mut *pair.client,
                        lp: &mut *pair.client_turn,
                    },
                    opening,
                    name,
                )
            };
            send_from(pair, opening, "current");
            wait_for_edit(pair, &witness, "current", true, "current");

            // Both operations are journaled in one client transaction, payload first.
            pair.client.storage_scope(pair.client_turn, |game, lp, _| {
                send(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    opening,
                    "before close",
                );
                assert!(
                    menu.close(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                );
                ((), true)
            });
            wait_for_edit(pair, &witness, "before close", true, "before close");
            // Same transport, after closing: the host must now see the inventory only.
            send_from(pair, opening, "after close");
            wait_for_edit(pair, &witness, "after close", false, "before close");
            assert_eq!(opening_of(pair, menu), None);
            pair.call(move |server, _| {
                let hub = &mut server.server.lan.as_mut().unwrap().hub;
                hub.update_guest(conn, |g| {
                    assert!(g.menu.is_none());
                    g.next_window = window - 1;
                })
                .unwrap();
            });

            // The same window id now names a different opening.
            let reopened_menu = open(pair, conn);
            let reopened = opening_of(pair, reopened_menu).unwrap();
            assert_ne!(reopened, opening);
            pair.call(move |server, lp| {
                let player = server.player(lp, uuid).unwrap();
                let menu = player
                    .container_menu(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp,
                    })
                    .unwrap();
                assert_eq!(
                    menu.opening(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp
                    }),
                    Some(reopened)
                );
                assert_eq!(
                    menu.container_id(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp
                    }),
                    Some(window)
                );
            });
            send_from(pair, opening, "reused window");
            wait_for_edit(pair, &witness, "reused window", false, "before close");

            // A spectator is refused even with the current opening.
            let mode = pair.call(move |server, _| {
                let key = server
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(conn)
                    .unwrap()
                    .player;
                let mut parts = server.server.players.get_mut(key).unwrap().mode_parts();
                let was = parts.mode();
                parts.set_mode(sunrise_core::game_mode::GameMode::Spectator);
                was
            });
            send_from(pair, reopened, "spectator");
            wait_for_edit(pair, &witness, "spectator", false, "before close");

            // Replace the backing in the same server turn as the validity assertion,
            // so a periodic invalid-menu close cannot make the assertion pass by itself.
            pair.call(move |server, lp| {
                let key = server
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(conn)
                    .unwrap()
                    .player;
                server
                    .server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .mode_parts()
                    .set_mode(mode);
                let player = server.player(lp, uuid).unwrap();
                let menu = player
                    .container_menu(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp,
                    })
                    .unwrap();
                assert_eq!(
                    menu.opening(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp
                    }),
                    Some(reopened)
                );
                assert_eq!(
                    menu.still_valid(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp
                    }),
                    Some(true)
                );
                lp.common
                    .lv
                    .world
                    .block_entities
                    .replace(POS, BlockEntity::Chest(vec![None; 27]))
                    .unwrap();
                assert_eq!(
                    menu.opening(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp
                    }),
                    Some(reopened)
                );
                assert_eq!(
                    menu.still_valid(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp
                    }),
                    Some(false)
                );
                assert_eq!(
                    player.container_menu(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: server,
                        lp: &*lp
                    }),
                    Some(menu)
                );
            });
            send_from(pair, reopened, "replaced block");
            wait_for_edit(pair, &witness, "replaced block", false, "before close");
        });
    });
}
