//! `FakeHost` payload send tests: token checks, single, group, bundle, scope restoration and rollback.
use crate::prelude::{PayloadTokensHost, PayloadsBackendMut, PayloadsServerHost, PlayersHost};
use crate::testing::{FakeHost, with_registered_mods};
use crate::{
    HostTransaction, IPayloadContext, ModEntry, Mods, PayloadAccepted, PayloadBundle, PayloadBytes,
    PayloadId, PayloadSendError, PlayerRef, ToClient, Wire,
};
use std::sync::{Arc, OnceLock};

#[derive(Debug, PartialEq, Wire)]
struct Counter {
    counter: u8,
}

fn ignore<T>(_: T, _: &mut dyn IPayloadContext) -> Result<(), String> {
    Ok(())
}

#[derive(Default)]
struct Channels {
    first: Arc<OnceLock<ToClient<Counter>>>,
    second: Arc<OnceLock<ToClient<Counter>>>,
    droppable: Arc<OnceLock<ToClient<Counter>>>,
}

#[mod_api::__subscriptions]
impl crate::Hooks for Channels {
    fn register(&self, r: &mut dyn crate::Registrar, _: &crate::RegistrationContext) {
        let mut payloads = r.payload_handlers();
        let mut view = payloads.registrar("1");
        let first = view.play_to_client_typed(PayloadId("test:first".into()), ignore::<Counter>);
        let second = view.play_to_client_typed(PayloadId("test:second".into()), ignore::<Counter>);
        let droppable = view
            .droppable()
            .play_to_client_typed(PayloadId("test:droppable".into()), ignore::<Counter>);
        self.first.set(first).expect("registered once");
        self.second.set(second).expect("registered once");
        self.droppable.set(droppable).expect("registered once");
    }
}

struct Tokens {
    first: ToClient<Counter>,
    second: ToClient<Counter>,
    droppable: ToClient<Counter>,
}

/// Run `f` inside `with_registered_mods` with the three test channels installed.
fn with_channels<R>(f: impl FnOnce(Tokens) -> R) -> R {
    let channels = Channels::default();
    let first = Arc::clone(&channels.first);
    let second = Arc::clone(&channels.second);
    let droppable = Arc::clone(&channels.droppable);
    let mods: Mods = vec![ModEntry::new("test", Box::new(channels))].into();
    with_registered_mods(mods, || {
        f(Tokens {
            first: first.get().unwrap().clone(),
            second: second.get().unwrap().clone(),
            droppable: droppable.get().unwrap().clone(),
        })
    })
    .unwrap()
}

fn online() -> (FakeHost, PlayerRef, PlayerRef) {
    let mut host = FakeHost::new();
    host.join(1, 10);
    host.join(2, 20);
    let first = host.player(1).unwrap();
    let second = host.player(2).unwrap();
    (host, first, second)
}

fn entry(player: PlayerRef, id: &str, bytes: Vec<u8>) -> (PlayerRef, PayloadId, Vec<u8>) {
    (player, PayloadId(id.into()), bytes)
}

/// The recorder's entries as plain values, since `FakePayload` is non-exhaustive to this crate.
fn recorded(host: &FakeHost) -> Vec<(PlayerRef, PayloadId, Vec<u8>)> {
    host.payloads
        .iter()
        .map(|sent| (sent.player, sent.id.clone(), sent.bytes.clone()))
        .collect()
}

/// A claim the load never handed out: the same declaration, another load.
fn stale(token: &ToClient<Counter>) -> ToClient<Counter> {
    let mut claim = token.token().clone();
    claim.load += 1;
    let mut bytes = crate::wire::Writer::new();
    crate::wire::Wire::put(&claim, &mut bytes);
    crate::wire::Reader::decode(&bytes.into_bytes()).unwrap()
}

#[test]
fn a_typed_send_records_the_channel_and_the_encoded_body_for_its_player() {
    with_channels(|tokens| {
        let (mut host, first, _) = online();
        assert_eq!(
            tokens.first.send(&mut host, first, &Counter { counter: 7 }),
            Ok(PayloadAccepted::Queued)
        );
        assert_eq!(
            recorded(&host),
            [entry(first, "test:first", vec![7])],
            "one byte for one u8 field"
        );
    });
}

