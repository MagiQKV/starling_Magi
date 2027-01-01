use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Vec3;
use sunrise_mod_runtime::attachments::{
    AttachmentType, Attachments, HasAttachmentLifetime, Holder, index::AttachmentIndex,
};
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

static VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "test",
    name: "golem_lifetime",
    default: || 0,
    codec: None,
    copy_on_death: false,
    sync_codec: None,
};

#[test]
#[ignore = "daily"]
fn statue_conversion_keeps_the_owner_until_physical_discard() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
            let kind = game
                .res
                .mob_types()
                .get("minecraft:copper_golem")
                .unwrap()
                .clone();
            let mob = Mob::new(kind, 0.0);
            let base = EntityBase::new(
                mod_api::EntityId::new(71).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, 71],
                Vec3::new(0.5, 70.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            let mob_key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
            let index = Arc::new(Mutex::new(AttachmentIndex::default()));
            let holder = mod_api::EntityRef::new(
                game.native_lifecycle.epoch().unwrap(),
                mod_api::EntityId::new(71).unwrap(),
                mod_api::Incarnation::ENTITY,
            );
            let mut values = Attachments::default();
            VALUE.set(&mut values, Holder::Entity(71), 10).unwrap();
            let original = {
                let mob = lp.common.lv.bodies.mobs.get_mut(mob_key).unwrap();
                mob.attachment_lifetime().bind(&mut values, &index, holder);
                mob.attachment_lifetime().registration().unwrap()
            };
            let key = ("test".into(), "golem_lifetime".into());
            let before = index.lock().unwrap().snapshot(&key);
            assert_eq!(before.len(), 1);
            game.golem_become_statue(lp, 71);
            assert!(lp.common.lv.store.base(mob_key).unwrap().is_removed());
            let current = lp
                .common
                .lv
                .bodies
                .mobs
                .get_mut(mob_key)
                .unwrap()
                .attachment_lifetime()
                .registration()
                .unwrap();
            assert!(original.same_registration(&current));
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
            VALUE.set(&mut values, Holder::Entity(71), 20).unwrap();
            let after = index.lock().unwrap().snapshot(&key);
            assert_eq!(after.len(), 1);
            assert_eq!(after[0].entry.read(&VALUE), Ok(&20));
            assert!(lp.common.lv.bodies.mobs.remove(mob_key).is_some());
            assert!(index.lock().unwrap().snapshot(&key).is_empty());
            assert_eq!(before[0].entry.read(&VALUE), Ok(&10));
            assert_eq!(after[0].entry.read(&VALUE), Ok(&20));
        });
    });
}
