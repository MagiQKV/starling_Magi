//! Building golems from blocks (`CarvedPumpkinBlock.trySpawnGolem`): a carved
//! pumpkin or jack o'lantern on two snow blocks makes a snow golem, and on a
//! T of four iron blocks (arms along X or Z, nothing beside the legs) an iron
//! golem. Players placing the pumpkin and dispensers share it.
use crate::game::ServerGame;
use crate::game::server_side::lan_entities::commit_next_entity_id;
use sunrise_game_data::Result;
use sunrise_sim::block_pattern::{
    IRON_GOLEM_BASE, IRON_GOLEM_FULL, SNOW_GOLEM_BASE, SNOW_GOLEM_FULL,
};
use sunrise_sim::mobs::mob_synced_ref;

impl ServerGame<'_> {
    pub(in crate::game) fn golem_block(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        p: [i32; 3],
    ) -> &str {
        let state = lp.common.lv.world.block(p[0], p[1], p[2]);
        &self.common.res.facts().get(state).name
    }
    /// `CarvedPumpkinBlock.PUMPKINS_PREDICATE`: a carved pumpkin or jack o'lantern, or a block of
    /// `sunrise:golem_heads`, which adds to the two and leaves them hard-coded; an empty tag is
    /// vanilla. The snow, iron and copper patterns, `can_spawn_golem` and the dispenser all ask it.
    pub(in crate::game::server_side) fn is_golem_head(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        p: [i32; 3],
    ) -> bool {
        let name = self.golem_block(lp, p);
        matches!(
            name,
            "minecraft:carved_pumpkin" | "minecraft:jack_o_lantern"
        ) || self
            .items()
            .block_tags
            .get("sunrise:golem_heads")
            .is_some_and(|t| t.contains(name))
    }
    /// The blocks of the golem completed at `head` and its spawn base
    /// (`BlockPattern.find`), snow golems first: the snow column
    /// (`SNOW_GOLEM_FULL`: "^", "#", "#") spawns at its bottom, the iron T
    /// (`IRON_GOLEM_FULL`: "~^~", "###", "~#~") under its head. The blocks
    /// come column by column, top first, as `clearPatternBlocks` visits them.
    /// With `base`, `SNOW_GOLEM_BASE` and `IRON_GOLEM_BASE` take any block
    /// where the head will go, as `canSpawnGolem` checks before it is there.
    pub(in crate::game::server_side) fn find_golem(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        head: [i32; 3],
        base: bool,
    ) -> Option<(&'static str, Vec<[i32; 3]>, [i32; 3])> {
        let air = |p: [i32; 3]| {
            self.common
                .res
                .facts()
                .is_air(lp.common.lv.world.block(p[0], p[1], p[2]))
        };
        let snow = |c: char, p: [i32; 3]| match c {
            '^' => self.is_golem_head(lp, p),
            _ => self.golem_block(lp, p) == "minecraft:snow_block",
        };
        let iron = |c: char, p: [i32; 3]| match c {
            '^' => self.is_golem_head(lp, p),
            '#' => self.golem_block(lp, p) == "minecraft:iron_block",
            _ => air(p),
        };
        let (snow_pattern, iron_pattern) = if base {
            (SNOW_GOLEM_BASE, IRON_GOLEM_BASE)
        } else {
            (SNOW_GOLEM_FULL, IRON_GOLEM_FULL)
        };
        if let Some(m) = snow_pattern.find(head, snow) {
            return Some(("minecraft:snow_golem", m.front_cells(), m.block(0, 2, 0)));
        }
        let m = iron_pattern.find(head, iron)?;
        Some(("minecraft:iron_golem", m.front_cells(), m.block(1, 2, 0)))
    }
    /// `CarvedPumpkinBlock.canSpawnGolem`: a snow or iron golem base, or a
    /// copper block (`#minecraft:copper`) below.
    pub(in crate::game::server_side) fn can_spawn_golem(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        head: [i32; 3],
    ) -> bool {
        self.find_golem(lp, head, true).is_some() || self.copper_golem_base(lp, head)
    }
    /// The copper golem pattern ("^", "#"): a block of `#minecraft:copper` under the head.
    pub(in crate::game) fn copper_golem_base(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        head: [i32; 3],
    ) -> bool {
        let below = [head[0], head[1] - 1, head[2]];
        let name = self.golem_block(lp, below);
        self.common
            .res
            .items()
            .block_tags
            .get("minecraft:copper")
            .is_some_and(|t| t.contains(name))
    }
    /// `CarvedPumpkinBlock.trySpawnGolem`, after a pumpkin was placed.
    pub(in crate::game::server_side) fn check_golem_spawn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        head: [i32; 3],
    ) -> Result<()> {
        if !self.is_golem_head(lp, head) {
            return Ok(());
        }
        let Some((kind, blocks, base)) = self.find_golem(lp, head, false) else {
            return self.try_spawn_copper_golem(lp, head);
        };
        // CarvedPumpkinBlock.spawnGolemInWorld
        self.clear_pattern_blocks(lp, &blocks)?;
        let at = [
            f64::from(base[0]) + 0.5,
            f64::from(base[1]) + 0.05,
            f64::from(base[2]) + 0.5,
        ];
        let id = self.create_triggered(lp, kind, at, 0.0);
        // CarvedPumpkinBlock.trySpawnGolem: setPlayerCreated(true) on the iron golem.
        if kind == "minecraft:iron_golem"
            && let Some(id) = id
            && let Some(key) = self.mob_key_by_id(lp, id)
        {
            self.with_mob_synced(lp, key, |w| {
                if let Some(species) = w.species_mut() {
                    species.set_player_created(true);
                }
            });
        }
        if let Some(key) = id.and_then(|id| self.mob_key_by_id(lp, id)) {
            self.lan_add_joined(lp, key);
        }
        self.trigger_summoned(lp, id, 5.0);
        self.update_pattern_blocks(lp, &blocks)
    }
    /// The copper golem (`CarvedPumpkinBlock.trySpawnGolem`, after the snow
    /// and iron golems): both blocks clear, the golem appears where the
    /// pumpkin was, the copper block becomes the matching copper chest facing
    /// the pumpkin's way (`replaceCopperBlockWithChest`, flags 2) and the
    /// golem takes the block's weathering (`CopperGolem.spawn`).
    pub(in crate::game) fn try_spawn_copper_golem(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        head: [i32; 3],
    ) -> Result<()> {
        if !self.copper_golem_base(lp, head) {
            return Ok(());
        }
        let below = [head[0], head[1] - 1, head[2]];
        let copper = lp.common.lv.world.block(below[0], below[1], below[2]);
        let pumpkin = lp.common.lv.world.block(head[0], head[1], head[2]);
        let registry = self.common.pack.assets.registry;
        let facing = registry
            .state(pumpkin)
            .and_then(|s| s.properties.get("facing").cloned())
            .unwrap_or_else(|| "north".into());
        let base = self
            .golem_block(lp, below)
            .trim_start_matches("minecraft:")
            .trim_start_matches("waxed_");
        let weather = ["exposed", "weathered", "oxidized"]
            .iter()
            .position(|w| base.starts_with(w))
            .map_or(0, |i| i as u8 + 1);
        let cells = [head, below];
        self.clear_pattern_blocks(lp, &cells)?;
        let at = [
            f64::from(head[0]) + 0.5,
            f64::from(head[1]) + 0.05,
            f64::from(head[2]) + 0.5,
        ];
        let id = self.create_triggered(lp, "minecraft:copper_golem", at, 0.0);
        if let Some(id) = id
            && let Some(m) = self.mob_object_mut(lp, id)
        {
            m.extra.variant = weather;
        }
        if let Some(key) = id.and_then(|id| self.mob_key_by_id(lp, id)) {
            self.lan_add_joined(lp, key);
        }
        self.trigger_summoned(lp, id, 5.0);
        self.update_pattern_blocks(lp, &cells)?;
        let direction = match facing.as_str() {
            "south" => sunrise_core::geometry::Direction::South,
            "west" => sunrise_core::geometry::Direction::West,
            "east" => sunrise_core::geometry::Direction::East,
            _ => sunrise_core::geometry::Direction::North,
        };
        let pos = sunrise_core::position::BlockPos::new(below[0], below[1], below[2]);
        let chest = self.with_level(lp, |b, level, ticks| {
            b.copper_chest_from_block(level, ticks, copper, direction, pos)
        });
        if let Some(chest) = chest {
            self.with_level(lp, |b, level, ticks| {
                b.set_block(level, ticks, pos, chest, 2)
            });
            if let Some(entity) = sunrise_level::containers::BlockEntity::for_block(
                &self.common.res.facts().get(chest).name,
            ) {
                lp.common
                    .lv
                    .world
                    .block_entities
                    .insert((below[0], below[1], below[2]), entity);
            }
        }
        if let Some(id) = id {
            let at = self
                .mob_and_base(lp, id)
                .map(|(_, _, base)| base.position());
            if let Some(p) = at {
                self.server_play_sound(
                    "minecraft:entity.copper_golem.spawn",
                    [p.x, p.y, p.z],
                    1.0,
                    1.0,
                );
            }
        }
        self.server_process_level_events(lp)
    }
    /// SUMMONED_ENTITY for each player whose box is within `reach` blocks of
    /// the built mob's box (the local player here): 5 for golems
    /// (`CarvedPumpkinBlock.spawnGolemInWorld`), 50 for the wither
    /// (`WitherSkullBlock.checkSpawn`).
    pub(in crate::game) fn trigger_summoned(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: Option<u32>,
        reach: f64,
    ) {
        let Some((key, built, base)) = id
            .and_then(|id| self.mob_and_base(lp, id))
            .map(|(key, m, base)| (key, m.clone(), *base))
        else {
            return;
        };
        let me = self.player_entity_for(lp, "minecraft:summoned_entity");
        let half = f64::from(built.width()) / 2.0;
        let height = f64::from(built.height());
        let [x, y, z] = me.position;
        let p = base.position();
        // The player's box is 0.6 wide and 1.8 tall.
        let near = x + 0.3 >= p.x - half - reach
            && x - 0.3 <= p.x + half + reach
            && y + 1.8 >= p.y - reach
            && y <= p.y + height + reach
            && z + 0.3 >= p.z - half - reach
            && z - 0.3 <= p.z + half + reach;
        if near {
            let synced =
                mob_synced_ref(&lp.common.lv.store, key).expect("live mob has stored synced slots");
            let view = self.mob_entity(lp, &built, &base, synced);
            self.trigger_entity(lp, "minecraft:summoned_entity", "entity", &view);
        }
    }
    /// Whether placing a golem head at `head` completes a golem.
    pub(in crate::game::server_side) fn completes_golem(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        head: [i32; 3],
    ) -> bool {
        self.find_golem(lp, head, true).is_some() || self.copper_golem_base(lp, head)
    }
    /// `Level.setBlock` of the golem head `state` at `head`, then
    /// `CarvedPumpkinBlock.onPlace`. When the head completes a golem, onPlace
    /// builds it inside setBlock and the spot is air again by the time
    /// setBlock would update neighbours, so it skips them.
    pub(in crate::game::server_side) fn set_golem_head(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        head: [i32; 3],
        state: sunrise_world::registry::BlockStateId,
    ) -> Result<()> {
        if self.completes_golem(lp, head) {
            let at = sunrise_core::position::BlockPos::new(head[0], head[1], head[2]);
            self.with_level(lp, |b, level, ticks| {
                b.set_block(level, ticks, at, state, 2 | 16)
            });
            self.server_process_level_events(lp)?;
        } else {
            self.level_set(lp, head, state)?;
        }
        self.check_golem_spawn(lp, head)
    }
    /// `EntityType.create(level, TRIGGERED)` and `snapTo`: a built golem or
    /// wither has no spawn finalization and draws nothing from the level.
    pub(in crate::game) fn create_triggered(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        at: [f64; 3],
        yaw: f32,
    ) -> Option<u32> {
        let t = self.common.res.mob_types().get(kind).cloned()?;
        let id = commit_next_entity_id(&mut self.server.next_entity);
        // `LivingEntity.<init>`: the mob's own random draws its UUID first.
        let (own, uuid) = sunrise_sim::mobs::living_random();
        let mut mob = sunrise_sim::mobs::Mob::with_random(t, yaw, own);
        mob.head_yaw = yaw;
        mob.body_yaw = yaw;
        let mut old = mob.server_old();
        old.yaw = yaw;
        old.body_yaw = yaw;
        old.head_yaw = yaw;
        mob.set_server_old(old);
        let new_mob = Self::unadmitted_mob(
            id,
            uuid,
            sunrise_core::geometry::Vec3::new(at[0], at[1], at[2]),
            mob,
        )?;
        self.admit_new_mob(lp, new_mob.base, new_mob.cold, new_mob.mob);
        Some(id)
    }
    /// `CarvedPumpkinBlock.clearPatternBlocks`: every cell of the match
    /// becomes air (flags 2) with its destroy event (2001).
    pub(in crate::game) fn clear_pattern_blocks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        cells: &[[i32; 3]],
    ) -> Result<()> {
        let air = lp.common.lv.world.air;
        let capture = self
            .captures_placement(LevelKey::of(&lp.common.lv))
            .then(|| self.level_ref(self.lend_epoch(), lp.common.lv.dim().key()));
        for &p in cells {
            let state = lp.common.lv.world.block(p[0], p[1], p[2]);
            let pos = sunrise_core::position::BlockPos::new(p[0], p[1], p[2]);
            let event = sunrise_world::level::LevelEvent::LevelEvent {
                id: 2001,
                pos,
                data: state.0 as i32,
                source: None,
            };
            if let Some(level) = capture {
                use super::journal_level_write::JournalLevelWrite;
                use sunrise_gameplay_common::game::transactions::After;
                use sunrise_world::level::ticks::PlacementEffect;
                if let Some(mut writer) = JournalLevelWrite::new(lp, self, level) {
                    writer.write_block(p, air, 2);
                }
                self.after_commit(
                    lp,
                    After::PlacementEffect(Box::new(PlacementEffect::LevelEvent(event))),
                );
            } else {
                self.with_level(lp, |b, level, ticks| b.set_block(level, ticks, pos, air, 2));
                lp.common.lv.level_events.push(event);
            }
        }
        if capture.is_some() {
            Ok(())
        } else {
            self.server_process_level_events(lp)
        }
    }
    /// `CarvedPumpkinBlock.updatePatternBlocks`: neighbours of every cell
    /// hear that air arrived.
    pub(in crate::game) fn update_pattern_blocks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        cells: &[[i32; 3]],
    ) -> Result<()> {
        let air = lp.common.lv.world.air;
        for &p in cells {
            let pos = sunrise_core::position::BlockPos::new(p[0], p[1], p[2]);
            self.with_level(lp, |b, level, ticks| {
                b.update_neighbors_at(level, ticks, pos, b.block(air))
            });
        }
        self.server_process_level_events(lp)
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_gameplay_common::game::tables::GameItems as _;
use sunrise_gameplay_common::game::transactions::{LevelKey, TransactionsGameExt as _};

#[cfg(test)]
pub(in crate::game) mod tests {
    use std::collections::HashMap;
    use sunrise_sim::block_pattern::{
        BlockPattern, IRON_GOLEM_BASE, IRON_GOLEM_FULL, SNOW_GOLEM_BASE, SNOW_GOLEM_FULL,
    };

    /// `BlockPattern.find` over `blocks` (anything else is air): the cells of
    /// the match, column by column, top first.
    fn find(
        pattern: BlockPattern,
        head: [i32; 3],
        blocks: &[([i32; 3], char)],
    ) -> Option<Vec<[i32; 3]>> {
        let world: HashMap<_, _> = blocks.iter().copied().collect();
        let at = |p: [i32; 3]| world.get(&p).copied().unwrap_or('~');
        let m = pattern.find(head, |c, p| at(p) == c)?;
        Some(m.front_cells())
    }

    #[test]
    fn a_snow_golem_column_counts_upright_lying_and_upside_down() {
        let head = [5, 64, 5];
        for step in [
            [0, -1, 0],
            [1, 0, 0],
            [-1, 0, 0],
            [0, 0, 1],
            [0, 0, -1],
            [0, 1, 0],
        ] {
            let at = |n: i32| [0, 1, 2].map(|i| head[i] + step[i] * n);
            let blocks = [(at(0), '^'), (at(1), '#'), (at(2), '#')];
            assert_eq!(
                find(SNOW_GOLEM_FULL, head, &blocks),
                Some(vec![at(0), at(1), at(2)]),
                "snow blocks going {step:?} from the head"
            );
        }
    }

    #[test]
    fn a_bent_or_short_snow_column_is_no_golem() {
        let head = [0, 0, 0];
        let bent = [(head, '^'), ([0, -1, 0], '#'), ([1, -1, 0], '#')];
        assert_eq!(find(SNOW_GOLEM_FULL, head, &bent), None);
        assert_eq!(
            find(SNOW_GOLEM_FULL, head, &[(head, '^'), ([0, -1, 0], '#')]),
            None
        );
    }

    #[test]
    fn an_iron_golem_t_counts_lying_on_its_back() {
        // Head at the origin, body along +x, arms along z, all at y 0.
        let head = [0, 0, 0];
        let blocks = [
            (head, '^'),
            ([1, 0, -1], '#'),
            ([1, 0, 0], '#'),
            ([1, 0, 1], '#'),
            ([2, 0, 0], '#'),
        ];
        let cells = find(IRON_GOLEM_FULL, head, &blocks).expect("a lying iron golem");
        // Column 1, rows 0 to 2: the head, the body and the legs.
        assert_eq!(&cells[3..6], &[[0, 0, 0], [1, 0, 0], [2, 0, 0]]);
        let mut arms_out = blocks.to_vec();
        arms_out.push(([2, 0, 1], '#'));
        assert_eq!(
            find(IRON_GOLEM_FULL, head, &arms_out),
            None,
            "a block beside the legs"
        );
    }

    #[test]
    fn the_base_patterns_ignore_the_head() {
        // canSpawnGolem checks the base patterns before the head is there: the
        // head's cell (' ' in the pattern) takes any block.
        let snow = [([0, -1, 0], '#'), ([0, -2, 0], '#')];
        assert_eq!(
            find(SNOW_GOLEM_BASE, [0, 0, 0], &snow),
            Some(vec![[0, 0, 0], [0, -1, 0], [0, -2, 0]])
        );
        assert_eq!(find(SNOW_GOLEM_FULL, [0, 0, 0], &snow), None);
        let iron = [
            ([-1, 0, 0], '#'),
            ([0, 0, 0], '#'),
            ([1, 0, 0], '#'),
            ([0, -1, 0], '#'),
        ];
        assert!(find(IRON_GOLEM_BASE, [0, 1, 0], &iron).is_some());
        assert_eq!(find(IRON_GOLEM_FULL, [0, 1, 0], &iron), None);
    }

    #[test]
    fn the_first_corner_of_the_search_cube_wins() {
        // There is no snow at the head, so the corners x fastest, then y, then
        // z decide: the column one step along +x is the one taken.
        let column = |c: [i32; 3]| {
            [
                (c, '^'),
                ([c[0], c[1] - 1, c[2]], '#'),
                ([c[0], c[1] - 2, c[2]], '#'),
            ]
        };
        let blocks: Vec<_> = [column([1, 0, 0]), column([0, 1, 0]), column([0, 0, 1])].concat();
        assert_eq!(
            find(SNOW_GOLEM_FULL, [0, 0, 0], &blocks),
            Some(vec![[1, 0, 0], [1, -1, 0], [1, -2, 0]])
        );
    }

    #[test]
    fn forwards_then_up_in_direction_order_picks_the_column() {
        // One head with a snow block below it and along both z ways. Every
        // `up` is tried for one `forwards` before the next forwards, in
        // Direction order and never along `forwards`: down's first usable up
        // is north, so the +z column is the match, not the column below (up,
        // under forwards north) nor the one along -z (south, later).
        let head = [0, 0, 0];
        let blocks = [
            (head, '^'),
            ([0, -1, 0], '#'),
            ([0, -2, 0], '#'),
            ([0, 0, 1], '#'),
            ([0, 0, 2], '#'),
            ([0, 0, -1], '#'),
            ([0, 0, -2], '#'),
        ];
        assert_eq!(
            find(SNOW_GOLEM_FULL, head, &blocks),
            Some(vec![[0, 0, 0], [0, 0, 1], [0, 0, 2]])
        );
    }
}

#[cfg(test)]
mod golem_heads_tests {
    use crate::game::{ServerGame, native_entity_refs::tests::with_game};
    use std::sync::Arc;
    use sunrise_gameplay_common::game::{GameGameExt1 as _, tables::GameItems as _};
    use sunrise_level::chunk::Chunk;

    const HEAD: &str = "minecraft:gold_block";

    fn set_tag(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        members: &[&str],
    ) {
        Arc::make_mut(game.server_items.as_mut().unwrap())
            .block_tags
            .insert(
                "sunrise:golem_heads".into(),
                members.iter().map(|m| (*m).to_owned()).collect(),
            );
        game.refresh_infiniburn(lp);
    }

    /// A game with one empty chunk and `members` as the tag.
    fn with_heads(
        members: &[&str],
        test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn),
    ) {
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                game.server_items = Some(Arc::new(game.items().clone()));
                set_tag(game, lp, members);
                test(game, lp);
            });
        });
    }

    fn put(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [i32; 3],
        name: &str,
    ) {
        let state = game.pack.assets.registry.default_state(name).unwrap();
        game.level_set(lp, at, state).unwrap();
    }

    fn built(lp: &crate::game::server_side::ServerTurn, kind: &str) -> bool {
        let lv = &lp.common.lv;
        lv.bodies.mobs.iter().any(|(key, m)| {
            m.kind.id == kind && lv.store.base(key).is_some_and(|b| !b.is_removed())
        })
    }

    fn head_stands(
        game: &ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
        at: [i32; 3],
    ) -> bool {
        game.golem_block(lp, at) == HEAD
    }

    /// The snow column, the iron T and the copper block, each completed by the head at `top`.
    fn build_all(game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn) {
        put(game, lp, [2, 64, 2], "minecraft:snow_block");
        put(game, lp, [2, 65, 2], "minecraft:snow_block");
        put(game, lp, [2, 66, 2], HEAD);
        for at in [[8, 64, 8], [8, 65, 8], [7, 65, 8], [9, 65, 8]] {
            put(game, lp, at, "minecraft:iron_block");
        }
        put(game, lp, [8, 66, 8], HEAD);
        put(game, lp, [13, 64, 13], "minecraft:copper_block");
        put(game, lp, [13, 65, 13], HEAD);
    }

    #[test]
    #[ignore = "daily"]
    fn a_tagged_block_on_snow_iron_and_copper_builds_each_golem() {
        with_heads(&[HEAD], |game, lp| {
            build_all(game, lp);
            assert!(built(lp, "minecraft:snow_golem"));
            assert!(built(lp, "minecraft:iron_golem"));
            assert!(built(lp, "minecraft:copper_golem"));
            assert!(!head_stands(game, lp, [2, 66, 2]));
            assert!(!head_stands(game, lp, [8, 66, 8]));
            assert!(!head_stands(game, lp, [13, 65, 13]));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_empty_tag_builds_nothing() {
        with_heads(&[], |game, lp| {
            build_all(game, lp);
            for kind in ["snow_golem", "iron_golem", "copper_golem"] {
                assert!(!built(lp, &format!("minecraft:{kind}")));
            }
            assert!(head_stands(game, lp, [2, 66, 2]));
            assert!(head_stands(game, lp, [8, 66, 8]));
            assert!(head_stands(game, lp, [13, 65, 13]));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_reload_that_removes_the_block_from_the_tag_stops_it_building() {
        with_heads(&[HEAD], |game, lp| {
            put(game, lp, [2, 64, 2], "minecraft:snow_block");
            put(game, lp, [2, 65, 2], "minecraft:snow_block");
            put(game, lp, [2, 66, 2], HEAD);
            assert!(built(lp, "minecraft:snow_golem"));
            let keys: Vec<_> = lp.common.lv.bodies.mobs.iter().map(|(k, _)| k).collect();
            for key in keys {
                game.edit_server(lp)
                    .remove(key, sunrise_sim::store::base::RemovalReason::Discarded);
            }

            set_tag(game, lp, &[]);
            put(game, lp, [2, 64, 2], "minecraft:snow_block");
            put(game, lp, [2, 65, 2], "minecraft:snow_block");
            put(game, lp, [2, 66, 2], HEAD);
            assert!(!built(lp, "minecraft:snow_golem"));
            assert!(head_stands(game, lp, [2, 66, 2]));
        });
    }
}
