//! A feature placed by a native mod (`LevelRef::place_feature`), as `/place feature` places one:
//! `PlaceCommand.placeFeature` without the command's feedback.
use crate::game::ServerGame;
use mod_api::{LevelRef, PlaceFeatureRefusal};

impl ServerGame<'_> {
    /// `Feature.place` of `feature` at `pos` in the level `level` names: the feature's own report of
    /// success. Blocks it set before reporting `false` are kept, as the command keeps them.
    /// It runs at once: refused with `Unsettled` while an open transaction holds state it could touch.
    pub(in crate::game) fn level_place_feature(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        feature: &str,
        pos: [i32; 3],
    ) -> Result<bool, PlaceFeatureRefusal> {
        self.place_feature_by_id(lp, level, feature, pos, false)
    }

    /// `PlacedFeature.place` of `placed_feature` at `pos` in the level `level` names:
    /// its modifiers from `pos`, then its feature at each position.
    /// `Ok(false)` when no position remains or every feature invocation reports failure.
    /// Refused with `Unsettled` like `level_place_feature`.
    pub(in crate::game) fn level_place_placed_feature(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        placed_feature: &str,
        pos: [i32; 3],
    ) -> Result<bool, PlaceFeatureRefusal> {
        self.place_feature_by_id(lp, level, placed_feature, pos, true)
    }

    /// The refusals and the placement both calls share; `placed` picks the registry.
    fn place_feature_by_id(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        feature: &str,
        pos: [i32; 3],
        placed: bool,
    ) -> Result<bool, PlaceFeatureRefusal> {
        self.in_handle_level(
            lp,
            level,
            PlaceFeatureRefusal::Client,
            PlaceFeatureRefusal::Stale,
            |game, lp| {
                if game.common.transactions.overlaps(lp.common.lv.dim()) {
                    return Err(PlaceFeatureRefusal::Unsettled);
                }
                game.while_suspended(lp, |game, lp| {
                    game.place_feature_now(lp, level, feature, pos, placed)
                })
            },
        )
    }

    fn place_feature_now(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        feature: &str,
        pos: [i32; 3],
        placed: bool,
    ) -> Result<bool, PlaceFeatureRefusal> {
        // `PlaceCommand.checkLoaded` over the feature's chunk and its ring, then the level's own
        // write gate at `pos` (height, a carrier fence).
        let (cx, cz) = (pos[0] >> 4, pos[2] >> 4);
        let ring_loaded = (cx - 1..=cx + 1)
            .all(|x| (cz - 1..=cz + 1).all(|z| lp.common.lv.world.chunks.contains_key(&(x, z))));
        if !ring_loaded || !self.native_level_write_allowed(lp, level, pos) {
            return Err(PlaceFeatureRefusal::NotLoaded);
        }
        // The live features the world installed as it opened, as `/place feature` reads them.
        let known = feature.contains(':')
            && self
                .common
                .res
                .behaviours()
                .live_features()
                .is_some_and(|features| {
                    if placed {
                        features.placed(feature).is_some()
                    } else {
                        features.configured(feature).is_some()
                    }
                });
        if !known {
            return Err(PlaceFeatureRefusal::UnknownFeature);
        }
        let at = sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let answer = self
            .with_level(lp, |b, level, ticks| {
                if placed {
                    b.place_placed_feature(level, ticks, feature, at)
                        .map(|result| result.map_err(|_| PlaceFeatureRefusal::BiomeFilter))
                } else {
                    b.place_feature(level, ticks, feature, at).map(Ok)
                }
            })
            .ok_or(PlaceFeatureRefusal::UnknownFeature)?;
        let _ = self.server_process_level_events(lp);
        answer
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
