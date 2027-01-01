//! A mod's `teleport_to_level` into another level, kind by kind
//! (`Entity.teleportCrossDimension`): what each kind keeps, and a kind it cannot move.
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay::game::native_entity_refs::tests::{
    prepare_entity_ticking_neighborhood, with_resident_game,
};
use sunrise_gameplay::game::server_side::{ServerAt, ServerTurn};
use sunrise_gameplay_common::game::Dim;
use sunrise_sim::lan::playerdata::ints_uuid;
use sunrise_sim::store::{
    base::EntityBase, column::SlotColumn, key::EntityKey, owner::EntityOwner,
};

/// The first body of `column` with its key and base in `lp`'s installed level.
fn first<'a, T>(
    lp: &'a ServerTurn,
    column: &'a SlotColumn<T>,
) -> (EntityKey, &'a T, &'a EntityBase) {
    let (key, body) = column.iter().next().unwrap();
    (key, body, lp.common.lv.store.base(key).unwrap())
}

/// The wire id of the first body of `column`, if any.
fn first_id<T>(lp: &ServerTurn, column: &SlotColumn<T>) -> Option<u32> {
    column
        .iter()
        .next()
        .and_then(|(key, _)| lp.common.lv.store.base(key))
        .map(|base| base.id.get())
}

/// The key of the first body of `column`.
fn first_key<T>(column: &SlotColumn<T>) -> EntityKey {
    column.iter().next().unwrap().0
}

/// The wire id of the body at `key`.
fn id_at(lp: &ServerTurn, key: EntityKey) -> u32 {
    lp.common.lv.store.base(key).unwrap().id.get()
}

/// Whether an owner reference names `uuid`.
fn owner_is(owner: Option<&EntityOwner>, uuid: [i32; 4]) -> bool {
    owner.is_some_and(|o| o.uuid() == ints_uuid(uuid))
}

/// A mod's `teleport_to_level` into another level carries an item and an arrow there as
/// vanilla's `Entity.teleportCrossDimension` does: recreated with their stack, thrower, owner
/// and motion (`Relative.DELTA`), gone from the source, and the old handle refused as a
/// removed entity's is (`Entity.teleport` returns null when `isRemoved`).
#[test]
#[ignore = "daily"]
fn a_mod_sends_an_item_and_an_arrow_to_another_level_with_their_motion() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            game.native_lifecycle.world_open_ready().unwrap();
            game.summon_with_nbt(
                lp,
                "minecraft:item",
                [0.5, 80.0, 0.5],
                r#"{Item:{id:"minecraft:diamond",count:7},Thrower:[I;1,2,3,4],Motion:[0.1d,0.2d,-0.3d]}"#,
            )
            .unwrap();
            game.summon_with_nbt(
                lp,
                "minecraft:arrow",
                [2.5, 80.0, 0.5],
                "{Owner:[I;5,6,7,8],Motion:[0.5d,0.0d,0.25d]}",
            )
            .unwrap();
            let thrower = Some([1, 2, 3, 4]);
            let owner = [5, 6, 7, 8];
            let item = lp
                .common
                .lv
                .bodies
                .items
                .iter()
                .find(|(_, e)| e.thrower == thrower)
                .map(|(key, _)| id_at(lp, key))
                .unwrap();
            let arrow = lp
                .common
                .lv
                .bodies
                .projectiles
                .iter()
                .find(|(_, p)| owner_is(p.owner_ref.as_ref(), owner))
                .map(|(key, _)| id_at(lp, key))
                .unwrap();
            let (item, arrow) = (game.entity(lp, item).unwrap(), game.entity(lp, arrow).unwrap());
            let nether = "minecraft:the_nether";
            assert!(game.entity_teleport_to_level(lp, item, nether, [3.5, 70.0, -2.5], None));
            assert!(game.entity_teleport_to_level(lp, arrow, nether, [4.5, 71.0, -2.5], None));
            assert_eq!(lp.common.lv.dim(), Dim::Overworld);
            assert!(!lp
                .common
                .lv
                .bodies
                .items
                .iter()
                .any(|(_, e)| e.thrower == thrower));
            assert!(!lp
                .common
                .lv
                .bodies
                .projectiles
                .iter()
                .any(|(_, p)| owner_is(p.owner_ref.as_ref(), owner)));
            assert!(!game.entity_teleport_to_level(lp, item, nether, [0.5, 70.0, 0.5], None));

            game.set_root_dim(lp, Dim::Nether).unwrap();
            let (key, e) = lp
                .common
                .lv
                .bodies
                .items
                .iter()
                .find(|(_, e)| e.thrower == thrower)
                .unwrap();
            let base = lp.common.lv.store.base(key).unwrap();
            assert_eq!((&*e.stack.item, e.stack.count), ("minecraft:diamond", 7));
            assert_eq!(base.position(), Vec3::new(3.5, 70.0, -2.5));
            assert_eq!(base.velocity, Vec3::new(0.1, 0.2, -0.3));
            let (_, _, p) = lp
                .common
                .lv
                .bodies
                .projectiles
                .iter()
                .find(|(_, p)| owner_is(p.owner_ref.as_ref(), owner))
                .map(|(key, p)| (key, p, lp.common.lv.store.base(key).unwrap()))
                .unwrap();
            assert_eq!(p.position(), Vec3::new(4.5, 71.0, -2.5));
            assert_eq!(p.velocity, Vec3::new(0.5, 0.0, 0.25));
        });
    });
}

