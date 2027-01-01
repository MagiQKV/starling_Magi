use super::*;
use crate::raw_payloads::{TEST_RECORD_OVERHEAD, Transport};
use std::{sync::mpsc, time::Duration};
use sunrise_protocol::payload_negotiation::{Flow, Manifest, RegistrationPhase};

fn connection() -> Arc<Connection> {
    let mut manifest = Manifest::builder();
    manifest
        .register(
            RegistrationPhase::Play,
            "test:raw",
            Flow::ToServer,
            "1",
            true,
        )
        .unwrap();
    let local = Arc::new(Local::new(manifest.finish().unwrap(), None));
    let connection = Connection::new(local.clone(), Side::Client, TEST_RECORD_OVERHEAD);
    connection.accept(local.manifest.entries()).unwrap();
    connection
}
#[test]
fn configuration_acknowledgement_waits_for_main_root_commit() {
    let connection = connection();
    let old = connection.epoch().unwrap();
    let pending = old.main_task();
    let (started, start) = mpsc::channel();
    let (done, result) = mpsc::channel();
    let owner = connection.clone();
    let thread = std::thread::spawn(move || {
        started.send(()).unwrap();
        done.send(owner.finish_configuration()).unwrap();
    });
    start.recv().unwrap();
    assert!(result.recv_timeout(Duration::from_millis(20)).is_err());
    drop(pending);
    result
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap();
    thread.join().unwrap();
    assert!(!old.active());
    assert_eq!(connection.epoch().unwrap().phase, Phase::Play);
    connection.begin_configuration();
    assert!(connection.epoch().is_none());
}
#[test]
fn close_releases_a_waiting_configuration_without_running_queued_work() {
    let connection = connection();
    let old = connection.epoch().unwrap();
    let pending = old.main_task();
    let (done, result) = mpsc::channel();
    let owner = connection.clone();
    let thread = std::thread::spawn(move || {
        done.send(owner.finish_configuration()).unwrap();
    });
    connection.close();
    assert!(
        result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_err()
    );
    assert!(!old.active());
    assert!(connection.epoch().is_none());
    drop(pending);
    thread.join().unwrap();
}

#[test]
fn ingress_leases_survive_phase_churn_and_refund_outside_queues() {
    let connection = connection();
    let cost = TEST_RECORD_OVERHEAD + byte_channel::message_overhead::<()>();
    let snapshot_charge = connection.ingress.stats().reserved_bytes;
    let mut leases = Vec::new();
    for _ in 0..(INGRESS_BUDGET - snapshot_charge) / cost {
        leases.push(connection.reserve_ingress(0).unwrap());
    }
    assert!(matches!(
        connection.reserve_ingress(0),
        Err(PayloadSendError::Backpressure)
    ));
    let old = connection.epoch().unwrap();
    connection.begin_configuration();
    assert!(!old.active());
    // An old retained epoch still owns its snapshot and input charges. Starting
    // another configuration cannot bypass pressure by creating a fresh table.
    assert!(
        connection
            .accept(connection.local.manifest.entries())
            .is_err()
    );
    assert!(matches!(
        connection.reserve_ingress(0),
        Err(PayloadSendError::Backpressure)
    ));
    let lease = leases.pop().unwrap();
    // Moving ownership out of staging does not release retained bytes.
    assert!(matches!(
        connection.reserve_ingress(0),
        Err(PayloadSendError::Backpressure)
    ));
    drop(lease);
    let replacement = connection.reserve_ingress(0).unwrap();
    drop(replacement);
    drop(leases);
    assert_eq!(connection.ingress.stats().reserved_bytes, snapshot_charge);
    drop(old);
    assert_eq!(connection.ingress.stats().reserved_bytes, 0);
    connection
        .accept(connection.local.manifest.entries())
        .unwrap();
    connection.finish_configuration().unwrap();
    let snapshot_charge = connection.ingress.stats().reserved_bytes;
    let all = connection
        .reserve_ingress(INGRESS_BUDGET - snapshot_charge - cost)
        .unwrap();
    assert!(matches!(
        connection.reserve_ingress(0),
        Err(PayloadSendError::Backpressure)
    ));
    connection.close();
    assert!(matches!(
        connection.reserve_ingress(0),
        Err(PayloadSendError::Disconnected)
    ));
    drop(all);
    assert_eq!(connection.ingress.stats().reserved_bytes, 0);
    for _ in 0..3 {
        connection.begin_configuration();
        assert!(
            connection
                .accept(connection.local.manifest.entries())
                .is_err()
        );
        assert!(connection.epoch().is_none());
    }
}

