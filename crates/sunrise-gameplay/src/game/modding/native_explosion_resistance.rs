//! Explosion resistance reads for server mods: what a blast a mod could set off would meet in one
//! cell or many, by the rule its rays use (`Game::cell_explosion_resistance`), without exploding
//! anything.
use super::explosion::PartAnswers;
use mod_api::{
    EntityRef, ExplosionInteraction, ExplosionResistance, LevelRef, ResistanceCells,
    ResistanceCellsError,
};
use sunrise_sim::mobs::DamageKind;

impl crate::game::ServerGame<'_> {
    /// The resistance the blast `level.explode(source, center, radius, fire, interaction)` would
    /// meet in the cell at `pos`. `Unavailable` for a stale level or source, a chunk that isn't
    /// loaded or an unknown state.
    pub(in crate::game) fn level_explosion_resistance(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        source: Option<EntityRef>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: ExplosionInteraction,
    ) -> Option<ExplosionResistance> {
        let blast = Blast {
            source,
            center,
            radius,
            fire,
            interaction,
        };
        self.explosion_resistances_of(lp, level, [pos].into_iter(), 1, &blast, None)
            .ok()
            .map(|out| out[0])
    }

    /// `level_explosion_resistance` for every cell of `cells`, in its order. Refused, with
    /// nothing read, for an inverted area or more than `ResistanceCells::MAX` cells.
    pub(in crate::game) fn level_explosion_resistances(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        cells: &ResistanceCells,
        source: Option<EntityRef>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: ExplosionInteraction,
    ) -> Result<Vec<ExplosionResistance>, ResistanceCellsError> {
        let count = cell_count(cells)?;
        let blast = Blast {
            source,
            center,
            radius,
            fire,
            interaction,
        };
        let mut answers = PartAnswers::default();
        let started = std::time::Instant::now();
        let out = match cells {
            ResistanceCells::Box { min, max } => {
                let positions = (min[1]..=max[1]).flat_map(move |y| {
                    (min[2]..=max[2]).flat_map(move |z| (min[0]..=max[0]).map(move |x| [x, y, z]))
                });
                self.explosion_resistances_of(
                    lp,
                    level,
                    positions,
                    count,
                    &blast,
                    Some(&mut answers),
                )?
            }
            ResistanceCells::Columns {
                columns,
                min_y,
                max_y,
            } => {
                let (min_y, max_y) = (*min_y, *max_y);
                let positions = columns
                    .iter()
                    .flat_map(move |&(x, z)| (min_y..=max_y).map(move |y| [x, y, z]));
                self.explosion_resistances_of(
                    lp,
                    level,
                    positions,
                    count,
                    &blast,
                    Some(&mut answers),
                )?
            }
            _ => unreachable!("ResistanceCells: unhandled variant"),
        };
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        if self
            .common
            .options
            .spikes
            .is_some_and(|threshold| ms > threshold)
        {
            // java-string: spike diagnostic log, not vanilla text
            log::info!("Sunrise: slow mod explosion resistance read {ms:.1} ms ({count} cells)");
        }
        Ok(out)
    }

    /// The resistance `blast` meets in each of the `count` cells of `positions`, in the handle's level, entered when parked. The blast's
    /// source and cause are set as `native_explode` sets them while the cells are read, and the
    /// enclosing blast's are put back after.
    fn explosion_resistances_of(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        positions: impl Iterator<Item = [i32; 3]>,
        count: usize,
        blast: &Blast,
        answers: Option<&mut PartAnswers>,
    ) -> Result<Vec<ExplosionResistance>, ResistanceCellsError> {
        let mut out = Vec::new();
        out.try_reserve_exact(count)
            .map_err(|_| ResistanceCellsError::Overflow)?;
        let read = self.in_handle_level(lp, level, (), (), |game, lp| {
            game.read_explosion_resistances(lp, positions, count, blast, answers, &mut out);
            Ok(())
        });
        if read.is_err() {
            out.resize(count, ExplosionResistance::Unavailable);
        }
        Ok(out)
    }

    /// `explosion_resistances_of` in the installed level.
    fn read_explosion_resistances(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        positions: impl Iterator<Item = [i32; 3]>,
        count: usize,
        blast: &Blast,
        mut answers: Option<&mut PartAnswers>,
        out: &mut Vec<ExplosionResistance>,
    ) {
        let source = match blast.source {
            Some(entity) => match self.native_explosion_source(lp, entity) {
                Some(source) => Some(source),
                None => {
                    out.resize(count, ExplosionResistance::Unavailable);
                    return;
                }
            },
            None => None,
        };
        let id = source.map(|(id, _)| id);
        let interaction = self.native_blast_interaction(lp, blast.interaction, id);
        let outer = self.take_blast_state(lp);
        if let Some((id, target)) = source {
            self.attribute_native_blast(lp, id, target);
            self.native_blast_calculator(lp, id, target);
        }
        // The calculator `level.explode` would have: the same selection, read the same way.
        let rules = self.blast_rules(lp, None, false);
        let damage_type = sunrise_gameplay_common::game::creatures::damage_type(
            DamageKind::Explosion,
            self.blast_attacker(lp).is_some(),
        );
        let start = self.explosion_start(
            lp,
            blast.center,
            blast.radius,
            interaction,
            blast.fire,
            damage_type,
        );
        let (min_y, max_y) = (lp.common.lv.world.bottom_y(), lp.common.lv.world.top_y());
        for pos in positions {
            // Reads never load a column.
            if !lp
                .common
                .lv
                .world
                .chunks
                .contains_key(&(pos[0] >> 4, pos[2] >> 4))
            {
                out.push(ExplosionResistance::Unavailable);
                continue;
            }
            // Above and below the level is void air: no resistance.
            if pos[1] < min_y || pos[1] >= max_y {
                out.push(ExplosionResistance::NoResistance);
                continue;
            }
            let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
            if self.common.pack.assets.registry.state(state).is_none() {
                out.push(ExplosionResistance::Unavailable);
                continue;
            }
            let (resistance, _) =
                self.cell_explosion_resistance(lp, pos, &rules, &start, answers.as_deref_mut());
            out.push(resistance.map_or(
                ExplosionResistance::NoResistance,
                ExplosionResistance::Resists,
            ));
        }
        self.restore_blast_state(lp, outer);
    }
}

