//! Powder snow and water cauldrons putting a burning player out: the block
//! change they make is gated on `mayInteract`, and the move that put the fire
//! out plays the extinguish hiss (`Entity.playEntityOnFireExtinguishedSound`).
use crate::game::ServerGame;
use sunrise_core::position::BlockPos;
use sunrise_sim::motion::MotionEvent;
use sunrise_world::registry::BlockStateId;

impl ServerGame<'_> {
    /// `ServerLevel.mayInteract` for the player whose turn it is: a player
    /// under spawn protection or outside the world border may not change the
    /// block (`ServerPlayer.mayInteract`). The fire goes out either way.
    pub(in crate::game) fn may_interact_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: BlockPos,
    ) -> bool {
        lp.common
            .lv
            .border
            .geometry()
            .is_within_bounds(f64::from(pos.x), f64::from(pos.z), 0.0)
            && !lp.pl.action.spawn_protection.is_some_and(|radius| {
                self.common
                    .spawn_protects(radius, lp.common.lv.dim().id(), [pos.x, pos.y, pos.z])
            })
    }
    /// `Entity.applyEffectsFromBlocks` along a server player's moves: the
    /// blocks that put the fire out (`PowderSnowBlock.entityInside`'s
    /// runBefore EXTINGUISH, `LayeredCauldronBlock.entityInside`) change
    /// first, then the hiss plays once, as vanilla plays it when the move
    /// left `wasOnFire && !isOnFire()`.
    pub fn block_extinguish_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        events: &[MotionEvent],
    ) {
        let mut out = false;
        for event in events {
            match event {
                MotionEvent::CauldronExtinguish { pos } => self.cauldron_extinguish(lp, *pos),
                MotionEvent::PowderSnowMelt { pos } => self.powder_snow_melt(lp, *pos),
                _ => continue,
            }
            out = true;
        }
        let at = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        if out && let Some(at) = at {
            self.extinguish_sound(at);
        }
    }
    /// `LayeredCauldronBlock.handleEntityOnFireInside` for a burning player
    /// in the cauldron at `pos` (`mayInteract`): the fill level drops
    /// (`lowerFillLevel`, a `block_change` with no source). A server's
    /// cauldron is the server's.
    pub(in crate::game::server_side) fn cauldron_extinguish(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
    ) {
        if !self.common.is_logical_server() || !self.may_interact_at(lp, pos) {
            return;
        }
        self.cauldron_extinguish_at(lp, pos, lp.common.lv.world.block(pos.x, pos.y, pos.z));
    }

    /// `LayeredCauldronBlock.handleEntityOnFireInside` when the inside pass takes the encountered
    /// state, not a new block read at flush. The caller runs the swept entity's `mayInteract`.
    pub(in crate::game) fn cauldron_extinguish_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        state: BlockStateId,
    ) {
        let at = [pos.x, pos.y, pos.z];
        let registry = self.common.pack.assets.registry;
        let judged = lp.common.lv.world.block(pos.x, pos.y, pos.z);
        let Some(old) = registry
            .state(state)
            .filter(|s| {
                matches!(
                    s.name.as_str(),
                    "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron"
                )
            })
            .cloned()
        else {
            return;
        };
        let Ok(new) = registry.resolve(&sunrise_sim::cauldron::extinguished(&old)) else {
            return;
        };
        let level = |state: &sunrise_world::chunk::BlockState| {
            if matches!(state.name.as_str(), "minecraft:cauldron") {
                0
            } else if state.name == "minecraft:lava_cauldron" {
                3
            } else {
                state
                    .properties
                    .get("level")
                    .and_then(|level| level.parse().ok())
                    .unwrap_or(1)
            }
        };
        let Some(new_state) = registry.state(new).cloned() else {
            return;
        };
        if !self.native_cauldron_level_change_allowed(
            lp,
            pos,
            level(&old),
            level(&new_state),
            "extinguishing",
        ) {
            return;
        }
        // The cauldron level change listener may have changed the block during
        // this call. Earlier inside callbacks are not part of that check.
        if lp.common.lv.world.block(at[0], at[1], at[2]) != judged {
            return;
        }
        if self.level_set(lp, at, new).is_ok() {
            self.post_block_game_event(lp, "minecraft:block_change", at, None, Some(new));
        }
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;
