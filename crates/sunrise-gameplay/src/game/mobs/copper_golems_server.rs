use super::level_sounds_common::LevelSound;
use crate::game::ServerGame;
use mod_api::SoundSource;
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::{Compound, Tag};
use sunrise_core::random::RandomSource;
use sunrise_gameplay_common::game::copper_golems::RECHECK_TICKS;
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::mobs::{
    Mob, Species,
    transport_items::{held, set_held},
};
use sunrise_sim::store::{base::EntityBase, key::EntityKey};
use sunrise_world::chunk::BlockState;

impl ServerGame<'_> {
    /// A copper golem opened or closed a chest half: the counter changes, the
    /// first opener posts CONTAINER_OPEN and the last closer CONTAINER_CLOSE
    /// (`ContainerOpenersCounter.incrementOpeners` / `decrementOpeners`), and
    /// the clients see the block event (`openerCountChanged`).
    pub(in crate::game) fn golem_chest_open(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        chest: [i32; 3],
        open: bool,
        mob: u32,
    ) {
        let key = (chest[0], chest[1], chest[2]);
        if self.common.mod_menu_at(&lp.common, key).is_some() {
            self.mod_container_opener(lp, key, open, Some(sunrise_sim::mobs::Who::Mob(mob)), 3.0);
            return;
        }
        let entry = lp
            .common
            .lv
            .world
            .chest_openers
            .entry(key)
            .or_insert((0, 0.0));
        let before = entry.0;
        if open {
            entry.0 += 1;
            entry.1 = entry.1.max(3.0);
        } else {
            entry.0 -= 1;
            if entry.0 == 0 {
                entry.1 = 0.0;
            }
        }
        let count = entry.0;
        if count <= 0 {
            lp.common.lv.world.chest_openers.remove(&key);
        }
        let who = Some(sunrise_sim::mobs::Who::Mob(mob));
        if open && before == 0 {
            self.post_block_game_event(lp, "minecraft:container_open", chest, who, None);
        } else if !open && count == 0 {
            self.post_block_game_event(lp, "minecraft:container_close", chest, who, None);
        }
        self.block_entity_event(lp, chest, 1, count.max(0));
        // The guests get the same `ClientboundBlockEventPacket` (the lid).
        self.lan_block_event(lp, chest, 1, count.max(0));
    }
    /// A copper golem took from or filled a chest slot.
    pub(in crate::game) fn golem_chest_slot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        chest: [i32; 3],
        slot: usize,
        stack: Option<ItemStack>,
    ) {
        let key = (chest[0], chest[1], chest[2]);
        if let Some(e) = lp.common.lv.world.block_entities.get_mut(&key)
            && let Some(s) = e.slot_mut(slot)
        {
            *s = stack;
            // TransportItemsBetweenContainers calls Container.setChanged.
            self.container_changed(lp, key);
        }
    }
    /// `CopperGolem.mobInteract`; true when handled.
    pub fn interact_copper_golem(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let Some((m, base)) = lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)
            .zip(lp.common.lv.store.base(key))
        else {
            return false;
        };
        let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key) else {
            return false;
        };
        if m.species() != Species::CopperGolem || !synced.alive() {
            return false;
        }
        let (id, pos, eye) = (base.id.get(), base.position(), m.eye_height());
        let at = pos.components();
        let waxed = m.extra.vector[0] as i64 == -2;
        let weathered = m.extra.variant > 0;
        if item.is_empty() {
            // Empty hand: the golem throws what it carries back.
            let Some(h) = held(m).cloned() else {
                return false;
            };
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                set_held(m, None);
            }
            // BehaviorUtils.throwItem: from 0.3 below the eyes towards the player's feet at 0.3 a tick.
            let p = lp.common.pl.player.as_ref().map(|p| p.position);
            let from = [at[0], at[1] + eye - f64::from(0.3f32), at[2]];
            let v = p.map_or([0.0; 3], |p| {
                let d = [p.x - at[0], p.y - at[1], p.z - at[2]];
                let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if len < 1.0e-5 {
                    return [0.0; 3];
                }
                let k = f64::from(0.3f32);
                [d[0] / len * k, d[1] / len * k, d[2] / len * k]
            });
            self.spawn_item(lp, h, from, v, 10);
            return true;
        }
        let name = item;
        let is_axe = self.common.res.items().item_in_tag("minecraft:axes", name);
        if self.held_shears(
            lp,
            sunrise_gameplay_common::game::item_abilities::ability::SHEARS_HARVEST,
        ) && self.common.golem_shearable(&lp.common, key)
        {
            // CopperGolem.shear: the shear sound, the antenna unequipped and the flower dropped 1.5 up.
            let shear = LevelSound::new("minecraft:entity.copper_golem.shear", at, 1.0, 1.0)
                .in_source(SoundSource::Players);
            self.play_bound_sound(shear, id, None);
            let antenna = lp.common.lv.bodies.mobs.get_mut(key).and_then(|m| {
                let antenna = m.saddle_item();
                m.set_saddle(None);
                antenna
            });
            self.mob_equip_event(lp, id, at, false);
            if let Some(a) = antenna {
                self.spawn_at_location(lp, pos, 1.5, a);
            }
            // mobInteract: gameEvent(SHEAR, player) after the shear, before the tool's damage.
            let ctx = self.who_context(lp, Some(sunrise_sim::mobs::Who::Player), None);
            self.post_game_event(lp, "minecraft:shear", at, ctx);
            self.damage_held_tool(lp);
            return true;
        }
        let block = [
            pos.x.floor() as i32,
            pos.y.floor() as i32,
            pos.z.floor() as i32,
        ];
        if name == "minecraft:honeycomb" && !waxed {
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.extra.vector[0] = -2.0;
            }
            self.server_level_event_at(lp, 3003, block, 0);
            self.server_play_sound("minecraft:item.honeycomb.wax_on", at, 1.0, 1.0);
            self.consume_held(lp);
            return true;
        }
        if is_axe && waxed {
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.extra.vector[0] = -1.0;
            }
            // level.playSound(null, this, AXE_SCRAPE, getSoundSource(), 1, 1).
            let scrape = LevelSound::new("minecraft:item.axe.scrape", at, 1.0, 1.0)
                .in_source(SoundSource::Neutral);
            self.play_bound_sound(scrape, id, None);
            self.server_level_event_at(lp, 3004, block, 0);
            self.damage_held_tool(lp);
            return true;
        }
        if is_axe && weathered {
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.extra.vector[0] = -1.0;
                m.extra.variant =
                    sunrise_sim::mobs::copper_golem::weather_previous(m.extra.variant);
            }
            let scrape = LevelSound::new("minecraft:item.axe.scrape", at, 1.0, 1.0)
                .in_source(SoundSource::Neutral);
            self.play_bound_sound(scrape, id, None);
            self.server_level_event_at(lp, 3005, block, 0);
            self.damage_held_tool(lp);
            return true;
        }
        false
    }
    /// `OfferFlowerGoal.stop` (`MobEvent::Gift`): the item on the target's
    /// empty antenna, as a guaranteed drop.
    pub fn receive_gift(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: u32,
        item: &'static str,
    ) {
        if let Some(m) = self.mob_object_mut(lp, target)
            && m.saddle_item().is_none()
        {
            m.set_saddle(Some(ItemStack::new(item, 1)));
            // OfferFlowerGoal.stop: Mob.setGuaranteedDrop(antenna).
            sunrise_sim::mobs::finalize::set_drop_chance(m, sunrise_items::equipment::SADDLE, 2.0);
        }
    }
    /// `ContainerOpenersCounter.recheckOpeners` every five ticks.
    pub(in crate::game) fn recheck_golem_openers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if self.level_data.game_time % RECHECK_TICKS != 0 {
            return;
        }
        let open: Vec<(i32, i32, i32)> = lp.common.lv.world.chest_openers.keys().copied().collect();
        for key in open {
            let p = [key.0, key.1, key.2];
            let other = self
                .common
                .chest_other_half(&lp.common, key)
                .map(|o| [o.0, o.1, o.2]);
            let range = lp
                .common
                .lv
                .world
                .chest_openers
                .get(&key)
                .map_or(0.0, |o| o.1)
                + 4.0;
            let area = sunrise_core::geometry::Aabb::new(
                sunrise_core::geometry::Vec3::new(
                    f64::from(p[0]) - range,
                    f64::from(p[1]) - range,
                    f64::from(p[2]) - range,
                ),
                sunrise_core::geometry::Vec3::new(
                    f64::from(p[0]) + 1.0 + range,
                    f64::from(p[1]) + 1.0 + range,
                    f64::from(p[2]) + 1.0 + range,
                ),
            );
            let lv = &lp.common.lv;
            let count = lv
                .bodies
                .mobs
                .iter()
                .filter(|&(key, m)| {
                    lv.store.base(key).is_some_and(|base| {
                        m.species() == Species::CopperGolem
                            && !base.is_removed()
                            && m.extra
                                .opened_chest
                                .is_some_and(|o| o == p || Some(o) == other)
                            && m.bounds(base).intersects(area)
                    })
                })
                .count() as i32;
            let before = lp
                .common
                .lv
                .world
                .chest_openers
                .get(&key)
                .map_or(0, |o| o.0);
            if count == before {
                continue;
            }
            if count == 0 {
                lp.common.lv.world.chest_openers.remove(&key);
                self.golem_chest_sound(lp, p, false);
                self.post_block_game_event(lp, "minecraft:container_close", p, None, None);
            } else if let Some(o) = lp.common.lv.world.chest_openers.get_mut(&key) {
                o.0 = count;
            }
            self.block_entity_event(lp, p, 1, count);
            self.lan_block_event(lp, p, 1, count);
        }
    }
    /// `ChestBlockEntity.playSound` for a chest the recheck closed.
    pub(in crate::game::server_side) fn golem_chest_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: [i32; 3],
        open: bool,
    ) {
        let name = self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(p[0], p[1], p[2]))
            .name
            .clone();
        let base = sunrise_level::containers::stock_factory(&name)
            .map_or("", |name| name.trim_start_matches("minecraft:"))
            .trim_start_matches("waxed_");
        let kind = if !base.ends_with("copper_chest") {
            "chest"
        } else if base.starts_with("weathered") {
            "copper_chest_weathered"
        } else if base.starts_with("oxidized") {
            "copper_chest_oxidized"
        } else {
            "copper_chest"
        };
        let side = if open { "open" } else { "close" };
        let at = [
            f64::from(p[0]) + 0.5,
            f64::from(p[1]) + 0.5,
            f64::from(p[2]) + 0.5,
        ];
        let pitch = lp.common.lv.world.random.get_mut().next_float() * 0.1 + 0.9;
        self.server_play_sound(&format!("minecraft:block.{kind}.{side}"), at, 0.5, pitch);
    }
    /// `CopperGolem.turnToStatue`, which its weathering asked for.
    pub fn golem_become_statue(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
        let Some(key) = self.mob_key_by_id(lp, id) else {
            return;
        };
        let Some(base) = lp
            .common
            .lv
            .store
            .base(key)
            .filter(|b| !b.is_removed())
            .copied()
        else {
            return;
        };
        let Some(mut m) = lp.common.lv.bodies.mobs.remove(key) else {
            return;
        };
        let became_statue = self.golem_turn_to_statue(lp, &mut m, &base);
        if lp
            .common
            .lv
            .store
            .base(key)
            .is_some_and(|b| !b.is_removed())
        {
            lp.common.lv.bodies.mobs.insert(key, m);
        }
        if became_statue {
            let at = base.position().components();
            self.remove_mob_now(lp, id, false);
            self.server_play_sound("minecraft:entity.copper_golem_become_statue", at, 1.0, 1.0);
            if self
                .mob_object(lp, id)
                .is_some_and(|mob| mob.extra.leash.is_some())
            {
                let drop = self
                    .common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS);
                self.break_leash(lp, id, drop, false);
            }
        }
    }
    pub(in crate::game::server_side) fn golem_turn_to_statue(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        m: &mut Mob,
        base: &EntityBase,
    ) -> bool {
        let at = base.position();
        let pos = [
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ];
        let pose = ["standing", "sitting", "running", "star"]
            [m.random.next_int_bound(4).unwrap_or(0) as usize];
        let facing = ["south", "west", "north", "east"]
            [((f64::from(base.yaw) / 90.0 + 0.5).floor() as i32 & 3) as usize];
        let state = BlockState {
            name: "minecraft:oxidized_copper_golem_statue".into(),
            properties: [
                ("facing".to_string(), facing.to_string()),
                ("copper_golem_pose".to_string(), pose.to_string()),
                ("waterlogged".to_string(), "false".to_string()),
            ]
            .into(),
        };
        let registry = self.common.pack.assets.registry;
        let Some(id) = registry.id(&state) else {
            return false;
        };
        if self.level_set(lp, pos, id).is_err() {
            return false;
        }
        let mut components = Compound::new();
        if let Some(name) = self.golem_name_tag(lp, base.id.get()) {
            components.insert("minecraft:custom_name".into(), name);
        }
        lp.common.lv.world.block_entities.insert(
            (pos[0], pos[1], pos[2]),
            BlockEntity::CopperGolemStatue(components),
        );
        self.golem_drop_equipment(lp, m, at);
        m.extra.opened_chest = None;
        true
    }
    pub(in crate::game::server_side) fn golem_name_tag(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<Tag> {
        let key = self.mob_key_by_id(lp, id)?;
        let plain = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)?.custom_name()?;
        let saved = lp
            .common
            .lv
            .store
            .raw(key)
            .and_then(|raw| raw.get("CustomName"))
            .filter(|name| *name == plain);
        Some(saved.cloned().unwrap_or_else(|| plain.clone()))
    }
    pub(in crate::game::server_side) fn name_golem(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        name: Tag,
    ) {
        if let Some(key) = self.mob_key_by_id(lp, id) {
            let component = sunrise_sim::store::synced::types::SlotComponent(name.clone());
            self.with_mob_synced(lp, key, |w| w.set_custom_name(Some(component)));
            self.edit_server(lp).mutate_raw(key, |slot| {
                if let Tag::Compound(raw) =
                    slot.get_or_insert_with(|| Tag::Compound(Default::default()))
                {
                    raw.insert("CustomName".into(), name);
                }
            });
        }
    }
    pub(in crate::game) fn golem_drop_equipment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        m: &mut Mob,
        at: Vec3,
    ) {
        for stack in sunrise_gameplay_common::game::golem_preserved_equipment(m) {
            self.spawn_at_location(lp, at, 0.0, stack);
        }
    }
    pub(in crate::game) fn use_golem_statue(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        held: Option<&ItemStack>,
    ) -> bool {
        let items = self.common.res.items();
        if !held.is_some_and(|s| items.item_in_tag("minecraft:axes", &s.item)) {
            return false;
        }
        let registry = self.common.pack.assets.registry;
        let Some(state) = registry.state(lp.common.lv.world.block(pos[0], pos[1], pos[2])) else {
            return false;
        };
        if state.name != "minecraft:copper_golem_statue" {
            return false;
        }
        let yaw = match state.properties.get("facing").map(String::as_str) {
            Some("west") => 90.0,
            Some("north") => 180.0,
            Some("east") => 270.0,
            _ => 0.0,
        };
        let waterlogged = state
            .properties
            .get("waterlogged")
            .is_some_and(|w| w == "true");
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]),
            f64::from(pos[2]) + 0.5,
        ];
        let name = match lp
            .common
            .lv
            .world
            .block_entities
            .get(&(pos[0], pos[1], pos[2]))
        {
            Some(BlockEntity::CopperGolemStatue(components)) => {
                components.get_str("minecraft:custom_name").cloned()
            }
            _ => None,
        };
        let Some(id) = self.spawn_mob_raw(lp, "minecraft:copper_golem", at, true) else {
            return false;
        };
        if let Some(name) = name {
            self.name_golem(lp, id, name);
        }
        if let Some(key) = self.mob_key_by_id(lp, id) {
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.body_yaw = yaw;
                m.head_yaw = yaw;
                let mut old = m.server_old();
                old.yaw = yaw;
                old.body_yaw = yaw;
                old.head_yaw = yaw;
                m.set_server_old(old);
            }
            if let Some(mut base) = lp.common.lv.store.base(key).copied() {
                base.yaw = yaw;
                self.commit_base(lp, key, &base);
            }
            self.lan_add_joined(lp, key);
        }
        self.damage_held(lp, 1);
        self.server_play_sound("minecraft:entity.copper_golem.spawn", at, 1.0, 1.0);
        let replacement = registry.default_state(if waterlogged {
            "minecraft:water"
        } else {
            "minecraft:air"
        });
        if let Some(replacement) = replacement {
            let _ = self.level_set(lp, pos, replacement);
        }
        lp.common
            .lv
            .world
            .block_entities
            .remove(&(pos[0], pos[1], pos[2]));
        true
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
