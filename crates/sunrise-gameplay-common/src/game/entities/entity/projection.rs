//! Read-only row-local projection of entity body fields across all entity families.
use super::Entity;
use crate::game::{
    CommonGame, FallingBlock,
    boats_common::Boat,
    commands_common::{OtherEntity, Target},
    dragon_common::{Breath, Crystal, Dragon},
    end_state::EyeOfEnder,
    entity_memory::OffLevel,
    fangs_common::Fangs,
    fireworks::Rocket,
    fishing_common::Hook,
    general::GeneralRow,
    lightning_common::Bolt,
    minecarts::Minecart,
    ominous_item_spawner_common::OminousItemSpawner,
    potions_common::ThrownPotion,
    tnt_common::PrimedTnt,
};
use crate::leash_knot::Knot;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_sim::{
    entities::{ArmorStand, Cushion, ExperienceOrb, ItemEntity, ItemFrame, Painting},
    lan::guest::Guest,
    mobs::Mob,
    motion::PlayerMotion,
    projectiles::Projectile,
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

macro_rules! impl_vanilla_typed_projection {
    ($($ty:ty),+ $(,)?) => {$(
        impl EntityProjection for $ty {
            #[inline(always)]
            fn projected_position(&self) -> Vec3 {
                self.core.position
            }
            #[inline(always)]
            fn projected_rotation(&self) -> Option<[f32; 2]> {
                Some(Entity::rotation(self))
            }
            #[inline(always)]
            fn projected_bounds(&self) -> Option<Aabb> {
                Some(Entity::bounds(self))
            }
        }
    )+};
}

impl_vanilla_typed_projection!(
    Mob,
    ItemEntity,
    ExperienceOrb,
    Boat,
    Minecart,
    ArmorStand,
    PrimedTnt,
    FallingBlock,
    Projectile,
    Rocket,
    ThrownTrident,
);

impl EntityProjection for GeneralRow {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.core.position
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some(self.rotation)
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(Entity::bounds(self))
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

impl EntityProjection for Cushion {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.position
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

impl EntityProjection for Bolt {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        Vec3::new(self.at[0], self.at[1], self.at[2])
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some(self.rotation)
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        let p = self.projected_position();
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

impl EntityProjection for Hook {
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

impl EntityProjection for OminousItemSpawner {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        Vec3::new(self.position[0], self.position[1], self.position[2])
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        self.raw.as_deref().map(sunrise_sim::entity_nbt::rotation)
    }
}

impl EntityProjection for Fangs {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        Vec3::new(self.pos[0], self.pos[1], self.pos[2])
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

impl EntityProjection for EyeOfEnder {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        Vec3::new(self.position.x, self.position.y, self.position.z)
    }
}

impl EntityProjection for ThrownPotion {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        self.position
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

impl EntityProjection for Guest {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        Vec3::new(self.position[0], self.position[1], self.position[2])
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

impl EntityProjection for OffLevel {
    #[inline(always)]
    fn projected_position(&self) -> Vec3 {
        match self {
            Self::Mob(m) => m.projected_position(),
            Self::Boat(b) => b.projected_position(),
            Self::Cart(c) => c.projected_position(),
        }
    }
    #[inline(always)]
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        match self {
            Self::Mob(m) => m.projected_rotation(),
            Self::Boat(b) => b.projected_rotation(),
            Self::Cart(c) => c.projected_rotation(),
        }
    }
    #[inline(always)]
    fn projected_bounds(&self) -> Option<Aabb> {
        match self {
            Self::Mob(m) => m.projected_bounds(),
            Self::Boat(b) => b.projected_bounds(),
            Self::Cart(c) => c.projected_bounds(),
        }
    }
}

/// Local-body lookup on `CommonGame`; side-specific authority and replica fallbacks stay with callers.
#[inline(always)]
pub fn with_common_entity_projection<R>(
    common: &CommonGame<'_>,
    target: Target,
    visit: impl FnOnce(&dyn EntityProjection) -> R,
) -> Option<R> {
    match target {
        Target::Player => common.player.as_ref().map(|p| visit(p)),
        Target::Mob(id) => common
            .entities
            .mobs
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Item(id) => common
            .entities
            .dropped
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Orb(id) => common
            .entities
            .orbs
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Projectile(id) => common
            .entities
            .projectiles
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Stand(id) => common
            .entities
            .armor_stands
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Frame(id) => common
            .entities
            .item_frames
            .iter()
            .find(|e| e.id == id)
            .map(|e| visit(e)),
        Target::Painting(id) => common
            .entities
            .paintings
            .iter()
            .find(|e| e.id == id)
            .map(|e| visit(e)),
        Target::Boat(id) => common
            .entities
            .boats
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Cart(id) => common
            .entities
            .carts
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Crystal(id) => common
            .entities
            .crystals
            .iter()
            .find(|e| e.id == id)
            .map(|e| visit(e)),
        Target::Dragon(id) => common
            .entities
            .dragon
            .as_ref()
            .filter(|d| d.id == id)
            .map(|d| visit(d)),
        Target::Cushion(id) => common
            .entities
            .cushions
            .iter()
            .find(|e| e.id == id)
            .map(|e| visit(e)),
        Target::Tnt(id) => common
            .entities
            .tnts
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Falling(id) => common
            .entities
            .falling
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Rocket(id) => common
            .entities
            .rockets
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Cloud(id) => common
            .entities
            .breath_clouds
            .iter()
            .find(|e| e.id == id)
            .map(|e| visit(e)),
        Target::Bolt(id) => common
            .entities
            .bolts
            .iter()
            .find(|e| e.id == id)
            .map(|e| visit(e)),
        Target::Hook(id) => common
            .hook
            .as_ref()
            .filter(|h| h.id() == id)
            .map(|h| visit(h)),
        Target::Trident(id) => common
            .entities
            .tridents
            .iter()
            .find(|e| e.core.id == id)
            .map(|e| visit(e)),
        Target::Fangs(id) => common
            .entities
            .fangs
            .list
            .iter()
            .find(|e| e.id == id)
            .map(|e| visit(e)),
        Target::Spawner(id) => common
            .entities
            .ominous_spawners
            .iter()
            .find(|e| e.id == id)
            .map(|e| visit(e)),
        Target::Knot(id) => common
            .entities
            .knots
            .iter()
            .find(|e| e.id == id)
            .map(|e| visit(e)),
        Target::General(id) => common.entities.general.row(id).map(|e| visit(e)),
        Target::Guest(_) | Target::Other(_) | Target::DragonPart(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::minecarts::CartKind;
    use std::sync::Arc;
    use sunrise_core::{nbt::Tag, position::BlockPos, random::LegacyRandom};
    use sunrise_items::items::ItemStack;
    use sunrise_sim::projectiles::ProjectileKind;

    fn test_item_entity() -> ItemEntity {
        let p = Vec3::new(1.5, 64.0, -2.5);
        ItemEntity {
            size_answer: None,
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            random: LegacyRandom::new(0),
            rotation: [45.0, -10.0],
            core: sunrise_sim::entity_core::EntityCore::new(101, p, Vec3::new(0.1, 0.2, -0.3)),
            health: 5,
            fire_ticks: 17,
            synced_fire: false,
            stack: ItemStack::new("minecraft:stone", 3),
            thrower: None,
            target: None,
            previous: p,
            ground: sunrise_world::ground_support::GroundState {
                on_ground: true,
                ..Default::default()
            },
            age: 0,
            stack_revision: 0,
            lifespan: ItemEntity::LIFETIME,
            pickup_delay: 0,
            bob_offset: 0.0,
            ticks: 0,
            needs_sync: false,
            stuck: Vec3::ZERO,
            was_touching_water: false,
            no_gravity: false,
            vertical_collision: false,
        }
    }

    #[test]
    fn item_entity_projection_matches_body() {
        let item = test_item_entity();
        assert_eq!(item.projected_position(), item.core.position);
        assert_eq!(item.projected_rotation(), Some(item.rotation));
        assert_eq!(item.projected_bounds(), Some(item.bounds()));
    }

    #[test]
    fn experience_orb_projection_matches_body() {
        let mut orb = ExperienceOrb::new(
            102,
            Vec3::new(2.0, 65.0, 3.0),
            Vec3::new(0.2, -0.1, 0.05),
            7,
        );
        orb.rotation = [12.5, -5.0];
        assert_eq!(orb.projected_position(), orb.core.position);
        assert_eq!(orb.projected_rotation(), Some(orb.rotation));
        assert_eq!(orb.projected_bounds(), Some(orb.bounds()));
    }

    #[test]
    fn boat_projection_matches_body() {
        let mut boat = Boat::new(103, Arc::from("birch"), Vec3::new(3.0, 63.0, -4.0), 90.0);
        boat.pitch = 4.0;
        assert_eq!(boat.projected_position(), boat.core.position);
        assert_eq!(boat.projected_rotation(), Some([boat.yaw, boat.pitch]));
        assert_eq!(boat.projected_bounds(), Some(boat.bounds()));
    }

    #[test]
    fn minecart_projection_matches_body() {
        let mut cart = Minecart::new(104, CartKind::Chest, Vec3::new(4.5, 64.0, 5.5));
        cart.yaw = 180.0;
        cart.pitch = -3.0;
        assert_eq!(cart.projected_position(), cart.core.position);
        assert_eq!(cart.projected_rotation(), Some([cart.yaw, cart.pitch]));
        assert_eq!(cart.projected_bounds(), Some(cart.bounds()));
    }

    #[test]
    fn armor_stand_projection_matches_body() {
        let mut stand = ArmorStand::new(105, Vec3::new(-1.0, 64.0, 2.0), 135.0);
        stand.pitch = 6.0;
        assert_eq!(stand.projected_position(), stand.core.position);
        assert_eq!(stand.projected_rotation(), Some([stand.yaw, stand.pitch]));
        assert_eq!(stand.projected_bounds(), Some(stand.bounds()));
    }

    #[test]
    fn primed_tnt_projection_matches_body() {
        let pos = Vec3::new(5.5, 66.0, -6.5);
        let tnt = PrimedTnt {
            attachment_lifetime: Default::default(),
            rotation: [30.0, 5.0],
            core: sunrise_sim::entity_core::EntityCore::new(106, pos, Vec3::new(0.02, 0.2, -0.02)),
            previous: pos,
            fuse: 80,
            ticks: 1,
            ground: sunrise_world::ground_support::GroundState {
                on_ground: true,
                ..Default::default()
            },
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            in_water: false,
            owner: None,
            guest: None,
            no_gravity: false,
            power: 4.0,
            used_portal: false,
            block_state: None,
            size_answer: None,
        };
        assert_eq!(tnt.projected_position(), tnt.core.position);
        assert_eq!(tnt.projected_rotation(), Some(tnt.rotation));
        assert_eq!(tnt.projected_bounds(), Some(tnt.bounds()));
    }

    #[test]
    fn falling_block_projection_matches_body() {
        let pos = Vec3::new(6.5, 70.0, 7.5);
        let uuid = [11, 22, 33, 44];
        let falling = FallingBlock {
            attachment_lifetime: Default::default(),
            rotation: [15.0, -20.0],
            core: sunrise_sim::entity_core::EntityCore::new(107, pos, Vec3::new(0.0, -0.04, 0.0)),
            state: sunrise_world::registry::BlockStateId(0),
            blocks_building: true,
            start_pos: BlockPos::new(6, 70, 7),
            previous: pos,
            age: 3,
            no_gravity: false,
            portal: Default::default(),
            drop_item: true,
            fall_distance: 1.5,
            ground: sunrise_world::ground_support::GroundState {
                on_ground: true,
                ..Default::default()
            },
            fire_ticks: 40,
            sync_velocity: false,
            stuck: Vec3::ZERO,
            damage: sunrise_sim::falling_block::Damage {
                hurt_entities: false,
                cancel_drop: false,
                per_distance: 0.0,
                max: 0,
            },
            saved: Some(Box::new((uuid, Tag::Compound(Default::default())))),
            size_answer: None,
        };
        assert_eq!(falling.projected_position(), falling.core.position);
        assert_eq!(falling.projected_rotation(), Some(falling.rotation));
        assert_eq!(falling.projected_bounds(), Some(falling.bounds()));
    }

    #[test]
    fn projectile_projection_matches_body() {
        let mut shot = Projectile::new(ProjectileKind::Snowball, Vec3::new(7.0, 65.0, 8.0), None);
        shot.core.id = 108;
        shot.yaw = 25.0;
        shot.pitch = -12.0;
        assert_eq!(shot.projected_position(), shot.core.position);
        assert_eq!(shot.projected_rotation(), Some([shot.yaw, shot.pitch]));
        assert_eq!(shot.projected_bounds(), Some(shot.bounds()));
    }

    #[test]
    fn rocket_projection_matches_body() {
        let mut rocket = Rocket::remote(109, Vec3::new(8.0, 72.0, 9.0), Vec3::new(0.1, 0.6, 0.2));
        rocket.rotation = [60.0, -30.0];
        assert_eq!(rocket.projected_position(), rocket.core.position);
        assert_eq!(rocket.projected_rotation(), Some(rocket.rotation));
        assert_eq!(rocket.projected_bounds(), Some(rocket.bounds()));
    }

    #[test]
    fn thrown_trident_projection_matches_body() {
        let trident = ThrownTrident::remote(110, Vec3::new(9.0, 68.0, -1.0), 42.0, -18.0);
        assert_eq!(trident.projected_position(), trident.core.position);
        assert_eq!(
            trident.projected_rotation(),
            Some([trident.yaw, trident.pitch])
        );
        assert_eq!(trident.projected_bounds(), Some(Entity::bounds(&trident)));
    }

    #[test]
    fn general_row_projection_matches_body() {
        use crate::game::remote::general::tests::Declare;
        let entries = || vec![mod_platform::ModEntry::new("mymod", Box::new(Declare))];
        mod_platform::testing::with_mods(entries().into(), || {
            mod_platform::__private::part_tests::install_parts_fixture(&entries()).unwrap();
            let row = GeneralRow {
                core: sunrise_sim::entity_core::EntityCore::new(
                    111,
                    Vec3::new(1.0, 64.0, 2.0),
                    Vec3::new(0.1, 0.0, -0.1),
                ),
                uuid: [5, 6, 7, 8],
                type_slot: 0,
                previous: Vec3::new(1.0, 64.0, 2.0),
                rotation: [33.0, -11.0],
                previous_rotation: [33.0, -11.0],
                owner: None,
                fall_distance: 0.0,
                on_ground: true,
                tick_count: 4,
                no_physics: false,
                horizontal_collision: false,
                vertical_collision: false,
                vertical_collision_below: false,
                fluids: Default::default(),
                under_water: false,
                custom_name: None,
                custom_name_visible: false,
                base: crate::game::native_entity_base::EntityBase {
                    fire_ticks: 29,
                    ..Default::default()
                },
                payload_version: 1,
                payload_bytes: Vec::new(),
                mount: None,
                vehicle_order: 0,
                boarding_cooldown: 0,
                attachment_lifetime: Default::default(),
            };
            assert_eq!(row.projected_position(), row.core.position);
            assert_eq!(row.projected_rotation(), Some(row.rotation));
            assert_eq!(row.projected_bounds(), Some(Entity::bounds(&row)));
        });
    }

    #[test]
    fn painting_projection_matches_body() {
        let painting = Painting {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 201,
            pos: [10, 65, -3],
            facing: 2,
            variant: Some(Arc::from("minecraft:kebab")),
            asset: None,
            width: 2,
            height: 1,
            check_interval: 0,
            ticks: 5,
        };
        let (lo, hi) = painting.bounds();
        assert_eq!(
            painting.projected_position(),
            Vec3::new(
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            )
        );
        assert_eq!(painting.projected_rotation(), None);
        assert_eq!(painting.projected_bounds(), Some(extents_aabb((lo, hi))));
        assert_eq!(painting.projected_raw_bounds(), Some((lo, hi)));

        let neg = Painting {
            width: -2,
            ..painting
        };
        let (neg_lo, neg_hi) = neg.bounds();
        assert!(neg_lo[0] > neg_hi[0]);
        assert_eq!(neg.projected_raw_bounds(), Some((neg_lo, neg_hi)));
        let normalized = neg.projected_bounds().unwrap();
        assert_eq!(normalized.min(sunrise_core::geometry::Axis::X), neg_hi[0]);
        assert_eq!(normalized.max(sunrise_core::geometry::Axis::X), neg_lo[0]);
    }

    #[test]
    fn item_frame_projection_matches_body() {
        for glow in [false, true] {
            let frame = ItemFrame {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: 202,
                pos: [-4, 66, 8],
                facing: 4,
                glow,
                item: None,
                rotation: 2,
                drop_chance: 1.0,
                fixed: false,
                invisible: false,
                check_interval: 0,
                ticks: 1,
                custom_name: None,
                random: LegacyRandom::new(0),
            };
            let (lo, hi) = frame.bounds();
            assert_eq!(
                frame.projected_position(),
                Vec3::new(
                    (lo[0] + hi[0]) / 2.0,
                    (lo[1] + hi[1]) / 2.0,
                    (lo[2] + hi[2]) / 2.0,
                )
            );
            assert_eq!(frame.projected_rotation(), Some(frame.entity_rotation()));
            assert_eq!(frame.projected_bounds(), Some(extents_aabb((lo, hi))));
            assert_eq!(frame.projected_raw_bounds(), Some((lo, hi)));
        }
    }

    #[test]
    fn cushion_projection_matches_body() {
        let cushion = Cushion {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 203,
            position: Vec3::new(2.5, 64.0, 3.5),
            pos: [2, 64, 3],
            yaw: 90.0,
            color: 14,
            check_interval: 0,
            custom_name: None,
        };
        assert_eq!(cushion.projected_position(), cushion.position);
        assert_eq!(cushion.projected_rotation(), None);
        assert_eq!(
            cushion.projected_bounds(),
            Some(extents_aabb(cushion.bounds()))
        );
        assert_eq!(cushion.projected_raw_bounds(), Some(cushion.bounds()));
    }

    #[test]
    fn bolt_projection_matches_body() {
        let (mut bolt, _) = Bolt::new(204, [12.0, 70.0, -9.0], false);
        bolt.rotation = [10.0, 20.0];
        let pos = Vec3::new(bolt.at[0], bolt.at[1], bolt.at[2]);
        assert_eq!(bolt.projected_position(), pos);
        assert_eq!(bolt.projected_rotation(), Some(bolt.rotation));
        assert_eq!(bolt.projected_bounds(), Some(Aabb::new(pos, pos)));
    }

    #[test]
    fn dragon_and_part_projection_match_body() {
        let mut dragon = Dragon::new(Vec3::new(0.0, 128.0, 0.0), 45.0, 7);
        dragon.id = 205;
        dragon.pitch = -15.0;
        assert_eq!(dragon.projected_position(), dragon.position);
        assert_eq!(
            dragon.projected_rotation(),
            Some([dragon.yaw, dragon.pitch])
        );
        assert_eq!(dragon.projected_bounds(), Some(dragon.body_bounds()));

        let part = DragonPartRef::new(206, &dragon, 2);
        assert_eq!(part.projected_position(), dragon.parts[2].0);
        assert_eq!(part.projected_rotation(), None);
        assert_eq!(part.projected_bounds(), Some(dragon.part_geometry(2).1));
    }

    #[test]
    fn crystal_projection_matches_body() {
        let mut crystal = Crystal::new(207, Vec3::new(15.5, 80.0, -15.5), true, 4);
        crystal.rotation = [75.0, 0.0];
        assert_eq!(crystal.projected_position(), crystal.position);
        assert_eq!(crystal.projected_rotation(), Some(crystal.rotation));
        assert_eq!(crystal.projected_bounds(), Some(crystal.bounds()));
    }

    #[test]
    fn breath_projection_matches_body() {
        let breath = Breath {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 208,
            at: [1.0, 64.0, 2.0],
            motion: [0.05, 0.0, -0.05],
            fall_distance: 0.0,
            fire_ticks: 8,
            first_tick: false,
            radius: 3.0,
            age: 5,
            duration: 600,
            from_dragon: true,
            victims: Vec::new(),
            potion: None,
        };
        assert_eq!(
            breath.projected_position(),
            Vec3::new(breath.at[0], breath.at[1], breath.at[2])
        );
        assert_eq!(breath.projected_rotation(), None);
        assert_eq!(breath.projected_bounds(), None);
    }

    #[test]
    fn hook_projection_matches_body() {
        let mut hook = Hook::remote(209, Vec3::new(3.5, 62.0, 4.5), [9, 8, 7, 6]);
        hook.yaw = 120.0;
        hook.pitch = -25.0;
        assert_eq!(hook.projected_position(), hook.position);
        assert_eq!(hook.projected_rotation(), Some([hook.yaw, hook.pitch]));
        assert_eq!(hook.projected_bounds(), Some(hook.bounds()));
    }

    #[test]
    fn ominous_item_spawner_projection_matches_body() {
        let spawner = OminousItemSpawner {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 210,
            item: ItemStack::new("minecraft:diamond", 1),
            position: [5.0, 68.0, 6.0],
            spawn_item_after: 60,
            tick_count: 10,
            fire_ticks: 11,
            synced_fire: false,
            has_visual_fire: false,
            uuid: [21, 22, 23, 24],
            raw: None,
        };
        assert_eq!(
            spawner.projected_position(),
            Vec3::new(
                spawner.position[0],
                spawner.position[1],
                spawner.position[2]
            )
        );
        assert_eq!(spawner.projected_rotation(), None);
        assert_eq!(spawner.projected_bounds(), None);
    }

    #[test]
    fn fangs_projection_matches_body() {
        let fangs = Fangs {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 211,
            pos: [-2.0, 64.0, 9.0],
            motion: Vec3::new(0.0, 0.05, 0.0),
            yaw: 15.0,
            warmup: 5,
            life: 22,
            owner: 1,
            started: true,
            fire_ticks: 13,
            synced_fire: false,
            has_visual_fire: false,
            random: LegacyRandom::new(0),
        };
        assert_eq!(
            fangs.projected_position(),
            Vec3::new(fangs.pos[0], fangs.pos[1], fangs.pos[2])
        );
        assert_eq!(fangs.projected_rotation(), None);
        assert_eq!(fangs.projected_bounds(), None);
    }

    #[test]
    fn knot_projection_matches_body() {
        let knot = Knot {
            attachment_lifetime: Default::default(),
            id: 212,
            join: Default::default(),
            fence: [4, 65, -7],
            fire_ticks: 6,
            invulnerable: false,
            no_gravity: false,
            silent: false,
            glowing: false,
        };
        assert_eq!(
            knot.projected_position(),
            sunrise_sim::mobs::leash::knot_state(knot.fence).position
        );
        assert_eq!(knot.projected_rotation(), None);
        assert_eq!(knot.projected_bounds(), Some(knot_bounds(knot.fence)));
    }

    #[test]
    fn eye_of_ender_projection_matches_body() {
        let eye = EyeOfEnder {
            id: 213,
            position: glam::DVec3::new(1.0, 75.0, 2.0),
            previous: glam::DVec3::new(0.5, 74.5, 1.5),
            velocity: glam::DVec3::new(0.2, 0.1, -0.3),
            target: glam::DVec3::new(100.0, 64.0, -50.0),
            life: 12,
            survive: true,
        };
        assert_eq!(
            eye.projected_position(),
            Vec3::new(eye.position.x, eye.position.y, eye.position.z)
        );
        assert_eq!(eye.projected_rotation(), None);
        assert_eq!(eye.projected_bounds(), None);
    }

    #[test]
    fn thrown_potion_projection_matches_body() {
        let pos = Vec3::new(-3.0, 67.0, 4.0);
        let potion = ThrownPotion {
            id: 214,
            stack: ItemStack::new("minecraft:lingering_potion", 1),
            previous: pos,
            position: pos,
            velocity: Vec3::new(0.3, 0.2, -0.1),
            age: 4,
            owner: None,
            thrower: None,
            guest: None,
            left_owner: true,
            last_deflected_by: None,
            random: LegacyRandom::new(0),
        };
        assert_eq!(potion.projected_position(), potion.position);
        assert_eq!(potion.projected_rotation(), None);
        assert_eq!(potion.projected_bounds(), None);
    }

    #[test]
    fn other_entity_projection_matches_body() {
        let interaction = OtherEntity {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 215,
            kind: "minecraft:interaction".into(),
            position: Vec3::new(2.0, 65.0, -5.0),
            yaw: 40.0,
            pitch: -5.0,
            display: None,
            interaction: Some(crate::game::interactions_common::InteractionState {
                width: 1.5,
                height: 2.0,
                response: true,
                attack: None,
                interaction: None,
            }),
            knot_check: None,
            eye: None,
            size_answer: None,
        };
        assert_eq!(interaction.projected_position(), interaction.position);
        assert_eq!(
            interaction.projected_rotation(),
            Some([interaction.yaw, interaction.pitch])
        );
        assert_eq!(
            interaction.projected_bounds(),
            interaction.display_marker_or_interaction_bounds()
        );

        let summoned_eye = OtherEntity {
            id: 216,
            kind: "minecraft:eye_of_ender".into(),
            interaction: None,
            eye: Some(crate::game::end_state::SummonedEye {
                motion: Vec3::new(0.1, 0.2, 0.3),
                life: 3,
                fire_ticks: 27,
                synced_fire: false,
                has_visual_fire: false,
            }),
            ..interaction
        };
        assert_eq!(summoned_eye.projected_bounds(), None);
    }

    #[test]
    fn guest_projection_matches_body() {
        let (mut guest, _rx) =
            crate::game::server_side::server_travel::credits_respawn_tests::placed_guest(
                217,
                crate::game::Dim::Overworld,
                [11.0, 64.0, -12.0],
            );
        guest.yaw = 170.0;
        guest.pitch = 15.0;
        assert_eq!(
            guest.projected_position(),
            Vec3::new(guest.position[0], guest.position[1], guest.position[2])
        );
        assert_eq!(guest.projected_rotation(), Some([guest.yaw, guest.pitch]));
        assert_eq!(guest.projected_bounds(), Some(guest.bounds()));
    }

    #[test]
    fn off_level_boat_and_cart_projection_match_body() {
        let boat = Boat::new(218, Arc::from("oak"), Vec3::new(1.0, 63.0, 2.0), 30.0);
        let expected_bounds = boat.bounds();
        let off_boat = OffLevel::Boat(boat);
        assert_eq!(off_boat.projected_bounds(), Some(expected_bounds));

        let cart = Minecart::new(219, CartKind::Hopper, Vec3::new(3.0, 64.0, 4.0));
        let expected_bounds = cart.bounds();
        let off_cart = OffLevel::Cart(cart);
        assert_eq!(off_cart.projected_bounds(), Some(expected_bounds));
    }
}
