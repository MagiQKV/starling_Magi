//! `ItemEntity.tick`'s noPhysics check: `level.noCollision(this, box.deflate(1.0E-7))`.
use super::ItemEntity;
use crate::{collisions::SceneCollisions, world::World};
use sunrise_core::geometry::{Aabb, Vec3, border::BorderGeometry};
use sunrise_world::block_collision::BlockCollisionRegistry;

impl ItemEntity {
    /// An item `id` at `pos` whose box is inside a block, a collidable entity (`entity_boxes`) or the world border has no physics this tick.
    pub fn inside_block(
        &self,
        id: u32,
        pos: Vec3,
        world: &World,
        collision: &BlockCollisionRegistry<'_>,
        entity_boxes: &[Aabb],
        border: Option<&BorderGeometry>,
    ) -> bool {
        let scene = SceneCollisions {
            world,
            binding: collision,
            subject: None,
        };
        let mut scene = crate::collisions::EntityCollisions {
            blocks: scene,
            entities: entity_boxes,
            border: border.map(|b| (b, [pos.x, pos.z])),
        };
        let inner = self
            .bounds_at(pos)
            .deflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        !crate::collisions::no_collision_with_context(
            &mut scene,
            inner,
            self.collision_context(id, pos),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::{honey_slide_tests::falling_item, placed::Placed};

    /// A happy ghast under an item has the item inside its box: no physics, pushed out; one resting on top of the box is not inside it.
    #[test]
    fn an_item_inside_a_solid_entity_has_no_physics() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        if !root.join("movement-properties.nbt").exists() {
            return;
        }
        let assets = crate::assets::Assets::load(&root).unwrap();
        let facts = crate::blocks::BlockFacts::load(&root, assets.registry).unwrap();
        let fluids = crate::motion::FluidResources::new(&assets, &facts).unwrap();
        let collision = crate::collisions::load(&root, assets.registry).unwrap();
        let mut world = World::test_scene_with_placements(&assets, &[], 3).unwrap();
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        world.set(20, 3, 20, stone).unwrap();
        // A happy ghast's 4 x 4 x 4 box, from 5.0 to 9.0.
        let ghast = [Aabb::new(
            Vec3::new(18.5, 5.0, 18.5),
            Vec3::new(22.5, 9.0, 22.5),
        )];
        let inside = |item: &Placed<ItemEntity>, boxes: &[Aabb]| {
            item.inside_block(item.id, item.pos, &world, &collision, boxes, None)
        };
        // Level with the middle of the box.
        let held = falling_item(20.5, 6.5, 20.5, 0.0, 0.0, 0.0);
        assert!(inside(&held, &ghast), "inside the box");
        assert!(!inside(&held, &[]), "the same spot, with no entity there");
        // Dropped from above, the item comes to rest on the box's top.
        let mut item = falling_item(20.5, 12.0, 20.5, 0.0, 0.0, 0.0);
        item.id = 1;
        for _ in 0..80 {
            item.tick(
                &world,
                assets.registry,
                &facts,
                &collision,
                false,
                &fluids,
                &ghast,
                None,
                None,
            );
        }
        assert!((item.pos.y - 9.0).abs() < 1.0e-6, "rests on the box");
        assert!(!inside(&item, &ghast), "resting on top is not inside");
    }

    /// `Entity.move` returns on noPhysics before the stuck multiplier: a no-physics move leaves it pending, and the next move with physics consumes it.
    #[test]
    fn a_no_physics_move_keeps_the_stuck_multiplier_pending() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        if !root.join("movement-properties.nbt").exists() {
            return;
        }
        let assets = crate::assets::Assets::load(&root).unwrap();
        let facts = crate::blocks::BlockFacts::load(&root, assets.registry).unwrap();
        let collision = crate::collisions::load(&root, assets.registry).unwrap();
        let world = World::test_scene_with_placements(&assets, &[], 3).unwrap();
        let context = crate::test_resources::server_loop_context();
        let mut item = falling_item(20.5, 40.0, 20.5, 1.0, 0.0, 0.0);
        item.id = 2;
        item.stuck = Vec3::new(0.5, 0.5, 0.5);
        let moved = |item: &mut Placed<ItemEntity>, no_physics: bool| {
            let Placed {
                body,
                id,
                pos,
                vel,
                fall_distance,
                ticks,
                ..
            } = item;
            body.tick_move_before_block_effects(
                *id,
                (pos, vel, fall_distance, ticks),
                &world,
                &facts,
                &collision,
                no_physics,
                None,
                (0.0, 0.0),
                &[],
                None,
                None,
                context,
            )
        };
        // Straight through the blocks, and the multiplier stays pending with the velocity it was left with.
        let _ = moved(&mut item, true);
        assert_eq!(item.pos.x, 21.5, "no physics: straight through");
        assert_eq!(
            item.stuck,
            Vec3::new(0.5, 0.5, 0.5),
            "no physics: the multiplier stays pending"
        );
        assert_eq!(item.vel.x, 1.0, "no physics: the velocity is untouched");
        assert_eq!(item.vel.z, 0.0, "no physics: the velocity is untouched");
        // The next move with physics consumes it: half the wanted move, and the multiplier and the velocity reset.
        let _ = moved(&mut item, false);
        assert_eq!(
            item.stuck,
            Vec3::ZERO,
            "physics: the multiplier is consumed"
        );
        assert_eq!(item.vel, Vec3::ZERO, "physics: the velocity stops");
    }
}
