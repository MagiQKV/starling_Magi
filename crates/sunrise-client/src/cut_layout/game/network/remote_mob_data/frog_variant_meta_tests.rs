//! `Frog.DATA_VARIANT_ID` (entry 18) carries the synchronized `frog_variant`
//! registry's network id: what the host sends is what the client stores.
use mod_api::EntityId;
use sunrise_client_gameplay::game::client_side::replicas::ReplicaReceiveTarget;
use sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game;
use sunrise_client_gameplay::game::remote_mob_data_test_support::fixture_mob;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_resident_game;
use sunrise_protocol::entity_data::{Value, serializer};
use sunrise_sim::lan::data::RegistryRef;
use sunrise_sim::lan::track::pack_entity_dirty;
use sunrise_sim::mobs::{Mob, MobSyncedWork, mob_synced_ref};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::entity_store::FamilyBody;
use sunrise_sim::store::synced::receive::{ReceiveCallbacks, WireSyncedEntry, apply_entity_data};

struct Assigned;

impl ReceiveCallbacks<ReplicaReceiveTarget<'_>> for Assigned {
    fn on_assign(&mut self, _: &mut ReplicaReceiveTarget<'_>, _: u8) {}
    fn on_batch_end(&mut self, _: &mut ReplicaReceiveTarget<'_>) {}
}

#[test]
#[ignore = "daily"]
fn a_pack_frog_variant_reaches_the_client_by_network_id() {
    let sent = [(18, serializer::FROG_VARIANT, Value::Id(1))];
    with_client_game(|game| {
        let client = fixture_mob("minecraft:frog");
        let mut base = EntityBase::new(
            EntityId::new(1).unwrap(),
            client.kind.type_key,
            [0; 4],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        let (mut cold, mut body) = (ColdBase::new(), FamilyBody::for_kind(base.kind));
        MobSyncedWork::for_mob(&client, None).install(&client, &mut base, &mut cold, &mut body);
        let bounds = client.bounds_at(base.position());
        let mut edit = game.client.replica_store.edit();
        let key = edit
            .spawn_with_body(base, cold, bounds, body, true)
            .expect("a fresh store has no clash");
        edit.commit();
        let entries = sent
            .iter()
            .map(|(index, serializer, value)| WireSyncedEntry {
                index: *index,
                serializer: *serializer,
                value: value.clone(),
            });
        let mut target =
            ReplicaReceiveTarget::new(&mut game.client.replica_store, key, client.kind.type_key);
        assert!(apply_entity_data(&mut target, entries, &mut Assigned).is_ok());
        let synced = mob_synced_ref(&game.client.replica_store, key).expect("the replica's slots");
        assert_eq!(
            synced.species().and_then(|s| s.frog_variant()),
            Some(RegistryRef::new(1))
        );
    });

    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let kind = game.res.mob_types().get("minecraft:frog").unwrap().clone();
            let mob = Mob::new(kind, 0.0);
            let base = EntityBase::new(
                EntityId::new(101).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, 101],
                Vec3::new(1.5, 70.0, 1.5),
                DEFAULT_MAX_AIR,
            );
            let key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
            // The default variant is not sent: the client keeps its own default.
            let mut out = Vec::new();
            pack_entity_dirty(&lp.common.lv.store, key, &mut out);
            assert!(out.iter().all(|entry| entry.index != 18));
        });
    });
}
