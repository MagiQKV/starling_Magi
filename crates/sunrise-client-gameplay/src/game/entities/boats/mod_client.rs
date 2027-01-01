use super::{entity_culling::at, view_vector};
use std::{f32::consts::PI, sync::Arc};
use sunrise_client::mesher::Vertex;
use sunrise_client::mobs::Part;
use sunrise_core::{
    fast_hash::FxHashMap,
    geometry::{Vec3, trig},
    random::{EntityRandom, RandomSource},
};
use sunrise_gameplay_common::game::boats_common::{
    Boat, HEIGHT, PLAYER_RIDING_OFFSET, Status, WIDTH,
};
use sunrise_sim::mobs::anim::Poses;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;

#[cfg_attr(test, derive(Clone))]
pub(in crate::game) struct BoatModels {
    // LOOKUP: keyed by wood name
    pub models: FxHashMap<String, Part>,
    // LOOKUP: keyed by wood name
    pub chest_models: FxHashMap<String, Part>,
    /// `ModelLayers.BOAT_WATER_PATCH`, shared by every boat (not rafts).
    pub water_patch: Option<Part>,
}
impl BoatModels {
    pub fn load(document: Option<&sunrise_client::mobs::EntityModelDocument>) -> Self {
        // LOOKUP: keyed by wood name
        let mut models = FxHashMap::default();
        // LOOKUP: keyed by wood name
        let mut chest_models = FxHashMap::default();
        if let Some(document) = document {
            for key in document.keys() {
                if let Some(wood) = key
                    .strip_prefix("minecraft:boat/")
                    .and_then(|k| k.strip_suffix("#main"))
                    && let Some(part) = document.model(key)
                {
                    models.insert(wood.to_owned(), part);
                }
                if let Some(wood) = key
                    .strip_prefix("minecraft:chest_boat/")
                    .and_then(|k| k.strip_suffix("#main"))
                    && let Some(part) = document.model(key)
                {
                    chest_models.insert(wood.to_owned(), part);
                }
            }
        }
        Self {
            models,
            chest_models,
            water_patch: document.and_then(|d| d.model("minecraft:boat#water_patch")),
        }
    }
}
/// Computes a boat seat from canonical position and yaw without reading `Boat::yaw`.
pub(in crate::game) fn boat_seat_at(
    b: &Boat,
    at: Vec3,
    yaw: f32,
    index: usize,
    count: usize,
    animal: bool,
    rider_offset: f64,
) -> Vec3 {
    let mut z = if b.chest { 0.15f32 } else { 0.0 };
    if count > 1 {
        z = if index == 0 { 0.2 } else { -0.6 };
        if animal {
            z += 0.2;
        }
    }
    let height = HEIGHT as f32;
    let ride_height = f64::from(if &*b.wood == "bamboo" {
        height * 0.888_888_9
    } else {
        height / 3.0
    });
    sunrise_sim::mobs::riders::seat([0.0, ride_height, f64::from(z)], rider_offset, at, yaw)
}

/// The local rider's index among a boat's passengers and the count, a rider not yet aboard taking the next seat.
fn local_boat_place(passengers: &[ClientOccupant], local: Option<EntityKey>) -> (usize, usize) {
    match local.and_then(|local| passengers.iter().position(|p| p.key() == local)) {
        Some(index) => (index, passengers.len().max(1)),
        None => (0, passengers.len() + 1),
    }
}

fn fixture_boat(lp: &mut crate::game::ClientTurn, key: EntityKey) -> &mut Boat {
    lp.common
        .lv
        .bodies
        .boats
        .get_mut(key)
        .expect("fixture boat is live")
}

