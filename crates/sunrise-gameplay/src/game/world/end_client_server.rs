use crate::game::ServerGame;
use mod_api::EntityId;
use std::sync::Arc;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::random::RandomSource;
use sunrise_gameplay_common::game::end_state::EyeOfEnder;
use sunrise_items::items::ItemStack;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
};

/// `EntityType.EYE_OF_ENDER`'s width and height.
const EYE_SIZE: f64 = 0.25;

impl ServerGame<'_> {
    /// EnderEyeItem.use: findNearestMapStructure over the stronghold rings,
    /// then an EyeOfEnder carrying one of `held` signalled towards it. Without
    /// a stronghold (other dimensions) nothing is thrown.
    pub(in crate::game::server_side) fn throw_ender_eye(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        held: &ItemStack,
    ) {
        let rings = lp
            .common
            .lv
            .end
            .locator
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|t| t.ring_positions("minecraft:strongholds"));
        let (Some(rings), Some(p)) = (rings, lp.common.pl.player.as_ref()) else {
            return;
        };
        let block = [
            p.position.x.floor(),
            p.position.y.floor(),
            p.position.z.floor(),
        ];
        // ChunkGenerator.getNearestGeneratedStructure: the ring chunk closest to
        // its (8, 32, 8) block, located at the chunk's corner.
        let Some(nearest) = rings.iter().min_by(|a, b| {
            let d = |c: &sunrise_core::position::ChunkPos| {
                (f64::from(c.x * 16 + 8) - block[0]).powi(2)
                    + (32.0 - block[1]).powi(2)
                    + (f64::from(c.z * 16 + 8) - block[2]).powi(2)
            };
            d(a).total_cmp(&d(b))
        }) else {
            return;
        };
        let target = glam::DVec3::new(f64::from(nearest.x * 16), 0.0, f64::from(nearest.z * 16));
        let start = glam::DVec3::new(
            p.position.x,
            p.position.y + f64::from(p.dimensions.height) * 0.5,
            p.position.z,
        );
        let at = [p.position.x, p.position.y, p.position.z];
        // new EyeOfEnder: its id, then its own random's first two draws for Entity.uuid.
        let id = EntityId::new(self.take_entity_id()).expect("take_entity_id mints non-zero ids");
        let mut own = sunrise_level::random_source::fresh_entity_random();
        let uuid = sunrise_sim::save::insecure_uuid(&mut own);
        let base = EntityBase::new(
            id,
            mod_api::__private::entity_types::EYE_OF_ENDER,
            uuid,
            Vec3::new(start.x, start.y, start.z),
            DEFAULT_MAX_AIR,
        );
        // EyeOfEnder.setItem: one of the held stack.
        let item = ItemStack {
            count: 1,
            ..held.clone()
        };
        // EyeOfEnder.signalTo, which rolls survival on the eye's own random after its UUID.
        let delta = target - start;
        let horizontal = sunrise_core::geometry::length(delta.x, delta.z);
        let target = if horizontal > 12.0 {
            start
                + glam::DVec3::new(
                    delta.x / horizontal * 12.0,
                    8.0,
                    delta.z / horizontal * 12.0,
                )
        } else {
            target
        };
        let survive = own.next_int_bound(5).unwrap_or(0) > 0;
        let eye = EyeOfEnder {
            attachment_lifetime: Default::default(),
            target: Some(target),
            life: 0,
            survive,
            item: Arc::new(item),
        };
        let ctx = self.player_context(lp, None);
        self.post_game_event(
            lp,
            "minecraft:projectile_shoot",
            [start.x, start.y, start.z],
            ctx,
        );
        self.spawn_eye(lp, base, own, eye);
        // CriteriaTriggers.USED_ENDER_EYE, against the feature's block.
        let (dx, dz) = (
            at[0] - f64::from(nearest.x * 16),
            at[2] - f64::from(nearest.z * 16),
        );
        self.trigger_used_ender_eye(lp, dx * dx + dz * dz);
        let r = lp.common.lv.world.random.get_mut().next_float();
        let pitch = 0.33 + r * (0.5 - 0.33);
        self.server_play_sound("minecraft:entity.ender_eye.launch", at, 1.0, pitch);
        self.consume_held(lp);
        self.award_stat(lp, "used", "minecraft:ender_eye", 1);
        self.swing_arm(lp);
    }

    /// Admits a thrown eye with the random its constructor and `signalTo` drew from, with its item slot synced.
    fn spawn_eye(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        base: EntityBase,
        random: sunrise_core::random::EntityRandom,
        eye: EyeOfEnder,
    ) {
        let at = base.position();
        let half = EYE_SIZE / 2.0;
        let bounds = Aabb::new(
            Vec3::new(at.x - half, at.y, at.z - half),
            Vec3::new(at.x + half, at.y + EYE_SIZE, at.z + half),
        );
        let body = FamilyBody::for_kind(base.kind);
        let cold = ColdBase::with_random(random);
        let key = crate::game::server_side::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            bounds,
            body,
            &[],
            true,
            |bodies, key| {
                bodies.eyes.insert(key, eye);
            },
        );
        if let Some(key) = key {
            self.sync_eye_item(lp, key);
            self.lan_add_joined(lp, key);
        }
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
