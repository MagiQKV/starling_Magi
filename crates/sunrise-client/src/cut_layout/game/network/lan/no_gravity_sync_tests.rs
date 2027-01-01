//! `Entity.setNoGravity` writes `DATA_NO_GRAVITY` (5), so every tracked entity's flag reaches
//! its clients through `ClientboundSetEntityDataPacket`, and a client's own tick reads
//! `isNoGravity`. A host sent it only for falling blocks (#5028): a dropped item or a mob with
//! the flag fell on its clients until the next position sync.
use mod_api::EntityId;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_resident_game;
use sunrise_gameplay::game::server_side::ServerAt;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_protocol::entity_data::{Value, serializer};
use sunrise_sim::lan::entity::TrackSource as _;
use sunrise_sim::lan::track::{TrackKey, TrackTag};
use sunrise_sim::mobs::{Mob, MobSyncedWork, mob_synced_ref};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;

/// The host's tracked no-gravity entry for `id`: its dirty value and whether pairing holds true.
fn no_gravity_entry(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> (Option<Value>, bool) {
    let row = TrackKey::Entity(TrackTag { id });
    let (batch, pairing) = game
        .with_lan_live(lp, |live, keys| {
            assert!(keys.contains(&row), "the entity is tracked");
            let mut pairing = Vec::new();
            live.non_default(row, &mut pairing);
            (
                live.drain_dirty(
                    row,
                    sunrise_sim::lan::entity::RowDirt {
                        data: true,
                        attributes: true,
                    },
                ),
                pairing,
            )
        })
        .expect("a hub at rest");
    let sent = batch
        .data
        .iter()
        .find(|entry| entry.index == 5)
        .map(|entry| entry.value.clone());
    let paired = pairing.iter().any(|entry| {
        entry.index == 5
            && entry.serializer == serializer::BOOLEAN
            && entry.value == Value::Bool(true)
    });
    (sent, paired)
}

#[test]
#[ignore = "daily"]
fn an_items_and_a_mobs_no_gravity_reaches_the_tracker() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let _rx = sunrise_gameplay::game::server_side::lan::world_spawn_sync_tests::host_for(
                game, lp,
            );
            // A pig and a dropped item with the flag, as a summon's `NoGravity:1b` loads them.
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mob = Mob::new(kind, 0.0);
            let mut synced = MobSyncedWork::for_mob(&mob, None);
            synced.set_no_gravity(true);
            let base = EntityBase::new(
                EntityId::new(101).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, 101],
                Vec3::new(1.5, 70.0, 1.5),
                DEFAULT_MAX_AIR,
            );
            let pig_key = game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
            game.server.next_entity = 101;
            let stack = ItemStack::new("minecraft:diamond", 1);
            game.spawn_item(lp, stack, [2.5, 70.0, 1.5], [0.0; 3], 0);
            let (pig, item) = (101, game.server.next_entity);
            for id in [pig, item] {
                let entity = game.entity(lp, id).unwrap();
                assert!(entity.set_no_gravity(&mut ServerAt { g: game, lp }, true));
            }
            let item_key = lp.common.lv.bodies.items.iter().next().unwrap().0;
            assert!(
                mob_synced_ref(&lp.common.lv.store, pig_key)
                    .unwrap()
                    .no_gravity()
                    && lp.common.lv.bodies.items.get(item_key).unwrap().no_gravity
            );
            for id in [pig, item] {
                assert_eq!(
                    no_gravity_entry(game, lp, id),
                    (Some(Value::Bool(true)), true),
                    "{id}"
                );
            }

            // `setNoGravity(false)`: nothing non-default is left, and the tracker sends the false.
            for id in [pig, item] {
                let entity = game.entity(lp, id).unwrap();
                assert!(entity.set_no_gravity(&mut ServerAt { g: game, lp }, false));
            }
            for id in [pig, item] {
                assert_eq!(
                    no_gravity_entry(game, lp, id),
                    (Some(Value::Bool(false)), false),
                    "{id}"
                );
            }
        })
    });
}
