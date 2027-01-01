//! How a client eases an entity it does not step itself to where its server put it (vanilla `LinearInterpolationHandler`).

use crate::stepped_interpolation::{PosRot, Start};
use sunrise_core::mth;

/// `LinearInterpolationHandler` with its `AbstractInterpolationHandler` base: boats, minecarts, orbs, fishing hooks and displays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearInterpolation {
    /// `interpolationSteps`: how many ticks a new target takes to reach.
    length: u32,
    /// `interpolationData`: where the last update said the entity is headed.
    target: PosRot,
    /// `remainingSteps`.
    remaining: u32,
    /// `lastPositionAndRotation`: where the handler last left the entity.
    last: PosRot,
}

impl Default for LinearInterpolation {
    fn default() -> Self {
        Self::new(Self::DEFAULT_STEPS)
    }
}

/// Vanilla's double `lerp` in `Mth`.
fn lerp(alpha: f64, from: f64, to: f64) -> f64 {
    from + alpha * (to - from)
}

impl LinearInterpolation {
    /// `DEFAULT_INTERPOLATION_STEPS`.
    pub const DEFAULT_STEPS: u32 = 3;

    pub fn new(length: u32) -> Self {
        Self {
            length,
            target: PosRot::default(),
            remaining: 0,
            last: PosRot::default(),
        }
    }

    /// `setInterpolationLength`: a display's synced position and rotation interpolation duration.
    pub fn set_length(&mut self, steps: u32) {
        self.length = steps;
    }

    pub fn length(&self) -> u32 {
        self.length
    }

    /// `hasActiveInterpolation`.
    pub fn active(&self) -> bool {
        self.remaining > 0
    }

    /// `cancel`.
    pub fn cancel(&mut self) {
        self.remaining = 0;
    }

    /// `target`: where the entity is headed, only while interpolating.
    pub fn target(&self) -> Option<PosRot> {
        self.active().then_some(self.target)
    }

    /// `remainingSteps`: the ticks left before the target is reached.
    pub fn remaining(&self) -> u32 {
        self.remaining
    }

    /// `lastPositionAndRotation`: the pose the last start or step left the entity in.
    pub fn last(&self) -> PosRot {
        self.last
    }

    /// `interpolateTo` for an entity at `entity`; a missing position or rotation keeps the one it is headed for.
    pub fn interpolate_to(
        &mut self,
        entity: PosRot,
        position: Option<[f64; 3]>,
        rotation: Option<(f32, f32)>,
    ) -> Start {
        let current = self.target().unwrap_or(entity);
        let end = position.unwrap_or(current.position);
        let (yaw, pitch) = rotation.unwrap_or((current.yaw, current.pitch));
        let to = PosRot {
            position: end,
            yaw,
            pitch,
        };
        if self.length == 0 {
            self.cancel();
            return Start::Snap(to);
        }
        if self.active() && self.target.is(end, yaw, pitch) {
            return Start::Unchanged;
        }
        self.target = to;
        self.remaining = self.length;
        self.last = entity;
        Start::Interpolating
    }

    /// `applyPredictedMovement`: the entity's own `delta` carries the target where `fits` says it fits there, and the last pose always.
    pub fn apply_predicted_movement(
        &mut self,
        delta: [f64; 3],
        fits: impl FnOnce([f64; 3]) -> bool,
    ) {
        // Idle target and last pose are dead state: the next start overwrites both.
        if !self.active() {
            return;
        }
        self.adjust_position(delta, fits);
        self.last.position = [0, 1, 2].map(|i| self.last.position[i] + delta[i]);
    }

    /// `interpolate` once a client tick: own moves and turns since the last step carry the target, then `doInterpolate`; the caller applies `setRot`.
    pub fn step(&mut self, entity: PosRot, fits: impl FnOnce([f64; 3]) -> bool) -> Option<PosRot> {
        if !self.active() {
            return None;
        }
        let moved: [f64; 3] = [0, 1, 2].map(|i| entity.position[i] - self.last.position[i]);
        if moved[0] * moved[0] + moved[1] * moved[1] + moved[2] * moved[2] > f64::from(1.0e-5_f32) {
            self.adjust_position(moved, fits);
        }
        self.target.yaw += entity.yaw - self.last.yaw;
        self.target.pitch += entity.pitch - self.last.pitch;
        let alpha = 1.0 / f64::from(self.remaining);
        let at = PosRot {
            position: [0, 1, 2].map(|i| lerp(alpha, entity.position[i], self.target.position[i])),
            yaw: mth::rot_lerp_f64(alpha, f64::from(entity.yaw), f64::from(self.target.yaw)) as f32,
            pitch: lerp(alpha, f64::from(entity.pitch), f64::from(self.target.pitch)) as f32,
        };
        self.remaining -= 1;
        // The pose `setRot` leaves: yaw and pitch wrapped by 360, the pitch clamped.
        self.last = PosRot {
            yaw: at.yaw % 360.0,
            pitch: (at.pitch % 360.0).clamp(-90.0, 90.0),
            ..at
        };
        Some(at)
    }

