//! Destroying a mod's own list of blocks as a blast would (`LevelRef::explosion_destroy_blocks`): the
//! explosion's hooks and its block step, without its rays, its entity damage, its packet or its
//! sound. A mod that casts its own rays breaks what they found with it, spread over ticks.
use crate::game::ServerGame;
use mod_api::{EntityRef, ExplosionDestroyError, ExplosionInteraction, LevelRef};
use sunrise_level::fast_hash::FxHashSet;
use sunrise_sim::mobs::DamageKind;

/// Below this radius the reference tells no detonate listener (`ServerExplosion.explode`).
const DETONATE_RADIUS: f32 = 1.0e-5;

impl ServerGame<'_> {
    /// Destroys the blocks at `positions` as the blast `level.explode(source, center, radius, fire,
    /// interaction)` would: `explosion_start` (which may cancel it), `explosion_detonate` with the
    /// positions, then the blast's block step on those left. Positions in chunks that aren't
    /// loaded, or outside the level's height, are skipped and not counted. The number of blocks
    /// destroyed. Refused with `Unsettled` while an open transaction holds state it could touch.
    pub(in crate::game) fn level_explosion_destroy_blocks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        positions: &[[i32; 3]],
        source: Option<EntityRef>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: ExplosionInteraction,
    ) -> Result<u32, ExplosionDestroyError> {
        if !(center.iter().all(|v| v.is_finite()) && radius.is_finite()) {
            return Err(ExplosionDestroyError::InvalidBlast);
        }
        self.in_handle_level(
            lp,
            level,
            ExplosionDestroyError::Unavailable,
            ExplosionDestroyError::Unavailable,
            |game, lp| {
                if game.common.transactions.overlaps(lp.common.lv.dim()) {
                    return Err(ExplosionDestroyError::Unsettled);
                }
                game.while_suspended(lp, |game, lp| {
                    game.destroy_blocks_as_blast(
                        lp,
                        positions,
                        source,
                        center,
                        radius,
                        fire,
                        interaction,
                    )
                })
            },
        )
    }

    fn destroy_blocks_as_blast(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        positions: &[[i32; 3]],
        source: Option<EntityRef>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: ExplosionInteraction,
    ) -> Result<u32, ExplosionDestroyError> {
        let source = match source {
            Some(entity) => Some(
                self.native_explosion_source(lp, entity)
                    .ok_or(ExplosionDestroyError::Unavailable)?,
            ),
            None => None,
        };
        let id = source.map(|(id, _)| id);
        let interaction = self.native_blast_interaction(lp, interaction, id);
        // The blast's source and cause, as `native_explode` sets them, and the enclosing
        // blast's put back after.
        let outer = self.take_blast_state(lp);
        if let Some((id, target)) = source {
            self.attribute_native_blast(lp, id, target);
        }
        let destroyed =
            self.destroy_listed_blocks(lp, positions, center, radius, fire, interaction);
        self.restore_blast_state(lp, outer);
        Ok(destroyed)
    }

    /// The hooks and the block step of `level_explosion_destroy_blocks`, with the blast's state
    /// in place.
    fn destroy_listed_blocks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        positions: &[[i32; 3]],
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: super::explosion::BlockInteraction,
    ) -> u32 {
        let damage_type = sunrise_gameplay_common::game::creatures::damage_type(
            DamageKind::Explosion,
            self.blast_attacker(lp).is_some(),
        );
        let start = self.explosion_start(lp, center, radius, interaction, fire, damage_type);
        if self.explosion_start_cancelled(lp, &start) {
            return 0;
        }
        // The positions in the order given, a repeated one once.
        let mut seen = FxHashSet::with_capacity_and_hasher(positions.len(), Default::default()); // LOOKUP
        let mut targets: Vec<[i32; 3]> = positions
            .iter()
            .copied()
            .filter(|p| seen.insert(*p))
            .collect();
        if radius >= DETONATE_RADIUS
            && mod_api::__private::listened(mod_api::HookId::ExplosionDetonate)
        {
            // This block-only phase has no entity victims; listeners may remove, add or reorder
            // block positions (`ExplosionEvent.Detonate`), and the resulting list is kept in
            // order with multiplicity intact for `interactWithBlocks` and `createFire`.
            self.native_explosion_detonate(
                lp,
                lp.common.lv.dim().id(),
                center,
                &mut targets,
                &mut Vec::new(),
            );
        }
        // Unlike the reference's rays, a mod's list never loads terrain.
        let (min_y, max_y) = (lp.common.lv.world.bottom_y(), lp.common.lv.world.top_y());
        targets.retain(|p| {
            (min_y..max_y).contains(&p[1])
                && lp
                    .common
                    .lv
                    .world
                    .chunks
                    .contains_key(&(p[0] >> 4, p[2] >> 4))
        });
        match self.explosion_block_step(lp, &mut targets, radius, interaction, fire, &start) {
            Ok(hit) => hit as u32,
            Err(error) => {
                log::warn!("explosion_destroy_blocks: {error}");
                0
            }
        }
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
