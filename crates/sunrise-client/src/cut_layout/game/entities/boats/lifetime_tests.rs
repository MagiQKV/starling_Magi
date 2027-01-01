use std::sync::Arc;
use std::sync::Mutex;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::SideGame;
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_mod_runtime::attachments::{
    AttachmentType, Attachments, HasAttachmentLifetime, Holder, index::AttachmentIndex,
};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

static VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "test",
    name: "boat_lifetime",
    default: || 0,
    codec: None,
    copy_on_death: false,
    sync_codec: None,
};

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

#[test]
#[ignore = "daily"]
fn a_bound_boat_keeps_its_registration_through_ticks_until_discard() {
    bound_boat_server_case(|game, step| {
        game.with_turn(|game, lp| {
            let boat_key = entity_key(lp, 71).unwrap();
            game.tick_boat_body(lp, boat_key).unwrap();
            let boat = lp.common.lv.bodies.boats.get(boat_key).unwrap();
            assert_eq!(boat.age, step);
            assert_eq!(boat.hurt_time, 6 - step);
            assert!(lp.common.lv.store.base(boat_key).unwrap().position().y < 70.0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_bound_ridden_boat_commits_the_server_leash_tick() {
    bound_boat_server_case(|game, step| {
        game.with_turn(|game, lp| {
            assert!(game.start_riding_target(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Player,
                sunrise_gameplay_common::game::commands_common::Target::Boat(71),
                true
            ));
            let boat_key = entity_key(lp, 71).unwrap();
            game.tick_boat_body(lp, boat_key).unwrap();
            let boat = lp.common.lv.bodies.boats.get(boat_key).unwrap();
            assert_eq!(boat.age, step);
            assert_eq!(boat.hurt_time, 6);
            assert_eq!(
                lp.common.lv.store.base(boat_key).unwrap().position().y,
                70.0
            );
        });
    });
}

fn bound_boat_server_case(tick: impl Fn(&mut sunrise_gameplay::game::ServerGame<'_>, i32)) {
    sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let mut values = Attachments::default();
        let key = ("test".into(), "boat_lifetime".into());
        let (holder, original, before) = game.with_turn(|game, lp| {
            lp.lv.chunk_ticking.tickets.update(None);
            let mut boat = Boat::new("oak".into(), Vec3::new(0.5, 70.0, 0.5), 0.0);
            boat.hurt_time = 6;
            let base = EntityBase::new(
                mod_api::EntityId::new(71).unwrap(),
                boat.kind(),
                [0, 0, 0, 71],
                Vec3::new(0.5, 70.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            let boat_key = game.admit_new_boat(lp, base, ColdBase::new(), boat);
            let holder = {
                let at = game.at(lp);
                let host: &dyn mod_api::ServerHost = &at;
                host.entity(71).unwrap()
            };
            VALUE.set(&mut values, Holder::Entity(71), 10).unwrap();
            let original = {
                let boat = lp.common.lv.bodies.boats.get_mut(boat_key).unwrap();
                boat.attachment_lifetime().bind(&mut values, &index, holder);
                boat.attachment_lifetime().registration().unwrap()
            };
            let before = index.lock().unwrap().snapshot(&key);
            assert_eq!(before.len(), 1);
            (holder, original, before)
        });
        for step in 1..=3 {
            tick(game, step);
            game.with_turn(|_, lp| {
                let boat_key = entity_key(lp, 71).unwrap();
                let current = lp
                    .common
                    .lv
                    .bodies
                    .boats
                    .get_mut(boat_key)
                    .unwrap()
                    .attachment_lifetime()
                    .registration()
                    .unwrap();
                assert!(original.same_registration(&current));
                assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
                assert_eq!(VALUE.get(&mut values, Holder::Entity(71)), Ok(10));
            });
        }
        game.with_turn(|game, lp| {
            VALUE.set(&mut values, Holder::Entity(71), 20).unwrap();
            let after = index.lock().unwrap().snapshot(&key);
            assert_eq!(after.len(), 1);
            assert_eq!(after[0].holder, holder);
            assert_eq!(after[0].entry.read(&VALUE), Ok(&20));
            lp.common.lv.persist.push_removal(
                sunrise_gameplay_common::game::commands_common::Target::Boat(71),
                None,
            );
            let boat_key = entity_key(lp, 71).unwrap();
            let clone = lp.common.lv.bodies.boats.get(boat_key).unwrap().clone();
            assert!(!game.store_boat_back(&mut lp.common, boat_key, 71, clone));
            assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
            game.native_removals_flush(lp);
            assert_eq!(lp.common.lv.bodies.boats.iter().len(), 0);
            assert!(index.lock().unwrap().snapshot(&key).is_empty());
            VALUE.set(&mut values, Holder::Entity(71), 30).unwrap();
            assert!(index.lock().unwrap().snapshot(&key).is_empty());
            assert_eq!(before[0].entry.read(&VALUE), Ok(&10));
            assert_eq!(after[0].entry.read(&VALUE), Ok(&20));
        });
    });
}
