//! `explosion_detonate`: the blocks and entities a server explosion is about to reach (NeoForge's `ExplosionEvent.Detonate`), and the list of them the listeners leave behind.
use crate::game::ServerGame;
use mod_api::EntityId;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::resident_state::walks;
use sunrise_sim::store::key::EntityKey;

impl ServerGame<'_> {
    /// `ServerExplosion.explode` posting `onExplosionDetonate`: the entities `level.getEntities(source, box)` lists, which the listeners edit.
    pub fn explosion_detonate(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        center: [f64; 3],
        radius: f32,
        blocks: &mut Vec<[i32; 3]>,
    ) {
        // `ServerExplosion.hurtEntities` fires it only for a radius of at least 0.00001.
        if radius < 1.0e-5 || !mod_api::__private::listened(mod_api::HookId::ExplosionDetonate) {
            return;
        }
        let reach = f64::from(radius) * 2.0 + 1.0;
        let min = center.map(|c| (c - reach).floor());
        let max = center.map(|c| (c + reach).floor());
        let source = lp.pl.combat.0.explosion_direct.map(|(id, _)| id).or(lp
            .pl
            .combat
            .0
            .explosion_source);
        let mut entities = self
            .level(lp, lp.common.lv.dim().id())
            .and_then(|level| self.level_entities_in(lp, level, min, max))
            .unwrap_or_default();
        entities.retain(|entity| Some(entity.id().get()) != source);
        let dimension = lp.common.lv.dim().id();
        self.native_explosion_detonate(lp, dimension, center, blocks, &mut entities);
        entities.retain(|entity| self.native_entity_target(lp, *entity).is_some());
        lp.pl.combat.0.blast_hit_ids = entities.iter().map(|entity| entity.id().get()).collect();
        lp.pl.combat.0.blast_hit_list =
            Some(entities.iter().map(|entity| entity.id().get()).collect());
    }

    /// The key of the storaged entity `id` names in the twelve walked families; the other kinds answer None.
    pub(in crate::game::server_side) fn blast_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        let store = &lp.common.lv.store;
        let key = store.by_id(EntityId::new(id)?)?.entity_key()?;
        let family = store_family(store.base(key)?.kind)?;
        walks(family).then_some(key)
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
