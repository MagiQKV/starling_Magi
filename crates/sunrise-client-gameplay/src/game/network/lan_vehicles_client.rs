use crate::game::ClientGame;
use mod_api::{__private::entity_types as vt, EntityId, EntityTypeKey};
use sunrise_gameplay_common::game::lan_common::corners;
use sunrise_sim::store::{
    classes_generated::kind_spec, entity_store::FamilyBody, family::Family, key::EntityKey,
};

/// Whether the registered `kind` is a mob or a projectile, which no object pick reaches.
pub(in crate::game) fn is_mob_or_projectile(kind: EntityTypeKey) -> bool {
    kind_spec(kind).is_some_and(|spec| spec.traits.is_mob || spec.family == Family::Projectile)
}

impl ClientGame<'_> {
    /// Whether the replica at `key` is a mob or a projectile, mod-registered kinds included.
    pub(in crate::game) fn replica_is_mob_or_projectile(&self, key: EntityKey) -> bool {
        let view = self.client.replica_store.view();
        let Some(base) = view.base(key) else {
            return false;
        };
        is_mob_or_projectile(base.kind)
            || self
                .client
                .endpoint_facts
                .get(key)
                .is_some_and(|fact| fact.is_mob)
            || matches!(
                view.body(key),
                Some(FamilyBody::Arrow(_) | FamilyBody::Trident(_) | FamilyBody::Projectile(_))
            )
    }

    /// The box of a replica that is no mob, player or projectile, and the point an interact packet's location is measured from.
    pub(in crate::game) fn client_object_target(
        &self,
        id: i32,
    ) -> Option<([f64; 3], [f64; 3], [f64; 3])> {
        if let Some(i) = self.client.interactions.get(&id) {
            let (lo, hi) = corners(i.bounds());
            return Some((lo, hi, [i.position.x, i.position.y, i.position.z]));
        }
        let replicas = &self.client.replicas;
        let replica = replicas.mint_by_wire(EntityId::from_wire(id)?)?;
        let key = replicas.resolve_exact(replica)?;
        let view = self.client.replica_store.view();
        let base = view.base(key).filter(|base| {
            !base.is_removed() && base.kind != vt::PLAYER && !self.replica_is_mob_or_projectile(key)
        })?;
        let (lo, hi) = corners(view.bounds(key)?);
        let at = base.position();
        Some((lo, hi, [at.x, at.y, at.z]))
    }
}
