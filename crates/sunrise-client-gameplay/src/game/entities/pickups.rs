//! `ItemPickupParticle`: a taken item entity, experience orb, arrow or trident flies
//! into whoever took it over three ticks (`ClientPacketListener.handleTakeItemEntity`
//! adds one for every `ClientboundTakeItemEntityPacket`), drawn with the render
//! state it had when it was taken (`extractEntity(from, 1.0F)`).
use crate::game::ClientGame;
use crate::game::client_side::replicas::OwnedPose;
use sunrise_assets::item_model::DisplayContext;
use sunrise_client::item_render::ItemRenderState;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::{
    entities::{ExperienceOrb, ItemEntity},
    projectiles::Projectile,
};

/// `ItemPickupParticle.LIFE_TIME`.
const LIFE_TIME: u32 = 3;

/// The taken entity, as it was when taken.
pub(in crate::game) enum Taken {
    Item(Box<ItemEntity>),
    Orb(Box<ExperienceOrb>),
    Arrow(Box<Projectile>),
    Trident(Box<sunrise_sim::thrown_trident::ThrownTrident>),
}
/// Whoever took it: the particle's `target`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::game) enum Collector {
    Player,
    /// A mob, or another player on a server (both kept as mobs here).
    Mob(u32),
}

/// Render state extracted at `handleTakeItemEntity` and reused across the pickup's life.
pub(in crate::game::client_side) struct ItemPickupRender {
    /// `ItemEntityRenderState.item`, resolved for `GROUND` with the entity's id as seed.
    pub model: ItemRenderState,
    /// The block's packed light at the extracted eye probe (`EntityRenderState.lightCoords`).
    pub scene_light: u8,
    /// `EntityRenderState.displayFireAnimation`: the flame overlay the particle draws.
    pub on_fire: bool,
}

pub struct Pickup {
    pub(in crate::game) taken: Taken,
    /// Extracted render state captured at `handleTakeItemEntity` for `Taken::Item`.
    pub(in crate::game::client_side) item_render: Option<ItemPickupRender>,
    collector: Collector,
    /// The taken entity's wire id and snapshot when taken; its position at take is `pose.pos`.
    pub(in crate::game) wire: u32,
    pub(in crate::game) pose: OwnedPose,
    life: u32,
    target: [f64; 3],
    target_old: [f64; 3],
}

/// `ParticleEngine`'s ITEM_PICKUP group and the particles waiting to join it.
#[derive(Default)]
pub struct Pickups {
    pub live: Vec<Pickup>,
    added: Vec<Pickup>,
    /// The particles made so far, by kind of taken entity (for sunrise-ctl).
    made: std::collections::BTreeMap<&'static str, u64>,
}
impl Pickups {
    pub fn clear(&mut self) {
        self.live.clear();
        self.added.clear();
    }
    pub fn made(&self) -> &std::collections::BTreeMap<&'static str, u64> {
        &self.made
    }
}

/// `ItemPickupParticleGroup.ParticleInstance.fromParticle`: the position at
/// `partial`, from the taken entity's to the collector's (lerped between ticks)
/// along the square of the particle's age.
pub(in crate::game::client_side) fn position(p: &Pickup, partial: f64) -> [f64; 3] {
    let time = (p.life as f32 + partial as f32) / LIFE_TIME as f32;
    let time = f64::from(time * time);
    let from = [p.pose.pos.x, p.pose.pos.y, p.pose.pos.z];
    std::array::from_fn(|i| {
        let target = p.target_old[i] + partial * (p.target[i] - p.target_old[i]);
        from[i] + time * (target - from[i])
    })
}

