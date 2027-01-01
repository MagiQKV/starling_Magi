//! Common entity-pick types and queries shared by client crosshair picking and server entity picks.
use super::{Hit, pick_ray::PickCandidate};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_items::items::ItemStack;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PickKind {
    Mob,
    Boat,
    Cart,
    ArmorStand,
    Tnt,
    Falling,
    Projectile,
    Trident,
    Rocket,
    General,
    Painting,
    ItemFrame,
    Cushion,
    Interaction,
    RemoteGeneral,
    RemoteKnot,
    LocalKnot,
    Crystal,
    RemoteDisplay,
    Item,
    Orb,
    LocalPlayer,
    Dragon,
}

#[derive(Clone, Copy)]
pub enum AttackRangePickResult {
    Entity(PickCandidate),
    Block(Hit),
    Miss,
}

#[derive(Clone, Copy)]
pub enum CrosshairDecision {
    Entity(PickCandidate),
    Block(Hit),
    Miss,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrosshairEntityHit {
    pub id: i32,
    pub distance: f64,
    pub point: [f64; 3],
    pub pickable: bool,
    pub suggest_uuid: bool,
}

pub fn aabb_extents((lo, hi): ([f64; 3], [f64; 3])) -> Aabb {
    Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    )
}

pub fn knot_bounds(block: [i32; 3]) -> Aabb {
    let knot = sunrise_sim::mobs::leash::knot_state(block);
    let p = knot.position;
    let half = knot.width / 2.0;
    Aabb::new(
        Vec3::new(p.x - half, p.y, p.z - half),
        Vec3::new(p.x + half, p.y + knot.height, p.z + half),
    )
}

/// Whether Pick Block can name an item for the entity (`Entity.getPickResult`).
pub fn has_pick_result(target: Option<crate::game::commands_common::Target>) -> bool {
    use crate::game::commands_common::Target;
    !matches!(
        target,
        Some(
            Target::Projectile(_)
                | Target::DragonPart(_)
                | Target::Other(_)
                | Target::Eye(_)
                | Target::General(_)
                | Target::Tnt(_)
                | Target::Falling(_)
        )
    )
}

pub trait PickEntityCommonGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// `Entity.getPickResult` of the entity `id`.
    fn pick_result_of(&self, lp: &crate::game::Turn<Self::TurnSide>, id: i32) -> Option<ItemStack> {
        let id = id as u32;
        // EnderDragonPart.getPickResult delegates to its owner's Mob.getPickResult.
        let id = self
            .resident_dragon_part(lp, id)
            .map_or(id, |(dragon, _)| dragon.id);
        let lv = &lp.common.lv;
        let key = self.side_entity_key_of_wire(lp, id);
        let mob_kind = key
            .and_then(|key| lv.bodies.mobs.get(key))
            .map(|m| m.kind.id.as_str())
            .or_else(|| {
                key.and_then(|key| lv.bodies.dragons.get(key))
                    .is_some_and(|d| d.id != 0 || self.side_has_remote())
                    .then_some("minecraft:ender_dragon")
            });
        let item = if let Some(kind) = mob_kind {
            // Mob.getPickResult: SpawnEggItem.byId.
            let egg = format!("{kind}_spawn_egg");
            return self.items().get(&egg).map(|_| ItemStack::new(&egg, 1));
        } else if let Some(b) = key.and_then(|key| lv.bodies.boats.get(key)) {
            b.entity_type()
        } else if let Some(c) = key.and_then(|key| lv.bodies.carts.get(key)) {
            c.kind.item().to_owned()
        } else if key.is_some_and(|key| lv.bodies.armor_stands.contains(key)) {
            "minecraft:armor_stand".to_owned()
        } else if let Some(c) = key.and_then(|key| lv.bodies.cushions.get(key)) {
            c.item()
        } else if let Some(f) = key.and_then(|key| lv.bodies.item_frames.get(key)) {
            // ItemFrame.getPickResult: what it frames, else the frame itself.
            return Some(
                f.item
                    .clone()
                    .unwrap_or_else(|| ItemStack::new(f.kind(), 1)),
            );
        } else if key.is_some_and(|key| lv.bodies.paintings.contains(key)) {
            "minecraft:painting".to_owned()
        } else if key.is_some_and(|key| lv.bodies.crystals.contains(key)) {
            "minecraft:end_crystal".to_owned()
        } else if self.side_pick_knot_fence(lp, id).is_some() {
            // LeashFenceKnotEntity.getPickResult.
            "minecraft:lead".to_owned()
        } else {
            return None;
        };
        Some(ItemStack::new(&item, 1))
    }

    /// `Player.isWithinEntityInteractionRange(entity, 3.0)`.
    fn within_entity_range(&self, lp: &crate::game::Turn<Self::TurnSide>, id: i32) -> bool {
        let Some(eye) = self.eye_position(&lp.common) else {
            return false;
        };
        let Some(b) = self
            .side_object_target(lp, id)
            .map(|(lo, hi, _)| (lo, hi))
            .or_else(|| {
                let uid = id as u32;
                let lv = &lp.common.lv;
                let bounds = mod_api::EntityId::new(uid)
                    .and_then(|id| lv.store.by_id(id))
                    .and_then(sunrise_sim::store::occupant::ServerOccupant::entity_key)
                    .and_then(|key| Some((lv.bodies.mobs.get(key)?, lv.store.base(key)?)))
                    .map(|(m, base)| m.bounds(base))
                    .or_else(|| self.tracked_special_box(lp, id))
                    .or_else(|| self.side_pick_knot_fence(lp, uid).map(knot_bounds))?;
                let (lo, hi) = (bounds.min_position(), bounds.max_position());
                Some(([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]))
            })
        else {
            return false;
        };
        let d2: f64 = (0..3)
            .map(|a| (eye[a] - eye[a].clamp(b.0[a], b.1[a])).powi(2))
            .sum();
        let range = lp.common.pl.entity_reach + 3.0;
        d2 < range * range
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> PickEntityCommonGameExt1<'__sg> for G {}

use crate::game::side_ops::lan::LanSideGameExt as _;

use crate::game::side_ops::mobs_rest::MobsRestSideGameExt as _;

use crate::game::side_ops::modapi_hooks::ModapiHooksSideGameExt as _;

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;

use crate::game::tables::GameItems as _;

use crate::game::dragon_common::DragonCommonGameExt1 as _;