#[test]
fn the_recorded_body_decodes_with_the_token_s_value_type() {
    with_channels(|tokens| {
        let (mut host, first, _) = online();
        let sent = Counter { counter: 42 };
        tokens.first.send(&mut host, first, &sent).unwrap();
        let body = &host.payloads[0].bytes;
        assert_eq!(
            crate::wire::Reader::decode::<Counter>(body).unwrap(),
            sent,
            "the reader accepts the fake's body as the client's handler would"
        );
    });
}

#[test]
fn a_send_to_a_player_who_changed_handle_is_refused_and_records_nothing() {
    with_channels(|tokens| {
        let (mut host, first, _) = online();
        // They rejoined as another player record: the old handle no longer names them.
        host.players = Default::default();
        host.join(1, 11);
        host.join(2, 20);
        assert_eq!(
            tokens.first.send(&mut host, first, &Counter { counter: 1 }),
            Err(PayloadSendError::StaleEpoch)
        );
        assert_eq!(
            PayloadsBackendMut::player_send_payload(
                &mut host,
                first,
                &PayloadId("test:first".into()),
                PayloadBytes(vec![1])
            ),
            Err(PayloadSendError::StaleEpoch)
        );
        assert!(host.payloads.is_empty());
    });
}

#[test]
fn send_to_all_records_one_entry_per_online_player() {
    with_channels(|tokens| {
        let (mut host, first, second) = online();
        assert_eq!(
            tokens.first.send_to_all(&mut host, &Counter { counter: 5 }),
            Ok(2)
        );
        let recipients: Vec<PlayerRef> = host.payloads.iter().map(|sent| sent.player).collect();
        assert_eq!(recipients, [first, second]);
        assert!(host.payloads.iter().all(|sent| sent.bytes == [5]));
    });
}

#[test]
fn a_group_send_skips_a_stale_player_and_counts_only_the_accepted() {
    with_channels(|_| {
        let (mut host, first, second) = online();
        host.players = Default::default();
        host.join(1, 11);
        host.join(2, 20);
        assert_eq!(
            host.players_send_payload(
                &[first, second],
                &PayloadId("test:first".into()),
                PayloadBytes(vec![3])
            ),
            1
        );
        assert_eq!(recorded(&host), [entry(second, "test:first", vec![3])]);
    });
}

#[test]
fn a_bundle_records_its_entries_in_bundle_order() {
    with_channels(|tokens| {
        let (mut host, first, _) = online();
        let mut bundle = PayloadBundle::new();
        bundle
            .push(&tokens.first, &Counter { counter: 1 })
            .unwrap()
            .push(&tokens.second, &Counter { counter: 2 })
            .unwrap();
        assert_eq!(bundle.send(&mut host, first), Ok(PayloadAccepted::Queued));
        assert_eq!(
            recorded(&host),
            [
                entry(first, "test:first", vec![1]),
                entry(first, "test:second", vec![2]),
            ]
        );
    });
}

#[test]
fn group_bundle_sends_record_entries_in_order_and_skip_stale_players() {
    with_channels(|tokens| {
        let (mut host, first, second) = online();
        let mut bundle = PayloadBundle::new();
        bundle
            .push(&tokens.first, &Counter { counter: 1 })
            .unwrap()
            .push(&tokens.second, &Counter { counter: 2 })
            .unwrap();
        assert_eq!(bundle.send_to_all(&mut host), Ok(2));
        assert_eq!(
            recorded(&host),
            [
                entry(first, "test:first", vec![1]),
                entry(first, "test:second", vec![2]),
                entry(second, "test:first", vec![1]),
                entry(second, "test:second", vec![2]),
            ]
        );
        host.payloads.clear();
        host.players = Default::default();
        host.join(1, 11);
        host.join(2, 20);
        assert_eq!(host.send_bundled_payloads(&[first, second], &bundle), Ok(1));
        assert_eq!(
            recorded(&host),
            [
                entry(second, "test:first", vec![1]),
                entry(second, "test:second", vec![2]),
            ]
        );
    });
}

