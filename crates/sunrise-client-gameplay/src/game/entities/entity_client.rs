use crate::game::ClientGame;
#[cfg(feature = "client")]
use crate::game::client_side::replicas::ReplicaColumn;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::{
    boats_common::Boat,
    collision_source::{Mover, boat, cart, player},
    commands_common::Target,
    minecarts::Minecart,
};
use sunrise_sim::entities::{ArmorStand, Cushion, ItemEntity, ItemFrame, Painting};
use sunrise_sim::mobs::{Mob, MobSyncedRef};
#[cfg(all(test, feature = "client"))]
use sunrise_sim::store::classes_generated::kind_spec;
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;

/// Bounds needed by the render occlusion culler, at the render position `at`.
pub(in crate::game) trait RenderEntityBounds {
    fn render_bounds(&self, at: Vec3) -> Aabb;
}

#[cfg(feature = "client")]
pub(in crate::game) fn mob_render_bounds(
    mob: &Mob,
    synced: MobSyncedRef<'_>,
    models: &sunrise_client::mobs_render::ClientMobModels,
    at: Vec3,
) -> Option<Aabb> {
    use sunrise_sim::mobs::Species;
    let visuals = models.get(&mob.kind.id)?;
    let (width, height, _) = mob.awake_dims();
    // The renderers that override `getBoundingBoxForCulling` are these three, not a vanilla tag.
    if let Species::Guardian | Species::ElderGuardian | Species::Phantom = mob.species() {
        let root_scale = visuals.root_scale();
        let radius = width.max(height) * 2.5 + 3.0 * f64::from(root_scale * mob.model_scale());
        return Some(Aabb::of_size(
            at,
            Vec3::new(radius * 2.0, radius * 2.0, radius * 2.0),
        ));
    }

    let mut horizontal = (width * 2.0).max(height * 1.5).max(3.5);
    let mut vertical_below = height * 3.0 + 0.5;
    let mut vertical_above = vertical_below;
    if mob.species() == Species::Illusioner && synced.invisible() {
        use sunrise_sim::mobs::illusioner;
        // Mirror images scatter up to `MAX_HORIZONTAL_SCATTER` in +/-X/Z and up to
        // `MAX_VERTICAL_SCATTER` above the body (+Y only), plus wobble on each axis.
        horizontal += illusioner::MAX_HORIZONTAL_SCATTER + illusioner::HORIZONTAL_WOBBLE;
        vertical_below += illusioner::VERTICAL_WOBBLE;
        vertical_above += illusioner::MAX_VERTICAL_SCATTER + illusioner::VERTICAL_WOBBLE;
    }
    Some(Aabb::new(
        at.subtract(Vec3::new(horizontal, vertical_below, horizontal)),
        at.add_vector(Vec3::new(horizontal, vertical_above, horizontal)),
    ))
}

impl RenderEntityBounds for ArmorStand {
    fn render_bounds(&self, at: Vec3) -> Aabb {
        let scale = if self.small { 0.5 } else { 1.0 };
        let equipped = self.equipment.iter().any(Option::is_some);
        let horizontal = if equipped { 2.0 } else { 1.5 * scale };
        let lower = if equipped { -1.0 } else { -0.5 * scale };
        let upper = 3.5 * scale
            + if self.equipment[5].is_some() {
                1.5
            } else {
                0.0
            };
        Aabb::new(
            at.subtract(Vec3::new(horizontal, -lower, horizontal)),
            at.add_vector(Vec3::new(horizontal, upper, horizontal)),
        )
    }
}

impl RenderEntityBounds for ItemEntity {
    fn render_bounds(&self, at: Vec3) -> Aabb {
        Aabb::new(
            at.subtract(Vec3::new(0.75, 0.1, 0.75)),
            at.add_vector(Vec3::new(0.75, 1.0, 0.75)),
        )
    }
}

impl RenderEntityBounds for Boat {
    fn render_bounds(&self, at: Vec3) -> Aabb {
        Aabb::new(
            at.subtract(Vec3::new(1.75, 0.75, 1.75)),
            at.add_vector(Vec3::new(1.75, 1.5, 1.75)),
        )
    }
}

