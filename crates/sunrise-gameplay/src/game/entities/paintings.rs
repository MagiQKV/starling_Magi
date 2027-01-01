//! Paintings: `HangingEntityItem.useOn` placement with `Painting.create`'s
//! variant choice (or the stack's `painting/variant`), `HangingEntity.survives`
//! checks every 100 ticks, breaking by attack (`dropItem`), saving, and
//! `PaintingRenderer` quads.
use super::Hit;
use std::sync::Arc;
use sunrise_core::{
    geometry::{Aabb, Vec3},
    random::RandomSource,
};
use sunrise_game_data::scoreboard::json_to_tag;
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_items::items::ItemStack;
use sunrise_level::random_source;
use sunrise_protocol::entity_data::{PaintingHolder, PaintingVariant as WireVariant};
use sunrise_sim::entities::Painting;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason, SHARED_FLAG_INVISIBLE},
    classes_generated::{HangingEntityC, PaintingC},
    cold::ColdBase,
    entity_store::ServerEdit,
    key::EntityKey,
    occupant::ServerOccupant,
    synced::types::{SlotDirection, SlotPaintingVariant},
};

#[allow(unused_imports)]
pub(in crate::game) use sunrise_gameplay_common::painting_variants::{
    PaintingVariants, Variant, frame_coexists, painting_coexists, painting_facing,
};
/// Whether the camera, at the origin of `corners`' space, is on the side of the quad
/// that `normal` points to.
impl crate::game::ServerGame<'_> {
    /// `HangingEntityItem.useOn` for a painting against `hit`'s face.
    pub fn place_painting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hit: &Hit,
        stack: &ItemStack,
    ) -> bool {
        if &*stack.item != "minecraft:painting" {
            return false;
        }
        // HangingEntityItem.mayPlace: never on a top or bottom face (FAIL).
        let Some(facing) = painting_facing(hit.face) else {
            self.server.use_failed = true;
            return true;
        };
        let pos = [
            hit.pos[0] + hit.face[0],
            hit.pos[1],
            hit.pos[2] + hit.face[2],
        ];
        let id = self.take_entity_id();
        let mut candidate = Painting {
            attachment_lifetime: Default::default(),
            pos,
            facing,
            variant: None,
            asset: None,
            width: 1,
            height: 1,
            check_interval: 0,
            ticks: 0,
        };
        // Painting.create: the largest placeable variants that survive, one at random.
        let mut fitting: Vec<Variant> = Vec::new();
        for id in world_paintings!(self).placeable.clone() {
            let Some(v) = world_paintings!(self).get(&id).cloned() else {
                continue;
            };
            (candidate.width, candidate.height) = (v.width, v.height);
            if self.common.painting_survives(&lp.common, &candidate, None) {
                fitting.push(v);
            }
        }
        // Nothing fits: CONSUME, which ItemStack.useOn still counts as a use.
        let Some(largest) = fitting.iter().map(|v| v.width * v.height).max() else {
            self.award_stat(lp, "used", &stack.item, 1);
            return true;
        };
        fitting.retain(|v| v.width * v.height >= largest);
        // Util.getRandomSafe(variants, candidate.random): the painting's own random.
        let pick = random_source::entity()
            .next_int_bound(fitting.len() as i32)
            .unwrap_or(0) as usize;
        let v = &fitting[pick];
        (candidate.variant, candidate.width, candidate.height) =
            (Some(v.id.clone()), v.width, v.height);
        // EntityType.createDefaultStackConfig -> Painting.applyImplicitComponents:
        // the stack's `painting/variant` replaces the random pick, and that
        // painting has to survive where it goes (else the use is CONSUME).
        if let Some(v) = world_paintings!(self).of_stack(stack).cloned() {
            (candidate.variant, candidate.width, candidate.height) =
                (Some(v.id), v.width, v.height);
            if !self.common.painting_survives(&lp.common, &candidate, None) {
                self.award_stat(lp, "used", &stack.item, 1);
                return true;
            }
        }
        // `updateCustomEntityTag`: the item's `custom_data` and its `entity_data`
        // merged over the painting, so a `variant` there replaces the pick (and
        // has to survive, else the use is CONSUME).
        let own = sunrise_sim::entity_nbt::painting_to_nbt(&candidate, [0; 4], None);
        let mut raw = sunrise_sim::block_entity_item::stack_configured_entity(
            stack,
            "minecraft:painting",
            &own,
        );
        if let Some((_, _, Some(variant))) = sunrise_sim::entity_nbt::painting_from_nbt(&raw)
            && candidate.variant.as_deref() != Some(variant.as_str())
            && let Some(v) = world_paintings!(self)
                .get(&sunrise_world::datafix::dynamic::namespaced(&variant))
                .cloned()
        {
            (candidate.variant, candidate.width, candidate.height) =
                (Some(v.id), v.width, v.height);
            if !self.common.painting_survives(&lp.common, &candidate, None) {
                self.award_stat(lp, "used", &stack.item, 1);
                return true;
            }
        }
        if let sunrise_core::nbt::Tag::Compound(map) = &mut raw {
            map.remove(&"UUID".into());
        }
        if self.hanging_place_cancelled(lp, "minecraft:painting", pos) {
            return true;
        }
        let (lo, hi) = candidate.bounds();
        let at = [
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ];
        self.server_play_sound("minecraft:entity.painting.place", at, 1.0, 1.0);
        // HangingEntityItem.useOn: ENTITY_PLACE at the painting, by the player, before it is
        // added; ItemStack.useOn then counts the use.
        let ctx = self.player_context(lp, None);
        self.post_game_event(lp, "minecraft:entity_place", at, ctx);
        let origin = hanging_origin(pos, candidate.step());
        let (yaw, area) = (
            f32::from(candidate.facing & 3) * 90.0,
            hanging_box(candidate.bounds()),
        );
        let uuid = sunrise_sim::save::insecure_uuid(&mut random_source::entity());
        let Some(key) = self.spawn_hanging(
            lp,
            mod_api::__private::entity_types::PAINTING,
            (id, uuid),
            (origin, [yaw, 0.0], area),
        ) else {
            return true;
        };
        self.edit_server(lp).replace_raw(key, Some(raw));
        lp.common.lv.bodies.paintings.insert(key, candidate);
        self.sync_family_slots(lp, key);
        self.native_joins_flush(lp, false, 0);
        self.lan_add_joined(lp, key);
        lp.common
            .lv
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
        if !lp.common.pl.creative {
            self.consume_held(lp);
        }
        self.award_stat(lp, "used", &stack.item, 1);
        // HangingEntityItem.useOn returns SUCCESS: the hand swings.
        self.swing_arm(lp);
        true
    }
    /// `BlockAttachedEntity.hurtServer` -> `kill` and `dropItem`. False when a mod kept it (`native_hanging_break`).
    pub(in crate::game::server_side) fn break_painting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        by_player: bool,
    ) -> bool {
        self.break_painting_by(
            lp,
            key,
            by_player,
            by_player.then_some(super::commands::Target::Player),
        )
    }
    /// `BlockAttachedEntity.kill`: `ENTITY_DIE` at the painting, then `dropItem`.
    pub fn break_painting_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        by_player: bool,
        source: Option<super::commands::Target>,
    ) -> bool {
        let Some((p, at)) = self.remove_painting(lp, key, by_player) else {
            return false;
        };
        // BlockAttachedEntity.kill, before dropItem.
        self.entity_killed_event_by(lp, at, source);
        let creative = match source {
            Some(super::commands::Target::Player) => lp.common.pl.creative,
            Some(super::commands::Target::Guest(conn))
                if self.server.players.actor_conn() == Some(conn) =>
            {
                lp.common.pl.creative
            }
            Some(super::commands::Target::Guest(conn)) => self
                .command_guest_read(lp, conn)
                .is_some_and(|g| g.creative()),
            _ => by_player && lp.common.pl.creative,
        };
        self.drop_painting(lp, p, at, creative);
        true
    }
    /// `BlockAttachedEntity.tick`: a painting whose `survives()` failed is `discard()`ed and drops its item, with no game event.
    pub(in crate::game::server_side) fn discard_painting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some((p, at)) = self.remove_painting(lp, key, false) else {
            return false;
        };
        self.drop_painting(lp, p, at, false);
        true
    }
    /// `Painting.dropItem`: break sound, then item unless drops off or creative.
    pub(in crate::game) fn drop_painting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: Painting,
        at: [f64; 3],
        creative: bool,
    ) {
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS)
        {
            return;
        }
        self.server_play_sound("minecraft:entity.painting.break", at, 1.0, 1.0);
        if creative {
            return;
        }
        let stack = ItemStack {
            item: Arc::from("minecraft:painting"),
            count: 1,
            damage: 0,
            extra: None,
        };
        self.spawn_item(
            lp,
            stack,
            super::frames::hanging_drop_position(at, p.step()),
            [0.0; 3],
            10,
        );
    }
    /// The removal `kill` and `discard` share: the mod hook, the entity, its chunk's save mark and the centre of its box.
    pub(in crate::game::server_side) fn remove_painting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        by_player: bool,
    ) -> Option<(Painting, [f64; 3])> {
        let pos = lp.common.lv.bodies.paintings.get(key)?.pos;
        if self.hanging_break_cancelled(lp, "minecraft:painting", pos, by_player) {
            return None;
        }
        // The listener had the game in its hands: gone, nothing is removed.
        if !lp.common.lv.bodies.paintings.contains(key) {
            return None;
        }
        #[cfg_attr(not(feature = "state-digest"), allow(unused_variables))]
        let id = self.remove_hanging_key(lp, key, RemovalReason::Discarded)?;
        let p = lp.common.lv.bodies.paintings.remove(key)?;
        crate::game::record_departure!(lp.common.lv.dim(), id, "minecraft:painting", None);
        let (lo, hi) = p.bounds();
        let at = [
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ];
        lp.common
            .lv
            .world
            .modified
            .insert((p.pos[0] >> 4, p.pos[2] >> 4));
        Some((p, at))
    }
    /// Files a hanging entity of `kind` as entity `id` in the store at `origin`, rotated by `rotation` and boxed by `area`.
    pub(in crate::game) fn spawn_hanging(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: mod_api::EntityTypeKey,
        (id, uuid): (u32, [i32; 4]),
        (origin, rotation, area): (Vec3, [f32; 2], Aabb),
    ) -> Option<EntityKey> {
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id)?,
            kind,
            uuid,
            origin,
            DEFAULT_MAX_AIR,
        );
        [base.yaw, base.pitch] = rotation;
        let mut edit = self.edit_server_tx(lp);
        let key = edit.spawn(base, ColdBase::new(), area, true).ok()?;
        edit.commit()?;
        Some(key)
    }
    /// Runs `f` on a store edit and the level's legacy bodies together, then commits the edit; `None` when the level's lifetime is closed.
    pub(in crate::game) fn edit_server_with_bodies<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut ServerEdit<'_>, &mut LevelBodies) -> R,
    ) -> Option<R> {
        self.ensure_host_store_scope(lp);
        let pin = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
            .ok()?;
        let lv = &mut lp.common.lv;
        let mut edit = lv
            .store
            .edit_server(self.server.levels.0.directory_mut(), pin);
        let out = f(&mut edit, &mut lv.bodies);
        edit.commit();
        Some(out)
    }
    /// Writes the painting `key`'s direction and variant slots from its row.
    pub(in crate::game) fn sync_painting_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(p) = lp.common.lv.bodies.paintings.get(key) else {
            return;
        };
        let variant = painting_variant_slot(world_paintings!(self), p);
        let direction = painting_direction_slot(p.facing);
        self.edit_server_with_bodies(lp, |edit, _| {
            write_painting_slots(edit, key, direction, variant)
        });
    }
    /// `Entity.discard` or `kill` of the hanging entity `key`: out of the store, scoreboard and tables told. Its column row is the caller's.
    pub(in crate::game) fn remove_hanging_key(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        reason: RemovalReason,
    ) -> Option<u32> {
        let base = lp.common.lv.store.base(key).filter(|b| !b.is_removed())?;
        let (id, uuid) = (base.id.get(), base.uuid);
        self.edit_server(lp).remove(key, reason);
        self.common
            .score
            .board
            .entity_removed(&sunrise_sim::save::uuid_text(uuid));
        self.forget_entity(lp, id);
        self.native_entity_left(lp, id);
        Some(id)
    }
    /// `BlockAttachedEntity.tick` for the painting `key`: check survival every 100 ticks.
    pub fn tick_painting_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let Some(p) = lp.common.lv.bodies.paintings.get_mut(key) else {
            return Ok(());
        };
        // `Entity.tickCount` is raised before the rest of the tick, and is not saved.
        p.ticks = p.ticks.saturating_add(1);
        p.check_interval += 1;
        if p.check_interval >= 100 {
            p.check_interval = 0;
            let p = p.clone();
            if !self.common.painting_survives(&lp.common, &p, Some(key)) {
                self.discard_painting(lp, key);
            }
        }
        Ok(())
    }
}