impl crate::game::ClientGame<'_> {
    /// Writes a replica boat's position and velocity through the replica store.
    fn set_boat_motion(&mut self, key: EntityKey, pos: Vec3, vel: Vec3) {
        let mut edit = self.client.replica_store.edit();
        edit.set_position(ClientOccupant(key), pos);
        if let Some((mut live, _)) = edit.turn_view(key) {
            live.set_velocity(vel);
        }
        edit.commit();
    }

    /// Ticks the fixture's boat as its driver, then stores its body and motion back.
    fn tick_fixture_boat(&mut self, lp: &mut crate::game::ClientTurn, key: EntityKey) {
        let base = *self
            .client
            .replica_store
            .view()
            .base(key)
            .expect("boat key is a live replica");
        let (id, mut pos, mut vel) = (base.id.get(), base.position(), base.velocity);
        let mut boat = lp
            .common
            .lv
            .bodies
            .boats
            .remove(key)
            .expect("boat key is live");
        boat.yaw = base.yaw;
        boat.pitch = base.pitch;
        self.tick_boat(lp, key, &mut boat, &mut pos, &mut vel, true);
        let (yaw, pitch, on_ground) = (boat.yaw, boat.pitch, boat.ground.on_ground);
        self.common.store_boat_back(&mut lp.common, key, id, boat);
        let mut edit = self.client.replica_store.edit();
        edit.set_position(ClientOccupant(key), pos);
        if let Some((mut live, _)) = edit.turn_view(key) {
            live.set_rotation(yaw, pitch);
            live.set_velocity(vel);
            live.set_on_ground(on_ground);
        }
        edit.commit();
    }

    /// The fixture's local player rides `boat` while this client owns it, and nothing otherwise.
    fn fixture_owns_boat(&mut self, boat: EntityKey, owned: bool) -> sunrise_game_data::Result<()> {
        if !owned {
            self.unseat_local();
        } else if !self.seat_local(boat) {
            return Err("the boat authority fixture's local player cannot take the boat".into());
        }
        Ok(())
    }

    pub(in crate::game) fn record_boat_lid_movement(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        delta: Vec3,
    ) {
        if self.record_driven_boat_lid_movement(lp, key, delta) {
            return;
        }
        let base = *self
            .client
            .replica_store
            .view()
            .base(key)
            .expect("boat key is a live replica");
        let id = base.id.get();
        let boat = lp
            .common
            .lv
            .bodies
            .boats
            .get(key)
            .expect("boat key is live");
        let Some(mut linear) = self
            .client
            .replicas
            .live_pose_mut(key)
            .and_then(|pose| pose.linear.take())
            .filter(|linear| linear.active())
        else {
            return;
        };
        linear.apply_predicted_movement(delta.components(), |to| {
            self.boat_lerp_target_fits(
                lp,
                id,
                boat,
                base.position(),
                Vec3::new(to[0], to[1], to[2]),
            )
        });
        if let Some(pose) = self.client.replicas.live_pose_mut(key) {
            pose.linear = Some(linear);
        }
    }

    /// `AbstractBoat.tick` advances the oars even when this client does not move the hull.
    pub(in crate::game::client_side) fn tick_boat_paddles(
        b: &mut Boat,
        pos: Vec3,
        yaw: f32,
        random: &mut EntityRandom,
        audio: &mut super::Audio,
    ) {
        // Paddle sounds at the top of each stroke.
        for i in 0..2 {
            if b.paddle_state(i) {
                let p = b.paddles[i] % (2.0 * PI);
                if p <= PI / 4.0 && (b.paddles[i] + PI / 8.0) % (2.0 * PI) >= PI / 4.0 {
                    let sound = match b.status {
                        Status::InWater | Status::UnderWater | Status::UnderFlowingWater => {
                            Some("minecraft:entity.boat.paddle_water")
                        }
                        Status::OnLand => Some("minecraft:entity.boat.paddle_land"),
                        Status::InAir => None,
                    };
                    if let Some(sound) = sound {
                        let v = view_vector(yaw, 0.0);
                        let (dx, dz) = if i == 1 { (-v[2], v[0]) } else { (v[2], -v[0]) };
                        let pitch = 0.8 + 0.4 * random.next_float();
                        audio.play(sound, Some([pos.x + dx, pos.y, pos.z + dz]), 1.0, pitch);
                    }
                }
                b.paddles[i] += PI / 8.0;
            } else {
                b.paddles[i] = 0.0;
            }
        }
    }
    /// `AbstractBoat.onAboveBubbleColumn`: the client's half after the roll,
    /// the splash sound and particle at the boat.
    pub(in crate::game::client_side) fn boat_bubble_splash(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
    ) {
        use sunrise_level::particle_options::{ParticleOptions, ParticleType};
        let p = self
            .client
            .replica_store
            .view()
            .base(key)
            .expect("boat key is a live replica")
            .position();
        let pitch = 0.8 + 0.4 * lp.common.lv.world.random.get_mut().next_float();
        self.play_audio(
            lp,
            "minecraft:entity.generic.splash",
            Some([p.x, p.y, p.z]),
            1.0,
            pitch,
        );
        let x = p.x + f64::from(lp.common.lv.world.random.get_mut().next_float());
        let z = p.z + f64::from(lp.common.lv.world.random.get_mut().next_float());
        self.client.particles.0.add(
            &ParticleOptions::simple(ParticleType::Splash),
            [x, p.y + 0.7, z],
            [0.0; 3],
        );
    }
    /// AbstractBoatRenderer.
    pub fn boat_geometry(
        &self,
        lp: &mut crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
        run: &[EntityKey],
    ) {
        let a = alpha as f32;
        let range = super::entity_culling::default_range(
            glam::DVec3::new(WIDTH, HEIGHT, WIDTH),
            self.view_scale(),
        );
        for &key in run {
            let base = *self
                .client
                .replica_store
                .view()
                .base(key)
                .expect("boat key is a live replica");
            let (old_pos, old_yaw) = self
                .client
                .replicas
                .live_pose(key)
                .map(|pose| (pose.old_pos, pose.old_yaw))
                .expect("boat key has a live pose");
            let b = lp
                .common
                .lv
                .bodies
                .boats
                .get(key)
                .expect("boat key is live");
            let id = base.id.get();
            // LevelExtractor: the camera entity is not drawn from its own eyes.
            if self.hides_as_camera(lp, id) {
                continue;
            }
            // EntityRenderer.shouldRender.
            let (previous, position) = (at(old_pos), at(base.position()));
            if !self.standing_entity_in_view(
                camera, previous, position, alpha, WIDTH, HEIGHT, range, 0.0,
            ) {
                continue;
            }
            let culling = self.entity_cull_decision(lp, key, alpha);
            if culling.hides_entity() {
                continue;
            }
            let entity_start = out.len();
            self.mark_motion(
                entity_start,
                sunrise_gameplay_common::game::MOTION_OBJECT | u64::from(id),
            );
            let models = if b.chest {
                &self.client.boat_models.chest_models
            } else {
                &self.client.boat_models.models
            };
            let Some(model) = models.get(&*b.wood) else {
                continue;
            };
            let folder = if b.chest { "chest_boat" } else { "boat" };
            let Some(uv) = self
                .client
                .gui
                .atlas
                .sprites
                .get(&format!("entity/{folder}/{}", b.wood))
                .map(|r| [r.u0, r.v0, r.u1, r.v1])
            else {
                continue;
            };
            let now = base.position();
            let p = glam::DVec3::new(
                old_pos.x + (now.x - old_pos.x) * alpha,
                old_pos.y + (now.y - old_pos.y) * alpha,
                old_pos.z + (now.z - old_pos.z) * alpha,
            ) - camera;
            let yaw = sunrise_core::mth::rot_lerp_f32(a, old_yaw, base.yaw);
            if super::native_render_state_modifiers::any_render_state_modifiers() {
                let kind = b.entity_type();
                self.run_stock_render_state_modifiers(lp, &kind, id, || {
                    super::native_render_state_modifiers::basic_entity_render_state(
                        id,
                        a,
                        b.age as f32 + a,
                        yaw,
                        base.pitch,
                        (p + camera).to_array(),
                        [WIDTH as f32, HEIGHT as f32],
                        (HEIGHT as f32) * 0.85,
                        camera,
                    )
                });
            }
            let hurt = b.hurt_time as f32 - a;
            let damage = (b.damage - a).max(0.0);
            let mut base =
                glam::Mat4::from_translation(p.as_vec3() + glam::Vec3::new(0.0, 0.375, 0.0))
                    * glam::Mat4::from_rotation_y((180.0 - yaw) * trig::DEG_TO_RAD);
            if hurt > 0.0 {
                base *= glam::Mat4::from_rotation_x(
                    trig::sin(f64::from(hurt)) * hurt * damage / 10.0
                        * b.hurt_dir as f32
                        * trig::DEG_TO_RAD,
                );
            }
            // AbstractBoatRenderer.extractRenderState: bubbleAngle.
            let wobble = b.bubble_angle(a);
            // AbstractBoatRenderer.submit: a boat above water wobbles in a
            // bubble column, about the axis (1, 0, 1).
            if !b.under_water() && wobble.abs() >= 1.0e-5 {
                base *= glam::Mat4::from_axis_angle(
                    glam::Vec3::new(1.0, 0.0, 1.0).normalize(),
                    wobble * (std::f64::consts::PI / 180.0) as f32,
                );
            }
            base *= glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
                * glam::Mat4::from_rotation_y(90.0 * trig::DEG_TO_RAD);
            let mut poses = Poses::new(model);
            // AbstractBoatModel.animatePaddle
            for (side, name) in [(0usize, "left_paddle"), (1, "right_paddle")] {
                if !poses.has(name) {
                    continue;
                }
                let t = b.rowing_time(side, a);
                let lerp = |f: f32, lo: f32, hi: f32| lo + f.clamp(0.0, 1.0) * (hi - lo);
                let pose = poses.get(name);
                pose[3] = lerp(
                    (trig::sin(f64::from(-t)) + 1.0) / 2.0,
                    -PI / 3.0,
                    -PI / 12.0,
                );
                pose[4] = lerp(
                    (trig::sin(f64::from(-t + 1.0)) + 1.0) / 2.0,
                    -PI / 4.0,
                    PI / 4.0,
                );
                if side == 1 {
                    pose[4] = PI - pose[4];
                }
            }
            let l = lp.common.lv.world.light(
                now.x.floor() as i32,
                (now.y + 0.3).floor() as i32,
                now.z.floor() as i32,
            );
            let packed = (u32::from(l >> 4) * 16) | ((u32::from(l & 15) * 16) << 8);
            sunrise_client::mobs::render::draw(
                model,
                base,
                &poses,
                uv,
                0xFFFF_FFFF,
                packed,
                0,
                out,
            );
            // BoatRenderer.submitTypeAdditions: the water patch hides the water
            // inside the hull unless the boat is under water (RaftRenderer has none).
            if let Some(patch) = self.client.boat_models.water_patch.as_ref()
                && &*b.wood != "bamboo"
                && !matches!(b.status, Status::UnderWater | Status::UnderFlowingWater)
            {
                // Depth only, so its texture is never seen; one texel of the white sprite, the
                // same at every corner (no derivatives, so the base level at any distance), keeps
                // a shader pack's alpha test from throwing the patch away.
                let white = (self.client.gui.atlas.sprites.get("sunrise/white")).map_or(uv, |r| {
                    let (u, v) = ((r.u0 + r.u1) / 2.0, (r.v0 + r.v1) / 2.0);
                    [u, v, u, v]
                });
                sunrise_client::mobs::render::draw(
                    patch,
                    base,
                    &Poses::new(patch),
                    white,
                    0xFFFF_FFFF,
                    packed,
                    sunrise_client::gfx::WATER_MASK_OVERLAY,
                    out,
                );
            }
            self.finish_entity_occlusion(lp, culling, key, out, entity_start);
        }
    }

    pub(in crate::game) fn client_boat_can_simulate_movement(
        &self,
        _lp: &crate::game::ClientTurn,
        id: u32,
    ) -> bool {
        self.client
            .replicas
            .key_by_wire_i32(id as i32)
            .is_some_and(|key| self.controls_boat(key))
    }

    pub(in crate::game) fn client_tick_boat_leash(&mut self, _b: &mut Boat) {}

    /// Client-side `AbstractBoat.canAddPassenger` from the riding graph, the local rider included.
    pub(in crate::game) fn client_boat_has_room(
        &self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
    ) -> bool {
        let b = lp
            .common
            .lv
            .bodies
            .boats
            .get(key)
            .expect("boat key is live");
        !b.under_water()
            && self
                .client
                .replica_store
                .view()
                .riding()
                .seat_count(ClientOccupant(key))
                < b.max_passengers()
    }

    /// Client-side `player_boat_seat` from the riding graph + local rider.
    pub(in crate::game) fn client_player_boat_seat(
        &self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
    ) -> Vec3 {
        let b = lp
            .common
            .lv
            .bodies
            .boats
            .get(key)
            .expect("boat key is live");
        let base = *self
            .client
            .replica_store
            .view()
            .base(key)
            .expect("boat key is a live replica");
        let passengers = self
            .client
            .replica_store
            .view()
            .riding()
            .passengers_of(ClientOccupant(key));
        let local = self.client.replicas.local().map(|(local, _)| local);
        let (index, count) = local_boat_place(passengers, local);
        let scale = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or(1.0, |p| f64::from(p.scale));
        boat_seat_at(
            b,
            base.position(),
            base.yaw,
            index,
            count,
            false,
            PLAYER_RIDING_OFFSET * scale,
        )
    }

    pub(in crate::game) fn run_boat_authority_fixture(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        directory: &std::path::Path,
    ) -> sunrise_game_data::Result<()> {
        use serde::Deserialize;
        use serde_json::json;
        use std::sync::Mutex;

        #[derive(Deserialize)]
        struct Case {
            name: String,
            velocity: [f64; 3],
            spin: f32,
            #[serde(default)]
            owned: Vec<bool>,
            #[serde(default)]
            paddles: Option<PaddleCase>,
            #[serde(default)]
            attack: Option<serde_json::Value>,
        }
        #[derive(Deserialize)]
        struct PaddleCase {
            initial: [f32; 2],
            steps: Vec<PaddleStep>,
        }
        #[derive(Deserialize)]
        struct PaddleStep {
            occupied: bool,
            #[serde(default)]
            owned: bool,
            #[serde(default = "is_player")]
            first_player: bool,
            flags: [bool; 2],
        }
        fn is_player() -> bool {
            true
        }

        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(directory.join("inputs.json"))?)?;
        let total = cases.len();
        let has_attacks = cases.iter().any(|case| case.attack.is_some());
        let mut indexed: Vec<(usize, serde_json::Value)> = Vec::with_capacity(total);
        if has_attacks {
            let attacks = Arc::new(Mutex::new(Vec::new()));
            self.run_component_harness(
                sunrise_gameplay_common::game::integrated_link::ComponentHarness::BoatAuthorityAttacks(
                    directory.to_path_buf(),
                    attacks.clone(),
                ),
            )?;
            indexed.extend(std::mem::take(&mut *attacks.lock().unwrap()));
        }
        self.spawn_entity(lp, 1, "minecraft:oak_boat", [0.0, 100.0, 0.0], [0.0; 3]);
        let boat_key = self
            .client
            .replicas
            .key_by_wire_i32(1)
            .expect("boat replica spawned above");
        let player = mod_api::EntityId::from_wire(2).expect("2 is an entity id");
        self.bind_local_replica(player, 0, true)
            .ok_or("the boat authority fixture admits no local player")?;
        for (index, case) in cases.into_iter().enumerate() {
            if case.attack.is_some() {
                continue;
            }
            let [x, y, z] = case.velocity;
            let at = self
                .client
                .replica_store
                .view()
                .base(boat_key)
                .expect("boat key is a live replica")
                .position();
            self.set_boat_motion(boat_key, at, Vec3::new(x, y, z));
            let mut boat = Boat::new("oak".into(), Vec3::new(0.0, 100.0, 0.0), 0.0);
            boat.delta_rotation = case.spin;
            lp.common.lv.bodies.boats.insert(boat_key, boat);
            let mut steps = Vec::new();
            if let Some(paddles) = case.paddles {
                self.unseat_local();
                fixture_boat(lp, boat_key).paddles = paddles.initial;
                for step in paddles.steps {
                    let boat = fixture_boat(lp, boat_key);
                    boat.paddling = step.flags;
                    boat.paddle_controller = step.occupied && step.first_player;
                    self.fixture_owns_boat(boat_key, step.owned)?;
                    if step.owned {
                        fixture_boat(lp, boat_key).input = [
                            step.flags[1] && !step.flags[0],
                            step.flags[0] && !step.flags[1],
                            step.flags[0] && step.flags[1],
                            false,
                        ];
                        self.tick_fixture_boat(lp, boat_key);
                    }
                    self.tick_remote_boat_bubbles(lp, |_| true);
                    let boat = fixture_boat(lp, boat_key);
                    let rowing = [0.0, 0.25, 0.5, 1.0].map(|a| {
                        [0, 1].map(|side| format!("{:08x}", boat.rowing_time(side, a).to_bits()))
                    });
                    steps.push(json!({
                        "phase": boat.paddles.map(|p| format!("{:08x}", p.to_bits())),
                        "rowing": rowing,
                    }));
                }
                indexed.push((index, json!({"name": case.name, "steps": steps})));
                continue;
            }
            for owned in case.owned {
                self.fixture_owns_boat(boat_key, owned)?;
                if owned {
                    self.tick_fixture_boat(lp, boat_key);
                }
                self.tick_remote_boat_bubbles(lp, |_| true);
                let velocity = self
                    .client
                    .replica_store
                    .view()
                    .base(boat_key)
                    .expect("boat key is a live replica")
                    .velocity;
                let boat = fixture_boat(lp, boat_key);
                steps.push(json!({
                    "owned": owned,
                    "spin": format!("{:08x}", boat.delta_rotation.to_bits()),
                    "velocity": velocity.components().map(|v| format!("{:016x}", v.to_bits())),
                }));
            }
            indexed.push((index, json!({"name": case.name, "steps": steps})));
        }
        indexed.sort_by_key(|(index, _)| *index);
        let output: Vec<serde_json::Value> = indexed.into_iter().map(|(_, v)| v).collect();
        std::fs::write(directory.join("rust.json"), serde_json::to_vec(&output)?)?;
        Ok(())
    }
}