/// A mod's minecart keeps its motion into another level as `PositionMoveRotation.of(this)`
/// has it: `OldMinecartBehavior.getKnownMovement`, 0.4 at most along x and z.
#[test]
#[ignore = "daily"]
fn a_mod_sends_a_minecart_to_another_level_with_its_known_movement() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            game.native_lifecycle.world_open_ready().unwrap();
            game.summon_with_nbt(
                lp,
                "minecraft:minecart",
                [0.5, 80.0, 0.5],
                "{Motion:[0.3d,0.1d,-0.6d]}",
            )
            .unwrap();
            let cart = game
                .entity(lp, first_id(lp, &lp.common.lv.bodies.carts).unwrap())
                .unwrap();
            assert!(game.entity_teleport_to_level(
                lp,
                cart,
                "minecraft:the_nether",
                [3.5, 70.0, -2.5],
                None
            ));
            assert_eq!(lp.common.lv.bodies.carts.len(), 0);
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert_eq!(lp.common.lv.bodies.carts.len(), 1);
            let (_, _, base) = first(lp, &lp.common.lv.bodies.carts);
            assert_eq!(base.velocity, Vec3::new(0.3, 0.1, -0.4));
        });
    });
}

/// Summons `kind` with `nbt` at 0.5 80 0.5 in the Overworld, where `id` finds it, and sends
/// it to 3.5 70 -2.5 in the Nether by a mod's `teleport_to_level`: the call is true and the
/// Overworld holds it no more. The Nether is left in place.
#[cfg(test)]
fn sent_to_the_nether(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
    nbt: &str,
    id: impl Fn(&sunrise_gameplay::game::server_side::ServerTurn) -> Option<u32>,
) {
    game.native_lifecycle.world_open_ready().unwrap();
    game.summon_with_nbt(lp, kind, [0.5, 80.0, 0.5], nbt)
        .unwrap();
    let entity = game.entity(lp, id(lp).expect("summoned")).unwrap();
    assert!(game.entity_teleport_to_level(
        lp,
        entity,
        "minecraft:the_nether",
        [3.5, 70.0, -2.5],
        None
    ));
    assert!(id(lp).is_none(), "the Overworld still holds it");
    game.set_root_dim(lp, Dim::Nether).unwrap();
}

/// A primed TNT is recreated in the other level with its fuse and motion
/// (`PrimedTnt.restoreFrom`, `Relative.DELTA`).
#[test]
#[ignore = "daily"]
fn a_mod_sends_a_primed_tnt_to_another_level_with_its_fuse_and_motion() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            sent_to_the_nether(
                game,
                lp,
                "minecraft:tnt",
                "{fuse:200s,Motion:[0.1d,0.2d,-0.3d]}",
                |lp| first_id(lp, &lp.common.lv.bodies.tnts),
            );
            assert_eq!(lp.common.lv.bodies.tnts.len(), 1);
            let (_, tnt, base) = first(lp, &lp.common.lv.bodies.tnts);
            assert_eq!(tnt.fuse, 200);
            assert_eq!(base.position(), Vec3::new(3.5, 70.0, -2.5));
            assert_eq!(base.velocity, Vec3::new(0.1, 0.2, -0.3));
        });
    });
}

