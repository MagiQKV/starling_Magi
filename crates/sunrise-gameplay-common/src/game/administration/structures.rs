//! Which structures contain a position (`StructureManager.getStructureAt`
//! and `getStructureWithPieceAt`), from the chunk's structure references and
//! the generator's cached starts.

pub(in crate::game) use sunrise_gameplay_common::structures::structures_reaching_in;

impl crate::game::CommonGame<'_> {
    /// Structures reaching `pos`: (id, inside a piece). `getStructureAt`
    /// tests the start's whole box, `getStructureWithPieceAt` a piece's.
    pub(super) fn structures_reaching(
        &self,
        lp: &crate::game::CommonTurn,
        pos: [i32; 3],
    ) -> Vec<(String, bool)> {
        self.structures_reaching_where(lp, pos, &|_| true)
    }
    /// The same, for the structures whose id `wanted` takes: the others'
    /// starts aren't looked up.
    pub fn structures_reaching_where(
        &self,
        lp: &crate::game::CommonTurn,
        pos: [i32; 3],
        wanted: &dyn Fn(&str) -> bool,
    ) -> Vec<(String, bool)> {
        structures_reaching_in(&lp.lv.world, &|| lp.lv.end.locator(), pos, wanted)
    }
    /// The structures with a piece containing `pos`.
    pub fn structures_at(&self, lp: &crate::game::CommonTurn, pos: [i32; 3]) -> Vec<String> {
        self.structures_reaching(lp, pos)
            .into_iter()
            .filter(|(_, piece)| *piece)
            .map(|(n, _)| n)
            .collect()
    }
}
