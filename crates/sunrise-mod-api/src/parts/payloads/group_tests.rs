//! `ToClient`'s group sends against a host double that keeps the recipient lists the engine
//! would give and records every one-player send.
use super::*;
use crate::{
    Backend, BackendMut, ChunkRef, DimensionKey, EntityId, EntityReadError, EntityRef, Host,
    IPayloadContext, Incarnation, LevelReadError, LevelRef, PayloadAccepted, PayloadBundle,
    PayloadBytes, PayloadSendError, PayloadToken, PlayerBodyRef, PlayerRecord, PlayerRef, Players,
    ServerHost, ToClient, Wire, WorldEpoch,
};
use core::ops::ControlFlow;
use std::collections::HashMap;

#[derive(Debug, PartialEq, Wire)]
struct Counter {
    counter: u8,
}

fn player(id: u32) -> PlayerRef {
    crate::__private::game::player_ref(
        WorldEpoch::new(1),
        PlayerRecord::new(id.into()).unwrap(),
        id.into(),
    )
}

/// The fixture's player `id` is the record and entity `id` both.
fn record_id(player: PlayerRef) -> u32 {
    u32::try_from(player.record().get()).unwrap()
}

fn overworld() -> LevelRef {
    LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD)
}

fn nether() -> LevelRef {
    LevelRef::new(WorldEpoch::new(1), DimensionKey::NETHER)
}

struct Online(Vec<PlayerRef>);
impl Players for Online {
    fn server_players(&self) -> Vec<PlayerRef> {
        self.0.clone()
    }
}

struct Double {
    table: mod_vocab::__private::game::Payloads,
    everyone: Online,
    levels: HashMap<LevelRef, Vec<PlayerRef>>,
    positions: HashMap<u32, [f64; 3]>,
    watchers: Vec<PlayerRef>,
    /// Entity id to the players it is sent to.
    trackers: HashMap<u32, Vec<PlayerRef>>,
    tracking_unavailable: bool,
    /// Players whose send is refused, as one who left after the list was read.
    refused: Vec<PlayerRef>,
    sent: Vec<(u32, Vec<u8>)>,
    sent_bundles: Vec<(u32, Vec<(String, Vec<u8>)>)>,
}

