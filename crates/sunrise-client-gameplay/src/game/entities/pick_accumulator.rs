//! The running state of `ProjectileUtil.getEntityHitResult`.
use crate::game::ClientGame;
use sunrise_sim::store::occupant::ClientOccupant;

pub(in crate::game) use sunrise_gameplay_common::game::pick_ray::{PickAccumulator, PickCandidate};

pub(in crate::game) trait PickDispatchExt: Sized {
    fn recording(max_distance_sq: f64, candidates: Vec<PickCandidate>) -> Self;
    fn dispatch(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        game: &mut ClientGame<'_>,
    ) -> Vec<PickCandidate>;
}
impl PickDispatchExt for PickAccumulator {
    /// Reuses the caller's candidate buffer when `CanRiderInteract` is subscribed.
    fn recording(max_distance_sq: f64, mut candidates: Vec<PickCandidate>) -> Self {
        candidates.clear();
        Self::recording_with(max_distance_sq, candidates)
    }

    fn dispatch(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        game: &mut crate::game::ClientGame<'_>,
    ) -> Vec<PickCandidate> {
        let candidates = self.take_candidates();
        let camera = game.pick_camera_id(lp);
        for &candidate in &candidates {
            if game.is_pick_camera(lp, candidate.id) {
                continue;
            }
            let same_vehicle = game.pick_shares_vehicle(lp, candidate.id);
            let mut allowed = false;
            if !candidate.inside
                && (candidate.distance_sq < self.nearest_sq() || self.nearest_sq() == 0.0)
                && same_vehicle
                && let Some(wire_id) = game.wire_entity_id(lp, candidate.id)
                && let Some(entity) = game.client_entity_ref_by_wire(wire_id as u32)
            {
                game.ask_can_rider_interact(lp, entity, &mut allowed);
                if game.pick_camera_id(lp) != camera {
                    // Camera changed during hook; refuse the pick rather than recasting it.
                    self.hovered = None;
                    break;
                }
            }
            self.accept(candidate, same_vehicle, allowed);
        }
        candidates
    }
}

impl ClientGame<'_> {
    pub fn pick_camera_id(&self, lp: &crate::game::ClientTurn) -> Option<u32> {
        if let Some(remote) = self.client.remote.as_ref() {
            if let Some(id) = remote.camera {
                remote.detached_camera.is_none().then_some(id as u32)
            } else {
                Some(remote.entity_id as u32)
            }
        } else {
            lp.common
                .pl
                .player
                .as_ref()
                .map(|_| self.own_entity_id(lp) as u32)
                .filter(|&id| id != 0)
        }
    }

    /// True if `id` (or the wire entity behind a synthetic special-target id) is the camera entity.
    pub(in crate::game::client_side) fn is_pick_camera(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> bool {
        let Some(camera) = self.pick_camera_id(lp) else {
            return false;
        };
        id == camera || self.wire_entity_id(lp, id) == Some(camera as i32)
    }

    #[inline(always)]
    pub(in crate::game) fn client_pick_camera_id(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<u32> {
        self.pick_camera_id(lp)
    }

    #[inline(always)]
    pub(in crate::game) fn client_is_pick_camera(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> bool {
        self.is_pick_camera(lp, id)
    }

    fn pick_vehicle_step(&self, lp: &crate::game::ClientTurn, entity: u32) -> Option<u32> {
        if self.pick_camera_id(lp) == Some(entity) && self.remote_camera_id().is_none() {
            return self
                .local_vehicle()
                .or_else(|| self.replica_vehicle_wire(entity));
        }
        if self.client.remote.is_some() {
            return self.replica_vehicle_wire(entity);
        }
        None
    }

    fn replica_vehicle_wire(&self, entity: u32) -> Option<u32> {
        let key = self.client.replicas.key_by_wire_i32(entity as i32)?;
        let vehicle = self
            .client
            .replica_store
            .view()
            .riding()
            .vehicle_of(ClientOccupant(key))?
            .key();
        Some(self.client.replicas.wire_of_key(vehicle)?.get())
    }

    /// Walks the full vehicle chain (including retained off-level entities) with cycle detection.
    fn pick_vehicle_root(&self, lp: &crate::game::ClientTurn, id: u32) -> Option<u32> {
        let start = self.wire_entity_id(lp, id).map_or(id, |wire| wire as u32);
        let mut slow = start;
        let mut fast = start;
        loop {
            let Some(next) = self.pick_vehicle_step(lp, fast) else {
                return Some(fast);
            };
            let Some(next2) = self.pick_vehicle_step(lp, next) else {
                return Some(next);
            };
            fast = next2;
            slow = self.pick_vehicle_step(lp, slow)?;
            if slow == fast {
                return None;
            }
        }
    }

    pub(in crate::game::client_side) fn pick_shares_vehicle(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> bool {
        let camera_root = self
            .pick_camera_id(lp)
            .and_then(|camera| self.pick_vehicle_root(lp, camera))
            .or_else(|| {
                self.controls_camera()
                    .then(|| {
                        self.local_vehicle()
                            .and_then(|v| self.pick_vehicle_root(lp, v))
                    })
                    .flatten()
            });
        camera_root.is_some() && self.pick_vehicle_root(lp, id) == camera_root
    }
}

use sunrise_gameplay_common::game::dragon_common::DragonCommonGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

use crate::game::client_side::pick_ray_client::PickRecordingExt as _;
