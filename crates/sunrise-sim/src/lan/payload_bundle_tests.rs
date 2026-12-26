//! Wire, admission, atomicity and credit-accounting tests for serverbound-to-client play payload
//! bundles (`Endpoint::prepare_bundle` / `PlayerSender::prepare_bundle` / `Outbox::publish_many`).
use crate::lan::PlayerSender;
use crate::raw_payloads::{Endpoint, Side, Transport, ValidatedBundle};
use mod_api::{
    Hooks, IPayloadContext, IPayloadHandler, ModEntry, PayloadBundle, PayloadBytes,
    PayloadFrameStage, PayloadId, PayloadSendError, Registrar,
};
use std::sync::{Arc, atomic::Ordering};
use sunrise_protocol::connection::Framing;

const CHAN_A: &str = "bundle_probe:a";
const CHAN_B: &str = "bundle_probe:b";
const CHAN_DROP: &str = "bundle_probe:drop";
const CHAN_UP: &str = "bundle_probe:up";
const CHAN_CFG: &str = "bundle_probe:cfg";
const CHAN_RAW: &str = "bundle_probe:raw";

struct Noop;
impl IPayloadHandler for Noop {
    fn handle(
        &self,
        _: PayloadBytes,
        _: &mut dyn IPayloadContext,
    ) -> Result<(), mod_api::PayloadHandleError> {
        Ok(())
    }
}

struct Probe;
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn register(&self, registrar: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let mut event = registrar.payload_handlers();
        let mut plain = event.registrar("1");
        plain.play_to_client(PayloadId(CHAN_A.into()), None);
        plain.play_to_server(PayloadId(CHAN_UP.into()), Arc::new(Noop));
        plain.configuration_to_client(PayloadId(CHAN_CFG.into()), None);
        plain.play_raw(PayloadId(CHAN_RAW.into()), None);
        plain
            .optional()
            .play_to_client(PayloadId(CHAN_B.into()), None);
        plain
            .optional()
            .droppable()
            .play_to_client(PayloadId(CHAN_DROP.into()), None);
    }
}

fn with_transport(accept_b: bool, finish_play: bool, run: impl FnOnce(Arc<Transport>)) {
    mod_platform::testing::with_mods(
        vec![ModEntry::new("bundle_probe", Box::new(Probe))].into(),
        || {
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            let transport =
                Transport::capture(Side::Server, crate::raw_payloads::TEST_RECORD_OVERHEAD)
                    .unwrap();
            let offered: Vec<_> = transport
                .local
                .manifest
                .entries()
                .iter()
                .filter(|entry| accept_b || entry.id() != CHAN_B)
                .cloned()
                .collect();
            transport.accept(&offered).unwrap();
            if finish_play {
                transport.finish_configuration().unwrap();
            }
            run(transport);
        },
    );
}

fn expected_custom_payload(channel: &str, body: &[u8]) -> Vec<u8> {
    // Play clientbound custom_payload packet id is 0x18 (24), followed by VarInt string length,
    // channel bytes and exact application bytes with no envelope.
    let mut packet = vec![
        0x18,
        u8::try_from(channel.len()).expect("short ASCII channel"),
    ];
    packet.extend_from_slice(channel.as_bytes());
    packet.extend_from_slice(body);
    packet
}

fn raw_bundle(entries: &[(&PayloadId, &[u8])]) -> PayloadBundle {
    let mut bundle = PayloadBundle::new();
    for &(id, bytes) in entries {
        bundle.push_raw(id, PayloadBytes(bytes.to_vec()));
    }
    bundle
}

fn prepare_raw(
    endpoint: &Endpoint,
    epoch: &Arc<crate::raw_payloads::connection::Epoch>,
    entries: &[(&PayloadId, &[u8])],
) -> Result<crate::raw_payloads::Prepared, PayloadSendError> {
    let bundle = raw_bundle(entries);
    let validated = ValidatedBundle::validate(&bundle)?;
    endpoint.prepare_bundle(epoch, &validated)
}