use sunrise_gameplay_common::game::boats_common::BoatsCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;

    fn key(slot: u32) -> EntityKey {
        EntityKey::from_parts(slot, 1)
    }

    fn seat(index: usize, count: usize) -> Vec3 {
        let at = Vec3::new(0.5, 64.0, 0.5);
        let boat = Boat::new("oak".into(), at, 0.0);
        boat_seat_at(&boat, at, 0.0, index, count, false, PLAYER_RIDING_OFFSET)
    }

    /// `getPassengers().indexOf(player)` and `size()`, with a rider not yet aboard counted after the others.
    #[test]
    fn the_local_rider_takes_its_own_place_among_a_boats_passengers() {
        let (me, other) = (key(1), key(2));
        let both = [ClientOccupant(other), ClientOccupant(me)];
        assert_eq!(local_boat_place(&both, Some(me)), (1, 2));
        assert_eq!(local_boat_place(&both[..1], Some(me)), (0, 2));
        assert_eq!(local_boat_place(&both[1..], Some(me)), (0, 1));
        assert_eq!(local_boat_place(&[], Some(me)), (0, 1));
        assert_eq!(local_boat_place(&both, None), (0, 3));
    }

    /// `AbstractBoat.getPassengerAttachmentPoint`: with two aboard the driver sits 0.2 ahead of the middle and the second 0.6 behind, 0.6 above the local player's feet less its vehicle attachment.
    #[test]
    fn a_boat_driver_and_second_passenger_sit_ahead_and_behind_the_middle() {
        let want_y = 64.0 + 0.1875 - 0.6;
        for (index, count, z) in [(0, 1, 0.5), (0, 2, 0.7), (1, 2, -0.1)] {
            let at = seat(index, count);
            assert!(at.x == 0.5 && (at.y - want_y).abs() < 1e-6, "{at:?}");
            assert!((at.z - z).abs() < 1e-6, "seat {index} of {count}: {at:?}");
        }
    }
}
