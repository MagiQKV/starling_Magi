//! The native parity harness runs the client boat ticker and authoritative
//! boat attacks without a renderer, on an empty world.
use crate::game::ServerGame;
use serde::Deserialize;
use serde_json::json;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use sunrise_core::geometry::Vec3;
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
    cold::ColdBase,
};

#[derive(Deserialize)]
struct Case {
    name: String,
    velocity: [f64; 3],
    spin: f32,
    #[serde(default)]
    attack: Option<Attack>,
}

#[derive(Deserialize)]
struct Attack {
    yaw: f32,
    sprint: bool,
    ticks: i32,
    player_velocity: [f64; 3],
    #[serde(default)]
    knockback: u8,
    #[serde(default)]
    creative: bool,
}

impl ServerGame<'_> {
    /// Runs authoritative boat-attack cases on a server-role `Game`.
    pub(in crate::game::server_side) fn run_boat_authority_attacks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        directory: &Path,
        out: &Arc<Mutex<Vec<(usize, serde_json::Value)>>>,
    ) -> Result<()> {
        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(directory.join("inputs.json"))?)?;
        let mut results = Vec::new();
        let mut previous = None;
        for (index, case) in cases.into_iter().enumerate() {
            let Some(attack) = case.attack else {
                continue;
            };
            if let Some(old) = previous.take() {
                self.edit_server(lp).remove(old, RemovalReason::Discarded);
                lp.common.lv.bodies.boats.remove(old);
            }
            let at = Vec3::new(0.0, 100.0, 0.0);
            let mut boat = Boat::new("oak".into(), at, 0.0);
            boat.delta_rotation = case.spin;
            let id = index as u32 + 1;
            let mut base = EntityBase::new(
                mod_api::EntityId::new(id).unwrap(),
                boat.kind(),
                [0, 0, 0, id as i32],
                at,
                DEFAULT_MAX_AIR,
            );
            let [x, y, z] = case.velocity;
            base.velocity = Vec3::new(x, y, z);
            let key = self.admit_new_boat(lp, base, ColdBase::new(), boat);
            previous = Some(key);
            let mut player = sunrise_sim::motion::PlayerMotion::new(self.common.motion, Vec3::ZERO);
            player.velocity = Vec3::new(
                attack.player_velocity[0],
                attack.player_velocity[1],
                attack.player_velocity[2],
            );
            player.set_sprinting(attack.sprint)?;
            self.with_console_body(lp, Box::new(player), |game, lp| -> Result<()> {
                lp.common.pl.inventory.fill(None);
                lp.common.pl.selected = 0;
                if attack.knockback > 0 {
                    lp.common.pl.inventory[0] = sunrise_items::item_data::parse_stack(&format!(
                        r#"{{id:"minecraft:stick",count:1,components:{{"minecraft:enchantments":{{"minecraft:knockback":{}}}}}}}"#,
                        attack.knockback
                    ))?;
                }
                lp.common.pl.yaw = attack.yaw;
                lp.pl.attack_ticks = attack.ticks;
                lp.common.pl.creative = attack.creative;
                game.strike_boat(lp, key);
                let live = lp
                    .common
                    .lv
                    .store
                    .base(key)
                    .filter(|base| !base.is_removed() && lp.common.lv.bodies.boats.contains(key));
                let player = lp.common.pl.player.as_ref().unwrap();
                results.push((
                    index,
                    json!({
                        "name": case.name,
                        "velocity": live.map(|base| base.velocity.components().map(|v| format!("{:016x}", v.to_bits()))),
                        "destroyed": live.is_none(),
                        "player_velocity": player.velocity.components().map(|v| format!("{:016x}", v.to_bits())),
                        "sprint": player.sprinting,
                    }),
                ));
                Ok(())
            })?;
        }
        *out.lock().unwrap() = results;
        Ok(())
    }
}
