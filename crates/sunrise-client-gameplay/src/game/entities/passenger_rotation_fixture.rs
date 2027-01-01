//! Headless passenger-list rotation check through the real remote client path (`remote_set_passengers`).
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use sunrise_core::fast_hash::FxHashMap;
use sunrise_core::geometry::Vec3;
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_protocol::connection::Pipe;
use sunrise_sim::motion::PlayerMotion;

#[derive(Deserialize)]
struct Case {
    name: String,
    pose: FxHashMap<String, [f32; 6]>, // LOOKUP
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Step {
    Turn {
        turn: String,
        pose: [f32; 6],
    },
    Ride {
        vehicle: String,
        passengers: Vec<String>,
    },
}

fn entity_id(name: &str) -> i32 {
    match name {
        "player" => 1,
        "zombie" => 2,
        "horse" => 3,
        _ => 4,
    }
}

fn hex(value: f32) -> String {
    format!("{:08x}", value.to_bits())
}

impl crate::game::ClientGame<'_> {
    /// `[yRot, xRot, yRotO, xRotO, yHeadRot, yHeadRotO]` onto the fields the rider's snap writes.
    fn set_passenger_pose(&mut self, lp: &mut crate::game::ClientTurn, name: &str, pose: [f32; 6]) {
        let [yaw, pitch, yaw_old, pitch_old, head, head_old] = pose;
        let key = self.client.replicas.key_by_wire_i32(entity_id(name));
        match name {
            "player" => {
                lp.common.pl.yaw = yaw;
                lp.common.pl.pitch = pitch;
                self.client.rope_rot_old = (yaw_old, pitch_old);
                if let Some(player) = lp.common.pl.player.as_mut() {
                    player.head_yaw = head;
                }
                self.client
                    .player_model_old
                    .as_mut()
                    .expect("fixture player model's old pose")
                    .pitch = pitch_old;
                if let Some((local, _)) = self.client.replicas.local() {
                    let mut edit = self.client.replica_store.edit();
                    if let Some((mut live, _)) = edit.turn_view(local) {
                        live.set_rotation(yaw, pitch);
                    }
                    edit.commit();
                }
            }
            "boat" => {
                let key = key.expect("fixture boat is spawned");
                let boat = lp
                    .common
                    .lv
                    .bodies
                    .boats
                    .get_mut(key)
                    .expect("fixture boat is registered");
                boat.yaw = yaw;
                boat.previous_yaw = yaw_old;
                let mut edit = self.client.replica_store.edit();
                if let Some((mut live, _)) = edit.turn_view(key) {
                    live.set_rotation(yaw, pitch);
                }
                edit.commit();
            }
            _ => {
                let Some(key) = key else {
                    return;
                };
                if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    m.head_yaw = head;
                    let pose = self
                        .client
                        .replicas
                        .live_pose_mut(key)
                        .expect("fixture mob's live pose");
                    pose.old_yaw = yaw_old;
                    pose.old_pitch = pitch_old;
                    pose.head_yaw = head;
                    pose.old_head_yaw = head_old;
                    let mut edit = self.client.replica_store.edit();
                    if let Some((mut live, _)) = edit.turn_view(key) {
                        live.set_rotation(yaw, pitch);
                    }
                    edit.commit();
                }
            }
        }
    }

    fn passenger_snapshot(&self, lp: &crate::game::ClientTurn) -> Value {
        let mut out = serde_json::Map::new();
        if let Some(player) = lp.common.pl.player.as_ref() {
            let model_old = self
                .client
                .player_model_old
                .expect("fixture player model's old pose");
            let model_pitch = self
                .client
                .replicas
                .local()
                .and_then(|(k, _)| self.client.replica_store.view().base(k))
                .map_or(lp.common.pl.pitch, |base| base.pitch);
            out.insert(
                "player".into(),
                json!({
                    "yRot": hex(lp.common.pl.yaw),
                    "yRotO": hex(self.client.rope_rot_old.0),
                    "xRot": hex(lp.common.pl.pitch),
                    "xRotO": hex(self.client.rope_rot_old.1),
                    "yHeadRot": hex(player.head_yaw),
                    "modelPitch": hex(model_pitch),
                    "modelPitchO": hex(model_old.pitch),
                }),
            );
        }
        for (name, id) in [("zombie", 2), ("horse", 3)] {
            let key = self.client.replicas.key_by_wire_i32(id);
            let mob = key.and_then(|key| lp.common.lv.bodies.mobs.get(key));
            let base = key.and_then(|key| self.client.replica_store.view().base(key).copied());
            let old = key.and_then(|key| self.client.replicas.old_living(key));
            if let (Some(m), Some(base), Some(old)) = (mob, base, old) {
                out.insert(
                    name.into(),
                    json!({
                        "yRot": hex(base.yaw),
                        "yRotO": hex(old.yaw),
                        "xRot": hex(base.pitch),
                        "xRotO": hex(old.pitch),
                        "yHeadRot": hex(m.head_yaw),
                        "yHeadRotO": hex(old.head_yaw),
                    }),
                );
            }
        }
        let boat = self
            .client
            .replicas
            .key_by_wire_i32(4)
            .and_then(|key| lp.common.lv.bodies.boats.get(key));
        if let Some(b) = boat {
            out.insert(
                "boat".into(),
                json!({"yRot": hex(b.yaw), "yRotO": hex(b.previous_yaw)}),
            );
        }
        Value::Object(out)
    }

    pub(in crate::game::client_side) fn run_passenger_rotation_fixture(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        directory: &Path,
    ) -> Result<()> {
        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(directory.join("inputs.json"))?)?;
        let (client, peer) = Pipe::pair();
        self.connect_local(lp, client, "PassengerRotationFixture")?;
        let remote = self.client.remote.as_mut().unwrap();
        remote.entity_id = 1;
        remote.logged_in = true;
        let profile = remote.profile;
        let player = mod_api::EntityId::from_wire(1).expect("1 is an entity id");
        self.bind_local_replica(player, profile, true)
            .ok_or("the passenger rotation fixture admits no local player")?;
        lp.common.pl.player.set_live(PlayerMotion::new(
            self.common.motion,
            Vec3::new(0.0, 100.0, 0.0),
        ));
        self.tick_player_model(lp);
        self.spawn_entity(lp, 2, "minecraft:zombie", [0.0, 100.0, 0.0], [0.0; 3]);
        self.spawn_entity(lp, 3, "minecraft:horse", [0.0, 100.0, 0.0], [0.0; 3]);
        self.spawn_entity(lp, 4, "minecraft:oak_boat", [0.0, 100.0, 0.0], [0.0; 3]);
        let boat_key = self
            .client
            .replicas
            .key_by_wire_i32(4)
            .expect("boat replica spawned above");
        // The headless fixture has no boat models, so seed the body store separately.
        lp.common.lv.bodies.boats.insert(
            boat_key,
            Boat::new("oak".into(), Vec3::new(0.0, 100.0, 0.0), 0.0),
        );

        let mut output = Vec::new();
        for case in cases {
            // Empty lists dismount every rider the last case left aboard.
            self.remote_set_passengers(lp, 3, Vec::new());
            self.remote_set_passengers(lp, 4, Vec::new());
            // ORDER-FREE: each name seeds its own entity's pose
            for (name, pose) in &case.pose {
                self.set_passenger_pose(lp, name, *pose);
            }
            let mut steps = Vec::new();
            for step in case.steps {
                match step {
                    Step::Turn { turn, pose } => self.set_passenger_pose(lp, &turn, pose),
                    Step::Ride {
                        vehicle,
                        passengers,
                    } => {
                        let ids = passengers.iter().map(|p| entity_id(p)).collect();
                        self.remote_set_passengers(lp, entity_id(&vehicle), ids);
                    }
                }
                steps.push(self.passenger_snapshot(lp));
            }
            output.push(json!({"name": case.name, "steps": steps}));
        }
        peer.shutdown();
        self.client.remote = None;
        std::fs::write(directory.join("rust.json"), serde_json::to_vec(&output)?)?;
        Ok(())
    }
}