/// `HangingEntity.recalculateBoundingBox`'s position: the block's centre, pushed 0.46875 against `step`.
pub(in crate::game) fn hanging_origin(pos: [i32; 3], step: [i32; 3]) -> Vec3 {
    let at: [f64; 3] =
        std::array::from_fn(|i| f64::from(pos[i]) + 0.5 - f64::from(step[i]) * 0.46875);
    Vec3::new(at[0], f64::from(pos[1]) + 0.5, at[2])
}

/// The box of a hanging entity's `bounds()` as the store keeps it.
pub(in crate::game) fn hanging_box((lo, hi): ([f64; 3], [f64; 3])) -> Aabb {
    Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    )
}

/// `Entity.DATA_SHARED_FLAGS_ID` with its invisible bit set or cleared.
pub(in crate::game) fn with_invisible(shared: i8, invisible: bool) -> i8 {
    let bit = SHARED_FLAG_INVISIBLE as i8;
    if invisible {
        shared | bit
    } else {
        shared & !bit
    }
}

/// `HangingEntity.DATA_DIRECTION` for a painting's `Direction.get2DDataValue` (south 0, west 1, north 2, east 3).
pub(in crate::game) fn painting_direction_slot(facing: u8) -> SlotDirection {
    SlotDirection([3, 4, 2, 5][usize::from(facing & 3)])
}

