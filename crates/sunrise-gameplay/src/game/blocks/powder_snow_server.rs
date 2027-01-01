use crate::game::ServerGame;
use sunrise_core::position::BlockPos;
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::powder_snow::extinguish_pitch;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::Who;

impl ServerGame<'_> {
    /// Entity.playEntityOnFireExtinguishedSound
    pub(in crate::game) fn extinguish_sound(&mut self, at: [f64; 3]) {
        let pitch = extinguish_pitch(&mut self.server.effect_rng);
        self.server_play_sound("minecraft:entity.generic.extinguish_fire", at, 0.7, pitch);
    }
    /// `PowderSnowBlock.entityInside` (runBefore EXTINGUISH) for a burning player.
    pub(in crate::game) fn powder_snow_melt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
    ) {
        let at = [pos.x, pos.y, pos.z];
        if !self.may_interact_at(lp, pos) {
            return;
        }
        self.with_level(lp, |b, level, ticks| {
            b.destroy_block(level, ticks, pos, false)
        });
        let _ = self.server_process_level_events(lp);
        lp.common.lv.world.modified.insert((at[0] >> 4, at[2] >> 4));
    }
    /// `BucketItem.use` with an empty bucket on powder snow:
    /// `PowderSnowBlock.pickupBlock` (air, level event 2001), the used
    /// statistic, the fill sound, FLUID_PICKUP, `ItemUtils.createFilledResult`
    /// and the filled_bucket trigger.
    pub(in crate::game) fn pick_up_powder_snow(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Result<()> {
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let creative = lp.common.pl.creative;
        let picked = self.with_level(lp, |b, level, ticks| {
            b.bucket_pickup(level, ticks, at, creative)
        });
        self.server_process_level_events(lp)?;
        let Some(filled) = picked else {
            return Ok(());
        };
        lp.common
            .lv
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
        self.award_stat(lp, "used", "minecraft:bucket", 1);
        if let Some(eye) = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z])
        {
            self.server_play_sound("minecraft:item.bucket.fill_powder_snow", eye, 1.0, 1.0);
        }
        self.post_block_game_event(lp, "minecraft:fluid_pickup", pos, Some(Who::Player), None);
        let filled = ItemStack::new(filled, 1);
        self.filled_result(lp, filled.clone());
        self.trigger_item(lp, "minecraft:filled_bucket", &filled);
        self.swing_arm(lp);
        Ok(())
    }
    /// `Entity.applyEffectsFromBlocks`: a burning player in the rain
    /// (`isInRain`) has the fire put out (`clearFire`), with the extinguish
    /// sound that everyone near hears.
    pub(in crate::game::server_side) fn rain_extinguish_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(player) = lp.common.pl.player.as_ref() else {
            return;
        };
        let (at, top) = (player.position, player.bounds().max_position().y);
        if player.fire_ticks <= 0 || !self.in_rain(lp, at, top) {
            return;
        }
        if let Some(player) = lp.common.pl.player.as_mut() {
            player.fire_ticks = 0;
        }
        self.extinguish_sound([at.x, at.y, at.z]);
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::powder_snow::FilledResultGameExt as _;
