use crate::game::commands::Target;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_sim::store::{base::RemovalReason, key::EntityKey, occupant::ServerOccupant};

#[derive(Clone, Copy)]
pub enum TrackedTarget {
    Stand(u32),
    Painting(u32),
    Frame(u32),
    Cushion(u32),
    Falling(u32),
    ExplicitKnot(u32),
    NaturalKnot { id: u32, pig_id: u32 },
}

pub fn clear_entities(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) {
    let keys: Vec<EntityKey> = lp.common.lv.store.iter_live_keys().collect();
    let pin = game
        .server
        .levels
        .0
        .pin_lifetime(lp.common.lv.store.lifetime())
        .unwrap();
    let mut edit = lp
        .common
        .lv
        .store
        .edit_server(game.server.levels.0.directory_mut(), pin);
    for key in keys {
        edit.remove(key, RemovalReason::Discarded);
    }
    edit.commit();
    lp.common.lv.bodies.clear();
}

fn id_of(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> u32 {
    lp.common.lv.store.base(key).unwrap().id.get()
}

fn newest(lp: &crate::game::server_side::ServerTurn, keys: impl Iterator<Item = EntityKey>) -> u32 {
    keys.map(|key| id_of(lp, key)).max().unwrap()
}

fn key_of(lp: &crate::game::server_side::ServerTurn, id: u32) -> EntityKey {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id).unwrap())
        .and_then(ServerOccupant::entity_key)
        .unwrap()
}

pub fn summon_target(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    target: &str,
) -> TrackedTarget {
    match target {
        "armor_stand" => {
            assert!(game.run_command(lp, "summon minecraft:armor_stand 3.5 64.0 4.5 {}"));
            TrackedTarget::Stand(newest(
                lp,
                lp.common.lv.bodies.armor_stands.iter().map(|(key, _)| key),
            ))
        }
        "armor_stand_equipped" => {
            assert!(game.run_command(lp,
                r#"summon minecraft:armor_stand 3.5 64.0 4.5 {equipment:{head:{id:"minecraft:iron_helmet",count:1}}}"#
            ));
            TrackedTarget::Stand(newest(
                lp,
                lp.common.lv.bodies.armor_stands.iter().map(|(key, _)| key),
            ))
        }
        "armor_stand_marker" => {
            assert!(game.run_command(lp, "summon minecraft:armor_stand 3.5 64.0 4.5 {Marker:1b}"));
            TrackedTarget::Stand(newest(
                lp,
                lp.common.lv.bodies.armor_stands.iter().map(|(key, _)| key),
            ))
        }
        "armor_stand_small" | "armor_stand_small_high" => {
            assert!(game.run_command(lp, "summon minecraft:armor_stand 3.5 64.0 4.5 {Small:1b}"));
            TrackedTarget::Stand(newest(
                lp,
                lp.common.lv.bodies.armor_stands.iter().map(|(key, _)| key),
            ))
        }
        "armor_stand_nogravity" => {
            assert!(game.run_command(
                lp,
                "summon minecraft:armor_stand 3.5 64.0 4.5 {NoGravity:1b}"
            ));
            TrackedTarget::Stand(newest(
                lp,
                lp.common.lv.bodies.armor_stands.iter().map(|(key, _)| key),
            ))
        }
        "armor_stand_invisible" => {
            assert!(game.run_command(
                lp,
                "summon minecraft:armor_stand 3.5 64.0 4.5 {Invisible:1b}"
            ));
            TrackedTarget::Stand(newest(
                lp,
                lp.common.lv.bodies.armor_stands.iter().map(|(key, _)| key),
            ))
        }
        "painting" => {
            assert!(game.run_command(lp,
                r#"summon minecraft:painting 3.5 64.5 4.5 {block_pos:[I;3,64,4],facing:1b,variant:"minecraft:kebab"}"#
            ));
            TrackedTarget::Painting(newest(
                lp,
                lp.common.lv.bodies.paintings.iter().map(|(key, _)| key),
            ))
        }
        "item_frame" => {
            assert!(game.run_command(lp,
                r#"summon minecraft:item_frame 3.5 64.5 4.5 {block_pos:[I;3,64,4],Facing:4b,Item:{id:"minecraft:diamond",count:1}}"#
            ));
            TrackedTarget::Frame(newest(
                lp,
                lp.common.lv.bodies.item_frames.iter().map(|(key, _)| key),
            ))
        }
        "item_frame_empty" => {
            assert!(game.run_command(
                lp,
                "summon minecraft:item_frame 3.5 64.5 4.5 {block_pos:[I;3,64,4],Facing:4b}"
            ));
            TrackedTarget::Frame(newest(
                lp,
                lp.common.lv.bodies.item_frames.iter().map(|(key, _)| key),
            ))
        }
        "item_frame_fixed" => {
            assert!(game.run_command(lp,
                r#"summon minecraft:item_frame 3.5 64.5 4.5 {block_pos:[I;3,64,4],Facing:4b,Fixed:1b,Item:{id:"minecraft:diamond",count:1}}"#
            ));
            TrackedTarget::Frame(newest(
                lp,
                lp.common.lv.bodies.item_frames.iter().map(|(key, _)| key),
            ))
        }
        "glow_item_frame" => {
            assert!(game.run_command(lp,
                r#"summon minecraft:glow_item_frame 3.5 64.5 4.5 {block_pos:[I;3,64,4],Facing:4b,Item:{id:"minecraft:diamond",count:1}}"#
            ));
            TrackedTarget::Frame(newest(
                lp,
                lp.common.lv.bodies.item_frames.iter().map(|(key, _)| key),
            ))
        }
        "glow_item_frame_empty" => {
            assert!(game.run_command(
                lp,
                "summon minecraft:glow_item_frame 3.5 64.5 4.5 {block_pos:[I;3,64,4],Facing:4b}"
            ));
            TrackedTarget::Frame(newest(
                lp,
                lp.common.lv.bodies.item_frames.iter().map(|(key, _)| key),
            ))
        }
        "leash_knot" => {
            assert!(game.run_command(lp, "summon minecraft:leash_knot 3.5 64.375 4.5 {}"));
            TrackedTarget::ExplicitKnot(newest(
                lp,
                lp.common.lv.bodies.others.iter().map(|(key, _)| key),
            ))
        }
        "leash_knot_tied" => {
            assert!(game.run_command(
                lp,
                "summon minecraft:pig 3.5 64.0 6.5 {NoAI:1b,Silent:1b,leash:[I;3,64,4]}"
            ));
            let pig_id = newest(lp, lp.common.lv.bodies.mobs.iter().map(|(key, _)| key));
            game.tick_server(lp, false).unwrap();
            let (knot, _) = lp
                .common
                .lv
                .bodies
                .knots
                .iter()
                .find(|(_, knot)| knot.fence == [3, 64, 4])
                .expect("natural leash knot created on fence");
            let id = id_of(lp, knot);
            TrackedTarget::NaturalKnot { id, pig_id }
        }
        "falling_block" => {
            assert!(game.run_command(lp,
                r#"summon minecraft:falling_block 3.5 65.0 4.5 {BlockState:"minecraft:sand",Time:1,Motion:[0.0d,0.0d,0.0d]}"#
            ));
            TrackedTarget::Falling(newest(
                lp,
                lp.common.lv.bodies.falling.iter().map(|(key, _)| key),
            ))
        }
        "cushion" => {
            assert!(game.run_command(
                lp,
                r#"summon minecraft:cushion 3.5 64.0 4.5 {block_pos:[I;3,64,4],color:"white"}"#
            ));
            TrackedTarget::Cushion(newest(
                lp,
                lp.common.lv.bodies.cushions.iter().map(|(key, _)| key),
            ))
        }
        other => panic!("unexpected witness target {other}"),
    }
}

