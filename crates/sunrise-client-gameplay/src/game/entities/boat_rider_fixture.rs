//! Headless passenger-order regression through the real remote client paths.
use super::Keys;
use serde::Deserialize;
use serde_json::json;
use std::path::Path;
use sunrise_client::held::Source;
use sunrise_core::geometry::Vec3;
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_protocol::{connection::Pipe, packets::play::Serverbound};
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::occupant::ClientOccupant;
use winit::keyboard::KeyCode;

#[derive(Deserialize)]
struct Case {
    name: String,
    first: Vec<bool>,
    velocity: [f64; 3],
    spin: f32,
    keys: [bool; 4],
    event: i8,
}
impl crate::game::ClientGame<'_> {
    pub(in crate::game::client_side) fn run_boat_rider_fixture(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        directory: &Path,
    ) -> Result<()> {
        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(directory.join("inputs.json"))?)?;
        let (client, peer) = Pipe::pair();
        self.connect_local(lp, client, "BoatSeatFixture")?;
        let remote = self.client.remote.as_mut().unwrap();
        remote.entity_id = 1;
        let profile = remote.profile;
        let player = mod_api::EntityId::from_wire(1).expect("1 is an entity id");
        self.bind_local_replica(player, profile, true)
            .ok_or("the boat rider fixture admits no local player")?;
        lp.common.pl.player.set_live(PlayerMotion::new(
            self.common.motion,
            Vec3::new(0.0, 100.0, 0.0),
        ));
        self.spawn_entity(lp, 2, "minecraft:marker", [0.0, 100.0, 0.0], [0.0; 3]);
        self.spawn_entity(lp, 3, "minecraft:oak_boat", [0.0, 100.0, 0.0], [0.0; 3]);
        let boat_key = self
            .client
            .replicas
            .key_by_wire_i32(3)
            .expect("boat replica spawned above");

        let mut output = Vec::new();
        for case in cases {
            let mut b = Boat::new("oak".into(), Vec3::new(0.0, 100.0, 0.0), 0.0);
            let [x, y, z] = case.velocity;
            let mut edit = self.client.replica_store.edit();
            edit.set_position(ClientOccupant(boat_key), Vec3::new(0.0, 100.0, 0.0));
            if let Some((mut live, _)) = edit.turn_view(boat_key) {
                live.set_rotation(0.0, 0.0);
                live.set_velocity(Vec3::new(x, y, z));
            }
            edit.commit();
            b.delta_rotation = case.spin;
            for key in self.client.keys.release_source(Source::Agent) {
                self.release_device_key(&key, Source::Agent);
            }
            for (key, held) in [KeyCode::KeyA, KeyCode::KeyD, KeyCode::KeyW, KeyCode::KeyS]
                .into_iter()
                .zip(case.keys)
            {
                if held {
                    self.press_device_key(key, Source::Agent);
                }
            }
            lp.common.lv.bodies.boats.insert(boat_key, b);
            let mut steps = Vec::new();
            for first in case.first {
                self.remote_set_passengers(lp, 3, if first { vec![1, 2] } else { vec![2, 1] });
                let mut accepts_server_moves = false;
                self.tick_remote_objects(
                    lp,
                    |_, p| {
                        accepts_server_moves = true;
                        p
                    },
                    |_, yaw| yaw,
                    |_, _| false,
                    |_| true,
                );
                let keys = Keys {
                    left: case.keys[0],
                    right: case.keys[1],
                    forward: case.keys[2],
                    backward: case.keys[3],
                    ..Keys::default()
                };
                if !self.remote_ride(lp, keys) {
                    self.remote_charge_jump(lp, keys);
                }
                self.client_position_riders(lp);
                let packets = self.remote_vehicle_packets(lp);
                if case.event != 0 {
                    self.remote_boat_event(lp, 3, case.event);
                }
                let boat = lp
                    .common
                    .lv
                    .bodies
                    .boats
                    .get(boat_key)
                    .expect("boat body inserted above");
                let velocity = self
                    .client
                    .replica_store
                    .view()
                    .base(boat_key)
                    .expect("boat base spawned above")
                    .velocity;
                let controlled = self.client.replicas.local().map(|(local, _)| local)
                    == self
                        .client
                        .replica_store
                        .view()
                        .riding()
                        .first_passenger(ClientOccupant(boat_key))
                        .map(ClientOccupant::key);
                steps.push(json!({
                    "controlled": controlled,
                    "accepts_server_moves": accepts_server_moves,
                    "hands_busy": self.hands_busy(),
                    "moves": packets.iter().filter(|p| matches!(p, Serverbound::MoveVehicle(_))).count(),
                    "paddles": packets.iter().filter(|p| matches!(p, Serverbound::PaddleBoat(_))).count(),
                    "spin": format!("{:08x}", boat.delta_rotation.to_bits()),
                    "velocity": velocity.components().map(|v| format!("{:016x}", v.to_bits())),
                }));
            }
            output.push(json!({"name": case.name, "steps": steps}));
        }
        peer.shutdown();
        self.client.remote = None;
        std::fs::write(directory.join("rust.json"), serde_json::to_vec(&output)?)?;
        Ok(())
    }
}
