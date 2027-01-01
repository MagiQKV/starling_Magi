//! The HUD's hotbar, bars and mount hearts follow `Hud.getCameraPlayer`: the local player, another
//! player the server attached the camera to, or nothing when the camera is not a player.
use crate::game::ClientGame;
use crate::game::hotbar_items::HotbarSource;
use crate::game::remote_camera::CameraPlayer;
use mod_api::client::hud_layout::HeartKind;
use sunrise_client::hud_layout::{AirInputs, FoodInputs, HealthInputs, HotbarInputs};
use sunrise_items::equipment::OFFHAND;
use sunrise_sim::mobs::finalize::{self, Attr};
use sunrise_sim::store::entity_store::FamilyBody;
use sunrise_sim::store::occupant::ClientOccupant;

/// `FoodData`'s defaults, which a client keeps for every player but itself.
const REMOTE_FOOD: i32 = 20;
const REMOTE_SATURATION: f32 = 5.0;
/// `Entity.getMaxAirSupply`.
const MAX_AIR: i32 = 300;

impl ClientGame<'_> {
    /// `Hud.extractItemHotbar`'s inputs and where its stacks come from; None draws nothing.
    pub(in crate::game::client_side) fn camera_hotbar(
        &self,
        lp: &crate::game::ClientTurn,
        camera: CameraPlayer,
    ) -> Option<(HotbarInputs, HotbarSource)> {
        match camera {
            CameraPlayer::Absent => None,
            CameraPlayer::Own => {
                let partial = self.common.clock.fraction() as f32;
                let inputs = HotbarInputs {
                    selected: lp.common.pl.selected as i32,
                    right_handed: !self.client.settings.main_hand_left,
                    offhand: lp.common.pl.offhand.is_some(),
                    slots: std::array::from_fn(|i| {
                        lp.common.pl.inventory[i]
                            .as_ref()
                            .map(|_| (f32::from(self.client.hotbar_pop[i]) - partial).max(0.0))
                    }),
                    offhand_pop: (f32::from(self.client.hotbar_pop[9]) - partial).max(0.0),
                };
                Some((inputs, HotbarSource::Own))
            }
            CameraPlayer::Other(key) => {
                let m = lp.common.lv.bodies.mobs.get(key)?;
                let synced = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)?;
                // A client never syncs another player's selected slot: the main hand is slot 0.
                let inputs = HotbarInputs {
                    selected: 0,
                    right_handed: !synced.main_hand_left(),
                    offhand: m.extra.slot_stack(OFFHAND).is_some(),
                    slots: std::array::from_fn(|s| {
                        (s == 0 && m.extra.main_hand_stack().is_some()).then_some(0.0)
                    }),
                    offhand_pop: 0.0,
                };
                Some((inputs, HotbarSource::Mob(key)))
            }
            CameraPlayer::Detached => {
                let hud = self.detached_camera_hud()?;
                let inputs = HotbarInputs {
                    selected: 0,
                    right_handed: !hud.main_hand_left,
                    offhand: hud.offhand.is_some(),
                    slots: std::array::from_fn(|s| {
                        (s == 0 && hud.main_hand.is_some()).then_some(0.0)
                    }),
                    offhand_pop: 0.0,
                };
                Some((inputs, HotbarSource::DetachedCamera))
            }
        }
    }

    /// `Hud.getPlayerVehicleWithHealth`: the camera player's vehicle as its max health and health.
    pub fn camera_vehicle(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: CameraPlayer,
    ) -> Option<(f32, f32)> {
        let id = match camera {
            CameraPlayer::Absent | CameraPlayer::Detached => return None,
            CameraPlayer::Own => self.local_vehicle()?,
            CameraPlayer::Other(key) => self
                .client
                .replica_store
                .view()
                .riding()
                .vehicle_of(ClientOccupant(key))
                .map(ClientOccupant::key)
                .and_then(|v| self.client.replicas.wire_of_key(v))
                .map(|wire| wire.get())?,
        };
        // Another player can ride the local player, whose attributes and health
        // are kept on PlayerMotion rather than in the tracked entity table.
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id as u32 == id)
        {
            let p = lp.common.pl.player.as_mut()?;
            let max_health = p.attribute("minecraft:max_health").ok()? as f32;
            return Some((max_health, p.health.health()));
        }
        let key = self
            .client
            .replicas
            .key_by_wire(mod_api::EntityId::new(id)?)?;
        let (default_max, health) = if let Some(dragon) = lp.common.lv.bodies.dragons.get(key) {
            (
                sunrise_gameplay_common::game::dragon_common::MAX_HEALTH,
                self.client
                    .replica_store
                    .view()
                    .body(key)
                    .and_then(FamilyBody::health)
                    .unwrap_or(dragon.health),
            )
        } else if let Some(m) = lp.common.lv.bodies.mobs.get(key) {
            let synced = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)?;
            (m.attrs.max_health, synced.health())
        } else {
            let stand = lp.common.lv.bodies.armor_stands.get(key)?;
            (20.0, stand.health)
        };
        let max_health = self
            .common
            .motion
            .attributes()
            .id("minecraft:max_health")
            .and_then(|attr| self.remote_attribute(id as i32, attr))
            .map_or(default_max, |v| v as f32);
        Some((max_health, health))
    }

    /// `Hud.extractVehicleHealth`: `(max_hearts, health)` of `camera_vehicle`, when positive.
    pub fn camera_vehicle_health(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: CameraPlayer,
    ) -> Option<(i32, f32)> {
        let (max_health, health) = self.camera_vehicle(lp, camera)?;
        let hearts = sunrise_client::hud_layout::vehicle_max_hearts(max_health);
        (hearts > 0).then_some((hearts, health))
    }

    /// `Hud.extractPlayerHealth` inputs for `VanillaGuiLayer::PlayerHealth`; None draws nothing.
    pub(in crate::game::client_side) fn camera_health_inputs(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: CameraPlayer,
    ) -> Option<(HealthInputs, HeartKind)> {
        let (tick, millis) = (self.visual_ticks(lp) as i32, self.visual_millis(lp));
        match camera {
            CameraPlayer::Absent => None,
            CameraPlayer::Own => {
                let p = lp.common.pl.player.as_mut()?;
                let blink = self.client.health_hud.update_health(
                    p.health.health(),
                    tick,
                    millis,
                    p.health.hurt.cooldown > 0,
                );
                let inputs = HealthInputs {
                    tick,
                    max_health: p.attribute("minecraft:max_health").unwrap_or(20.0) as f32,
                    absorption: p.health.absorption(),
                    regeneration: lp.common.pl.potion_effects.get("regeneration").is_some(),
                    hardcore: self.common.level.hardcore,
                    blink,
                };
                let kind = self.player_heart_kind(lp)?;
                Some((inputs, kind))
            }
            CameraPlayer::Other(key) => {
                let (
                    mob_id,
                    health,
                    default_max,
                    absorption,
                    frozen,
                    invulnerable,
                    regeneration,
                    poison,
                    wither,
                ) = {
                    let m = lp.common.lv.bodies.mobs.get(key)?;
                    let synced =
                        sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)?;
                    let fx = &m.extra.client_effects;
                    (
                        self.client.replicas.wire_of_key(key)?.get() as i32,
                        synced.health(),
                        m.attrs.max_health,
                        m.absorption,
                        synced.is_fully_frozen(),
                        m.invulnerable > 0,
                        fx.get("regeneration").is_some(),
                        fx.get("poison").is_some(),
                        fx.get("wither").is_some(),
                    )
                };
                let max_health = self
                    .common
                    .motion
                    .attributes()
                    .id("minecraft:max_health")
                    .and_then(|attr| self.remote_attribute(mob_id, attr))
                    .map_or(default_max, |v| v as f32);
                let blink =
                    self.client
                        .health_hud
                        .update_health(health, tick, millis, invulnerable);
                let inputs = HealthInputs {
                    tick,
                    max_health,
                    absorption,
                    regeneration,
                    hardcore: self.common.level.hardcore,
                    blink,
                };
                let mut kind = if poison {
                    HeartKind::Poisoned
                } else if wither {
                    HeartKind::Withered
                } else if frozen {
                    HeartKind::Frozen
                } else {
                    HeartKind::Normal
                };
                self.native_player_heart_type(lp, &mut kind);
                Some((inputs, kind))
            }
            CameraPlayer::Detached => {
                let (
                    health,
                    max_health,
                    absorption,
                    frozen,
                    invulnerable,
                    regeneration,
                    poison,
                    wither,
                ) = {
                    let hud = self.detached_camera_hud()?;
                    (
                        hud.health,
                        hud.max_health,
                        hud.absorption,
                        hud.frozen,
                        hud.invulnerable,
                        hud.regeneration,
                        hud.poison,
                        hud.wither,
                    )
                };
                let blink =
                    self.client
                        .health_hud
                        .update_health(health, tick, millis, invulnerable);
                let inputs = HealthInputs {
                    tick,
                    max_health,
                    absorption,
                    regeneration,
                    hardcore: self.common.level.hardcore,
                    blink,
                };
                let mut kind = if poison {
                    HeartKind::Poisoned
                } else if wither {
                    HeartKind::Withered
                } else if frozen {
                    HeartKind::Frozen
                } else {
                    HeartKind::Normal
                };
                self.native_player_heart_type(lp, &mut kind);
                Some((inputs, kind))
            }
        }
    }

    /// `Hud.extractArmor` value for `VanillaGuiLayer::ArmorLevel`; None draws nothing.
    pub(in crate::game::client_side) fn camera_armor(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: CameraPlayer,
    ) -> Option<i32> {
        match camera {
            CameraPlayer::Absent => None,
            CameraPlayer::Own => {
                let p = lp.common.pl.player.as_mut()?;
                Some(
                    p.attribute("minecraft:armor")
                        .or_else(|_| p.attribute("armor"))
                        .unwrap_or(0.0) as i32,
                )
            }
            CameraPlayer::Other(key) => {
                let (mob_id, fallback) = {
                    let m = lp.common.lv.bodies.mobs.get(key)?;
                    (
                        self.client.replicas.wire_of_key(key)?.get() as i32,
                        finalize::value(m, Attr::Armor) as i32,
                    )
                };
                Some(
                    self.common
                        .motion
                        .attributes()
                        .id("minecraft:armor")
                        .and_then(|attr| self.remote_attribute(mob_id, attr))
                        .map_or(fallback, |v| v.floor() as i32),
                )
            }
            CameraPlayer::Detached => self.detached_camera_hud().map(|hud| hud.armor),
        }
    }

    /// `Hud.extractFood` inputs for `VanillaGuiLayer::FoodLevel`; None draws nothing.
    pub(in crate::game::client_side) fn camera_food_inputs(
        &self,
        lp: &crate::game::ClientTurn,
        camera: CameraPlayer,
    ) -> Option<FoodInputs> {
        let tick = self.visual_ticks(lp) as i32;
        match camera {
            CameraPlayer::Absent => None,
            CameraPlayer::Own => {
                let p = lp.common.pl.player.as_ref()?;
                Some(FoodInputs {
                    tick,
                    food: p.health.food.food,
                    saturation: p.health.food.saturation,
                    hunger: lp.common.pl.potion_effects.get("hunger").is_some(),
                })
            }
            CameraPlayer::Other(key) => Some(FoodInputs {
                tick,
                food: REMOTE_FOOD,
                saturation: REMOTE_SATURATION,
                hunger: lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get(key)?
                    .extra
                    .client_effects
                    .get("hunger")
                    .is_some(),
            }),
            CameraPlayer::Detached => Some(FoodInputs {
                tick,
                food: REMOTE_FOOD,
                saturation: REMOTE_SATURATION,
                hunger: self.detached_camera_hud()?.hunger,
            }),
        }
    }

    /// `Hud.extractAirBubbles` inputs for `VanillaGuiLayer::AirLevel`; only the local player plays pop sounds.
    pub(in crate::game::client_side) fn camera_air_inputs(
        &self,
        lp: &crate::game::ClientTurn,
        camera: CameraPlayer,
    ) -> Option<(AirInputs, Option<[f64; 3]>)> {
        let tick = self.visual_ticks(lp) as i32;
        match camera {
            CameraPlayer::Absent => None,
            CameraPlayer::Own => {
                let p = lp.common.pl.player.as_ref()?;
                Some((
                    AirInputs {
                        tick,
                        air: p.air,
                        max_air: MAX_AIR,
                        // Hud.extractAirBubbles checks the fluid at the eyes, not the block.
                        under_water: p.is_eye_in_fluid(sunrise_sim::motion::WATER),
                    },
                    Some([p.position.x, p.position.y, p.position.z]),
                ))
            }
            CameraPlayer::Other(key) => {
                let m = lp.common.lv.bodies.mobs.get(key)?;
                let synced = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)?;
                Some((
                    AirInputs {
                        tick,
                        air: synced.air(),
                        max_air: MAX_AIR,
                        under_water: m.fluids.eye_in_water,
                    },
                    None,
                ))
            }
            CameraPlayer::Detached => {
                let hud = self.detached_camera_hud()?;
                Some((
                    AirInputs {
                        tick,
                        air: hud.air,
                        max_air: MAX_AIR,
                        under_water: hud.under_water,
                    },
                    None,
                ))
            }
        }
    }
}