/// An experience orb is recreated in the other level with its value, count and motion.
#[test]
#[ignore = "daily"]
fn a_mod_sends_an_experience_orb_to_another_level_with_its_value_and_motion() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            sent_to_the_nether(
                game,
                lp,
                "minecraft:experience_orb",
                "{Value:7s,Count:2,Motion:[0.1d,0.2d,-0.3d]}",
                |lp| first_id(lp, &lp.common.lv.bodies.orbs),
            );
            assert_eq!(lp.common.lv.bodies.orbs.len(), 1);
            let (_, orb, base) = first(lp, &lp.common.lv.bodies.orbs);
            assert_eq!((orb.value, orb.count), (7, 2));
            assert_eq!(base.position(), Vec3::new(3.5, 70.0, -2.5));
            assert_eq!(base.velocity, Vec3::new(0.1, 0.2, -0.3));
        });
    });
}

/// A firework rocket is recreated in the other level with its stack, owner and motion
/// (`Projectile.restoreFrom`).
#[test]
#[ignore = "daily"]
fn a_mod_sends_a_firework_to_another_level_with_its_owner_and_motion() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            sent_to_the_nether(
                game,
                lp,
                "minecraft:firework_rocket",
                r#"{LifeTime:40,Owner:[I;5,6,7,8],Motion:[0.1d,0.2d,-0.3d],FireworksItem:{id:"minecraft:firework_rocket",count:1}}"#,
                |lp| first_id(lp, &lp.common.lv.bodies.rockets),
            );
            assert_eq!(lp.common.lv.bodies.rockets.len(), 1);
            let (_, rocket, base) = first(lp, &lp.common.lv.bodies.rockets);
            assert_eq!(&*rocket.item.item, "minecraft:firework_rocket");
            assert!(owner_is(rocket.owner_ref.as_ref(), [5, 6, 7, 8]));
            assert_eq!(base.position(), Vec3::new(3.5, 70.0, -2.5));
            assert_eq!(base.velocity, Vec3::new(0.1, 0.2, -0.3));
        });
    });
}

/// A thrown trident is recreated in the other level with its stack and motion.
#[test]
#[ignore = "daily"]
fn a_mod_sends_a_trident_to_another_level_with_its_stack_and_motion() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            sent_to_the_nether(
                game,
                lp,
                "minecraft:trident",
                r#"{Motion:[0.1d,0.2d,-0.3d],item:{id:"minecraft:trident",count:1}}"#,
                |lp| first_id(lp, &lp.common.lv.bodies.tridents),
            );
            assert_eq!(lp.common.lv.bodies.tridents.len(), 1);
            let (_, trident, base) = first(lp, &lp.common.lv.bodies.tridents);
            assert_eq!(&*trident.stack.item, "minecraft:trident");
            assert_eq!(base.position(), Vec3::new(3.5, 70.0, -2.5));
            assert_eq!(base.velocity, Vec3::new(0.1, 0.2, -0.3));
        });
    });
}