/// `Painting.DATA_PAINTING_VARIANT_ID` for `p`: the registry holder its key names, else an inline holder of its size and asset.
pub(in crate::game) fn painting_variant_slot(
    variants: &PaintingVariants,
    p: &Painting,
) -> SlotPaintingVariant {
    let registered = p
        .variant
        .as_deref()
        .and_then(|name| variants.all.iter().position(|v| &*v.id == name));
    let (width, height, title, author, asset) = match registered.map(|i| &variants.all[i]) {
        Some(v) => (
            v.width,
            v.height,
            v.title.as_ref(),
            v.author.as_ref(),
            v.asset.as_str(),
        ),
        None => (
            p.width,
            p.height,
            None,
            None,
            p.asset.as_deref().unwrap_or("kebab"),
        ),
    };
    let variant = WireVariant {
        width,
        height,
        asset_id: if asset.contains(':') {
            asset.to_owned()
        } else {
            format!("minecraft:{asset}")
        },
        title: title.map(json_to_tag),
        author: author.map(json_to_tag),
    };
    SlotPaintingVariant(match (registered, p.variant.as_deref()) {
        (Some(id), Some(name)) => PaintingHolder::Reference {
            id: id as i32,
            name: name.to_owned(),
            variant,
        },
        _ => PaintingHolder::Direct(variant),
    })
}