#[test]
fn publication_gate_orders_close_and_isolates_replaced_epochs() {
    use std::sync::{Barrier, atomic::AtomicUsize};
    let connection = connection();
    let old = connection.epoch().unwrap();
    assert_eq!(old.with_active(|| 17), Some(17));
    connection.begin_configuration();
    connection
        .accept(connection.local.manifest.entries())
        .unwrap();
    let epoch = connection.epoch().unwrap();
    assert_eq!(old.with_active(|| panic!("stale publication")), None::<()>);
    assert_eq!(epoch.with_active(|| 23), Some(23));
    let start = Arc::new(Barrier::new(2));
    let published = Arc::new(AtomicUsize::new(0));
    let worker_start = start.clone();
    let worker_published = published.clone();
    let worker_epoch = epoch.clone();
    let worker = std::thread::spawn(move || {
        worker_start.wait();
        worker_epoch.with_active(|| {
            assert!(worker_epoch.active());
            worker_published.fetch_add(1, Ordering::SeqCst);
        })
    });
    start.wait();
    connection.close();
    let at_close = published.load(Ordering::SeqCst);
    let result = worker.join().unwrap();
    assert_eq!(published.load(Ordering::SeqCst), at_close);
    assert_eq!(at_close, usize::from(result.is_some()));
    assert_eq!(
        epoch.with_active(|| panic!("closed publication")),
        None::<()>
    );
}

#[test]
fn empty_transport_has_no_mutable_connection_or_ingress_budget() {
    let transport = Transport::empty();
    assert!(transport.connection.is_none());
    assert!(transport.player().is_none());
    assert!(matches!(
        transport.reserve_ingress(0),
        Err(PayloadSendError::Disconnected)
    ));
}

#[test]
fn game_bound_player_can_be_replaced_but_not_revived_after_close() {
    let connection = connection();
    let player = |id: u32| {
        mod_api::__private::game::player_ref(
            mod_api::WorldEpoch::new(1),
            mod_api::PlayerRecord::new(u64::from(id)).unwrap(),
            id as u128,
        )
    };
    assert!(connection.player().is_none());
    connection.bind_player(player(1));
    assert_eq!(connection.player(), Some(player(1)));
    connection.bind_player(player(2));
    assert_eq!(connection.player(), Some(player(2)));
    connection.close();
    connection.bind_player(player(3));
    assert!(connection.player().is_none());
}

#[test]
fn reconfiguration_clears_the_client_player() {
    let connection = connection();
    connection.bind_player(mod_api::__private::game::player_ref(
        mod_api::WorldEpoch::new(1),
        mod_api::PlayerRecord::new(1).unwrap(),
        1,
    ));
    connection.begin_configuration();
    assert!(connection.player().is_none());
}

#[test]
fn connection_type_survives_reconfiguration_until_replaced_and_survives_close() {
    let mut manifest = Manifest::builder();
    manifest
        .register(
            RegistrationPhase::Play,
            "test:raw",
            Flow::ToClient,
            "1",
            true,
        )
        .unwrap();
    let local = Arc::new(Local::new(manifest.finish().unwrap(), None));
    let connection = Connection::new(local.clone(), Side::Server, TEST_RECORD_OVERHEAD);
    assert_eq!(connection.connection_type(), None);

    let epoch = connection
        .accept_peer(local.manifest.entries(), mod_api::ConnectionType::Sunrise)
        .unwrap();
    assert_eq!(
        connection.connection_type(),
        Some(mod_api::ConnectionType::Sunrise)
    );
    assert_eq!(
        epoch.peer.connection_type(),
        mod_api::ConnectionType::Sunrise
    );
    connection.finish_configuration().unwrap();
    assert_eq!(
        connection.connection_type(),
        Some(mod_api::ConnectionType::Sunrise)
    );
    assert_eq!(
        connection.epoch().unwrap().peer.connection_type(),
        mod_api::ConnectionType::Sunrise
    );

    // Reconfiguration clears the epoch but keeps the last negotiated peer kind until a new
    // negotiation finishes (NeoForge's ICommonPacketListener.getConnectionType()).
    connection.begin_configuration();
    assert!(connection.epoch().is_none());
    assert_eq!(
        connection.connection_type(),
        Some(mod_api::ConnectionType::Sunrise)
    );

    let other = connection
        .accept_peer(&[], mod_api::ConnectionType::Other)
        .unwrap();
    assert_eq!(
        connection.connection_type(),
        Some(mod_api::ConnectionType::Other)
    );
    assert_eq!(other.peer.connection_type(), mod_api::ConnectionType::Other);

    // Closing ends the epoch but keeps the last negotiated kind for disconnect hooks.
    connection.close();
    assert!(connection.epoch().is_none());
    assert_eq!(
        connection.connection_type(),
        Some(mod_api::ConnectionType::Other)
    );

    // Disconnecting mid-reconfiguration (before a new negotiation finishes) also keeps the
    // previously negotiated peer kind.
    let mid_reconfig = Connection::new(local.clone(), Side::Server, TEST_RECORD_OVERHEAD);
    mid_reconfig
        .accept_peer(local.manifest.entries(), mod_api::ConnectionType::Sunrise)
        .unwrap();
    mid_reconfig.finish_configuration().unwrap();
    mid_reconfig.begin_configuration();
    mid_reconfig.close();
    assert!(mid_reconfig.epoch().is_none());
    assert_eq!(
        mid_reconfig.connection_type(),
        Some(mod_api::ConnectionType::Sunrise)
    );

    // An empty transport has no negotiated peer.
    assert_eq!(Transport::empty().connection_type(), None);
}
