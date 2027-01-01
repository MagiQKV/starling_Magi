//! Potent sulfur geysers: the tickers `PotentSulfurBlock.getTicker` gives
//! `PotentSulfurBlockEntity` by the block's state. The server's make living
//! entities near the gas nauseous, count a dormant or erupting geyser down to
//! its next change of state and push the entities an eruption throws up. The
//! client's draw the gas clouds and the eruption's plume, play its sound and
//! push the local player, who moves on its own client and not on the server.
use crate::game::ServerGame;
use sunrise_core::{geometry::Aabb, position::BlockPos, random::RandomSource};
use sunrise_game_data::Result;
#[allow(unused_imports)]
pub(in crate::game) use sunrise_gameplay_common::game::potent_sulfur_common::{
    GEYSER_CONTINUOUS_ACTIVE, GEYSER_ERUPTION_ACTIVE,
};
use sunrise_gameplay_common::potent_sulfur::{
    EFFECT_APPLICATION_FREQUENCY_TICKS, EFFECT_DURATION_IN_TICKS, Geyser, geyser_positional,
    launch_area, nearby_living_area,
};
use sunrise_level::potent_sulfur_level::{
    SulfurLevel, can_be_reached_by_noxious_gas, unobstructed_block_count,
};
use sunrise_level::{block_entities::Pos, containers::BlockEntity, effects::EffectInstance};
use sunrise_sim::store::{
    base::EntityBase,
    classes_generated::kind_spec,
    family::Family,
    key::EntityKey,
    occupant::ServerOccupant,
    query::{FamilyTest, KindTest, QueryControl, QueryHit, QueryRoute},
};
use sunrise_world::{level::flags, registry::BlockStateId};

/// The live entities `test` accepts whose box meets `area`, in vanilla's section order.
pub(in crate::game) fn keys_in_area(
    lp: &crate::game::server_side::ServerTurn,
    area: Aabb,
    test: &dyn KindTest,
    out: &mut Vec<EntityKey>,
) {
    out.clear();
    lp.common
        .lv
        .store
        .view()
        .visit(area, QueryRoute::Typed { test, max: 0 }, |hit| {
            if let QueryHit::Occupant(ServerOccupant::Entity(key)) = hit {
                out.push(key);
            }
            QueryControl::Continue
        });
}