#[test]
fn play_bundle_publishes_delimited_packets_in_order_and_allows_empty() {
    with_transport(true, true, |transport| {
        let (sender, out) = PlayerSender::payload_executor_test_sender(transport.clone());
        let endpoint = Endpoint::server(sender.clone());
        let epoch = transport.epoch().expect("active play epoch");
        let a = PayloadId(CHAN_A.into());
        let b = PayloadId(CHAN_B.into());
        let raw = PayloadId(CHAN_RAW.into());

        let prepared = prepare_raw(
            &endpoint,
            &epoch,
            &[(&a, &[1, 2]), (&b, &[3]), (&raw, &[4, 5, 6])],
        )
        .expect("valid play bundle prepares");
        assert!(sender.pending.load(Ordering::SeqCst) > 0);
        assert!(out().is_empty(), "preparing publishes nothing");
        prepared.publish().expect("bundle publishes atomically");

        // Play clientbound bundle_delimiter packet id is 0x00 with an empty body.
        let delimiter = vec![0x00];
        assert_eq!(
            out(),
            vec![
                delimiter.clone(),
                expected_custom_payload(CHAN_A, &[1, 2]),
                expected_custom_payload(CHAN_B, &[3]),
                expected_custom_payload(CHAN_RAW, &[4, 5, 6]),
                delimiter.clone(),
            ]
        );

        // Empty bundles are allowed and emitted as two delimiters.
        prepare_raw(&endpoint, &epoch, &[])
            .expect("empty bundle prepares")
            .publish()
            .expect("empty bundle publishes");
        let queued = out();
        assert_eq!(queued.len(), 7);
        assert_eq!(queued[5], delimiter);
        assert_eq!(queued[6], delimiter);
    });
}

