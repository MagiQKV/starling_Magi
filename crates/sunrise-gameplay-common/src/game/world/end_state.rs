use std::{collections::HashMap, sync::Arc};
use sunrise_core::{
    geometry::{
        Vec3,
        trig::{self, Mth},
    },
    random::{LegacyRandom, RandomSource},
};
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::vanillagen::VanillaTerrain;

/// ServerLevel.END_SPAWN_POINT.
pub const END_SPAWN: [i32; 3] = [100, 50, 0];

/// A gateway teleport waiting for its destination chunks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayJob {
    /// TheEndGatewayBlockEntity.findOrCreateValidTeleportPos from this gateway.
    /// `exact` is the gateway's own `ExactTeleport`, read while its chunk is loaded.
    Find { gateway: [i32; 3], exact: bool },
    /// A known exit (exact, or findExitPosition around it).
    Known { exit: [i32; 3], exact: bool },
}

/// An entity travelling through an End gateway, live in the End while the job finds where it lands (`TheEndGatewayBlockEntity.getPortalPosition`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GatewayArrival {
    /// The traveller's entity id.
    pub traveller: u32,
    /// The gateway's exit, or the search for one.
    pub job: GatewayJob,
    /// The spot to load before the job is resolved.
    pub target: Vec3,
}

impl GatewayJob {
    /// The source of a new exit must stay loaded until its block entity is updated.
    pub fn source_chunk(self) -> Option<(i32, i32)> {
        match self {
            Self::Find { gateway, .. } => Some((gateway[0] >> 4, gateway[2] >> 4)),
            Self::Known { .. } => None,
        }
    }

    /// TheEndGatewayBlockEntity.getPortalPosition, using the gateway block entity.
    pub fn for_gateway(gateway: [i32; 3], entity: Option<&BlockEntity>) -> Self {
        let configured = match entity {
            Some(BlockEntity::EndGateway(g)) => g.exit_portal.map(|exit| (exit, g.exact_teleport)),
            _ => None,
        };
        match configured {
            Some((exit, exact)) => Self::Known { exit, exact },
            // Worldgen return gateways (end_gateway_return) lead exactly to the End spawn.
            None if sunrise_core::geometry::length(
                f64::from(gateway[0]),
                f64::from(gateway[2]),
            ) > 512.0 =>
            {
                Self::Known {
                    exit: END_SPAWN,
                    exact: true,
                }
            }
            None => Self::Find {
                gateway,
                exact: exact_teleport(entity),
            },
        }
    }
}

/// `TheEndGatewayBlockEntity.exactTeleport` of the block entity at a gateway
/// (false without one).
pub fn exact_teleport(entity: Option<&BlockEntity>) -> bool {
    matches!(entity, Some(BlockEntity::EndGateway(g)) if g.exact_teleport)
}

/// The End state of one level.
#[derive(Default)]
pub struct EndLevelState {
    /// The Overworld generator, for stronghold positions (ServerLevel.findNearestMapStructure).
    pub locator: std::sync::Mutex<Option<Arc<VanillaTerrain>>>,
}

impl EndLevelState {
    pub fn new(locator: Option<Arc<VanillaTerrain>>) -> Self {
        Self {
            locator: std::sync::Mutex::new(locator),
        }
    }
    pub fn locator(&self) -> Option<Arc<VanillaTerrain>> {
        self.locator.lock().unwrap().clone()
    }
    pub fn set_locator(&self, terrain: Option<Arc<VanillaTerrain>>) {
        *self.locator.lock().unwrap() = terrain;
    }
}

#[derive(Default)]
pub struct EndState {
    /// Ticks until the player can use a gateway again (TheEndGatewayBlockEntity cooldown).
    pub gateway_cooldown: u32,
    pub gateways: HashMap<u32, sunrise_sim::end_gateway::Traveller>,
    /// The entities that went through a gateway, waiting for its exit.
    pub arrivals: Vec<GatewayArrival>,
    /// The chunks kept loaded for those arrivals.
    pub areas: Vec<(i32, i32)>,
    /// `Entity.placePortalTicket` of the pearls that came out of a gateway:
    /// the chunk each landed in, kept loaded for the ticks left of its
    /// `TicketType.PORTAL`, so that it can come down and take its owner there.
    pub tickets: Vec<((i32, i32), u32)>,
    pub flash: EndFlash,
}

