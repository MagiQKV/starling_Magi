use super::*;
use sunrise_gameplay_common::game::remote::minecarts::CartLerp;
use sunrise_gameplay_common::game::remote::minecarts::CartStep;

pub(in crate::game) trait CartLerpClientExt: Sized {
    fn at(&self, partial: f32) -> (Vec3, Vec3, f32, f32);
    fn new() -> Self;
    fn tick_pose(
        &mut self,
        pos: Vec3,
        vel: Vec3,
        yaw: f32,
        pitch: f32,
    ) -> Option<(Vec3, Vec3, f32, f32)>;
}
impl CartLerpClientExt for CartLerp {
    /// `NewMinecartBehavior.getCartLerpPosition`, `getCartLerpMovements` and
    /// `getCartLerpYRot` / `getCartLerpXRot` at `partial`: the step the weights
    /// put this moment in, and how far along it from the one before.
    fn at(&self, partial: f32) -> (Vec3, Vec3, f32, f32) {
        let alpha = ((3 - self.delay) as f32 + partial) / 3.0;
        let mut count_up = 0.0f32;
        let mut in_step = 1.0f32;
        let mut found = None;
        for (i, s) in self.current.iter().enumerate() {
            if s.weight <= 0.0 {
                continue;
            }
            count_up += s.weight;
            if f64::from(count_up) >= self.total_weight * f64::from(alpha) {
                let before = count_up - s.weight;
                in_step = ((f64::from(alpha) * self.total_weight - f64::from(before))
                    / f64::from(s.weight)) as f32;
                found = Some(i);
                break;
            }
        }
        let index = found.unwrap_or(self.current.len() - 1);
        let current = self.current[index];
        let previous = if index > 0 {
            self.current[index - 1]
        } else {
            self.old
        };
        let t = f64::from(in_step);
        let lerp = |a: Vec3, b: Vec3| {
            Vec3::new(
                a.x + t * (b.x - a.x),
                a.y + t * (b.y - a.y),
                a.z + t * (b.z - a.z),
            )
        };
        (
            lerp(previous.position, current.position),
            lerp(previous.movement, current.movement),
            previous.yaw + in_step * wrap_degrees(current.yaw - previous.yaw),
            previous.pitch + in_step * wrap_degrees(current.pitch - previous.pitch),
        )
    }
    fn new() -> Self {
        Self {
            pending: Vec::new(),
            current: Vec::new(),
            total_weight: 0.0,
            delay: 0,
            old: CartStep {
                position: Vec3::ZERO,
                movement: Vec3::ZERO,
                yaw: 0.0,
                pitch: 0.0,
                weight: 0.0,
            },
        }
    }
    /// `NewMinecartBehavior.lerpClientPositionAndRotation` from the cart's pose: queued steps replace the used-up ones, and the pose at the end of this tick is returned, or `None` with no steps to play.
    fn tick_pose(
        &mut self,
        pos: Vec3,
        vel: Vec3,
        yaw: f32,
        pitch: f32,
    ) -> Option<(Vec3, Vec3, f32, f32)> {
        self.delay -= 1;
        if self.delay <= 0 {
            self.old = CartStep {
                position: pos,
                movement: vel,
                yaw,
                pitch,
                weight: 0.0,
            };
            self.current.clear();
            if !self.pending.is_empty() {
                self.current.append(&mut self.pending);
                self.total_weight = self.current.iter().map(|s| f64::from(s.weight)).sum();
                self.delay = if self.total_weight == 0.0 { 0 } else { 3 };
            }
        }
        if self.current.is_empty() {
            return None;
        }
        Some(self.at(1.0))
    }
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `ClientPacketListener.handleMinecartAlongTrack`: the steps join the ones
    /// the minecart has queued, if it runs `NewMinecartBehavior`.
    pub(in crate::game) fn remote_move_minecart(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::MoveMinecartAlongTrack,
    ) {
        if !self.minecart_improvements() || self.client.remote.is_none() {
            return;
        }
        let Some(key) = self
            .client
            .replicas
            .key_by_wire_i32(p.id)
            .filter(|&key| lp.common.lv.bodies.carts.contains(key))
        else {
            return;
        };
        let at = |v: [f64; 3]| Vec3::new(v[0], v[1], v[2]);
        if !self.client.replicas.has_cart_lerp(key) {
            self.client.replicas.set_cart_lerp(key, CartLerp::new());
        }
        if let Some(lerp) = self.client.replicas.cart_lerp_mut(key) {
            lerp.pending.extend(p.steps.iter().map(|s| CartStep {
                position: at(s.position),
                movement: at(s.movement),
                yaw: sunrise_protocol::buf::unpack_degrees(s.yaw),
                pitch: sunrise_protocol::buf::unpack_degrees(s.pitch),
                weight: s.weight,
            }));
        }
    }
}

