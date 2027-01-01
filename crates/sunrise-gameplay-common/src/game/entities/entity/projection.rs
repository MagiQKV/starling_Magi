//! Read-only row-local projection of entity body fields across all entity families.
use super::Entity;
use crate::game::{
    CommonGame, FallingBlock,
    boats_common::Boat,
    commands_common::{OtherEntity, Target, entity_key_of},
    dragon_common::{Breath, Crystal, Dragon},
    end_state::EyeOfEnder,
    fangs_common::Fangs,
    fireworks::Rocket,
    fishing_common::Hook,
    general::GeneralRow,
    lightning_common::Bolt,
    minecarts::Minecart,
    ominous_item_spawner_common::OminousItemSpawner,
    tnt_common::PrimedTnt,
};
use crate::leash_knot::Knot;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_sim::{
    entities::{ArmorStand, Cushion, ExperienceOrb, ItemEntity, ItemFrame, Painting},
    lan::GuestRead,
    mobs::{MobRead, mob_read},
    motion::PlayerMotion,
    projectiles::Projectile,
    store::base::EntityBase,
    thrown_trident::ThrownTrident,
};

/// Row-local body fields shared across entity kinds; `None` means not stored on the body.
pub trait EntityProjection {
    fn projected_position(&self) -> Vec3;
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        None
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        None
    }
    #[inline(always)]
    fn projected_raw_bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        None
    }
}

/// Borrowed view of one dragon part together with its assigned runtime id.
#[derive(Clone, Copy)]
pub struct DragonPartRef<'a> {
    pub id: u32,
    pub dragon: &'a Dragon,
    pub part: usize,
}

impl<'a> DragonPartRef<'a> {
    #[inline(always)]
    pub const fn new(id: u32, dragon: &'a Dragon, part: usize) -> Self {
        Self { id, dragon, part }
    }
}

#[inline(always)]
pub fn extents_aabb((lo, hi): ([f64; 3], [f64; 3])) -> Aabb {
    Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    )
}

#[inline(always)]
fn bounds_center((lo, hi): ([f64; 3], [f64; 3])) -> Vec3 {
    Vec3::new(
        (lo[0] + hi[0]) / 2.0,
        (lo[1] + hi[1]) / 2.0,
        (lo[2] + hi[2]) / 2.0,
    )
}

#[inline(always)]
pub fn knot_bounds(fence: [i32; 3]) -> Aabb {
    let knot = sunrise_sim::mobs::leash::knot_state(fence);
    let (p, half) = (knot.position, knot.width / 2.0);
    Aabb::new(
        Vec3::new(p.x - half, p.y, p.z - half),
        Vec3::new(p.x + half, p.y + knot.height, p.z + half),
    )
}

/// A stored body with its store base, which holds the position (and for some kinds the rotation) the body does not keep.
pub struct ProjectedBody<'a, T> {
    body: &'a T,
    base: &'a EntityBase,
}

impl<'a, T> ProjectedBody<'a, T> {
    #[inline(always)]
    pub const fn new(body: &'a T, base: &'a EntityBase) -> Self {
        Self { body, base }
    }
}

macro_rules! impl_vanilla_typed_projection {
    ($($ty:ty => |$body:ident, $base:ident| $rotation:expr),+ $(,)?) => {$(
        impl EntityProjection for ProjectedBody<'_, $ty> {
            #[inline(always)]
            fn projected_position(&self) -> Vec3 {
                self.base.position()
            }
            #[inline(always)]
            fn projected_rotation(&self) -> Option<[f32; 2]> {
                let ($body, $base) = (self.body, self.base);
                Some($rotation)
            }
            #[inline(always)]
            fn projected_bounds(&self) -> Option<Aabb> {
                Some(Entity::bounds(self.body, self.base))
            }
        }
    )+};
}

impl_vanilla_typed_projection!(
    ItemEntity => |_body, base| [base.yaw, base.pitch],
    ExperienceOrb => |_body, base| [base.yaw, base.pitch],
    Boat => |body, _base| [body.yaw, body.pitch],
    Minecart => |body, _base| [body.yaw, body.pitch],
    ArmorStand => |_body, base| [base.yaw, base.pitch],
    PrimedTnt => |body, _base| body.rotation,
    FallingBlock => |body, _base| body.rotation,
    Projectile => |body, _base| [body.yaw, body.pitch],
    Rocket => |body, _base| body.rotation,
    ThrownTrident => |body, _base| [body.yaw, body.pitch],
    GeneralRow => |body, _base| body.rotation,
);

impl EntityProjection for MobRead<'_> {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.base.position()
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some([self.base.yaw, self.base.pitch])
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(self.mob.bounds(self.base))
    }
}

impl EntityProjection for Painting {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        bounds_center(self.bounds())
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(extents_aabb(self.bounds()))
    }
    #[inline(always)]
    fn projected_raw_bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        Some(self.bounds())
    }
}

impl EntityProjection for ItemFrame {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        bounds_center(self.bounds())
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some(self.entity_rotation())
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(extents_aabb(self.bounds()))
    }
    #[inline(always)]
    fn projected_raw_bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        Some(self.bounds())
    }
}