pub fn target_alive(
    _game: &crate::game::ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    target: TrackedTarget,
) -> bool {
    let (TrackedTarget::Stand(id)
    | TrackedTarget::Painting(id)
    | TrackedTarget::Frame(id)
    | TrackedTarget::Cushion(id)
    | TrackedTarget::Falling(id)
    | TrackedTarget::ExplicitKnot(id)
    | TrackedTarget::NaturalKnot { id, .. }) = target;
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id).unwrap())
        .is_some()
}

pub fn target_bounds(
    game: &crate::game::ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    target: TrackedTarget,
) -> Aabb {
    match target {
        TrackedTarget::Stand(id) => {
            let key = key_of(lp, id);
            let a = lp.common.lv.bodies.armor_stands.get(key).unwrap();
            let at = lp.common.lv.store.base(key).unwrap().position();
            if a.marker {
                Aabb::new(at, at)
            } else {
                a.bounds_at(at)
            }
        }
        TrackedTarget::Painting(id) => game
            .selector_target_bounds(lp, Target::Painting(id))
            .expect("painting bounds"),
        TrackedTarget::Frame(id) => game
            .selector_target_bounds(lp, Target::Frame(id))
            .expect("frame bounds"),
        TrackedTarget::Cushion(id) => game
            .selector_target_bounds(lp, Target::Cushion(id))
            .expect("cushion bounds"),
        TrackedTarget::Falling(id) => game
            .selector_target_bounds(lp, Target::Falling(id))
            .expect("falling block bounds"),
        TrackedTarget::ExplicitKnot(id) => {
            let at = lp.common.lv.store.base(key_of(lp, id)).unwrap().position();
            let b = sunrise_core::position::BlockPos::containing(at);
            let k = sunrise_sim::mobs::leash::knot_state([b.x, b.y, b.z]);
            let half = k.width / 2.0;
            Aabb::new(
                Vec3::new(k.position.x - half, k.position.y, k.position.z - half),
                Vec3::new(
                    k.position.x + half,
                    k.position.y + k.height,
                    k.position.z + half,
                ),
            )
        }
        TrackedTarget::NaturalKnot { id, .. } => game
            .selector_target_bounds(lp, Target::Knot(id))
            .expect("natural knot bounds"),
    }
}