/// Writes a painting's `HangingEntity.DATA_DIRECTION` and `Painting.DATA_PAINTING_VARIANT_ID` through the store.
fn write_painting_slots(
    edit: &mut ServerEdit<'_>,
    key: EntityKey,
    direction: SlotDirection,
    variant: SlotPaintingVariant,
) {
    let Some(mut synced) = edit.synced(ServerOccupant::Entity(key)) else {
        return;
    };
    if let Some(mut view) = synced.view::<HangingEntityC>() {
        let _ = view.set(HangingEntityC::DATA_DIRECTION, direction);
    }
    if let Some(mut view) = synced.view::<PaintingC>() {
        let _ = view.set(PaintingC::DATA_PAINTING_VARIANT_ID, variant);
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;
    use sunrise_sim::entities::ItemFrame;

    #[test]
    fn hanging_entities_block_overlapping_other_types() {
        let p = Painting {
            attachment_lifetime: Default::default(),
            pos: [0, 0, 0],
            facing: 0,
            variant: Some(Arc::from("minecraft:kebab")),
            asset: None,
            width: 1,
            height: 1,
            check_interval: 0,
            ticks: 0,
        };
        let mut f = ItemFrame {
            attachment_lifetime: Default::default(),
            pos: [0, 0, 0],
            facing: 3,
            glow: false,
            item: None,
            rotation: 0,
            drop_chance: 1.0,
            fixed: false,
            invisible: false,
            check_interval: 0,
            ticks: 0,
            custom_name: None,
        };
        for glow in [false, true] {
            f.glow = glow;
            assert!(!frame_coexists(&f, &[], std::slice::from_ref(&p)));
            assert!(!painting_coexists(&p, &[], std::slice::from_ref(&f)));
            f.pos = [2, 0, 0];
            assert!(frame_coexists(&f, &[], std::slice::from_ref(&p)));
            assert!(painting_coexists(&p, &[], std::slice::from_ref(&f)));
            f.pos = [0, 0, 0];
        }
    }

    /// `HangingEntityItem.useOn` returns SUCCESS (the hand swings) when a
    /// painting is created on a wall. Floor, ceiling, or a failed create is
    /// CONSUME: no swing.
    fn painting_use_on_swings(face: [i32; 3], created: bool) -> bool {
        painting_facing(face).is_some() && created
    }

    #[test]
    fn placing_a_painting_on_a_wall_swings() {
        assert!(painting_use_on_swings([0, 0, 1], true));
        assert!(painting_use_on_swings([-1, 0, 0], true));
        assert!(painting_use_on_swings([0, 0, -1], true));
        assert!(painting_use_on_swings([1, 0, 0], true));
        assert!(!painting_use_on_swings([0, 1, 0], true));
        assert!(!painting_use_on_swings([0, -1, 0], true));
        assert!(!painting_use_on_swings([0, 0, 1], false));
    }
}