/// EndFlashState: a purple flash in the End sky every 600 ticks that also
/// lights the world (the lightmap's sky factor).
#[derive(Default)]
pub struct EndFlash {
    pub(in crate::game) seed: Option<i64>,
    pub(in crate::game) offset: i32,
    pub(in crate::game) duration: i32,
    pub(in crate::game) intensity: f32,
    pub(in crate::game) old_intensity: f32,
    pub x_angle: f32,
    pub y_angle: f32,
}
impl EndFlash {
    pub fn tick(&mut self, clock: i64) {
        let seed = clock.div_euclid(600);
        if self.seed != Some(seed) {
            let mut random = LegacyRandom::new(seed);
            random.next_float();
            let between = |r: &mut LegacyRandom, lo: i32, hi: i32| {
                r.next_int_bound(hi - lo + 1).unwrap_or(0) + lo
            };
            self.offset = between(&mut random, 0, 200);
            self.duration = between(&mut random, 100, 380.min(600 - self.offset));
            self.x_angle = random.next_float() * 70.0 - 60.0;
            self.y_angle = random.next_float() * 360.0 - 180.0;
            self.seed = Some(seed);
        }
        self.old_intensity = self.intensity;
        let t = clock.rem_euclid(600) as i32;
        self.intensity = if t >= self.offset && t <= self.offset + self.duration {
            ((t - self.offset) as f32 * std::f32::consts::PI / self.duration as f32).msin()
        } else {
            0.0
        };
    }
    /// `EndFlashState.flashStartedThisTick`.
    pub fn started_this_tick(&self) -> bool {
        self.intensity > 0.0 && self.old_intensity <= 0.0
    }
    pub fn intensity(&self, partial: f32) -> f32 {
        self.old_intensity + (self.intensity - self.old_intensity) * partial
    }
    /// SkyRenderer.renderEndFlash's pose: the sprite at height 100 turned to the flash.
    pub fn pose(&self) -> glam::Mat4 {
        flash_pose(self.x_angle, self.y_angle)
    }
}

pub fn flash_pose(x_angle: f32, y_angle: f32) -> glam::Mat4 {
    glam::Mat4::from_rotation_y((180.0 - y_angle) * trig::DEG_TO_RAD)
        * glam::Mat4::from_rotation_x((-90.0 - x_angle) * trig::DEG_TO_RAD)
}

/// The EyeOfEnder entity's own state; its id, position, motion and fire live on the store's `EntityBase`.
#[derive(Clone)]
pub struct EyeOfEnder {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    /// `EyeOfEnder.target`: set by `signalTo` for a thrown eye; a summoned or loaded eye has none and flies on by its motion.
    pub target: Option<glam::DVec3>,
    /// `EyeOfEnder.life`, counted on the server only and not saved.
    pub life: i32,
    /// `EyeOfEnder.surviveAfterDeath`: drops its item at the end instead of shattering.
    pub survive: bool,
    /// `EyeOfEnder.getItem`, kept whole for the drop; the synced `DATA_ITEM_STACK` slot carries its wire form.
    pub item: Arc<ItemStack>,
}
sunrise_mod_runtime::impl_attachment_lifetime!(EyeOfEnder);

impl EyeOfEnder {
    /// EyeOfEnder.updateDeltaMovement.
    pub fn update_delta(
        old: glam::DVec3,
        position: glam::DVec3,
        target: glam::DVec3,
    ) -> glam::DVec3 {
        let horizontal = glam::DVec3::new(target.x - position.x, 0.0, target.z - position.z);
        let length = horizontal.length();
        let old_horizontal = sunrise_core::geometry::length(old.x, old.z);
        let mut wanted_speed = old_horizontal + 0.0025 * (length - old_horizontal);
        let mut y = old.y;
        if length < 1.0 {
            wanted_speed *= 0.8;
            y *= 0.8;
        }
        let wanted_y = if position.y - old.y < target.y {
            1.0
        } else {
            -1.0
        };
        horizontal * (wanted_speed / length)
            + glam::DVec3::new(0.0, y + (wanted_y - y) * 0.015, 0.0)
    }
}
