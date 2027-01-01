//! B12: the irrevocable gate admits only a footprint with no open frame, unsealed commit or level pin.
#[cfg(test)]
mod tests {
    use crate::game::irrevocable_gate::{
        Affects, IrrevocableGate, LevelInstance, PlayerSlot, Refusal, SettlementProbe,
        SharedResources, WindowSlot,
    };
    use std::cell::Cell;

    #[derive(Default)]
    struct Probe {
        frames: Vec<LevelInstance>,
        unsealed: Vec<LevelInstance>,
        pins: Vec<LevelInstance>,
        draws: Cell<u64>,
    }

    impl SettlementProbe for Probe {
        fn open_frame_overlaps(&self, affects: &Affects) -> bool {
            affects
                .levels
                .iter()
                .any(|level| self.frames.contains(level))
        }

        fn unsealed_commit_overlaps(&self, affects: &Affects) -> bool {
            affects
                .levels
                .iter()
                .any(|level| self.unsealed.contains(level))
        }

        fn pin_blocks_settlement(&self, level: LevelInstance) -> bool {
            self.pins.contains(&level)
        }
    }

    fn footprint(_: &Probe) -> Affects {
        Affects {
            levels: vec![LevelInstance(1)],
            players: vec![PlayerSlot(2)],
            windows: vec![WindowSlot(3)],
            shared: SharedResources::RAND_SEQUENCES,
        }
    }

    fn drifting(probe: &Probe) -> Affects {
        let draw = probe.draws.get();
        probe.draws.set(draw + 1);
        Affects {
            levels: vec![LevelInstance(draw + 1)],
            ..Affects::default()
        }
    }

    #[test]
    fn a_settled_footprint_is_admitted_with_its_token() {
        let probe = Probe::default();
        let token = IrrevocableGate::admit(&probe, footprint).expect("settled");
        assert_eq!(token.affects(), &footprint(&probe));
    }

    #[test]
    fn an_unsettled_transaction_or_pin_in_the_footprint_is_refused() {
        let cases = [
            Probe {
                frames: vec![LevelInstance(1)],
                ..Probe::default()
            },
            Probe {
                unsealed: vec![LevelInstance(1)],
                ..Probe::default()
            },
            Probe {
                pins: vec![LevelInstance(1)],
                ..Probe::default()
            },
        ];
        for probe in cases {
            assert_eq!(
                IrrevocableGate::admit(&probe, footprint).err(),
                Some(Refusal::Unsettled)
            );
        }
    }

    #[test]
    fn a_frame_commit_or_pin_outside_the_footprint_does_not_block() {
        let probe = Probe {
            frames: vec![LevelInstance(5)],
            unsealed: vec![LevelInstance(6)],
            pins: vec![LevelInstance(7)],
            ..Probe::default()
        };
        assert!(IrrevocableGate::admit(&probe, footprint).is_ok());
    }

    #[test]
    fn an_empty_footprint_is_always_settled() {
        let probe = Probe {
            frames: vec![LevelInstance(1)],
            pins: vec![LevelInstance(1)],
            ..Probe::default()
        };
        assert!(IrrevocableGate::admit(&probe, |_| Affects::default()).is_ok());
    }

    #[test]
    fn the_footprint_is_recomputed_and_rechecked_before_a_token_is_handed_out() {
        let probe = Probe {
            pins: vec![LevelInstance(2)],
            ..Probe::default()
        };
        assert_eq!(
            IrrevocableGate::admit(&probe, drifting).err(),
            Some(Refusal::Unsettled)
        );
        assert_eq!(probe.draws.get(), 2);
    }

    #[test]
    fn revalidation_refuses_with_no_change_once_the_footprint_stops_settling() {
        let mut probe = Probe::default();
        let mut token = IrrevocableGate::admit(&probe, footprint).expect("settled");
        assert_eq!(token.revalidate(&probe), Ok(()));
        probe.frames.push(LevelInstance(1));
        assert_eq!(token.revalidate(&probe), Err(Refusal::Unsettled));
        assert_eq!(token.affects(), &footprint(&probe));
        probe.frames.clear();
        assert_eq!(token.revalidate(&probe), Ok(()));
    }

    #[test]
    fn shared_resources_combine_and_intersect() {
        let both = SharedResources::RAND_SEQUENCES.union(SharedResources::BOARD);
        assert!(both.intersects(SharedResources::BOARD));
        assert!(both.intersects(SharedResources::RAND_SEQUENCES));
        assert!(!both.intersects(SharedResources::NEW_MAPS));
        assert!(!SharedResources::NONE.intersects(both));
    }
}