impl ServerGame<'_> {
    /// `PotentSulfurBlock.getTicker` on the server, for the block entity at
    /// `pos`: a wet block gives nausea; a dormant one counts down, then gives
    /// nausea; an erupting one pushes entities, then counts down; a continuous
    /// one pushes entities. A dry block has no ticker.
    pub(in crate::game) fn tick_potent_sulfur(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> Result<()> {
        let Some((state, geyser)) = self.common.potent_sulfur_state(&lp.common, pos) else {
            return Ok(());
        };
        match geyser {
            Geyser::Dry => {}
            Geyser::Wet => self.server_nausea_effect_ticker(lp, pos),
            Geyser::Dormant => {
                self.server_waiting_countdown_ticker(lp, pos, state, geyser)?;
                self.server_nausea_effect_ticker(lp, pos);
            }
            Geyser::Erupting => {
                self.launch_entity_ticker(lp, pos);
                self.server_waiting_countdown_ticker(lp, pos, state, geyser)?;
            }
            Geyser::Continuous => self.launch_entity_ticker(lp, pos),
        }
        Ok(())
    }

    /// `PotentSulfurBlockEntity.SERVER_NAUSEA_EFFECT_TICKER`: every 10 ticks,
    /// the living entities near the source block that its gas reaches (at
    /// their eyes) get nausea for 4 seconds.
    pub fn server_nausea_effect_ticker(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        if self.level_data.game_time % EFFECT_APPLICATION_FREQUENCY_TICKS != 0 {
            return;
        }
        let Some(source) = self.common.potent_sulfur_source(&lp.common, pos) else {
            return;
        };
        let area = nearby_living_area(source);
        for player in self
            .fight_players(lp)
            .into_iter()
            .filter(|p| p.alive && p.bounds.intersects(area))
        {
            self.as_fight_player(lp, player.who, |g, lp| {
                g.apply_nausea_effect_to_player(lp, source)
            });
        }
        let mut near = Vec::new();
        keys_in_area(lp, area, &FamilyTest(Family::Mob), &mut near);
        let level = SulfurLevel::new(
            &lp.common.lv.world,
            self.common.res.facts(),
            self.common.collision,
        );
        // The gas reads blocks only, so the mobs it reaches can be found before any gets its effect.
        near.retain(|&key| {
            let (Some(base), Some(mob)) = (
                lp.common.lv.store.base(key),
                lp.common.lv.bodies.mobs.get(key),
            ) else {
                return false;
            };
            let at = base.position();
            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
                && can_be_reached_by_noxious_gas(
                    &level,
                    source,
                    [at.x, at.y + mob.eye_height(), at.z],
                )
        });
        let reached: Vec<_> = near
            .into_iter()
            .filter_map(|key| lp.common.lv.store.base(key).map(|base| base.id.get()))
            .collect();
        for id in reached {
            let mut nausea = EffectInstance::new("nausea", EFFECT_DURATION_IN_TICKS, 0);
            nausea.ambient = true;
            self.add_mob_effect(lp, id, nausea, None);
        }
    }

    /// `PotentSulfurBlockEntity.applyNauseaEffect` on the player acting (a
    /// guest is swapped in as the player) when the gas reaches their eyes;
    /// spectators are not affected.
    pub(in crate::game::server_side) fn apply_nausea_effect_to_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        source: [i32; 3],
    ) {
        if self.common.spectator(&lp.common) {
            return;
        }
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        let eye = [
            p.position.x,
            p.position.y + f64::from(p.dimensions.eye_height),
            p.position.z,
        ];
        let reached = {
            let level = SulfurLevel::new(
                &lp.common.lv.world,
                self.common.res.facts(),
                self.common.collision,
            );
            can_be_reached_by_noxious_gas(&level, source, eye)
        };
        if reached {
            // MobEffectInstance(NAUSEA, 80, 0, true, true).
            let mut nausea = EffectInstance::new("nausea", EFFECT_DURATION_IN_TICKS, 0);
            nausea.ambient = true;
            self.add_player_effect(lp, nausea);
        }
    }

    /// `PotentSulfurBlockEntity.SERVER_WAITING_COUNTDOWN_TICKER`: every second
    /// the countdown runs down; a dormant geyser waits `10 * (water - 1)` plus
    /// 15 to 30, an erupting one `water - 1` plus 1 or 2, and at zero the
    /// block turns erupting (dormant) or dormant (erupting). `state` is the
    /// block state the tick began with.
    pub(in crate::game::server_side) fn server_waiting_countdown_ticker(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        state: BlockStateId,
        geyser: Geyser,
    ) -> Result<()> {
        if self.level_data.game_time % 20 != 0 {
            return Ok(());
        }
        let Some(source) = self.common.potent_sulfur_source(&lp.common, pos) else {
            return Ok(());
        };
        let Some(BlockEntity::PotentSulfur(sulfur)) =
            lp.common.lv.world.block_entities.get_mut(&pos)
        else {
            return Ok(());
        };
        if sulfur.waiting_countdown <= 0 {
            let water_blocks = source[1] - pos.1 - 1;
            let mut positional = geyser_positional(self.common.level.seed, pos);
            sulfur.waiting_countdown = if geyser == Geyser::Dormant {
                10 * (water_blocks - 1)
                    + positional.next_int_between_inclusive(15, 30).unwrap_or(15)
            } else {
                positional.next_int();
                water_blocks - 1 + positional.next_int_between_inclusive(1, 2).unwrap_or(1)
            };
        }
        if sulfur.waiting_countdown > 0 {
            sulfur.waiting_countdown -= 1;
        }
        if sulfur.waiting_countdown != 0 {
            return Ok(());
        }
        let to_set = if geyser == Geyser::Dormant {
            "erupting"
        } else {
            "dormant"
        };
        let registry = self.common.pack.assets.registry;
        let Some(mut next) = registry.state(state).cloned() else {
            return Ok(());
        };
        next.properties
            .insert("potent_sulfur_state".into(), to_set.into());
        let Some(next) = registry.id(&next) else {
            return Ok(());
        };
        let at = BlockPos::new(pos.0, pos.1, pos.2);
        self.with_level(lp, |b, level, ticks| {
            b.set_block(level, ticks, at, next, flags::UPDATE_ALL)
        });
        lp.common.lv.world.modified.insert((pos.0 >> 4, pos.2 >> 4));
        if to_set == "dormant" {
            self.post_block_game_event(
                lp,
                "minecraft:block_deactivate",
                [pos.0, pos.1, pos.2],
                None,
                Some(state),
            );
        }
        self.server_process_level_events(lp)
    }

    /// `PotentSulfurBlockEntity.LAUNCH_ENTITY_TICKER` on the server: mobs, items,
    /// primed TNT, projectiles, boats and minecarts in the geyser's column with less than
    /// `0.3 + 0.1 * water` upward speed get 0.2 more, unless they ride
    /// something or are of a type geysers do not move. Players are moved by
    /// their own client.
    pub(in crate::game::server_side) fn launch_entity_ticker(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        let Some(source) = self.common.potent_sulfur_source(&lp.common, pos) else {
            return;
        };
        let water_blocks = source[1] - pos.1 - 1;
        let level = SulfurLevel::new(
            &lp.common.lv.world,
            self.common.res.facts(),
            self.common.collision,
        );
        let height = unobstructed_block_count(&level, [pos.0, pos.1 + 1, pos.2], water_blocks);
        let area = launch_area(pos, height);
        let limit = f64::from(0.3f32) + f64::from(water_blocks) * 0.1;
        let push = f64::from(0.2f32);
        let launched = |base: &EntityBase| {
            matches!(
                kind_spec(base.kind).map(|spec| spec.family),
                Some(
                    Family::Mob
                        | Family::Item
                        | Family::Tnt
                        | Family::Projectile
                        | Family::Boat
                        | Family::Cart
                )
            )
        };
        let mut near = Vec::new();
        keys_in_area(lp, area, &launched, &mut near);
        let tags = self.items().entity_type_tags.clone();
        for key in near {
            let Some(base) = lp.common.lv.store.base(key) else {
                continue;
            };
            let velocity_y = base.velocity.y;
            let mut lowers_fall = false;
            let launches = if kind_spec(base.kind).map(|spec| spec.family) == Some(Family::Mob) {
                let Some(mob) = lp.common.lv.bodies.mobs.get(key) else {
                    continue;
                };
                if !sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                    .is_some_and(|s| s.alive())
                {
                    continue;
                }
                let fall_distance = base.fall_distance;
                // Entity.checkFallDistanceAccumulation.
                lowers_fall = velocity_y > -0.5 && fall_distance > 1.0;
                !lp.common
                    .lv
                    .store
                    .riding()
                    .is_passenger(ServerOccupant::Entity(key))
                    && !tags.has_bit(
                        mob.kind.flags.entity_tag_slot,
                        sunrise_items::items::EntityTypeTags::NOT_AFFECTED_BY_GEYSERS,
                    )
                    && velocity_y < limit
            } else {
                velocity_y < limit
            };
            if !lowers_fall && !launches {
                continue;
            }
            let mut edit = self.edit_server(lp);
            let Some((mut actor, _)) = edit.turn_view(key) else {
                continue;
            };
            if lowers_fall {
                actor.set_fall_distance(1.0);
            }
            if launches {
                actor.velocity_mut().y += push;
            }
            drop(edit);
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;