/// The blast a read describes, as `LevelRef::explode` takes it.
struct Blast {
    source: Option<EntityRef>,
    center: [f64; 3],
    radius: f32,
    fire: bool,
    interaction: ExplosionInteraction,
}

/// How many cells `cells` covers, or why it is refused.
fn cell_count(cells: &ResistanceCells) -> Result<usize, ResistanceCellsError> {
    let span = |low: i32, high: i32| {
        if high < low {
            Err(ResistanceCellsError::Inverted)
        } else {
            Ok(u64::from(high.abs_diff(low)) + 1)
        }
    };
    let count = match cells {
        ResistanceCells::Box { min, max } => {
            let x = span(min[0], max[0])?;
            let y = span(min[1], max[1])?;
            let z = span(min[2], max[2])?;
            x.checked_mul(y).and_then(|xy| xy.checked_mul(z))
        }
        ResistanceCells::Columns {
            columns,
            min_y,
            max_y,
        } => {
            let y = span(*min_y, *max_y)?;
            u64::try_from(columns.len())
                .ok()
                .and_then(|n| n.checked_mul(y))
        }
        _ => unreachable!("ResistanceCells: unhandled variant"),
    };
    count
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(ResistanceCellsError::Overflow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_counts_its_cells_without_a_synthetic_cap() {
        let cells = |min: [i32; 3], max: [i32; 3]| cell_count(&ResistanceCells::Box { min, max });
        assert_eq!(cells([0, 0, 0], [0, 0, 0]), Ok(1));
        assert_eq!(cells([-1, 60, -1], [1, 61, 1]), Ok(18));
        assert_eq!(cells([0, 0, 0], [63, 63, 63]), Ok(262_144));
        assert_eq!(cells([0, 0, 0], [63, 63, 64]), Ok(266_240));
        assert_eq!(
            cells([0, 5, 0], [0, 4, 0]),
            Err(ResistanceCellsError::Inverted)
        );
        assert_eq!(
            cells([i32::MIN, 5, i32::MIN], [i32::MAX, 4, i32::MAX]),
            Err(ResistanceCellsError::Inverted)
        );
        assert_eq!(
            cells([i32::MIN; 3], [i32::MAX; 3]),
            Err(ResistanceCellsError::Overflow)
        );
        let columns = ResistanceCells::Columns {
            columns: vec![(0, 0), (0, 0), (5, -3)],
            min_y: -64,
            max_y: 319,
        };
        assert_eq!(cell_count(&columns), Ok(1152));
        let inverted_columns = ResistanceCells::Columns {
            columns: vec![],
            min_y: 10,
            max_y: 9,
        };
        assert_eq!(
            cell_count(&inverted_columns),
            Err(ResistanceCellsError::Inverted)
        );
    }
}
