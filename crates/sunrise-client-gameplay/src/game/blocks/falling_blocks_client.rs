use super::*;
use sunrise_core::geometry::Vec3;
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::{FallingBlock, collision_source::Mover};
use sunrise_level::collisions;
use sunrise_sim::store::key::EntityKey;
use sunrise_world::{
    collision_context::{CollisionContext, CollisionEntity},
    entity_move::MoverType,
    entity_obstruction::EntityIdentity,
};

impl crate::game::ClientGame<'_> {
    /// Client `FallingBlockEntity.tick` motion only (no landing or drops); true when an air block retired its replica.
    pub(in crate::game) fn client_fall_step(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        f: &mut FallingBlock,
    ) -> Result<bool> {
        let Some(base) = self.client.replica_store.base(key).copied() else {
            return Ok(false);
        };
        if self.common.res.facts().is_air(f.state) {
            return Ok(self.retire_replica(lp, base.id.get() as i32));
        }
        let (mut at, mut velocity, mut fire_ticks) =
            (base.position(), base.velocity, base.fire_ticks);
        let result = self.client_fall_motion(
            lp,
            base.id.get(),
            f,
            &mut at,
            &mut velocity,
            &mut fire_ticks,
        );
        let mut edit = self.client.replica_store.edit();
        let _ = edit.set_position(sunrise_sim::store::occupant::ClientOccupant(key), at);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(velocity);
            actor.set_fire_ticks(fire_ticks);
        }
        result.map(|()| false)
    }

    fn client_fall_motion(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
        f: &mut FallingBlock,
        at: &mut Vec3,
        velocity: &mut Vec3,
        fire_ticks: &mut i32,
    ) -> Result<()> {
        let area = f
            .bounds_at(*at)
            .expand_towards(*velocity)
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        let mut entities = self.entity_collisions(lp, Mover::Passive);
        entities.retain(|solid| solid.intersects(area));
        f.previous = *at;
        f.age = f.age.wrapping_add(1);
        velocity.y -= sunrise_sim::entity_rules::EntityRules::get_gravity(f);
        let wanted = *velocity;
        let mut gate = sunrise_sim::move_gate::armed(
            &self.common.loop_context,
            id,
            "minecraft:falling_block",
            MoverType::SelfMovement,
            wanted,
        );
        let mut wanted = gate.delta();
        if f.stuck.length_squared() > 1.0e-7 {
            wanted = wanted.multiply(f.stuck);
            f.stuck = Vec3::ZERO;
            *velocity = Vec3::ZERO;
        }
        let scene = collisions::SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: Some(collisions::PowderSnowSubject {
                fall_distance: f.fall_distance,
                falling_block: true,
                ..Default::default()
            }),
        };
        let context = CollisionContext::for_entity(
            CollisionEntity {
                identity: EntityIdentity(u64::from(id)),
                kind: sunrise_world::collision_context::EntityContextKind::Other,
                y: at.y,
                descending: false,
                main_hand: None,
            },
            false,
        );
        let mut collisions = collisions::EntityCollisions {
            blocks: scene,
            entities: &entities,
            border: Some((lp.common.lv.border.geometry(), [at.x, at.z])),
        };
        let movement = sunrise_sim::move_gate::entities_resolve_with_context(
            &mut gate,
            &mut collisions,
            f.bounds_at(*at),
            wanted,
            0.0,
            false,
            context,
        )?;
        let recorded = sunrise_sim::entities::move_applies(wanted, movement);
        if movement.y < 0.0 {
            f.fall_distance -= f64::from(movement.y as f32);
        }
        let from = *at;
        if recorded {
            *at = Vec3::new(at.x + movement.x, at.y + movement.y, at.z + movement.z);
        }
        let body = sunrise_sim::motion::BodyMotion {
            world: &lp.common.lv.world,
            collision: self.common.collision,
            facts: self.common.res.facts(),
            blocks: Some(&self.common.res.motion().blocks),
            context: &self.common.loop_context,
            side: None,
        };
        if !gate.skipped() {
            body.record_move(
                sunrise_sim::motion::BodyCollision {
                    footprint: (*at, f.bounds_at(*at)),
                    movement: (wanted, movement),
                    authoritative: false,
                    context,
                    subject: Some(collisions::PowderSnowSubject {
                        fall_distance: f.fall_distance,
                        falling_block: true,
                        ..Default::default()
                    }),
                },
                &mut f.ground,
            );
        }
        let effect = body.legacy_contact(*at, &f.ground);
        let entity = (id, "minecraft:falling_block");
        let side_server = self.client_side_meta(&lp.common, &lp.pl);
        let response = self
            .common
            .body_motion(&lp.common, &client_game_side!(lp; self, side_server))
            .restitute(
                entity,
                sunrise_sim::motion::BodyMove {
                    wanted,
                    moved: movement,
                    effect,
                },
                sunrise_sim::entity_rules::EntityRules::get_gravity(f),
                0.98_f32,
                *velocity,
                f.fall_distance,
            );
        *velocity = response.velocity;
        let side = client_game_side!(lp; self, side_server);
        let body = self.common.body_motion(&lp.common, &side);
        body.apply_block_speed(*at, velocity);
        let _ = self.body_step_on(lp, entity, (*at, f.bounds_at(*at)), &f.ground, velocity);
        let world = &lp.common.lv.world;
        let facts = self.common.res.facts();
        let (registry, collision) = (self.common.pack.assets.registry, self.common.collision);
        let mut tops = Vec::new();
        let stuck = sunrise_sim::falling_block::apply_effects_from_blocks(
            from,
            *at,
            recorded.then_some(wanted),
            velocity,
            &mut f.fall_distance,
            &mut tops,
            |p| {
                use sunrise_sim::falling_block::Inside;
                match &*facts.get(world.block(p.x, p.y, p.z)).name {
                    "minecraft:cobweb" => Inside::Cobweb,
                    "minecraft:powder_snow" => Inside::PowderSnow,
                    _ => {
                        sunrise_sim::motion::bubble_column_at(world, registry, facts, collision, p)
                            .map_or(Inside::Nothing, Inside::BubbleColumn)
                    }
                }
            },
        );
        if let Some(multiplier) = stuck {
            f.stuck = multiplier;
        }
        // Lava or a lava cauldron lights the client's copy too; only the server hurts it.
        let fluids = &self.common.res.motion().fluids;
        let here = *at;
        let in_lava = sunrise_sim::entities::lava_contacts(
            from,
            here,
            recorded.then_some(wanted),
            sunrise_sim::falling_block::bounds,
            |p| sunrise_sim::entities::LavaCell::at(world, registry, fluids, p),
        ) > 0;
        let in_water = || {
            sunrise_sim::entities::fluid_contacts(
                from,
                here,
                recorded.then_some(wanted),
                sunrise_sim::falling_block::bounds,
                |p| {
                    let water = sunrise_world::fluid::FluidKind::Water;
                    sunrise_sim::entities::fluid_height(world, fluids, p, water)
                },
            ) > 0
        };
        let previous_fire = *fire_ticks;
        let mut fire = previous_fire;
        if in_lava {
            fire = fire.max(300);
        }
        if fire > 0 && in_water() {
            fire = 0;
        }
        if fire <= 0 && fire <= previous_fire {
            fire = 0;
        }
        *fire_ticks = fire;
        f.fire_ticks = fire;
        *velocity = sunrise_sim::entity_rules::scale_air_drag(*velocity);
        Ok(())
    }

    /// Cache only model-dependent work, never an entity's seed, light or pose.
    pub fn falling_model_vertices(
        &self,
        state: BlockStateId,
        start_pos: BlockPos,
        origin: glam::Vec3,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        // `FallingBlockRenderer`: the model is picked by the block's starting position.
        let seed = sunrise_core::random::position_seed(start_pos);
        let Ok(models) = self
            .client
            .client_pack
            .render
            .model_catalog
            .collect_seeded(state, seed)
        else {
            return;
        };
        // Baked models live at stable addresses until the pack is replaced.
        // Keep multipart order and duplicates: both affect the emitted vertices.
        let mut cache = self.client.falling_vertices.borrow_mut();
        let entries = cache.entry(state).or_default();
        let index = entries.iter().position(|(ptrs, _)| {
            ptrs.iter()
                .copied()
                .eq(models.iter().map(|(_, m)| *m as *const _ as usize))
        });
        let index = index.unwrap_or_else(|| {
            let mut vertices = Vec::new();
            self.block_model_vertices(state, seed, glam::Mat4::IDENTITY, 0, false, &mut vertices);
            // Preserve the original coordinates, including signed zero, rather
            // than composing an identity transform with the frame's translation.
            let positions = models.iter().flat_map(|(_, model)| {
                model
                    .faces
                    .iter()
                    .filter(|face| {
                        self.client
                            .client_pack
                            .layer_names
                            .get(&face.layer)
                            .is_some_and(|name| self.client.gui.atlas.sprites.contains_key(name))
                    })
                    .flat_map(|face| face.quad.positions)
            });
            for (vertex, pos) in vertices.iter_mut().zip(positions) {
                vertex.pos = pos;
            }
            let ptrs = models
                .iter()
                .map(|(_, m)| *m as *const _ as usize)
                .collect();
            entries.push((ptrs, vertices));
            entries.len() - 1
        });
        let start = out.len();
        out.extend_from_slice(&entries[index].1);
        let matrix = glam::Mat4::from_translation(origin);
        for vertex in &mut out[start..] {
            vertex.pos = matrix
                .transform_point3(glam::Vec3::from_array(vertex.pos))
                .to_array();
            vertex.light = light;
        }
    }
}

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;
use sunrise_gameplay_common::game::entity_common::EntityCommonGameExt1 as _;
