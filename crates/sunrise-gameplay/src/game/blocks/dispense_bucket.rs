//! A dispenser emptying a filled bucket, or a mod container item whose `empty_contents` Part
//! empties it.
use super::dispenser::{CLICK, Dispensed, FAIL, Pos, offset};
use crate::game::ServerGame;
use sunrise_core::geometry::Direction;
use sunrise_game_data::Result;
use sunrise_items::items::ItemStack;
use sunrise_world::{fluid::FluidKind, level::BucketContent};

impl ServerGame<'_> {
    /// Whether the dispenser empties `item` as a filled bucket: a bucket of a
    /// mod fluid, or an item with an `empty_contents` Part.
    pub(in crate::game) fn dispenses_as_filled_bucket(&self, item: &str) -> bool {
        sunrise_world::fluid::mod_fluid_of_bucket(item).is_some()
            || self.empty_contents_listens(item)
    }

    /// The filled bucket behaviour: `DispensibleContainerItem.emptyContents`,
    /// asking the item's `empty_contents` Part first. Emptied, the slot gets
    /// the empty bucket; not, the stack is dispensed as an item. A Part that
    /// changed the dispenser's slots while it emptied is refused and undone:
    /// the slots stay as they were and the dispenser fails.
    pub fn dispense_filled_bucket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let slots = |lp: &crate::game::server_side::ServerTurn| {
            let entity = lp.common.lv.world.block_entities.get(&pos);
            entity.map(|entity| entity.slots().to_vec())
        };
        let answer = match self.empty_contents_listens(&stack.item) {
            true => {
                let before = slots(&*lp);
                self.storage_transaction(lp, |game, lp, _| {
                    let answer =
                        game.native_empty_contents_event(lp, Self::pos_of(target), None, &stack);
                    match answer == Some(true) && slots(&*lp) != before {
                        true => Err(()),
                        false => Ok(answer),
                    }
                })
            }
            false => Ok(None),
        };
        let emptied = match answer {
            Err(()) => return Ok((Some(stack), FAIL)),
            Ok(Some(emptied)) => emptied,
            Ok(None) => self.empty_bucket_contents(lp, target, &stack)?,
        };
        if !emptied {
            return Ok((
                self.dispense_default_in_level(lp, pos, facing, stack),
                CLICK,
            ));
        }
        let bucket = ItemStack::new("minecraft:bucket", 1);
        Ok((
            self.consume_with_remainder(lp, pos, facing, stack, bucket),
            CLICK,
        ))
    }

    /// Vanilla's emptying of `stack` into `target`: the fluid or block, the
    /// evaporation smoke and the bucket's mob. False when nothing was placed,
    /// or `stack` holds no contents vanilla knows.
    fn empty_bucket_contents(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Pos,
        stack: &ItemStack,
    ) -> Result<bool> {
        let Some((content, sound, mob)) = sunrise_items::items::bucket_contents(&stack.item) else {
            return Ok(false);
        };
        let target_pos = Self::pos_of(target);
        let emptied = self.with_level(lp, |b, level, ticks| {
            b.bucket_empty(level, ticks, target_pos, None, content, sound, false, false)
        });
        self.server_process_level_events(lp)?;
        if emptied.is_none() {
            return Ok(false);
        }
        if self.dimension_type(lp).water_evaporates
            && matches!(
                content,
                BucketContent::Fluid(FluidKind::Water) | BucketContent::MobWater
            )
        {
            self.evaporation_smoke(lp, [target.0, target.1, target.2]);
        }
        if let Some(kind) = mob {
            // MobBucketItem.checkExtraContent: the mob from the bucket calls
            // out, then ENTITY_PLACE.
            if let Some(id) = self.spawn_mob_at(lp, kind, target, true) {
                self.mob_placed(lp, id, stack)?;
            }
            self.post_block_game_event(
                lp,
                "minecraft:entity_place",
                [target.0, target.1, target.2],
                None,
                None,
            );
        }
        Ok(true)
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;