impl ClientGame<'_> {
    /// The snapshot of replica `key` for a pickup: its base and live pose, as taken.
    pub(in crate::game) fn replica_snapshot_pose(
        &self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
    ) -> Option<OwnedPose> {
        let base = self.client.replica_store.base(key)?;
        let live = self.client.replicas.live_pose(key)?;
        // Pickup particles never read eye_height.
        let eye_height = live
            .size_answer
            .map(|answer| answer.vanilla[2])
            .or_else(|| {
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .map(|m| m.eye_height() as f32)
            })
            .unwrap_or(0.0);
        Some(OwnedPose {
            pos: base.position(),
            old_pos: live.old_pos,
            yaw: base.yaw,
            old_yaw: live.old_yaw,
            pitch: base.pitch,
            old_pitch: live.old_pitch,
            head_yaw: live.head_yaw,
            old_head_yaw: live.old_head_yaw,
            eye_height,
            kind: base.kind,
        })
    }
    /// `ItemPickupParticle.updatePosition`: the collector's x and z, halfway up to its eyes.
    fn collector_target(
        &self,
        lp: &crate::game::ClientTurn,
        collector: Collector,
    ) -> Option<[f64; 3]> {
        let (p, eye) = match collector {
            Collector::Player => {
                let p = lp.common.pl.player.as_ref()?;
                (p.position, f64::from(p.dimensions.eye_height))
            }
            Collector::Mob(id) => {
                let key = self.client.replicas.key_by_wire_i32(id as i32)?;
                let m = lp.common.lv.bodies.mobs.get(key)?;
                let at = self.client.replica_store.view().base(key)?.position();
                (at, m.eye_height())
            }
        };
        Some([p.x, (p.y + (p.y + eye)) / 2.0, p.z])
    }
    /// `handleTakeItemEntity`: `particleEngine.add(new ItemPickupParticle(...))` when the
    /// collector is known; it joins the group at the end of the next particle tick.
    pub(in crate::game) fn add_pickup(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        taken: Taken,
        collector: Collector,
        wire: u32,
        pose: OwnedPose,
    ) {
        if let Some(target) = self.collector_target(lp, collector) {
            self.add_pickup_toward(lp, taken, collector, wire, pose, target);
        }
    }
    /// Extract the item model, eye light, and fire flag at `handleTakeItemEntity`.
    fn extract_item_pickup(
        &self,
        lp: &crate::game::ClientTurn,
        wire: u32,
        pose: &OwnedPose,
        item: &ItemEntity,
    ) -> ItemPickupRender {
        let at = [pose.pos.x, pose.pos.y, pose.pos.z];
        // The dropped entity ID seeds model resolution.
        let mut owner = super::item_draw::owner_at(at, 0.0, "minecraft:item");
        owner.entity_id = Some(wire);
        let on_fire = self
            .client
            .replicas
            .key_by_wire_i32(wire as i32)
            .is_some_and(|key| self.dropped_item_is_on_fire(key, item));
        ItemPickupRender {
            model: self.resolve_item(
                lp,
                &item.stack,
                DisplayContext::Ground,
                Some(&owner),
                wire as i32,
            ),
            scene_light: self.dropped_item_eye_light(lp, at),
            on_fire,
        }
    }
    /// [`Self::add_pickup`] with the collector's first target given.
    pub(in crate::game) fn add_pickup_toward(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        taken: Taken,
        collector: Collector,
        wire: u32,
        pose: OwnedPose,
        target: [f64; 3],
    ) {
        let item_render = match &taken {
            Taken::Item(item) => Some(self.extract_item_pickup(lp, wire, &pose, item)),
            _ => None,
        };
        let kind = match taken {
            Taken::Item(_) => "item",
            Taken::Orb(_) => "orb",
            Taken::Arrow(_) => "arrow",
            Taken::Trident(_) => "trident",
        };
        *self.client.pickups.0.made.entry(kind).or_default() += 1;
        self.client.pickups.0.added.push(Pickup {
            taken,
            item_render,
            collector,
            wire,
            pose,
            life: 0,
            target,
            target_old: target,
        });
    }
    /// `ParticleEngine.tick` for the ITEM_PICKUP group: age (removed at
    /// `LIFE_TIME`), follow the collector, then let the new particles in.
    pub(in crate::game::client_side) fn tick_pickups(&mut self, lp: &mut crate::game::ClientTurn) {
        let mut live = std::mem::take(&mut self.client.pickups.0.live);
        live.retain_mut(|p| {
            p.life += 1;
            if p.life == LIFE_TIME {
                return false;
            }
            p.target_old = p.target;
            if let Some(t) = self.collector_target(lp, p.collector) {
                p.target = t;
            }
            true
        });
        live.append(&mut self.client.pickups.0.added);
        self.client.pickups.0.live = live;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orb_at(x: f64, y: f64, z: f64) -> Taken {
        let at = sunrise_core::geometry::Vec3::new(x, y, z);
        Taken::Orb(Box::new(ExperienceOrb::new(at, 1)))
    }

    fn pose_at(x: f64, y: f64, z: f64) -> OwnedPose {
        let at = sunrise_core::geometry::Vec3::new(x, y, z);
        OwnedPose {
            pos: at,
            old_pos: at,
            yaw: 0.0,
            old_yaw: 0.0,
            pitch: 0.0,
            old_pitch: 0.0,
            head_yaw: 0.0,
            old_head_yaw: 0.0,
            eye_height: 0.0,
            kind: mod_api::__private::entity_types::EXPERIENCE_ORB,
        }
    }

    #[test]
    fn flies_along_the_square_of_its_age_to_the_moving_target() {
        let mut p = Pickup {
            taken: orb_at(0.0, 64.0, 0.0),
            item_render: None,
            collector: Collector::Player,
            wire: 1,
            pose: pose_at(0.0, 64.0, 0.0),
            life: 0,
            target: [3.0, 65.0, 0.0],
            target_old: [3.0, 65.0, 0.0],
        };
        // Added this tick: still at the orb.
        assert_eq!(position(&p, 0.0), [0.0, 64.0, 0.0]);
        // Halfway through the first tick: (0.5 / 3)^2 of the way.
        let t = (0.5f32 / 3.0) * (0.5 / 3.0);
        let mid = position(&p, 0.5);
        assert!((mid[0] - 3.0 * f64::from(t)).abs() < 1e-9, "{mid:?}");
        // Last tick before removal, the target moved: lerped between its ticks.
        p.life = 2;
        p.target_old = [3.0, 65.0, 0.0];
        p.target = [4.0, 65.0, 0.0];
        let end = position(&p, 1.0);
        assert!(
            (end[0] - 4.0).abs() < 1e-9 && (end[1] - 65.0).abs() < 1e-9,
            "{end:?}"
        );
    }
}