impl Host for Double {
    fn backend(&self) -> Option<crate::BackendRef<'_>> {
        Some(mod_vocab::__private::parts_installation::backend_ref(self))
    }
}
impl crate::prelude::PayloadTokensHost for Double {
    fn check_payload_token(&self, token: &PayloadToken) -> Result<(), PayloadSendError> {
        self.table.check_token(token)
    }
}
crate::impl_host_areas!(Double, except(payload_tokens));
impl ServerHost for Double {
    fn backend_mut(&mut self) -> Option<crate::BackendMutRef<'_>> {
        Some(mod_vocab::__private::parts_installation::backend_mut_ref(
            self,
        ))
    }
}
impl crate::prelude::ServicesServerHost for Double {
    fn players(&self) -> &dyn Players {
        assert!(
            !self.tracking_unavailable,
            "looked up and_self after a refusal"
        );
        &self.everyone
    }
}
crate::impl_server_host_areas!(Double, except(services, payloads));
impl Backend for Double {}
impl crate::prelude::LevelEntitiesBackend for Double {
    fn level_visit_online_players(
        &self,
        level: LevelRef,
        visit: &mut dyn FnMut(PlayerRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, LevelReadError> {
        Ok(self
            .levels
            .get(&level)
            .ok_or(LevelReadError::Stale)?
            .iter()
            .copied()
            .try_for_each(visit))
    }
}
impl crate::prelude::LevelChunksBackend for Double {
    fn chunk_visit_watchers(
        &self,
        chunk: ChunkRef,
        visit: &mut dyn FnMut(PlayerRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, LevelReadError> {
        if self.tracking_unavailable {
            return Err(LevelReadError::Unavailable);
        }
        if !self.levels.contains_key(&chunk.level()) {
            return Err(LevelReadError::Stale);
        }
        Ok(self.watchers.iter().copied().try_for_each(visit))
    }
}
impl crate::prelude::EntityIdentityBackend for Double {
    fn entity_visit_trackers(
        &self,
        entity: EntityRef,
        visit: &mut dyn FnMut(PlayerRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, EntityReadError> {
        if self.tracking_unavailable {
            return Err(EntityReadError::Unavailable);
        }
        Ok(self
            .trackers
            .get(&entity.id().get())
            .ok_or(EntityReadError::Stale)?
            .iter()
            .copied()
            .try_for_each(visit))
    }
}
impl crate::prelude::EntityPositionBackend for Double {
    fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        self.positions.get(&entity.id().get()).copied()
    }
}
impl crate::prelude::EntitiesBackend for Double {
    fn player_body(&self, player: PlayerRef) -> Option<PlayerBodyRef> {
        if !self.everyone.0.contains(&player) {
            return None;
        }
        let id = EntityId::new(record_id(player))?;
        Some(mod_vocab::__private::game::player_body_ref(
            player,
            id,
            Incarnation::ENTITY,
        ))
    }
}
crate::impl_backend_areas!(
    Double,
    except(
        entities,
        level_entities,
        level_chunks,
        entity_identity,
        entity_position
    )
);
impl BackendMut for Double {}
impl crate::prelude::PayloadsBackendMut for Double {
    fn player_send_payload(
        &mut self,
        player: PlayerRef,
        _: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        if self.refused.contains(&player) {
            return Err(PayloadSendError::StaleEpoch);
        }
        self.sent.push((record_id(player), bytes.0));
        Ok(PayloadAccepted::Queued)
    }
    fn player_send_bundled_payloads(
        &mut self,
        player: PlayerRef,
        bundle: &PayloadBundle,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        let entries = self.validate_bundle(bundle)?;
        if self.refused.contains(&player) {
            return Err(PayloadSendError::StaleEpoch);
        }
        self.sent_bundles.push((record_id(player), entries));
        Ok(PayloadAccepted::Queued)
    }
}
impl Double {
    fn validate_bundle(
        &self,
        bundle: &PayloadBundle,
    ) -> Result<Vec<(String, Vec<u8>)>, PayloadSendError> {
        Ok(self
            .table
            .validate_bundle(bundle)?
            .into_iter()
            .map(|(id, bytes)| (id.0.clone(), bytes.to_vec()))
            .collect())
    }
    fn deliver_bundle_entries(
        &mut self,
        players: &[PlayerRef],
        entries: &[(String, Vec<u8>)],
    ) -> u32 {
        let mut accepted = 0u32;
        for &player in players {
            if !self.refused.contains(&player) {
                self.sent_bundles
                    .push((record_id(player), entries.to_vec()));
                accepted += 1;
            }
        }
        accepted
    }
}
crate::impl_backend_mut_areas!(Double, except(payloads));
impl crate::prelude::PayloadsServerHost for Double {
    fn players_send_payload(
        &mut self,
        players: &[PlayerRef],
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> u32 {
        assert!(!self.tracking_unavailable, "tried delivery after a refusal");
        players
            .iter()
            .filter(|player| {
                crate::prelude::PayloadsBackendMut::player_send_payload(
                    self,
                    **player,
                    id,
                    bytes.clone(),
                )
                .is_ok()
            })
            .count() as u32
    }
    fn send_bundled_payloads(
        &mut self,
        players: &[PlayerRef],
        bundle: &PayloadBundle,
    ) -> Result<u32, PayloadSendError> {
        assert!(!self.tracking_unavailable, "tried delivery after a refusal");
        let entries = self.validate_bundle(bundle)?;
        Ok(self.deliver_bundle_entries(players, &entries))
    }
}

fn setup() -> (Double, ToClient<Counter>, ToClient<Counter>) {
    let mut registrar = PartRegistrar::new("test");
    let (down, up_only) = {
        let r = &mut registrar as &mut dyn Registrar;
        let mut payloads = r.payload_handlers();
        let mut view = payloads.registrar("1");
        let down = view.play_to_client_typed(
            PayloadId("test:down".into()),
            |_: Counter, _: &mut dyn IPayloadContext| Ok(()),
        );
        let stale = view.play_to_client_typed(
            PayloadId("test:stale".into()),
            |_: Counter, _: &mut dyn IPayloadContext| Ok(()),
        );
        (down, stale)
    };
    let table: mod_vocab::__private::game::Payloads = registrar
        .parts
        .payloads
        .as_ref()
        .unwrap()
        .as_ref()
        .clone()
        .into();
    // A token of another load: the same claim, which this table never handed out.
    let mut claim = up_only.token().clone();
    claim.load += 1;
    let mut bytes = crate::wire::Writer::new();
    crate::wire::Wire::put(&claim, &mut bytes);
    let forged = crate::wire::Reader::decode(&bytes.into_bytes()).unwrap();
    let (a, b, c, d) = (player(1), player(2), player(3), player(4));
    let double = Double {
        table,
        everyone: Online(vec![a, b, c, d]),
        levels: HashMap::from([(overworld(), vec![a, b, c]), (nether(), vec![d])]),
        positions: HashMap::from([
            (1, [0.0, 64.0, 0.0]),
            (2, [3.0, 64.0, 4.0]),
            (3, [10.0, 64.0, 0.0]),
            (4, [1.0, 64.0, 0.0]),
        ]),
        watchers: vec![b, d],
        trackers: HashMap::from([(2, vec![a, c]), (4, Vec::new()), (9, vec![a, b, c])]),
        tracking_unavailable: false,
        refused: Vec::new(),
        sent: Vec::new(),
        sent_bundles: Vec::new(),
    };
    (double, down, forged)
}

fn recipients(host: &Double) -> Vec<u32> {
    host.sent.iter().map(|(id, _)| *id).collect()
}

#[test]
fn every_group_reaches_its_list_with_the_same_body() {
    let (mut host, down, _) = setup();
    let value = Counter { counter: 7 };
    assert_eq!(down.send_to_all(&mut host, &value), Ok(4));
    assert_eq!(recipients(&host), [1, 2, 3, 4]);
    assert!(host.sent.iter().all(|(_, body)| *body == [7]));
    host.sent.clear();
    assert_eq!(down.send_in_level(&mut host, overworld(), &value), Ok(3));
    assert_eq!(recipients(&host), [1, 2, 3]);
    host.sent.clear();
    // The watchers list is used as given, wherever the players stand.
    let chunk = ChunkRef::new(overworld(), [0, 0]);
    assert_eq!(down.send_tracking_chunk(&mut host, chunk, &value), Ok(2));
    assert_eq!(recipients(&host), [2, 4]);
}

#[test]
fn a_stale_level_has_no_recipients() {
    let (mut host, down, _) = setup();
    let stale = LevelRef::new(WorldEpoch::new(2), DimensionKey::OVERWORLD);
    let value = Counter { counter: 1 };
    assert_eq!(down.send_in_level(&mut host, stale, &value), Ok(0));
    assert_eq!(
        down.send_tracking_chunk(&mut host, ChunkRef::new(stale, [0, 0]), &value),
        Ok(0)
    );
    assert_eq!(
        down.send_near(&mut host, stale, [0.0, 64.0, 0.0], 100.0, None, &value),
        Ok(0)
    );
    assert!(host.sent.is_empty());
}

#[test]
fn near_is_strictly_inside_the_radius_in_that_level_and_skips_the_excluded() {
    let (mut host, down, _) = setup();
    let value = Counter { counter: 1 };
    let at = [0.0, 64.0, 0.0];
    // Distances: player 1 is 0, player 2 is 5 (3-4-5), player 3 is 10; player 4 is close
    // but in the nether.
    assert_eq!(
        down.send_near(&mut host, overworld(), at, 5.5, None, &value),
        Ok(2)
    );
    assert_eq!(recipients(&host), [1, 2]);
    host.sent.clear();
    // Exactly on the radius is outside.
    assert_eq!(
        down.send_near(&mut host, overworld(), at, 5.0, None, &value),
        Ok(1)
    );
    assert_eq!(recipients(&host), [1]);
    host.sent.clear();
    assert_eq!(
        down.send_near(&mut host, overworld(), at, 5.5, Some(player(1)), &value),
        Ok(1)
    );
    assert_eq!(recipients(&host), [2]);
}

#[test]
fn a_refused_recipient_is_skipped_and_not_counted() {
    let (mut host, down, _) = setup();
    let value = Counter { counter: 1 };
    host.refused = vec![player(2), player(9)];
    host.everyone.0.push(player(9));
    assert_eq!(down.send_to_all(&mut host, &value), Ok(3));
    assert_eq!(recipients(&host), [1, 3, 4]);
}

#[test]
fn a_stale_token_is_refused_before_anything_is_sent() {
    let (mut host, _, stale) = setup();
    let value = Counter { counter: 1 };
    let chunk = ChunkRef::new(overworld(), [0, 0]);
    let at = [0.0; 3];
    let id = PayloadId("test:stale".into());
    let refused = Err(PayloadSendError::StaleToken(id));
    assert_eq!(stale.send_to_all(&mut host, &value), refused);
    assert_eq!(stale.send_in_level(&mut host, overworld(), &value), refused);
    assert_eq!(
        stale.send_near(&mut host, overworld(), at, 9.0, None, &value),
        refused
    );
    assert_eq!(stale.send_tracking_chunk(&mut host, chunk, &value), refused);
    let entity = EntityRef::new(
        WorldEpoch::new(1),
        EntityId::new(9).unwrap(),
        Incarnation::ENTITY,
    );
    assert_eq!(
        stale.send_tracking_entity(&mut host, entity, true, &value),
        refused
    );
    assert!(host.sent.is_empty());
}

#[test]
fn tracking_an_entity_reaches_its_trackers_and_itself_once_when_asked() {
    let (mut host, down, _) = setup();
    let value = Counter { counter: 1 };
    let entity = |id: u32| {
        EntityRef::new(
            WorldEpoch::new(1),
            EntityId::new(id).unwrap(),
            Incarnation::ENTITY,
        )
    };
    // A zombie (entity 9) seen by players 1, 2 and 3.
    assert_eq!(
        down.send_tracking_entity(&mut host, entity(9), false, &value),
        Ok(3)
    );
    assert_eq!(recipients(&host), [1, 2, 3]);
    host.sent.clear();
    // Not a player: and_self adds no one.
    assert_eq!(
        down.send_tracking_entity(&mut host, entity(9), true, &value),
        Ok(3)
    );
    host.sent.clear();
    // Player 2 is tracked by 1 and 3 and is itself added, once, last.
    assert_eq!(
        down.send_tracking_entity(&mut host, entity(2), true, &value),
        Ok(3)
    );
    assert_eq!(recipients(&host), [1, 3, 2]);
    host.sent.clear();
    // Player 4 has an empty tracker set but is still included if requested.
    assert_eq!(
        down.send_tracking_entity(&mut host, entity(4), true, &value),
        Ok(1)
    );
    assert_eq!(recipients(&host), [4]);
    host.sent.clear();
    // A stale entity has no recipients, even if the caller requests and_self.
    assert_eq!(
        down.send_tracking_entity(&mut host, entity(77), true, &value),
        Ok(0)
    );
    assert!(host.sent.is_empty());
}

#[test]
fn unavailable_tracking_refuses_before_any_further_lookup_or_delivery() {
    let (mut host, down, _) = setup();
    host.tracking_unavailable = true;
    let value = Counter { counter: 1 };
    let chunk = ChunkRef::new(overworld(), [0, 0]);
    let entity = EntityRef::new(
        WorldEpoch::new(1),
        EntityId::new(2).unwrap(),
        Incarnation::ENTITY,
    );
    assert_eq!(
        down.send_tracking_chunk(&mut host, chunk, &value),
        Err(PayloadSendError::Unavailable)
    );
    assert_eq!(
        down.send_tracking_entity(&mut host, entity, true, &value),
        Err(PayloadSendError::Unavailable)
    );
    assert!(host.sent.is_empty());
}

#[test]
fn an_empty_tracking_view_is_a_successful_send_to_zero_players() {
    let (mut host, down, _) = setup();
    host.watchers.clear();
    let value = Counter { counter: 1 };
    let chunk = ChunkRef::new(overworld(), [0, 0]);
    let entity = EntityRef::new(
        WorldEpoch::new(1),
        EntityId::new(4).unwrap(),
        Incarnation::ENTITY,
    );
    assert_eq!(down.send_tracking_chunk(&mut host, chunk, &value), Ok(0));
    assert_eq!(
        down.send_tracking_entity(&mut host, entity, false, &value),
        Ok(0)
    );
    assert!(host.sent.is_empty());
}

fn bundle_recipients(host: &Double) -> Vec<u32> {
    host.sent_bundles.iter().map(|(id, _)| *id).collect()
}

#[test]
fn payload_bundle_reaches_every_target_and_reuses_staged_entries() {
    let (mut host, down, _) = setup();
    let mut bundle = PayloadBundle::new();
    bundle
        .push(&down, &Counter { counter: 7 })
        .unwrap()
        .push_raw(&PayloadId("test:raw".into()), PayloadBytes(vec![9, 10]))
        .push(&down, &Counter { counter: 8 })
        .unwrap();
    assert_eq!(bundle.len(), 3);
    assert!(!bundle.is_empty());
    let expected = vec![
        ("test:down".to_owned(), vec![7]),
        ("test:raw".to_owned(), vec![9, 10]),
        ("test:down".to_owned(), vec![8]),
    ];

    assert_eq!(
        bundle.send(&mut host, player(2)),
        Ok(PayloadAccepted::Queued)
    );
    assert_eq!(bundle_recipients(&host), [2]);
    assert_eq!(host.sent_bundles[0].1, expected);
    host.sent_bundles.clear();

    // Arbitrary player slice via PayloadsServerHost::send_bundled_payloads.
    assert_eq!(
        crate::prelude::PayloadsServerHost::send_bundled_payloads(
            &mut host,
            &[player(1), player(3), player(1)],
            &bundle,
        ),
        Ok(3)
    );
    assert_eq!(bundle_recipients(&host), [1, 3, 1]);
    assert!(
        host.sent_bundles
            .iter()
            .all(|(_, entries)| *entries == expected)
    );
    host.sent_bundles.clear();
    assert_eq!(
        crate::prelude::PayloadsServerHost::send_bundled_payloads(&mut host, &[], &bundle),
        Ok(0)
    );
    assert!(host.sent_bundles.is_empty());

    assert_eq!(bundle.send_to_all(&mut host), Ok(4));
    assert_eq!(bundle_recipients(&host), [1, 2, 3, 4]);
    assert!(
        host.sent_bundles
            .iter()
            .all(|(_, entries)| *entries == expected)
    );
    host.sent_bundles.clear();

    assert_eq!(bundle.send_in_level(&mut host, overworld()), Ok(3));
    assert_eq!(bundle_recipients(&host), [1, 2, 3]);
    host.sent_bundles.clear();

    assert_eq!(
        bundle.send_near(
            &mut host,
            overworld(),
            [0.0, 64.0, 0.0],
            5.5,
            Some(player(1)),
        ),
        Ok(1)
    );
    assert_eq!(bundle_recipients(&host), [2]);
    host.sent_bundles.clear();

    let chunk = ChunkRef::new(overworld(), [0, 0]);
    assert_eq!(bundle.send_tracking_chunk(&mut host, chunk), Ok(2));
    assert_eq!(bundle_recipients(&host), [2, 4]);
    host.sent_bundles.clear();

    let entity = |id: u32| {
        EntityRef::new(
            WorldEpoch::new(1),
            EntityId::new(id).unwrap(),
            Incarnation::ENTITY,
        )
    };
    assert_eq!(
        bundle.send_tracking_entity(&mut host, entity(9), false),
        Ok(3)
    );
    assert_eq!(bundle_recipients(&host), [1, 2, 3]);
    host.sent_bundles.clear();

    assert_eq!(
        bundle.send_tracking_entity(&mut host, entity(2), true),
        Ok(3)
    );
    assert_eq!(bundle_recipients(&host), [1, 3, 2]);
    assert!(
        host.sent_bundles
            .iter()
            .all(|(_, entries)| *entries == expected)
    );
}

#[test]
fn payload_bundle_allows_empty_and_refuses_over_limit_or_stale_token_before_lookup() {
    let (mut host, down, stale) = setup();
    let empty = PayloadBundle::new();
    assert_eq!(empty.len(), 0);
    assert!(empty.is_empty());
    assert_eq!(
        empty.send(&mut host, player(1)),
        Ok(PayloadAccepted::Queued)
    );
    assert_eq!(host.sent_bundles, vec![(1, Vec::new())]);
    host.sent_bundles.clear();
    assert_eq!(empty.send_to_all(&mut host), Ok(4));
    assert_eq!(bundle_recipients(&host), [1, 2, 3, 4]);
    assert!(
        host.sent_bundles
            .iter()
            .all(|(_, entries)| entries.is_empty())
    );
    host.sent_bundles.clear();

    let chunk = ChunkRef::new(overworld(), [0, 0]);
    let entity = EntityRef::new(
        WorldEpoch::new(1),
        EntityId::new(9).unwrap(),
        Incarnation::ENTITY,
    );

    // Pin 4097 and 4096 independently of PAYLOAD_BUNDLE_LIMIT.
    let mut oversized = PayloadBundle::new();
    let raw = PayloadId("test:raw".into());
    for _ in 0..4097 {
        oversized.push_raw(&raw, PayloadBytes(vec![1]));
    }
    let too_large = PayloadSendError::BundleTooLarge {
        count: 4097,
        limit: 4096,
    };
    assert_eq!(oversized.send(&mut host, player(1)).unwrap_err(), too_large);
    assert_eq!(
        crate::prelude::PayloadsServerHost::send_bundled_payloads(
            &mut host,
            &[player(1)],
            &oversized,
        )
        .unwrap_err(),
        too_large
    );
    assert_eq!(
        crate::prelude::PayloadsServerHost::send_bundled_payloads(&mut host, &[], &oversized,)
            .unwrap_err(),
        too_large
    );
    assert_eq!(oversized.send_to_all(&mut host).unwrap_err(), too_large);
    assert_eq!(
        oversized.send_in_level(&mut host, overworld()).unwrap_err(),
        too_large
    );
    assert_eq!(
        oversized
            .send_near(&mut host, overworld(), [0.0; 3], 9.0, None)
            .unwrap_err(),
        too_large
    );
    assert_eq!(
        oversized.send_tracking_chunk(&mut host, chunk).unwrap_err(),
        too_large
    );
    assert_eq!(
        oversized
            .send_tracking_entity(&mut host, entity, true)
            .unwrap_err(),
        too_large
    );
    assert!(host.sent_bundles.is_empty());

    let mut with_stale = PayloadBundle::new();
    with_stale.push(&down, &Counter { counter: 1 }).unwrap();
    with_stale.push(&stale, &Counter { counter: 2 }).unwrap();
    let stale_err = PayloadSendError::StaleToken(PayloadId("test:stale".into()));
    assert_eq!(
        with_stale.send(&mut host, player(1)).unwrap_err(),
        stale_err
    );
    assert_eq!(
        crate::prelude::PayloadsServerHost::send_bundled_payloads(
            &mut host,
            &[player(1)],
            &with_stale,
        )
        .unwrap_err(),
        stale_err
    );
    assert_eq!(with_stale.send_to_all(&mut host).unwrap_err(), stale_err);
    assert_eq!(
        with_stale
            .send_in_level(&mut host, overworld())
            .unwrap_err(),
        stale_err
    );
    assert_eq!(
        with_stale
            .send_near(&mut host, overworld(), [0.0; 3], 9.0, None)
            .unwrap_err(),
        stale_err
    );
    assert_eq!(
        with_stale
            .send_tracking_chunk(&mut host, chunk)
            .unwrap_err(),
        stale_err
    );
    assert_eq!(
        with_stale
            .send_tracking_entity(&mut host, entity, true)
            .unwrap_err(),
        stale_err
    );
    assert!(host.sent_bundles.is_empty());
}

#[test]
fn payload_bundle_skips_refused_players_and_reports_unavailable_tracking() {
    let (mut host, down, _) = setup();
    let mut bundle = PayloadBundle::new();
    bundle.push(&down, &Counter { counter: 3 }).unwrap();

    host.refused = vec![player(2), player(9)];
    host.everyone.0.push(player(9));
    assert_eq!(
        bundle.send(&mut host, player(2)),
        Err(PayloadSendError::StaleEpoch)
    );
    assert_eq!(bundle.send_to_all(&mut host), Ok(3));
    assert_eq!(bundle_recipients(&host), [1, 3, 4]);
    host.sent_bundles.clear();

    let stale_level = LevelRef::new(WorldEpoch::new(2), DimensionKey::OVERWORLD);
    assert_eq!(bundle.send_in_level(&mut host, stale_level), Ok(0));
    assert_eq!(
        bundle.send_near(&mut host, stale_level, [0.0; 3], 10.0, None),
        Ok(0)
    );
    assert_eq!(
        bundle.send_tracking_entity(
            &mut host,
            EntityRef::new(
                WorldEpoch::new(1),
                EntityId::new(77).unwrap(),
                Incarnation::ENTITY
            ),
            true
        ),
        Ok(0)
    );
    assert!(host.sent_bundles.is_empty());

    host.tracking_unavailable = true;
    assert_eq!(
        bundle.send_tracking_chunk(&mut host, ChunkRef::new(overworld(), [0, 0])),
        Err(PayloadSendError::Unavailable)
    );
    assert_eq!(
        bundle.send_tracking_entity(
            &mut host,
            EntityRef::new(
                WorldEpoch::new(1),
                EntityId::new(2).unwrap(),
                Incarnation::ENTITY
            ),
            true
        ),
        Err(PayloadSendError::Unavailable)
    );
    assert!(host.sent_bundles.is_empty());
}