    /// `adjustInterpolationPosition`: the target moves by `delta` only where the entity's box fits there (`noCollision`).
    fn adjust_position(&mut self, delta: [f64; 3], fits: impl FnOnce([f64; 3]) -> bool) {
        let to = [0, 1, 2].map(|i| self.target.position[i] + delta[i]);
        if fits(to) {
            self.target.position = to;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(position: [f64; 3], yaw: f32, pitch: f32) -> PosRot {
        PosRot {
            position,
            yaw,
            pitch,
        }
    }

    fn bits(p: PosRot) -> ([u64; 3], u32, u32) {
        (
            p.position.map(f64::to_bits),
            p.yaw.to_bits(),
            p.pitch.to_bits(),
        )
    }

    /// What the entity holds after `setRot`.
    fn set_rot(at: PosRot) -> PosRot {
        PosRot {
            yaw: at.yaw % 360.0,
            pitch: (at.pitch % 360.0).clamp(-90.0, 90.0),
            ..at
        }
    }

    /// Expected values recorded from the 26.3 jar's `Mth` and `Vec3` driven through the handler's steps.
    #[test]
    fn steps_reach_the_target_in_vanillas_double_arithmetic() {
        let mut h = LinearInterpolation::new(LinearInterpolation::DEFAULT_STEPS);
        let mut entity = pose([0.1, 64.0, -0.7], 10.0, -5.0);
        let start = h.interpolate_to(entity, Some([0.3, 65.25, 1.9]), Some((100.0, 20.0)));
        assert_eq!(start, Start::Interpolating);
        let expected = [
            pose(
                [0.16666666666666666, 64.41666666666667, 0.16666666666666652],
                40.0,
                3.3333333,
            ),
            pose(
                [0.23333333333333334, 64.83333333333334, 1.0333333333333332],
                70.0,
                11.666667,
            ),
            pose([0.3, 65.25, 1.9], 100.0, 20.0),
        ];
        for want in expected {
            let at = h.step(entity, |_| true).unwrap();
            assert_eq!(bits(at), bits(want), "{at:?}");
            entity = set_rot(at);
        }
        assert!(!h.active());
        assert_eq!(h.step(entity, |_| true), None);
    }

    #[test]
    fn yaw_takes_the_short_way_across_180() {
        let mut h = LinearInterpolation::new(3);
        let mut entity = pose([0.0; 3], 175.0, 0.0);
        h.interpolate_to(entity, None, Some((-172.5, 0.0)));
        for want in [179.16667_f32, 183.33334, 187.5] {
            let at = h.step(entity, |_| true).unwrap();
            assert_eq!(at.yaw.to_bits(), want.to_bits(), "{at:?}");
            entity = set_rot(at);
        }
    }

    #[test]
    fn own_moves_carry_the_target_only_where_the_entity_fits() {
        let cases = [
            (true, [1.5, 0.0, 0.25], [2.75, 0.0, 0.25]),
            (
                false,
                [1.3333333333333333, 0.0, 0.16666666666666669],
                [2.2916666666666665, 0.0, 0.08333333333333334],
            ),
        ];
        for (fits, first, second) in cases {
            let mut h = LinearInterpolation::new(3);
            let mut entity = pose([0.0; 3], 0.0, 0.0);
            h.interpolate_to(entity, Some([3.0, 0.0, 0.0]), None);
            let delta = [0.5, 0.0, 0.25];
            h.apply_predicted_movement(delta, |to| {
                assert_eq!(to, [3.5, 0.0, 0.25]);
                fits
            });
            entity.position = delta;
            entity = h.step(entity, |_| true).unwrap();
            assert_eq!(entity.position.map(f64::to_bits), first.map(f64::to_bits));
            entity.position[0] += 0.25;
            entity = h.step(entity, |_| fits).unwrap();
            assert_eq!(entity.position.map(f64::to_bits), second.map(f64::to_bits));
        }
    }

    #[test]
    fn length_zero_snaps_and_cancels() {
        let mut h = LinearInterpolation::new(3);
        let entity = pose([0.0; 3], 0.0, 0.0);
        h.interpolate_to(entity, Some([1.0, 0.0, 0.0]), None);
        assert!(h.active());
        h.set_length(0);
        let start = h.interpolate_to(entity, Some([2.0, 0.0, 0.0]), Some((90.0, 10.0)));
        assert_eq!(start, Start::Snap(pose([2.0, 0.0, 0.0], 90.0, 10.0)));
        assert!(!h.active());
        assert_eq!(h.target(), None);
    }
}