/// Armor stands use Entity.teleportCrossDimension, keeping their position on arrival.
#[test]
#[ignore = "daily"]
fn a_mod_sends_an_armor_stand_to_another_level() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            game.native_lifecycle.world_open_ready().unwrap();
            game.summon_with_nbt(lp, "minecraft:armor_stand", [0.5, 80.0, 0.5], "{}")
                .unwrap();
            let stand = game
                .entity(lp, first_id(lp, &lp.common.lv.bodies.armor_stands).unwrap())
                .unwrap();
            assert!(game.entity_teleport_to_level(
                lp,
                stand,
                "minecraft:the_nether",
                [3.5, 70.0, -2.5],
                None
            ));
            assert!(lp.common.lv.bodies.armor_stands.is_empty());
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert_eq!(lp.common.lv.bodies.armor_stands.len(), 1);
            assert_eq!(
                first(lp, &lp.common.lv.bodies.armor_stands).2.position(),
                Vec3::new(3.5, 70.0, -2.5)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn portal_arrival_effects_mod_items_merge_immediately() {
    run_portal_arrival_effects_mod_items_merge_immediately();
}

pub(crate) fn run_portal_arrival_effects_mod_items_merge_immediately() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            game.native_lifecycle.world_open_ready().unwrap();
            game.spawn_item_own(
                lp,
                sunrise_items::items::ItemStack::new("minecraft:diamond", 3),
                [0.5, 80.0, 0.5],
                10,
            );
            let key = first_key(&lp.common.lv.bodies.items);
            lp.common.lv.bodies.items.get_mut(key).unwrap().age = 7;
            let item_id = id_at(lp, key);
            game.entity(lp, item_id)
                .unwrap()
                .set_delta_movement(&mut ServerAt { g: game, lp }, [0.1, 0.2, -0.3])
                .unwrap();
            let item = game.entity(lp, item_id).unwrap();
            game.set_root_dim(lp, Dim::Nether).unwrap();
            prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, -1));
            game.spawn_item_own(
                lp,
                sunrise_items::items::ItemStack::new("minecraft:diamond", 5),
                [3.5, 70.0, -2.5],
                10,
            );
            let nether_key = first_key(&lp.common.lv.bodies.items);
            lp.common.lv.bodies.items.get_mut(nether_key).unwrap().age = 41;
            let waiting = id_at(lp, nether_key);
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            assert!(game.entity_teleport_to_level(
                lp,
                item,
                "minecraft:the_nether",
                [3.5, 70.0, -2.5],
                None
            ));
            game.drain_raised_transfers(lp);
            assert!(lp.common.lv.bodies.items.is_empty());
            game.set_root_dim(lp, Dim::Nether).unwrap();
            assert_eq!(lp.common.lv.bodies.items.len(), 1);
            let survivor_key = first_key(&lp.common.lv.bodies.items);
            let survivor = lp.common.lv.bodies.items.get(survivor_key).unwrap();
            let base = lp.common.lv.store.base(survivor_key).unwrap();
            assert_eq!(base.id.get(), waiting);
            assert_eq!(
                (survivor.stack.count, survivor.age, base.tick_count),
                (8, 7, 0)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn portal_arrival_effects_explicit_tnt_teleports_protect_portals() {
    run_portal_arrival_effects_explicit_tnt_teleports_protect_portals();
}

pub(crate) fn run_portal_arrival_effects_explicit_tnt_teleports_protect_portals() {
    for command in [false, true] {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                game.set_allow_commands(true);
                game.native_lifecycle.world_open_ready().unwrap();
                game.set_root_dim(lp, Dim::Nether).unwrap();
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                game.summon_with_nbt(
                    lp,
                    "minecraft:tnt",
                    [0.5, 80.0, 0.5],
                    "{fuse:200s,NoGravity:1b}",
                )
                .unwrap();
                let old = first_id(lp, &lp.common.lv.bodies.tnts).unwrap();
                assert!(!first(lp, &lp.common.lv.bodies.tnts).1.used_portal);
                if command {
                    assert!(game.run_command(
                        lp,
                        "execute in minecraft:the_nether run tp @e[type=minecraft:tnt] 8.5 70 8.5"
                    ));
                } else {
                    let entity = game.entity(lp, old).unwrap();
                    assert!(game.entity_teleport_to_level(
                        lp,
                        entity,
                        "minecraft:the_nether",
                        [8.5, 70.0, 8.5],
                        None,
                    ));
                }
                game.drain_raised_transfers(lp);
                assert_eq!(lp.common.lv.bodies.tnts.len(), 0);
                game.set_root_dim(lp, Dim::Nether).unwrap();
                assert_eq!(lp.common.lv.bodies.tnts.len(), 1);
                assert_ne!(first_id(lp, &lp.common.lv.bodies.tnts).unwrap(), old);
                assert!(first(lp, &lp.common.lv.bodies.tnts).1.used_portal);
                crate::game::server_side::nether_portal::arrival_effects_tests::assert_tnt_blast(
                    game, lp, true,
                );
                game.summon_with_nbt(
                    lp,
                    "minecraft:tnt",
                    [8.5, 70.0, 8.5],
                    "{fuse:200s,NoGravity:1b}",
                )
                .unwrap();
                assert!(!first(lp, &lp.common.lv.bodies.tnts).1.used_portal);
                crate::game::server_side::nether_portal::arrival_effects_tests::assert_tnt_blast(
                    game, lp, false,
                );
            });
        });
    }
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
