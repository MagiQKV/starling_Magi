//! End-to-end daily proof for bundled play payloads (#1251, #7142): sends a 3-payload bundle
//! through the real `ServerHost::send_bundled_payloads` API under a root transaction commit
//! (with rollback proving nothing publishes on abort), and observes all three client handlers
//! apply in order inside one client turn.
#![cfg(all(test, feature = "client"))]

use std::sync::{Arc, Mutex};

use mod_api::{
    ClientHost, ConnectionType, Hooks, IPayloadContext, IPayloadHandler, ModEntry, PayloadAccepted,
    PayloadBundle, PayloadBytes, PayloadHandleError, PayloadId, Registrar, RegistrationContext,
    ServerHost, ToClient,
};
use sunrise_gameplay::game::server_side::{ServerAt, ServerAtRef};
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use super::integrated_pair::with_integrated_pair;

const FIRST: &str = "bundle_e2e:first";
const SECOND: &str = "bundle_e2e:second";
const THIRD: &str = "bundle_e2e:third";

type Received = Arc<Mutex<Vec<(&'static str, u32, ConnectionType)>>>;

struct RawSecond(Received);

impl IPayloadHandler for RawSecond {
    fn handle(
        &self,
        bytes: PayloadBytes,
        ctx: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let value = u32::from_be_bytes(
            bytes
                .0
                .as_slice()
                .try_into()
                .map_err(|_| PayloadHandleError::Failed("expected 4-byte u32".into()))?,
        );
        self.0
            .lock()
            .unwrap()
            .push(("second", value, ctx.connection_type()));
        Ok(())
    }
}

struct BundleProbe {
    received: Received,
    first: Arc<Mutex<Option<ToClient<u32>>>>,
    third: Arc<Mutex<Option<ToClient<u32>>>>,
}

#[mod_api::__subscriptions]
impl Hooks for BundleProbe {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let mut handlers = r.payload_handlers();
        let mut reg = handlers.registrar("1");
        let first_log = self.received.clone();
        let first = reg.play_to_client_typed::<u32>(PayloadId(FIRST.into()), move |value, ctx| {
            first_log
                .lock()
                .unwrap()
                .push(("first", value, ctx.connection_type()));
            Ok(())
        });
        *self.first.lock().unwrap() = Some(first);

        reg.play_to_client(
            PayloadId(SECOND.into()),
            Some(Arc::new(RawSecond(self.received.clone()))),
        );

        let third_log = self.received.clone();
        let third = reg.play_to_client_typed::<u32>(PayloadId(THIRD.into()), move |value, ctx| {
            third_log
                .lock()
                .unwrap()
                .push(("third", value, ctx.connection_type()));
            Ok(())
        });
        *self.third.lock().unwrap() = Some(third);
    }
}

#[test]
#[ignore = "daily"]
fn server_bundled_payloads_apply_three_client_handlers_in_one_turn() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::payload_bundle_end_to_end_tests::server_bundled_payloads_apply_three_client_handlers_in_one_turn",
        || {
            let received: Received = Arc::new(Mutex::new(Vec::new()));
            let first = Arc::new(Mutex::new(None));
            let third = Arc::new(Mutex::new(None));
            let probe = BundleProbe {
                received: received.clone(),
                first: first.clone(),
                third: third.clone(),
            };
            mod_platform::testing::with_mods(
                vec![ModEntry::new("bundle_e2e", Box::new(probe))].into(),
                || {
                    with_integrated_pair(|pair| {
                        let first = first
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("first token registered");
                        let third = third
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("third token registered");

                        pair.call(move |server, lp| {
                            let players = server.native_server_players();
                            assert_eq!(players.len(), 1);
                            let player = players[0];
                            assert_eq!(
                                player.connection_type(&ServerAtRef {
                                    g: &*server,
                                    lp: &*lp
                                }),
                                Some(ConnectionType::Sunrise)
                            );

                            // Aborted root transaction must publish nothing.
                            let mut rolled_back = PayloadBundle::new();
                            rolled_back.push(&first, &999).unwrap();
                            server.storage_scope(lp, |server, lp, _| {
                                assert_eq!(
                                    rolled_back.send(&mut ServerAt { g: server, lp }, player),
                                    Ok(PayloadAccepted::Queued)
                                );
                                ((), false)
                            });

                            // Committed root transaction publishes all three entries atomically
                            // through the public ServerHost slice API.
                            let mut bundle = PayloadBundle::new();
                            bundle
                                .push(&first, &11)
                                .unwrap()
                                .push_raw(
                                    &PayloadId(SECOND.into()),
                                    PayloadBytes(22u32.to_be_bytes().to_vec()),
                                )
                                .push(&third, &33)
                                .unwrap();
                            let accepted = server.storage_scope(lp, |server, lp, _| {
                                let mut at = ServerAt { g: server, lp };
                                let host: &mut dyn ServerHost = &mut at;
                                (host.send_bundled_payloads(&[player], &bundle), true)
                            });
                            assert_eq!(accepted, Ok(1));
                        });

                        {
                            let host = sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: &*pair.client,
                                lp: &*pair.client_turn,
                            };
                            assert_eq!(
                                (&host as &dyn ClientHost).server_connection_type(),
                                Some(ConnectionType::Sunrise)
                            );
                        }
                        pair.client.wait_for_test_remote_event(|event| {
                            matches!(event, crate::net::Event::Bundle(_))
                        });
                        assert!(
                            received.lock().unwrap().is_empty(),
                            "receiving Event::Bundle alone must not run main-thread handlers yet"
                        );
                        pair.client
                            .poll_remote_events(pair.client_turn, true)
                            .unwrap();
                        assert_eq!(
                            *received.lock().unwrap(),
                            vec![
                                ("first", 11, ConnectionType::Sunrise),
                                ("second", 22, ConnectionType::Sunrise),
                                ("third", 33, ConnectionType::Sunrise),
                            ],
                            "all three bundled payloads must apply in order in one client turn"
                        );
                    });
                },
            );
        },
    );
}
