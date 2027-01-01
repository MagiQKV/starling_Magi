use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_mod_runtime::attachments::AttachmentType;

pub const LEVEL_VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "mob-panic-test",
    name: "retained",
    default: || 0,
    codec: None,
    copy_on_death: false,
    sync_codec: None,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    First,
    Later,
    PendingDeath,
    UnloadedRow,
    Normal,
    NormalRemoval,
}

pub struct PanicOnDespawn {
    pub calls: Arc<AtomicUsize>,
    pub at: Option<usize>,
    pub force_allow: bool,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for PanicOnDespawn {
    fn mob_despawn(&self, _: &dyn mod_api::Host, event: &mut mod_api::MobDespawnEvent<'_>) {
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.force_allow {
            *event.result = mod_api::Despawn::Allow;
        }
        if self.at == Some(call) {
            // A failed answer must not affect this mob's despawn check.
            *event.result = mod_api::Despawn::Allow;
            panic!("actual mob despawn listener panicked");
        }
        if self.at.is_some_and(|at| call < at) {
            *event.result = mod_api::Despawn::Deny;
        }
    }
}

/// Resolve each expected mob through the level's store to its resident body.
pub fn assert_resident_mobs(lp: &crate::game::server_side::ServerTurn, expected: &[u32]) {
    let lv = &lp.common.lv;
    for &id in expected {
        let key = lv
            .store
            .by_id(mod_api::EntityId::new(id).unwrap())
            .and_then(|occupant| occupant.entity_key())
            .unwrap_or_else(|| panic!("restored mob did not resolve: {id}"));
        assert!(
            lv.bodies.mobs.contains(key),
            "restored mob has no resident body: {id}"
        );
        assert_eq!(lv.store.base(key).map(|base| base.id.get()), Some(id));
    }
}
