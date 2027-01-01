//! Item frames and glow item frames: `ItemFrameItem` placement on any face,
//! `ItemFrame.survives`, `interact` (put an item in, then rotate it),
//! `hurtServer` (take the item out, then break the frame) and
//! `ItemFrameRenderer` (the frame model and the item at a 45 degree step).
use super::paintings::{hanging_box, with_invisible};
use super::{Hit, InteractTarget};
use crate::game::server_side::creatures_server::borrowed_tick::drain_effect_latches;
use crate::game::server_side::lan_entities::{advance_entity_id_counter, candidate_entity_id};
use sunrise_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::{EntityRandom, RandomSource},
};
use sunrise_gameplay_common::game::commands_common::entity_key_of;
use sunrise_gameplay_common::game::frames_common::center;
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_items::items::ItemStack;
use sunrise_sim::entities::ItemFrame;
use sunrise_sim::store::{
    base::RemovalReason,
    classes_generated::{EntityC, HangingEntityC, ItemFrameC},
    entity_store::ServerEdit,
    key::EntityKey,
    occupant::ServerOccupant,
    synced::types::{SlotComponent, SlotDirection},
};
pub(in crate::game::server_side) fn facing_of(face: [i32; 3]) -> u8 {
    match face {
        [0, -1, 0] => 0,
        [0, 1, 0] => 1,
        [0, 0, -1] => 2,
        [0, 0, 1] => 3,
        [-1, 0, 0] => 4,
        _ => 5,
    }
}
pub(in crate::game) fn sound(f: &ItemFrame, what: &str) -> String {
    let prefix = if f.glow {
        "glow_item_frame"
    } else {
        "item_frame"
    };
    format!("minecraft:entity.{prefix}.{what}")
}
/// `HangingEntity.spawnAtLocation` widens the signed horizontal offsets after multiplying in f32.
pub(in crate::game) fn hanging_drop_position(center: [f64; 3], step: [i32; 3]) -> [f64; 3] {
    [
        center[0] + f64::from(step[0] as f32 * 0.15_f32),
        center[1],
        center[2] + f64::from(step[2] as f32 * 0.15_f32),
    ]
}
/// The wire id and body of the item frame `key`.
fn frame_row(
    lp: &crate::game::server_side::ServerTurn,
    key: EntityKey,
) -> Option<(u32, &ItemFrame)> {
    let lv = &lp.common.lv;
    Some((
        lv.store.base(key)?.id.get(),
        lv.bodies.item_frames.get(key)?,
    ))
}
/// `ItemFrame.createBoundingBox`: one block wide with a framed map, else three quarters.
fn frame_box(f: &ItemFrame) -> Aabb {
    let (lo, hi) = f.bounds();
    let framed_map = f
        .item
        .as_ref()
        .is_some_and(|s| super::maps::map_id(s).is_some());
    let side = if framed_map { 1.0 } else { 0.75 };
    let step = f.step();
    let half = |axis: usize| if step[axis] != 0 { 0.03125 } else { side / 2.0 };
    let c: [f64; 3] = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0);
    hanging_box((
        std::array::from_fn(|i| c[i] - half(i)),
        std::array::from_fn(|i| c[i] + half(i)),
    ))
}
/// `ItemFrame.onItemChanged`: `recalculateBoundingBox` for the item now held.
pub(crate) fn item_frame_on_item_changed(
    edit: &mut ServerEdit<'_>,
    bodies: &mut LevelBodies,
    at: ServerOccupant,
) {
    let Some(key) = at.entity_key() else {
        return;
    };
    if let Some(f) = bodies.item_frames.get(key) {
        edit.set_bounds(at, 0.0, 0.0, 0.0, frame_box(f));
    }
}
impl crate::game::ServerGame<'_> {
    /// Writes the item frame `key`'s facing, item, rotation, invisible flag and custom name into its synced slots, then drains the latches they set.
    pub(in crate::game) fn sync_frame_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(f) = lp.common.lv.bodies.item_frames.get(key) else {
            return;
        };
        let (facing, rotation, invisible) = (f.facing, f.rotation, f.invisible);
        let name = f.custom_name.clone().map(SlotComponent);
        let assign = self.display_item_assign(&f.item);
        let at = ServerOccupant::Entity(key);
        self.edit_server_with_bodies(lp, |edit, bodies| {
            if let Some(mut synced) = edit.synced(at) {
                if let Some(mut view) = synced.view::<EntityC>() {
                    let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
                    let _ = view.set(
                        EntityC::DATA_SHARED_FLAGS_ID,
                        with_invisible(shared, invisible),
                    );
                    let _ = view.set(EntityC::DATA_CUSTOM_NAME, name);
                }
                if let Some(mut view) = synced.view::<HangingEntityC>() {
                    let _ = view.set(
                        HangingEntityC::DATA_DIRECTION,
                        SlotDirection(i32::from(facing)),
                    );
                }
                if let Some(mut view) = synced.view::<ItemFrameC>() {
                    let _ = view.assign(ItemFrameC::DATA_ITEM, assign);
                    let _ = view.set(ItemFrameC::DATA_ROTATION, i32::from(rotation));
                }
            }
            drain_effect_latches(edit, bodies, at);
        });
    }
    /// The live item frame wire id `id` names, if any.
    fn frame_key(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
        let lv = &lp.common.lv;
        entity_key_of(&lv.store, id).filter(|&key| lv.bodies.item_frames.contains(key))
    }
    /// `ItemFrame.fixed` of the frame `key`; a frame that is gone counts as fixed.
    pub(in crate::game) fn item_frame_is_fixed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        lp.common
            .lv
            .bodies
            .item_frames
            .get(key)
            .is_none_or(|f| f.fixed)
    }
    /// `ItemFrame.survives` (not fixed): checks collision, support, and overlapping hangings (`own` does not block itself).
    pub(in crate::game) fn frame_survives(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        f: &ItemFrame,
        own: Option<EntityKey>,
    ) -> bool {
        if f.fixed {
            return true;
        }
        let (lo, hi) = f.bounds();
        let bounds = Aabb::new(
            Vec3::new(lo[0], lo[1], lo[2]),
            Vec3::new(hi[0], hi[1], hi[2]),
        );
        let mut scene = sunrise_level::collisions::SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        if !scene.unobstructed(bounds).unwrap_or(false) {
            return false;
        }
        let s = f.step();
        let behind = self.common.res.facts().get(lp.common.lv.world.block(
            f.pos[0] - s[0],
            f.pos[1] - s[1],
            f.pos[2] - s[2],
        ));
        let supported = behind.legacy_solid || (s[1] == 0 && behind.has_class("DiodeBlock"));
        let overlaps = |o: ([f64; 3], [f64; 3])| (0..3).all(|i| o.0[i] < hi[i] && lo[i] < o.1[i]);
        let bodies = &lp.common.lv.bodies;
        // canCoexist(true): only hanging entities facing the same way block it.
        supported
            && !bodies
                .item_frames
                .iter()
                .any(|(k, o)| Some(k) != own && o.facing == f.facing && overlaps(o.bounds()))
            && !bodies
                .paintings
                .iter()
                .any(|(_, o)| o.step() == s && overlaps(o.bounds()))
    }
    /// Asks the mods whether the acting guest may place a hanging entity
    /// of type `kind` at `pos` (`native_hanging_place`): true when one
    /// cancelled it. A game's own player is not asked.
    pub(in crate::game) fn hanging_place_cancelled(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        pos: [i32; 3],
    ) -> bool {
        let (Some(uuid), Some(name)) = (
            self.server.players.actor_uuid(),
            self.server.players.actor_name().map(str::to_owned),
        ) else {
            return false;
        };
        let mut cancel = false;
        self.native_hanging_place(lp, uuid, &name, kind, pos, &mut cancel);
        cancel
    }
    /// Asks the mods whether a hanging entity of type `kind` at `pos` may
    /// break (`native_hanging_break`): true when one cancelled it. A break by
    /// a player is asked only for the acting guest, with them as the player;
    /// a break by anything else is asked with none.
    pub(in crate::game) fn hanging_break_cancelled(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        pos: [i32; 3],
        by_player: bool,
    ) -> bool {
        let player = if by_player {
            let Some(uuid) = self.server.players.actor_uuid() else {
                return false;
            };
            Some(uuid)
        } else {
            None
        };
        let mut cancel = false;
        self.native_hanging_break(lp, player, kind, pos, &mut cancel);
        cancel
    }
    /// `ItemFrameItem.useOn`.
    pub(in crate::game::server_side) fn place_item_frame(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hit: &Hit,
        stack: &ItemStack,
    ) -> bool {
        let glow = match &*stack.item {
            "minecraft:item_frame" => false,
            "minecraft:glow_item_frame" => true,
            _ => return false,
        };
        let pos: [i32; 3] = std::array::from_fn(|i| hit.pos[i] + hit.face[i]);
        // `ItemFrameItem.mayPlace`: `Level.isInsideBuildHeight(blockPos)`, so a frame is not
        // placed on the top face of the highest block or under the lowest one.
        if !(sunrise_level::chunk::MIN_Y
            ..sunrise_level::chunk::MIN_Y + sunrise_level::chunk::HEIGHT)
            .contains(&pos[1])
        {
            // ItemFrameItem.mayPlace's FAIL.
            self.server.use_failed = true;
            return true;
        }
        let id = candidate_entity_id(self.server.next_entity);
        let mut frame = ItemFrame {
            attachment_lifetime: Default::default(),
            pos,
            facing: facing_of(hit.face),
            glow,
            item: None,
            rotation: 0,
            drop_chance: 1.0,
            fixed: false,
            invisible: false,
            check_interval: 0,
            ticks: 0,
            // `applyComponentsFromItemStack` sets `CUSTOM_NAME`.
            custom_name: stack.data().and_then(|d| d.custom_name.clone()),
        };
        // `EntityType.createDefaultStackConfig`: the item's `custom_data`, then its
        // `entity_data` merged over the frame (`TypedEntityData.loadInto`), before
        // `survives` runs on the configured frame.
        let kind = frame.kind();
        let own = sunrise_sim::entity_nbt::item_frame_to_nbt(
            &frame,
            [0; 4],
            None,
            self.common.res.items(),
        );
        let configured = sunrise_sim::block_entity_item::stack_configured_entity(stack, kind, &own);
        if let Some(mut loaded) = sunrise_sim::entity_nbt::item_frame_from_nbt(&configured) {
            loaded.glow = glow;
            frame = loaded;
        }
        // HangingEntity.survives false: CONSUME, which ItemStack.useOn still counts as a use.
        if !self.frame_survives(lp, &frame, None) {
            self.award_stat(lp, "used", &stack.item, 1);
            return true;
        }
        if self.hanging_place_cancelled(lp, kind, pos) {
            return true;
        }
        advance_entity_id_counter(&mut self.server.next_entity);
        self.server_play_sound(&sound(&frame, "place"), center(&frame), 1.0, 1.0);
        // HangingEntityItem.useOn: ENTITY_PLACE at the frame, by the player, before it is
        // added; ItemStack.useOn then counts the use.
        let ctx = self.player_context(lp, None);
        self.post_game_event(lp, "minecraft:entity_place", center(&frame), ctx);
        lp.common
            .lv
            .world
            .modified
            .insert((pos[0] >> 4, pos[2] >> 4));
        // The unmodelled rest of the loaded data (`data`, `Tags`...) stays with the frame.
        let mut raw = configured;
        if let sunrise_core::nbt::Tag::Compound(map) = &mut raw {
            map.remove(&"UUID".into());
        }
        let at = center(&frame);
        let uuid = sunrise_sim::save::insecure_uuid(&mut sunrise_level::random_source::entity());
        let entity_type = if glow {
            mod_api::__private::entity_types::GLOW_ITEM_FRAME
        } else {
            mod_api::__private::entity_types::ITEM_FRAME
        };
        let Some(key) = self.spawn_hanging(
            lp,
            entity_type,
            (id, uuid),
            (
                Vec3::new(at[0], at[1], at[2]),
                frame.entity_rotation(),
                hanging_box(frame.bounds()),
            ),
        ) else {
            return true;
        };
        self.edit_server(lp).replace_raw(key, Some(raw));
        lp.common.lv.bodies.item_frames.insert(key, frame);
        self.sync_frame_slots(lp, key);
        self.native_joins_flush(lp, false, 0);
        self.lan_add_joined(lp, key);
        if !lp.common.pl.creative {
            self.consume_held(lp);
        }
        self.award_stat(lp, "used", &stack.item, 1);
        true
    }
    /// Asks the mods whether the acting player may change the frame `key` by `action`: false when one cancelled it, or when the listener removed the frame or left it in a state `still_fits` refuses.
    pub(in crate::game) fn frame_change_allowed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        action: &str,
        item: &str,
        rotation: i32,
        still_fits: impl Fn(&ItemFrame) -> bool,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::PlayerItemFrameChange) {
            return true;
        }
        let (Some(player), Some(name)) = (
            self.server.players.actor_uuid(),
            self.server.players.actor_name().map(str::to_owned),
        ) else {
            return true;
        };
        let Some((entity_id, _)) = frame_row(lp, key) else {
            return false;
        };
        let mut cancel = false;
        self.native_player_item_frame_change(
            lp,
            player,
            &name,
            entity_id,
            action,
            item,
            rotation.rem_euclid(8) as u8,
            &mut cancel,
        );
        // The listener had the game in its hands: find the frame again and check what the change was decided on.
        !cancel && frame_row(lp, key).is_some_and(|(_, f)| still_fits(f))
    }
    /// `ItemFrame.interact` for the frame under the crosshair, or the one a
    /// guest's interact packet named.
    pub fn interact_frame(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Option<InteractTarget>,
    ) -> bool {
        let Some((key, d)) = (match target {
            Some(t) => u32::try_from(t.id)
                .ok()
                .and_then(|id| self.frame_key(lp, id))
                .map(|key| (key, 0.0)),
            None => self.server_frame_hit(lp),
        }) else {
            return false;
        };
        let Some(fixed) = frame_row(lp, key).map(|(_, f)| f.fixed) else {
            return false;
        };
        // Only a client's own pick is stopped by a block: the range check passed.
        if (target.is_none() && !self.before_block(lp, d)) || fixed {
            return false;
        }
        let Some((rotation, filled)) =
            frame_row(lp, key).map(|(_, f)| (i32::from(f.rotation), f.item.is_some()))
        else {
            return false;
        };
        let (action, at, p) = if !filled {
            let Some(held) = self.common.held(&lp.common).cloned() else {
                return false;
            };
            // A map tracking more than 256 counted markers stays in the hand
            // (InteractionResult.FAIL): nothing else is tried, no swing (#11383).
            if let Some(id) = super::maps::map_id(&held)
                && self.map(id).is_some_and(|m| m.tracked_over_limit(256))
            {
                return true;
            }
            // A listener that cancels, or changes the frame or the hand, spends the click.
            if !self.frame_change_allowed(lp, key, "put", &held.item, rotation, |f| {
                !f.fixed && f.item.is_none()
            }) || self.common.held(&lp.common) != Some(&held)
            {
                return true;
            }
            let Some(f) = lp.common.lv.bodies.item_frames.get_mut(key) else {
                return true;
            };
            f.set_item(Some(held));
            let (at, p) = (center(f), f.pos);
            let name = sound(f, "add_item");
            self.server_play_sound(&name, at, 1.0, 1.0);
            ("put", at, p)
        } else {
            let framed = frame_row(lp, key)
                .and_then(|(_, f)| f.item.as_ref().map(|s| s.item.to_string()))
                .unwrap_or_default();
            if !self.frame_change_allowed(lp, key, "rotate", &framed, (rotation + 1) % 8, |f| {
                !f.fixed
                    && i32::from(f.rotation) == rotation
                    && f.item.as_ref().is_some_and(|s| *s.item == *framed)
            }) {
                return true;
            }
            let Some(f) = lp.common.lv.bodies.item_frames.get_mut(key) else {
                return true;
            };
            let (at, p) = (center(f), f.pos);
            let name = sound(f, "rotate_item");
            self.server_play_sound(&name, at, 1.0, 1.0);
            f.rotation = (f.rotation + 1) % 8;
            ("rotate", at, p)
        };
        self.sync_frame_slots(lp, key);
        lp.common.lv.world.modified.insert((p[0] >> 4, p[2] >> 4));
        self.frame_output_changed(lp, p);
        // ItemFrame.interact: BLOCK_CHANGE by the player after setItem or
        // setRotation, then the held item is consumed.
        let ctx = self.who_context(lp, Some(sunrise_sim::mobs::Who::Player), None);
        self.post_game_event(lp, "minecraft:block_change", at, ctx);
        if action == "put" && !lp.common.pl.creative {
            self.consume_held(lp);
        }
        self.swing_arm(lp);
        true
    }
    /// `ItemFrame.hurtServer` from the player: the item comes out first.
    pub fn attack_frame(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> bool {
        let Some((key, d)) = self.server_frame_hit(lp) else {
            return false;
        };
        if !self.before_block(lp, d) || self.mob_hit(lp).is_some_and(|m| m.1 < d) {
            return false;
        }
        let Some((id, kind, fixed)) = frame_row(lp, key).map(|(id, f)| (id, f.kind(), f.fixed))
        else {
            return false;
        };
        if fixed {
            // A fixed frame refuses the hit of a player who isn't in creative
            // (canHurtWhenFixed), so skipAttackInteraction is false and
            // Player.attack goes on to onAttack.
            if !lp.common.pl.creative {
                lp.pl.attack_ticks = 0;
            }
            return true;
        }
        // `isInvulnerableToBase`: a refused hit goes on to onAttack, as a fixed frame's does.
        if self.native_player_hit_invulnerable(lp, id, kind) {
            lp.pl.attack_ticks = 0;
            return true;
        }
        self.hit_frame_by(
            lp,
            key,
            true,
            lp.common.pl.creative,
            Some(super::commands::Target::Player),
            false,
        );
        true
    }
    /// `ItemFrame.hurtServer` from a projectile with full source attribution.
    pub(in crate::game::server_side) fn projectile_hurts_frame_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        by_player: bool,
        creative: bool,
        source: Option<super::commands::Target>,
        damage_type: &str,
    ) -> bool {
        let Some(key) = self.frame_key(lp, id) else {
            return false;
        };
        let bypasses = self
            .common
            .health_resources
            .damage
            .id(damage_type)
            .is_some_and(|k| {
                self.common
                    .health_resources
                    .damage
                    .in_tag(k, "minecraft:bypasses_invulnerability")
            });
        let mob_blocked = !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
            && matches!(source, Some(super::commands::Target::Mob(_)));
        let Some((fixed, empty)) = frame_row(lp, key).map(|(_, f)| (f.fixed, f.item.is_none()))
        else {
            return false;
        };
        if fixed {
            if (!creative && !bypasses) || mob_blocked {
                return false;
            }
        } else if empty && mob_blocked {
            return false;
        }
        self.hit_frame_by(lp, key, by_player, creative, source, fixed);
        true
    }
    /// Non-fixed part of `ItemFrame.hurtServer`: filled drops item, empty or fixed breaks.
    pub(in crate::game::server_side) fn hit_frame_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        by_player: bool,
        creative: bool,
        source: Option<super::commands::Target>,
        force_break: bool,
    ) {
        let Some((entity_id, f)) = frame_row(lp, key) else {
            return;
        };
        let with_frame = force_break || f.item.is_none();
        if with_frame {
            let (kind, pos) = (f.kind(), f.pos);
            if self.hanging_break_cancelled(lp, kind, pos, by_player) {
                return;
            }
            // The listener had the game in its hands: find the frame again.
            match frame_row(lp, key) {
                Some((_, now)) if force_break || now.item.is_none() => {}
                _ => return,
            }
        }
        let Some((_, now)) = frame_row(lp, key) else {
            return;
        };
        let old_item = now.item.as_ref().map_or("", |s| &*s.item).to_owned();
        let rotation = now.rotation;
        if by_player
            && !self.frame_change_allowed(
                lp,
                key,
                if with_frame { "break" } else { "remove_item" },
                if with_frame { "" } else { &old_item },
                i32::from(rotation),
                |f| {
                    // Only a forced break reaches a fixed frame.
                    (force_break || !f.fixed)
                        && if with_frame {
                            force_break || f.item.is_none()
                        } else {
                            f.item.as_ref().is_some_and(|s| *s.item == *old_item)
                        }
                },
            )
        {
            return;
        }
        let Some((_, now)) = frame_row(lp, key) else {
            return;
        };
        let at = center(now);
        let (f, mut random) = if with_frame {
            let Some((f, _, random)) = self.take_frame(lp, key, true) else {
                return;
            };
            (f, random)
        } else {
            let Some(random) = lp.common.lv.store.random_mut(key).map(|r| r.clone()) else {
                return;
            };
            let Some(body) = lp.common.lv.bodies.item_frames.get_mut(key) else {
                return;
            };
            let f = body.clone();
            body.item = None;
            self.sync_frame_slots(lp, key);
            (f, random)
        };
        if with_frame {
            // BlockAttachedEntity.kill precedes ItemFrame.dropItem's break sound.
            self.entity_killed_event_by(lp, at, source);
            self.server_play_sound(&sound(&f, "break"), at, 1.0, 1.0);
        }
        // ItemFrame.dropItem clears the item (updating comparators) before drops.
        if f.item.is_some() {
            self.frame_output_changed(lp, f.pos);
        }
        self.drop_frame_items(
            lp,
            &f,
            (entity_id, &mut random),
            with_frame,
            by_player,
            creative,
        );
        // Drops run listeners: the random state goes back to the frame that stays.
        if !with_frame && let Some(own) = lp.common.lv.store.random_mut(key) {
            *own = random;
        }
        // BLOCK_CHANGE by the attacker after the drops: ItemFrame.hurtServer
        // for the item, ItemFrame.dropItem(level, causedBy) for the frame.
        let ctx = match source {
            Some(super::commands::Target::Player) => {
                self.who_context(lp, Some(sunrise_sim::mobs::Who::Player), None)
            }
            Some(super::commands::Target::Guest(conn)) => {
                let who = self
                    .command_guest(conn)
                    .map(|g| sunrise_sim::mobs::Who::Mob(g.entity_id as u32))
                    .or(Some(sunrise_sim::mobs::Who::Player));
                self.who_context(lp, who, None)
            }
            Some(super::commands::Target::Mob(id)) => {
                self.who_context(lp, Some(sunrise_sim::mobs::Who::Mob(id)), None)
            }
            _ => {
                let who = by_player.then_some(sunrise_sim::mobs::Who::Player);
                self.who_context(lp, who, None)
            }
        };
        self.post_game_event(lp, "minecraft:block_change", at, ctx);
        if !with_frame {
            // ItemFrame.hurtServer plays this after the event.
            self.server_play_sound(&sound(&f, "remove_item"), at, 1.0, 1.0);
        }
        lp.common
            .lv
            .world
            .modified
            .insert((f.pos[0] >> 4, f.pos[2] >> 4));
    }
    /// The frame `key` out of the store and its column, with its wire id and the random it drew from.
    fn take_frame(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        killed: bool,
    ) -> Option<(ItemFrame, u32, EntityRandom)> {
        if !lp.common.lv.bodies.item_frames.contains(key) {
            return None;
        }
        let random = lp.common.lv.store.random_mut(key)?.clone();
        let reason = if killed {
            RemovalReason::Killed
        } else {
            RemovalReason::Discarded
        };
        let id = self.remove_hanging_key(lp, key, reason)?;
        let f = lp.common.lv.bodies.item_frames.remove(key)?;
        crate::game::record_departure!(
            lp.common.lv.dim(),
            id,
            f.kind(),
            Some(if killed { "killed" } else { "discarded" })
        );
        Some((f, id, random))
    }
    /// `ItemFrame.setItem` / `setRotation`: `updateNeighbourForOutputSignal`, so
    /// the comparators reading the frame take its new signal.
    pub(in crate::game) fn frame_output_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) {
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(lp, |b, level, ticks| {
            b.update_neighbour_for_output_signal(level, ticks, at)
        });
    }
    /// `ItemFrame.dropItem`: the frame (when breaking) and the held item, drawn from `random` of frame `id`.
    pub(in crate::game) fn drop_frame_items(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: &ItemFrame,
        (id, random): (u32, &mut EntityRandom),
        with_frame: bool,
        by_player: bool,
        creative: bool,
    ) {
        // The framed map forgets the frame, except when the drops are off and
        // something caused the break (`removeFramedMap` runs only for a null
        // `causedBy` then).
        if self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS)
            || !by_player
        {
            self.remove_framed_map(f, id);
        }
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS)
            || (by_player && creative)
        {
            return;
        }
        let c = center(f);
        let at = hanging_drop_position(c, f.step());
        let mut drops = Vec::new();
        if with_frame {
            // `ItemFrame.getFrameItemStackWithData` (glow frames share it).
            drops.push(f.item_stack_with_data());
        }
        if let Some(item) = f.item.clone()
            && random.next_float() < f.drop_chance
        {
            drops.push(item);
        }
        if by_player && !drops.is_empty() {
            let tool = self.common.held(&lp.common).cloned();
            let player = Some(self.native_acting_id(lp));
            self.native_use_drops(
                lp,
                "",
                c,
                None,
                Some((id, f.kind())),
                player,
                tool.as_ref(),
                &mut drops,
            );
        }
        for stack in drops {
            self.spawn_item(lp, stack, at, [0.0; 3], 10);
        }
    }
    /// `ServerExplosion.hurtEntities` for item frames: a frame within the blast
    /// is killed and dropped with its item (`BlockAttachedEntity.hurtServer`).
    /// A fixed frame is not hurt by an explosion, and `blast_spares_decorations`
    /// keeps every frame without `mobGriefing`.
    pub(in crate::game::server_side) fn explosion_breaks_frames(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        blast: [f64; 3],
        diameter: f64,
        interaction: super::explosion::BlockInteraction,
    ) {
        if self.blast_spares_decorations(lp, interaction) {
            return;
        }
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .item_frames
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            let Some((id, f)) = frame_row(lp, key) else {
                continue;
            };
            let c = center(f);
            let dist =
                ((c[0] - blast[0]).powi(2) + (c[1] - blast[1]).powi(2) + (c[2] - blast[2]).powi(2))
                    .sqrt()
                    / diameter;
            if dist > 1.0 || f.fixed || !lp.pl.combat.0.visits(id) {
                continue;
            }
            let credit = self.explosion_kill_credit(lp);
            self.break_frame_by(lp, key, credit);
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// `BlockAttachedEntity.kill`, then `ItemFrame.dropItem(level, causedBy)`
    /// for the frame `key`, the kill credited to `source`: the break
    /// sound, the frame and its item, then `BLOCK_CHANGE`. False when a mod
    /// kept it (`native_hanging_break`): it stays in the store.
    pub fn break_frame_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        source: Option<super::commands::Target>,
    ) -> bool {
        let Some((kind, pos, was_empty)) =
            frame_row(lp, key).map(|(_, f)| (f.kind(), f.pos, f.item.is_none()))
        else {
            return false;
        };
        if self.hanging_break_cancelled(lp, kind, pos, false) {
            return false;
        }
        // Found again after the listener: gone, or empty before and filled now, nothing breaks.
        if frame_row(lp, key).is_none_or(|(_, f)| was_empty && f.item.is_some()) {
            return false;
        }
        let Some((f, id, mut random)) = self.take_frame(lp, key, true) else {
            return false;
        };
        self.entity_killed_event_by(lp, center(&f), source);
        self.server_play_sound(&sound(&f, "break"), center(&f), 1.0, 1.0);
        self.drop_frame_items(lp, &f, (id, &mut random), true, false, false);
        // ItemFrame.dropItem(level, causedBy): BLOCK_CHANGE after the drops.
        let ctx = self.who_context(lp, None, None);
        self.post_game_event(lp, "minecraft:block_change", center(&f), ctx);
        lp.common
            .lv
            .world
            .modified
            .insert((f.pos[0] >> 4, f.pos[2] >> 4));
        if f.item.is_some() {
            self.frame_output_changed(lp, f.pos);
        }
        true
    }
    /// `ItemFrame.setItem(stack, true)`: keeps one item, plays the add sound
    /// for a non-empty stack and updates the comparators.
    pub(in crate::game::server_side) fn set_frame_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        stack: Option<ItemStack>,
    ) {
        let Some(f) = lp.common.lv.bodies.item_frames.get_mut(key) else {
            return;
        };
        f.set_item(stack);
        let (pos, filled) = (f.pos, f.item.is_some());
        self.sync_frame_slots(lp, key);
        if filled {
            let Some((name, at)) =
                frame_row(lp, key).map(|(_, f)| (sound(f, "add_item"), center(f)))
            else {
                return;
            };
            self.server_play_sound(&name, at, 1.0, 1.0);
        }
        self.frame_output_changed(lp, pos);
    }
    /// `BlockAttachedEntity.tick` for the item frame `key`: survive check every 100 ticks.
    pub fn tick_item_frame_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let Some(f) = lp.common.lv.bodies.item_frames.get_mut(key) else {
            return Ok(());
        };
        // `Entity.tickCount` is raised before the rest of the tick, and is not saved.
        f.ticks = f.ticks.saturating_add(1);
        f.check_interval += 1;
        if f.check_interval < 100 {
            return Ok(());
        }
        f.check_interval = 0;
        let f = f.clone();
        if self.frame_survives(lp, &f, Some(key))
            || self.hanging_break_cancelled(lp, f.kind(), f.pos, false)
        {
            return Ok(());
        }
        // Found again after the listener: gone, nothing is removed; empty before and filled now, it stays.
        if frame_row(lp, key).is_none_or(|(_, now)| f.item.is_none() && now.item.is_some()) {
            return Ok(());
        }
        let Some((f, id, mut random)) = self.take_frame(lp, key, false) else {
            return Ok(());
        };
        // BlockAttachedEntity.tick discards without a death event.
        self.server_play_sound(&sound(&f, "break"), center(&f), 1.0, 1.0);
        if f.item.is_some() {
            self.frame_output_changed(lp, f.pos);
        }
        self.drop_frame_items(lp, &f, (id, &mut random), true, false, false);
        // ItemFrame.dropItem(level, null): sound, drops, then event.
        let ctx = self.who_context(lp, None, None);
        self.post_game_event(lp, "minecraft:block_change", center(&f), ctx);
        Ok(())
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
