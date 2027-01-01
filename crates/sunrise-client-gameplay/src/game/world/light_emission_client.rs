impl crate::game::ClientGame<'_> {
    /// Re-query dynamic-light cells in sections touched by a server light update.
    pub fn ask_updated_light_emission(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: (i32, i32),
        sections: &[usize],
    ) {
        if sections.is_empty() || !self.client.client_pack.context.chunk.light.any_dynamic() {
            return;
        }
        let Some(chunk) = lp.common.lv.world.chunks.get(&key) else {
            return;
        };
        let cells = self
            .client
            .client_pack
            .context
            .chunk
            .light
            .dynamic_cells(chunk, |s| sections.contains(&s));
        let dimension = self.current_light_emission_dimension(lp);
        for (cell, [x, y, z], state) in cells {
            let emission = self.ask_light_emission(lp, dimension, x, y, z, state);
            self.common
                .store_light_emission(&mut lp.common, key, cell, emission);
        }
    }
}

use sunrise_gameplay_common::game::light_emission::LightEmissionGameExt1 as _;