use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;

#[cfg(feature = "client")]
#[cfg(test)]
mod tests {
    use super::{CartLerp, CartLerpClientExt as _, CartStep, Vec3};
    use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
    use mod_api::{CameraPositionEvent, ClientHost, ComputeCameraAnglesEvent, Hooks, ModEntry};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use sunrise_gameplay_common::game::Screen;
    use sunrise_gameplay_common::game::minecarts::{
        CartKind, Minecart, cart_key, player_cart_seat,
    };
    use sunrise_protocol::connection::Pipe;
    use sunrise_sim::motion::PlayerMotion;
    use sunrise_sim::store::occupant::ClientOccupant;

    struct CameraCalls {
        angles: Arc<AtomicUsize>,
        positions: Arc<Mutex<Vec<[f64; 3]>>>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for CameraCalls {
        fn compute_camera_angles(&self, _: &dyn ClientHost, event: &mut ComputeCameraAnglesEvent) {
            self.angles.fetch_add(1, Ordering::Relaxed);
            event.roll = 90.0;
        }

        fn camera_position(&self, _: &dyn ClientHost, event: &mut CameraPositionEvent<'_>) {
            self.positions
                .lock()
                .unwrap()
                .push(event.position.coordinates());
        }
    }

    #[test]
    #[ignore = "daily"]
    fn interpolating_local_rider_skips_angles_but_lends_placed_position() {
        if run_fresh_cases(
            "game::client_side::remote_client::minecarts::tests::interpolating_local_rider_skips_angles_but_lends_placed_position",
            "SUNRISE_CAMERA_MINECART_CHILD",
            &["cart"],
        ) {
            return;
        }
        let angles = Arc::new(AtomicUsize::new(0));
        let positions = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "cart-camera",
            Box::new(CameraCalls {
                angles: angles.clone(),
                positions: positions.clone(),
            }),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = Pipe::pair();
                    game.connect_local(lp, client, "CartCameraTest").unwrap();
                    let remote = game.client.remote.as_mut().unwrap();
                    remote.features = Arc::from(["minecraft:minecart_improvements".to_owned()]);
                    remote.entity_id = 7;
                    let profile = remote.profile;
                    game.bind_local_replica(mod_api::EntityId::new(7).unwrap(), profile, true)
                        .expect("the local player is admitted");
                    lp.common
                        .pl
                        .player
                        .set_live(PlayerMotion::new(game.common.motion, Vec3::ZERO));
                    game.client.title.0 = None;
                    game.client.screen = Screen::Playing;
                    game.client.camera_type = sunrise_level::camera_math::CameraType::FirstPerson;
                    game.client.view.eye_height = 1.0;
                    game.client.view.eye_height_old = 1.0;

                    let id = 31;
                    let start = Vec3::new(16.0, 64.0, 24.0);
                    let cart = Minecart::new(CartKind::Rideable, start);
                    let key = game.admit_object_replica(
                        lp,
                        id,
                        cart_key(CartKind::Rideable),
                        start,
                        [0.0; 2],
                        cart.bounds_at(start),
                    );
                    lp.common.lv.bodies.carts.insert(key, cart);
                    let mut lerp = CartLerp::new();
                    lerp.pending.push(CartStep {
                        position: Vec3::new(24.0, 68.0, 40.0),
                        movement: Vec3::ZERO,
                        yaw: 0.0,
                        pitch: 0.0,
                        weight: 1.0,
                    });
                    let (pos, vel, yaw, pitch) = lerp
                        .tick_pose(start, Vec3::ZERO, 0.0, 0.0)
                        .expect("a queued step plays");
                    let mut edit = game.client.replica_store.edit();
                    edit.set_position(ClientOccupant(key), pos);
                    if let Some((mut live, _)) = edit.turn_view(key) {
                        live.set_velocity(vel);
                        live.set_rotation(yaw, pitch);
                    }
                    drop(edit);
                    game.client.replicas.set_cart_lerp(key, lerp);
                    game.seat_local_on(id);

                    // A quarter of the way to the cart's first queued step, plus the seat and the local eye height.
                    let expected = [
                        18.0,
                        player_cart_seat(Vec3::new(18.0, 65.0, 28.0)).y + 1.0,
                        28.0,
                    ];
                    let (position, _, _, roll) = game.frame_camera(lp, 0.75).unwrap();
                    assert_eq!(position.to_array(), expected);
                    assert_eq!(roll, 0.0);
                    assert_eq!(angles.load(Ordering::Relaxed), 0);
                    assert_eq!(*positions.lock().unwrap(), [expected]);
                })
            });
        });
    }
}