impl RenderEntityBounds for Minecart {
    fn render_bounds(&self, at: Vec3) -> Aabb {
        let offset = self.custom_offset.map_or_else(
            || {
                if self.kind == super::minecarts::CartKind::Hopper {
                    1.0
                } else {
                    6.0
                }
            },
            f64::from,
        );
        let display_shift = 0.75 * (offset - 8.0) / 16.0;
        let display_low = at.y + 0.375 - 0.4 + display_shift;
        let display_high = at.y + 0.375 + 0.4 + display_shift + 0.9;
        Aabb::new(
            Vec3::new(at.x - 1.25, (at.y - 0.5).min(display_low), at.z - 1.25),
            Vec3::new(at.x + 1.25, (at.y + 1.0).max(display_high), at.z + 1.25),
        )
    }
}

fn aabb_from_extents(bounds: ([f64; 3], [f64; 3])) -> Aabb {
    Aabb::new(
        Vec3::new(bounds.0[0], bounds.0[1], bounds.0[2]),
        Vec3::new(bounds.1[0], bounds.1[1], bounds.1[2]),
    )
}

impl RenderEntityBounds for Painting {
    fn render_bounds(&self, _at: Vec3) -> Aabb {
        aabb_from_extents(self.bounds())
    }
}

impl RenderEntityBounds for ItemFrame {
    fn render_bounds(&self, _at: Vec3) -> Aabb {
        let (lo, hi) = self.bounds();
        let step = self.step().map(f64::from);
        let center: [f64; 3] = std::array::from_fn(|axis| (lo[axis] + hi[axis]) * 0.5);
        // Include both maps and protruding held items in the occlusion envelope.
        let half: [f64; 3] = std::array::from_fn(|axis| if step[axis] != 0.0 { 0.75 } else { 0.5 });
        aabb_from_extents((
            std::array::from_fn(|axis| center[axis] - half[axis]),
            std::array::from_fn(|axis| center[axis] + half[axis]),
        ))
    }
}

impl RenderEntityBounds for Cushion {
    fn render_bounds(&self, at: Vec3) -> Aabb {
        aabb_from_extents(self.bounds_at(at))
    }
}