#[test]
fn play_bundle_refusals_are_atomic_and_refund_rollback() {
    with_transport(false, true, |transport| {
        let (sender, out) = PlayerSender::payload_executor_test_sender(transport.clone());
        let endpoint = Endpoint::server(sender.clone());
        let epoch = transport.epoch().expect("active play epoch");
        let a = PayloadId(CHAN_A.into());
        let b = PayloadId(CHAN_B.into());
        let drop_id = PayloadId(CHAN_DROP.into());
        let up = PayloadId(CHAN_UP.into());
        let cfg = PayloadId(CHAN_CFG.into());
        let raw = PayloadId(CHAN_RAW.into());

        // Dropping a prepared bundle before publication queues nothing and refunds its credit.
        let staged = prepare_raw(&endpoint, &epoch, &[(&a, &[1, 2]), (&raw, &[3, 4])])
            .expect("staged bundle prepares");
        assert!(sender.pending.load(Ordering::SeqCst) > 0);
        assert!(out().is_empty());
        drop(staged);
        assert_eq!(sender.pending.load(Ordering::SeqCst), 0);
        assert!(out().is_empty());

        // Over the vanilla 4096-entry limit (pinned independently of PAYLOAD_BUNDLE_LIMIT).
        let too_many: Vec<(&PayloadId, &[u8])> = vec![(&a, &[1]); 4097];
        assert_eq!(
            prepare_raw(&endpoint, &epoch, &too_many).err(),
            Some(PayloadSendError::BundleTooLarge {
                count: 4097,
                limit: 4096,
            })
        );

        // Any Droppable entry refuses the whole bundle atomically.
        assert_eq!(
            prepare_raw(&endpoint, &epoch, &[(&a, &[1]), (&drop_id, &[2])]).err(),
            Some(PayloadSendError::DroppableInBundle(drop_id))
        );

        // Missing optional peer channel refuses the whole bundle atomically.
        assert_eq!(
            prepare_raw(&endpoint, &epoch, &[(&a, &[1]), (&b, &[2])]).err(),
            Some(PayloadSendError::UnsupportedPeer(b))
        );

        // Wrong direction and wrong protocol entries refuse the whole bundle atomically.
        assert_eq!(
            prepare_raw(&endpoint, &epoch, &[(&a, &[1]), (&up, &[2])]).err(),
            Some(PayloadSendError::WrongDirection(up))
        );
        assert_eq!(
            prepare_raw(&endpoint, &epoch, &[(&a, &[1]), (&cfg, &[2])]).err(),
            Some(PayloadSendError::WrongProtocol(cfg))
        );

        // Raw clientbound 1 MiB limit refuses the whole bundle atomically.
        let oversized_raw = vec![0u8; 1_048_577];
        assert_eq!(
            prepare_raw(&endpoint, &epoch, &[(&a, &[1]), (&raw, &oversized_raw)]).err(),
            Some(PayloadSendError::PayloadTooLarge {
                id: raw,
                size: 1_048_577,
                limit: 1_048_576,
            })
        );

        // Backpressure when the pending reservation budget cannot fit the whole bundle.
        let near_cap = super::io_pool::MAX_PENDING - 100;
        sender.pending.store(near_cap, Ordering::SeqCst);
        assert_eq!(
            prepare_raw(&endpoint, &epoch, &[(&a, &[1])]).err(),
            Some(PayloadSendError::Backpressure)
        );
        assert_eq!(sender.pending.load(Ordering::SeqCst), near_cap);
        sender.pending.store(0, Ordering::SeqCst);

        // Retired writer reports Disconnected at reservation without leaking credit.
        sender.retire_test_writer();
        assert_eq!(
            prepare_raw(&endpoint, &epoch, &[(&a, &[1])]).err(),
            Some(PayloadSendError::Disconnected)
        );

        // Stale epoch after close refuses immediately.
        transport.close();
        assert_eq!(
            prepare_raw(&endpoint, &epoch, &[(&a, &[1])]).err(),
            Some(PayloadSendError::StaleEpoch)
        );

        assert_eq!(sender.pending.load(Ordering::SeqCst), 0);
        assert!(out().is_empty());
    });
}

#[test]
fn configuration_epoch_refuses_bundle_with_wrong_protocol() {
    with_transport(true, false, |transport| {
        let (sender, _peer) =
            crate::lan::config_payloads::ConfigSender::test_sender(transport.clone());
        let endpoint = Endpoint::configuration(sender, None);
        let epoch = transport.epoch().expect("active configuration epoch");
        let cfg = PayloadId(CHAN_CFG.into());

        assert_eq!(
            prepare_raw(&endpoint, &epoch, &[(&cfg, &[1])]).err(),
            Some(PayloadSendError::WrongProtocol(cfg))
        );
        assert_eq!(
            prepare_raw(&endpoint, &epoch, &[]).err(),
            Some(PayloadSendError::WrongProtocol(PayloadId(
                "minecraft:bundle_delimiter".into()
            )))
        );
    });
}

#[test]
fn frame_limit_refuses_whole_bundle_atomically_under_network_framing() {
    with_transport(true, true, |transport| {
        let (sender, out) = PlayerSender::payload_executor_test_sender(transport.clone());
        let sender = sender.with_framing(Framing::Network(None));
        let endpoint = Endpoint::server(sender.clone());
        let epoch = transport.epoch().expect("active play epoch");
        let a = PayloadId(CHAN_A.into());
        let too_big = vec![0u8; sunrise_protocol::frame::MAX_FRAME + 1];

        assert!(matches!(
            prepare_raw(&endpoint, &epoch, &[(&a, &[1]), (&a, &too_big)]),
            Err(PayloadSendError::FrameTooLarge {
                id,
                stage: PayloadFrameStage::Encoded,
                ..
            }) if id == a
        ));
        assert_eq!(sender.pending.load(Ordering::SeqCst), 0);
        assert!(out().is_empty());
    });
}