#[test]
fn a_bundle_with_a_valid_entry_before_a_stale_token_is_refused_whole() {
    with_channels(|tokens| {
        let (mut host, first, second) = online();
        let mut bundle = PayloadBundle::new();
        bundle
            .push(&tokens.first, &Counter { counter: 1 })
            .unwrap()
            .push(&stale(&tokens.second), &Counter { counter: 2 })
            .unwrap();
        let stale_token = PayloadSendError::StaleToken(PayloadId("test:second".into()));
        assert_eq!(bundle.send(&mut host, first), Err(stale_token.clone()));
        assert_eq!(bundle.send_to_all(&mut host), Err(stale_token.clone()));
        assert_eq!(
            host.send_bundled_payloads(&[first, second], &bundle),
            Err(stale_token)
        );
        assert!(host.payloads.is_empty(), "nothing is sent in part");
    });
}

#[test]
fn a_bundle_over_the_limit_is_refused_whole_and_records_nothing() {
    with_channels(|tokens| {
        let (mut host, first, second) = online();
        let mut oversized = PayloadBundle::new();
        for _ in 0..=4096 {
            oversized
                .push(&tokens.first, &Counter { counter: 1 })
                .unwrap();
        }
        let too_large = PayloadSendError::BundleTooLarge {
            count: 4097,
            limit: 4096,
        };
        assert_eq!(oversized.send(&mut host, first), Err(too_large.clone()));
        assert_eq!(oversized.send_to_all(&mut host), Err(too_large.clone()));
        assert_eq!(
            host.send_bundled_payloads(&[first, second], &oversized),
            Err(too_large)
        );
        assert!(host.payloads.is_empty(), "nothing is sent in part");
    });
}

#[test]
fn a_bundle_with_a_droppable_channel_after_a_valid_entry_is_refused_whole() {
    with_channels(|tokens| {
        let (mut host, first, second) = online();
        let mut bundle = PayloadBundle::new();
        bundle
            .push(&tokens.first, &Counter { counter: 1 })
            .unwrap()
            .push(&tokens.droppable, &Counter { counter: 2 })
            .unwrap();
        let droppable = PayloadSendError::DroppableInBundle(PayloadId("test:droppable".into()));
        assert_eq!(bundle.send(&mut host, first), Err(droppable.clone()));
        assert_eq!(bundle.send_to_all(&mut host), Err(droppable.clone()));
        assert_eq!(
            host.send_bundled_payloads(&[first, second], &bundle),
            Err(droppable)
        );
        assert!(host.payloads.is_empty(), "nothing is sent in part");
    });
}

#[test]
fn an_aborted_transaction_keeps_no_send_and_a_commit_keeps_it() {
    with_channels(|tokens| {
        let (mut host, first, _) = online();
        let value = Counter { counter: 9 };
        let aborted = host.transaction(|server, _| {
            tokens.first.send(server, first, &value)?;
            Err::<(), PayloadSendError>(PayloadSendError::StaleEpoch)
        });
        assert_eq!(
            aborted,
            Err(crate::TransactionError::Aborted(
                PayloadSendError::StaleEpoch
            ))
        );
        assert!(host.payloads.is_empty());
        let committed = host.transaction(|server, _| tokens.first.send(server, first, &value));
        assert_eq!(committed, Ok(PayloadAccepted::Queued));
        assert_eq!(recorded(&host), [entry(first, "test:first", vec![9])]);
    });
}

#[test]
fn exiting_with_registered_mods_restores_the_prior_scope_and_invalidates_inner_tokens() {
    let escaped = with_channels(|outer| {
        let host = FakeHost::new();
        assert_eq!(host.check_payload_token(outer.first.token()), Ok(()));
        let inner_token = with_channels(|inner| {
            assert_eq!(host.check_payload_token(inner.first.token()), Ok(()));
            assert_eq!(
                host.check_payload_token(outer.first.token()),
                Err(PayloadSendError::StaleToken(PayloadId("test:first".into())))
            );
            inner.first
        });
        assert_eq!(host.check_payload_token(outer.first.token()), Ok(()));
        assert_eq!(
            host.check_payload_token(inner_token.token()),
            Err(PayloadSendError::StaleToken(PayloadId("test:first".into())))
        );
        outer.first
    });
    let host = FakeHost::new();
    assert_eq!(
        host.check_payload_token(escaped.token()),
        Err(PayloadSendError::StaleToken(PayloadId("test:first".into())))
    );
}