#[cfg(feature = "client")]
impl ClientGame<'_> {
    /// The drawn entities in replica tick-list order as same-family runs; `keys` holds the keys the runs index.
    pub(in crate::game) fn ordered_draw_runs(
        &self,
        lp: &crate::game::ClientTurn,
        draw_general: bool,
        draw_crystals: bool,
        keys: &mut Vec<EntityKey>,
        runs: &mut Vec<DrawRun>,
    ) {
        keys.clear();
        runs.clear();
        let local = self.client.replicas.local().map(|(key, _)| key);
        let local_shown = self.player_model_shown(lp);
        let view = self.client.replica_store.view();
        for occupant in view.tick_list().iter_live() {
            let key = occupant.0;
            let family = if Some(key) == local {
                local_shown.then_some(DrawFamily::LocalPlayer)
            } else {
                remote_draw_family(
                    self.client.replicas.column_of(key),
                    draw_general,
                    draw_crystals,
                )
            };
            let Some(family) = family else {
                continue;
            };
            let index = keys.len();
            keys.push(key);
            match runs.last_mut() {
                Some(run) if run.family == family => run.range.end = index + 1,
                _ => runs.push(DrawRun {
                    family,
                    range: index..index + 1,
                }),
            }
        }
    }

    pub(in crate::game) fn client_player_equipped(
        &mut self,
        _slot: &str,
        _new: Option<&sunrise_items::items::ItemStack>,
    ) {
    }

    #[inline(always)]
    pub(in crate::game) fn client_finish_body_restitution(
        &mut self,
        _entity: (u32, &str),
        _feet: Vec3,
        response: sunrise_sim::motion::BodyRestitution,
    ) -> Vec3 {
        response.velocity
    }

    pub(in crate::game) fn client_body_step_on(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entity: (u32, &str),
        footprint: (Vec3, Aabb),
        ground: &sunrise_world::ground_support::GroundState,
        velocity: &mut Vec3,
    ) -> Vec<mod_api::EntityWrite> {
        let side = client_game_side!(lp; self, self.client_side_meta(&lp.common, &lp.pl));
        self.common
            .body_motion(&lp.common, &side)
            .step_on(entity, footprint, ground, velocity);
        Vec::new()
    }

    pub(in crate::game) fn client_item_fall_on(&mut self, _id: u32, _on: BlockPos, _distance: f64) {
    }

    pub(in crate::game) fn client_item_post_move_contacts(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        item: &mut ItemEntity,
        (id, pos, vel, _, _, _): (u32, Vec3, &mut Vec3, &mut f64, &mut i32, u32),
        _client: bool,
    ) -> bool {
        let _ = self.client_body_step_on(
            lp,
            (id, "minecraft:item"),
            (pos, item.bounds_at(pos)),
            &item.ground,
            vel,
        );
        true
    }

    pub(in crate::game) fn client_boat_collision_root(
        &self,
        id: u32,
        _target: Target,
    ) -> Option<u32> {
        let key = self.client.replicas.key_by_wire_i32(id as i32)?;
        let root = self
            .client
            .replica_store
            .view()
            .riding()
            .root_of(ClientOccupant(key))
            .0;
        self.client
            .replicas
            .wire_of_key(root)
            .map(mod_api::EntityId::get)
    }

    pub(in crate::game) fn client_vehicle_solids(
        &self,
        lp: &crate::game::ClientTurn,
        mover: Mover,
        solids: &sunrise_sim::entity_solids::Solids,
        each: &mut dyn FnMut(&sunrise_sim::entity_solids::Candidate, Option<EntityKey>),
    ) {
        use sunrise_sim::entity_solids::{Candidate, SolidKind};
        let store = &self.client.replica_store;
        match mover {
            Mover::Cart { id, area } => {
                for o in lp
                    .common
                    .lv
                    .bodies
                    .carts
                    .iter()
                    .filter_map(|(key, c)| {
                        let base = store.base(key)?;
                        Some(cart(
                            |id, p, bounds| self.client_copy_box(lp, id, p, bounds),
                            base,
                            c,
                        ))
                    })
                    .chain(lp.common.lv.bodies.boats.iter().filter_map(|(key, b)| {
                        let base = store.base(key)?;
                        Some(boat(
                            |id, p, bounds| self.client_copy_box(lp, id, p, bounds),
                            base,
                            b,
                        ))
                    }))
                {
                    if solids.accepts(&o, || None) {
                        each(&o, None);
                    }
                }
                for (key, m) in lp.common.lv.bodies.mobs.iter() {
                    let Some(base) = store.base(key) else {
                        continue;
                    };
                    let Some(synced) = sunrise_sim::mobs::mob_synced_ref(store, key) else {
                        continue;
                    };
                    if m.bounds(base).intersects(area) {
                        let cand = m.solid_candidate(base, synced, self);
                        if solids.accepts(&cand, || None) {
                            each(&cand, Some(key));
                        }
                    }
                }
                if self.local_vehicle() != Some(id)
                    && let Some(p) = lp.common.pl.player.as_ref()
                    && !self.common.spectator(&lp.common)
                {
                    let p = player(p.bounds());
                    if solids.accepts(&p, || None) {
                        each(&p, None);
                    }
                }
            }
            Mover::Boat { id, area } => {
                for (key, m) in lp.common.lv.bodies.mobs.iter() {
                    let Some(base) = store.base(key) else {
                        continue;
                    };
                    let Some(synced) = sunrise_sim::mobs::mob_synced_ref(store, key) else {
                        continue;
                    };
                    if !base.is_removed() && m.bounds(base).intersects(area) {
                        let cand = m.solid_candidate(base, synced, self);
                        if solids.accepts(&cand, || {
                            self.client_boat_collision_root(
                                base.id.get(),
                                Target::Mob(base.id.get()),
                            )
                        }) {
                            each(&cand, Some(key));
                        }
                    }
                }
                for (c, target) in lp
                    .common
                    .lv
                    .bodies
                    .boats
                    .iter()
                    .filter_map(|(key, b)| {
                        let base = store.base(key)?;
                        Some((
                            boat(
                                |id, p, bounds| self.client_copy_box(lp, id, p, bounds),
                                base,
                                b,
                            ),
                            Target::Boat(base.id.get()),
                        ))
                    })
                    .chain(lp.common.lv.bodies.carts.iter().filter_map(|(key, c)| {
                        let base = store.base(key)?;
                        Some((
                            cart(
                                |id, p, bounds| self.client_copy_box(lp, id, p, bounds),
                                base,
                                c,
                            ),
                            Target::Cart(base.id.get()),
                        ))
                    }))
                {
                    if solids.accepts(&c, || self.client_boat_collision_root(c.id, target)) {
                        each(&c, None);
                    }
                }
                if self.local_vehicle() != Some(id)
                    && let Some(p) = lp.common.pl.player.as_ref()
                    && !self.common.spectator(&lp.common)
                    && !p.health.dead_or_dying()
                {
                    let pid = self
                        .client
                        .remote
                        .as_ref()
                        .map_or(p.entity_id as u32, |r| r.entity_id as u32);
                    let cand = Candidate::fixed(SolidKind::Player, pid, p.bounds());
                    if solids.accepts(&cand, || {
                        self.client_boat_collision_root(pid, Target::Player)
                    }) {
                        each(&cand, None);
                    }
                }
            }
            Mover::Player | Mover::PlayerAt { .. } | Mover::Passive => {}
        }
    }
}

