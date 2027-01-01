//! Runs one logical-server or remote-client tick; the entity store journals its own membership.
use crate::game::SideGame;

pub trait ResidencyTickGameExt<'g>: SideGame<'g> {
    fn with_residency_tick(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        tick: impl FnOnce(&mut Self, &mut crate::game::Turn<Self::TurnSide>) -> super::Result<()>,
    ) -> super::Result<()> {
        tick(self, lp)
    }
}

impl<'g, G: SideGame<'g>> ResidencyTickGameExt<'g> for G {}