impl EntityProjection for ProjectedBody<'_, Cushion> {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.base.position()
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(extents_aabb(self.body.bounds_at(self.base.position())))
    }
    #[inline(always)]
    fn projected_raw_bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        Some(self.body.bounds_at(self.base.position()))
    }
}

impl EntityProjection for ProjectedBody<'_, Bolt> {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.base.position()
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some([self.base.yaw, self.base.pitch])
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        let p = self.base.position();
        Some(Aabb::new(p, p))
    }
}

impl EntityProjection for Dragon {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.position
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some([self.yaw, self.pitch])
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(self.body_bounds())
    }
}

impl EntityProjection for DragonPartRef<'_> {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.dragon.parts[self.part].0
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(self.dragon.part_geometry(self.part).1)
    }
}

impl EntityProjection for Crystal {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.position
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some(self.rotation)
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(self.bounds())
    }
}

impl EntityProjection for Breath {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        Vec3::new(self.at[0], self.at[1], self.at[2])
    }
}

impl EntityProjection for ProjectedBody<'_, Hook> {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.base.position()
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some([self.body.yaw, self.body.pitch])
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(crate::game::fishing_common::bounds(self.base.position()))
    }
}

impl EntityProjection for ProjectedBody<'_, OminousItemSpawner> {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.base.position()
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        self.body
            .raw
            .as_deref()
            .map(sunrise_sim::entity_nbt::rotation)
    }
}

impl EntityProjection for ProjectedBody<'_, Fangs> {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.base.position()
    }
}

impl EntityProjection for Knot {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        sunrise_sim::mobs::leash::knot_state(self.fence).position
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(knot_bounds(self.fence))
    }
}

impl EntityProjection for ProjectedBody<'_, EyeOfEnder> {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.base.position()
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some([self.base.yaw, self.base.pitch])
    }
}

impl EntityProjection for OtherEntity {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.position
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some([self.yaw, self.pitch])
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        self.display_marker_or_interaction_bounds()
    }
}

impl EntityProjection for PlayerMotion {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.position
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some([self.yaw, self.pitch])
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(self.bounds())
    }
}

impl EntityProjection for GuestRead<'_> {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        let [x, y, z] = self.position();
        Vec3::new(x, y, z)
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some([self.body.yaw, self.body.pitch])
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(self.bounds())
    }
}

/// Local-body lookup in the server's level store; a client reads its replicas through `side_entity_projection` instead.
#[inline(always)]
pub fn with_common_entity_projection<R>(
    lp: &crate::game::CommonTurn,
    _common: &CommonGame<'_>,
    target: Target,
    visit: impl FnOnce(&dyn EntityProjection) -> R,
) -> Option<R> {
    let key = |id: u32| entity_key_of(&lp.lv.store, id);
    let bodies = &lp.lv.bodies;
    macro_rules! based {
        ($column:expr, $id:expr) => {{
            let key = key($id)?;
            let base = lp.lv.store.base(key)?;
            $column
                .get(key)
                .map(|body| visit(&ProjectedBody::new(body, base)))
        }};
    }
    match target {
        Target::Player => lp.pl.player.as_ref().map(|p| visit(p)),
        Target::Mob(id) => mob_read(&bodies.mobs, &lp.lv.store, key(id)?).map(|mob| visit(&mob)),
        Target::Item(id) => based!(bodies.items, id),
        Target::Orb(id) => based!(bodies.orbs, id),
        Target::Projectile(id) => based!(bodies.projectiles, id),
        Target::Stand(id) => based!(bodies.armor_stands, id),
        Target::Frame(id) => bodies.item_frames.get(key(id)?).map(|e| visit(e)),
        Target::Painting(id) => bodies.paintings.get(key(id)?).map(|e| visit(e)),
        Target::Boat(id) => based!(bodies.boats, id),
        Target::Cart(id) => based!(bodies.carts, id),
        Target::Crystal(id) => bodies.crystals.get(key(id)?).map(|e| visit(e)),
        Target::Dragon(id) => bodies.dragons.get(key(id)?).map(|e| visit(e)),
        Target::Cushion(id) => based!(bodies.cushions, id),
        Target::Tnt(id) => based!(bodies.tnts, id),
        Target::Falling(id) => based!(bodies.falling, id),
        Target::Rocket(id) => based!(bodies.rockets, id),
        Target::Cloud(id) => bodies.clouds.get(key(id)?).map(|e| visit(e)),
        Target::Bolt(id) => based!(bodies.bolts, id),
        Target::Hook(id) => based!(bodies.hooks, id),
        Target::Trident(id) => based!(bodies.tridents, id),
        Target::Fangs(id) => based!(bodies.fangs, id),
        Target::Spawner(id) => based!(bodies.ominous_spawners, id),
        Target::Knot(id) => bodies.knots.get(key(id)?).map(|e| visit(e)),
        Target::Eye(id) => based!(bodies.eyes, id),
        Target::General(id) => based!(bodies.general, id),
        Target::DragonPart(id) => {
            let part = lp
                .lv
                .store
                .dragon_parts()
                .iter()
                .find(|p| p.part_id.get() == id)?;
            let dragon = bodies.dragons.get(part.dragon)?;
            Some(visit(&DragonPartRef::new(
                id,
                dragon,
                usize::from(part.part),
            )))
        }
        Target::Guest(_) | Target::Other(_) => None,
    }
}
