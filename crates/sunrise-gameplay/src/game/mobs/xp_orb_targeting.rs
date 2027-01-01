//! `xp_orb_targeting` (NeoForge's `XpOrbTargetingEvent`): the player an
//! experience orb goes for.
use crate::game::ServerGame;
use sunrise_sim::store::key::EntityKey;

/// A player an orb may follow: the feet, the point the orb homes on and the
/// player's UUID (None for a host with no saved UUID).
pub(in crate::game) type OrbCandidate = ([f64; 3], [f64; 3], Option<u128>, u32);

/// `ExperienceOrb.followNearbyPlayer`'s scan distance.
const SCAN_DISTANCE: f64 = 8.0;

impl ServerGame<'_> {
    /// The point orb `key` homes on this tick (`ExperienceOrb.followNearbyPlayer`).
    pub fn orb_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        followed: &[OrbCandidate],
    ) -> Option<[f64; 3]> {
        let base = lp.common.lv.store.base(key).filter(|b| !b.is_removed())?;
        let (entity_id, at) = (base.id, base.position());
        let following = lp.common.lv.bodies.orbs.get(key)?.following;
        let distance = |feet: &[f64; 3]| -> f64 {
            (feet[0] - at.x).powi(2) + (feet[1] - at.y).powi(2) + (feet[2] - at.z).powi(2)
        };
        let kept = following
            .and_then(|id| followed.iter().find(|c| c.3 == id))
            .filter(|c| distance(&c.0) <= SCAN_DISTANCE * SCAN_DISTANCE);
        let nearest = kept.or_else(|| {
            followed
                .iter()
                .filter(|c| distance(&c.0) < SCAN_DISTANCE * SCAN_DISTANCE)
                .min_by(|a, b| distance(&a.0).total_cmp(&distance(&b.0)))
        });
        lp.common.lv.bodies.orbs.get_mut(key)?.following = nearest.map(|c| c.3);
        if !self.native_authoritative()
            || !mod_api::__private::listened(mod_api::HookId::XpOrbTargeting)
        {
            return nearest.map(|c| c.1);
        }
        let Some(epoch) = self.common.native_lifecycle.epoch() else {
            return nearest.map(|c| c.1);
        };
        let orb = mod_api::EntityRef::new(epoch, entity_id, mod_api::Incarnation::ENTITY);
        let found = nearest
            .and_then(|c| c.2)
            .and_then(|uuid| self.player(lp, uuid));
        let mut following = found;
        self.native_xp_orb_targeting(lp, orb, SCAN_DISTANCE, &mut following);
        if !lp
            .common
            .lv
            .store
            .base(key)
            .is_some_and(|b| !b.is_removed())
        {
            return None;
        }
        if following == found {
            return nearest.map(|c| c.1);
        }
        // Vanilla keeps the answer only for a living player who isn't a
        // spectator: the candidates are exactly those.
        let chosen = following.and_then(|p| followed.iter().find(|c| c.2 == Some(p.uuid())));
        lp.common.lv.bodies.orbs.get_mut(key)?.following = chosen.map(|c| c.3);
        chosen.map(|c| c.1)
    }
}

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
