//! Dense 2,000-mob EntityStore walk benchmark and slot-integrity witness.
use std::time::Instant;

use mod_api::__private::entity_types as vt;
use mod_api::EntityId;
use sunrise_core::LevelKey;
use sunrise_core::geometry::{Aabb, Vec3};

use crate::store::base::{DEFAULT_MAX_AIR, EntityBase};
use crate::store::classes_generated::{EntityC, LivingEntityC};
use crate::store::cold::ColdBase;
use crate::store::entity_store::EntityStore;
use crate::store::level_lifetime::{LevelLives, LevelRegistryPin as _};
use crate::store::occupant::ServerOccupant;
use crate::store::owner::ServerDirectory;
use crate::store::synced::types::Changed;

#[test]
fn store_walk_bench() {
    const MOB_COUNT: usize = 2_000;

    let mut lives = LevelLives::default();
    let lifetime = lives.open(LevelKey::OVERWORLD);
    let mut dir = ServerDirectory::default();
    let mut store = EntityStore::<ServerOccupant>::new(lifetime);
    let mut keys = Vec::with_capacity(MOB_COUNT);

    {
        let pin = lives.pin(store.lifetime()).expect("open instance");
        let mut edit = store.edit_server_direct(&mut dir, pin);
        for i in 0..MOB_COUNT {
            let raw = (i + 1) as u32;
            let id = EntityId::new(raw).expect("nonzero entity id");
            let pos = Vec3::new((i % 64) as f64, 64.0, (i / 64) as f64);
            let base = EntityBase::new(id, vt::ZOMBIE, [0, 0, 0, raw as i32], pos, DEFAULT_MAX_AIR);
            let bounds = Aabb::new(pos, pos.add_vector(Vec3::new(0.6, 1.95, 0.6)));
            let key = edit
                .spawn(base, ColdBase::new(), bounds, true)
                .expect("spawn mob");
            keys.push(key);
        }
    }
    assert_eq!(store.len(), MOB_COUNT);

    let start = Instant::now();
    let mut walk = store.begin_tick_walk();
    let mut walked = Vec::with_capacity(MOB_COUNT);
    while let Some(occupant) = store.next_tick_occupant(&mut walk) {
        walked.push(occupant);
    }
    store.end_tick_walk(walk);

    {
        let pin = lives.pin(store.lifetime()).expect("open instance");
        let mut edit = store.edit_server_direct(&mut dir, pin);
        for (i, &occupant) in walked.iter().enumerate() {
            let mut synced = edit.synced(occupant).expect("live mob");
            let mut living = synced.view::<LivingEntityC>().expect("living class");
            let health = living.get(LivingEntityC::DATA_HEALTH_ID);
            let flags = living.get(EntityC::DATA_SHARED_FLAGS_ID);
            let next_health = health + 1.0 + (i % 7) as f32;
            let next_flags = flags | 0x01;
            assert_eq!(
                living.set(LivingEntityC::DATA_HEALTH_ID, next_health),
                Changed::Changed
            );
            assert_eq!(
                living.set(EntityC::DATA_SHARED_FLAGS_ID, next_flags),
                Changed::Changed
            );
        }
    }
    let elapsed = start.elapsed();

    assert_eq!(walked.len(), MOB_COUNT);
    assert_eq!(store.len(), MOB_COUNT);
    assert!(
        elapsed.as_secs() < 5,
        "store_walk_bench exceeded budget: {elapsed:?}"
    );
    for (i, &key) in keys.iter().enumerate() {
        let expected_health = 2.0 + (i % 7) as f32;
        assert_eq!(
            store.body(key).expect("mob body").health(),
            Some(expected_health)
        );
        assert_eq!(
            store.base(key).expect("mob base").synced().shared_flags,
            0x01
        );
    }
}