/// The families `entity_geometry` draws in one ordered pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawFamily {
    Mob,
    LocalPlayer,
    RemoteGeneral,
    Dragon,
    Crystal,
    Item,
    Orb,
    Falling,
    Tnt,
    ArmorStand,
    Boat,
    Cart,
    Trident,
    Rocket,
}

/// The draw family of a replica's placed column; unplaced, stale and model-less columns draw nothing here.
#[cfg(feature = "client")]
fn remote_draw_family(
    column: Option<ReplicaColumn>,
    draw_general: bool,
    draw_crystals: bool,
) -> Option<DrawFamily> {
    match column? {
        ReplicaColumn::Body(Family::Mob) => Some(DrawFamily::Mob),
        ReplicaColumn::Body(Family::Item) => Some(DrawFamily::Item),
        ReplicaColumn::Body(Family::Orb) => Some(DrawFamily::Orb),
        ReplicaColumn::Body(Family::Falling) => Some(DrawFamily::Falling),
        ReplicaColumn::Body(Family::Tnt) => Some(DrawFamily::Tnt),
        ReplicaColumn::Body(Family::ArmorStand) => Some(DrawFamily::ArmorStand),
        ReplicaColumn::Body(Family::Boat) => Some(DrawFamily::Boat),
        ReplicaColumn::Body(Family::Cart) => Some(DrawFamily::Cart),
        ReplicaColumn::Body(Family::Trident) => Some(DrawFamily::Trident),
        ReplicaColumn::Body(Family::Rocket) => Some(DrawFamily::Rocket),
        ReplicaColumn::Body(Family::Dragon) => Some(DrawFamily::Dragon),
        ReplicaColumn::Body(Family::Crystal) => draw_crystals.then_some(DrawFamily::Crystal),
        ReplicaColumn::General | ReplicaColumn::Body(Family::General) => {
            draw_general.then_some(DrawFamily::RemoteGeneral)
        }
        _ => None,
    }
}

/// Entities of one family that are adjacent in the draw order; `range` indexes the draw keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawRun {
    pub family: DrawFamily,
    pub(in crate::game) range: std::ops::Range<usize>,
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(all(test, feature = "client"))]
mod tests {
    use super::*;

    #[test]
    fn runtime_bodies_draw_when_kind_spec_misses() {
        let player = kind_spec(mod_api::__private::entity_types::PLAYER).map(|spec| spec.family);
        assert_eq!(player, Some(Family::Other));
        let mob = Some(ReplicaColumn::Body(Family::Mob));
        assert_eq!(remote_draw_family(mob, true, true), Some(DrawFamily::Mob));
        assert_eq!(remote_draw_family(None, true, true), None);
        assert_eq!(
            remote_draw_family(Some(ReplicaColumn::General), true, true),
            Some(DrawFamily::RemoteGeneral)
        );
        assert_eq!(
            remote_draw_family(Some(ReplicaColumn::General), false, true),
            None
        );
        assert_eq!(
            remote_draw_family(Some(ReplicaColumn::Body(Family::Crystal)), true, false),
            None
        );
    }
}
