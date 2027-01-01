//! Foxes and dolphins: what they take from the ground and where they go for it, on `MobLevel`.
use crate::mob_level::MobLevel;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_sim::{
    mobs::{
        Species, dolphin,
        equip::Slot,
        finalize::{self, set_drop_chance, set_item_stack},
        fox, mob_read,
    },
    store::key::EntityKey,
};

/// The keys of the level's mobs of one species, as they are before this tick's pickups.
fn mobs_of(level: &mut impl MobLevel, species: Species) -> Vec<EntityKey> {
    level.parts().mobs.species_keys(species)
}

/// A ticked, living, kept mob's wire id, its pickup reach (`Mob.aiStep`: its box grown by (1, 0, 1)) and `canPickUpLoot`.
fn looter(level: &mut impl MobLevel, key: EntityKey) -> Option<(u32, Aabb, bool)> {
    if !level.was_ticked(key) {
        return None;
    }
    let p = level.parts();
    let r = mob_read(p.mobs, p.store, key)?;
    if !r.synced.alive() || r.base.is_removed() {
        return None;
    }
    Some((
        r.base.id.get(),
        r.mob.bounds(r.base).inflate(Vec3::new(1.0, 0.0, 1.0)),
        r.mob.can_pick_up_loot(),
    ))
}

/// `Fox.ALLOWED_ITEMS` and the looting block of `Mob.aiStep` for foxes, once a tick.
pub fn tick_foxes(level: &mut impl MobLevel) {
    let griefing = level.mob_griefing();
    for key in mobs_of(level, Species::Fox) {
        let Some((id, reach, can_loot)) = looter(level, key) else {
            continue;
        };
        if can_loot && level.entity_grief(id, griefing) {
            let near = level.parts().dropped_in(reach);
            for item_key in near {
                let p = level.parts();
                let (Some(e), Some(m)) = (p.dropped.get(item_key), p.mobs.get(key)) else {
                    continue;
                };
                if e.pickup_delay > 0 || e.stack.count == 0 {
                    continue;
                }
                let item_food = fox_food(p.items, &e.stack.item);
                let held_food = m
                    .extra
                    .main_hand_id()
                    .is_some_and(|held| fox_food(p.items, held));
                if !fox::can_hold_item(m, item_food, held_food) {
                    continue;
                }
                fox_pick_up(level, key, item_key);
            }
        }
        // `FoxSearchForItemsGoal`: the first allowed item within 8 blocks.
        let p = level.parts();
        let Some(area) = p
            .mobs
            .get(key)
            .zip(p.store.base(key))
            .map(|(m, base)| m.bounds(base).inflate(Vec3::new(8.0, 8.0, 8.0)))
        else {
            continue;
        };
        let at = p.dropped_in(area).into_iter().find_map(|near| {
            let e = p.dropped.get(near)?;
            let at = p.store.base(near)?.position();
            (e.pickup_delay == 0 && e.health > 0).then_some([at.x, at.y, at.z])
        });
        if let Some(m) = p.mobs.get_mut(key) {
            fox::set_item_at(m, at);
        }
    }
}

/// `Dolphin.pickUpItem` in `Mob.aiStep`'s looting block and the item `Dolphin.MoveToItemGoal` swims to.
pub fn tick_dolphins(level: &mut impl MobLevel) {
    let griefing = level.mob_griefing();
    for key in mobs_of(level, Species::Dolphin) {
        let Some((id, reach, can_loot)) = looter(level, key) else {
            continue;
        };
        // `Dolphin.pickUpItem` takes the whole stack when the mouth is empty (`Mob.canHoldItem` is true).
        if can_loot && level.entity_grief(id, griefing) {
            let near = level.parts().dropped_in(reach);
            for item_key in near {
                let p = level.parts();
                let (Some(e), Some(m)) = (p.dropped.get(item_key), p.mobs.get(key)) else {
                    continue;
                };
                if e.pickup_delay > 0 || e.stack.count == 0 || m.extra.main_hand_id().is_some() {
                    continue;
                }
                let before = e.clone();
                level.on_item_pickup(key, &before);
                if let Some(m) = level.parts().mobs.get_mut(key) {
                    set_item_stack(m, Slot::MainHand.index(), before.stack.clone());
                    set_drop_chance(m, Slot::MainHand.index(), 2.0);
                }
                level.take(id, item_key, &before);
                level.discard_item(item_key);
            }
        }
        let p = level.parts();
        let Some(area) = p
            .mobs
            .get(key)
            .zip(p.store.base(key))
            .map(|(m, base)| m.bounds(base).inflate(Vec3::new(8.0, 8.0, 8.0)))
        else {
            continue;
        };
        let at = p.dropped_in(area).into_iter().find_map(|near| {
            let e = p.dropped.get(near)?;
            let at = p.store.base(near)?.position();
            if e.pickup_delay != 0 || e.health <= 0 {
                return None;
            }
            let cell = p.world.block(
                at.x.floor() as i32,
                at.y.floor() as i32,
                at.z.floor() as i32,
            );
            (p.facts.get(cell).fluid == sunrise_items::blocks::Fluid::Water)
                .then_some([at.x, at.y, at.z])
        });
        if let Some(m) = p.mobs.get_mut(key) {
            dolphin::set_item_at(m, at);
        }
    }
}

/// `Fox.isConsumableFood`.
fn fox_food(items: &sunrise_items::items::Items, item: &str) -> bool {
    items
        .get(item)
        .is_some_and(|i| i.food.is_some() && i.consumable.is_some())
}

/// `Fox.pickUpItem`: the extras drop at its feet, what it held is spat out ahead of it, and it holds one.
fn fox_pick_up(level: &mut impl MobLevel, fox: EntityKey, item_key: EntityKey) {
    let (before, fox_id, at) = {
        let p = level.parts();
        let (Some(item), Some(base)) = (p.dropped.get(item_key), p.store.base(fox)) else {
            return;
        };
        let pos = base.position();
        (item.clone(), base.id.get(), [pos.x, pos.y, pos.z])
    };
    let mut stack = before.stack.clone();
    let count = stack.count;
    // `dropItemStack(itemStack.split(count - 1))`: a default ItemEntity at its feet.
    if count > 1 {
        let mut rest = stack.clone();
        rest.count = count - 1;
        stack.count = 1;
        level.spawn_item_own(rest, at, 10);
    }
    // `spitOutItem(getItemBySlot(MAINHAND))`.
    let (held, look) = level
        .parts()
        .mobs
        .get(fox)
        .map(|m| {
            (
                finalize::item_stack(m, Slot::MainHand.index()),
                m.view_vector(m.server_old()),
            )
        })
        .unwrap_or_default();
    if let Some(held) = held {
        let from = [at[0] + look[0], at[1] + 1.0, at[2] + look[2]];
        level.spawn_item_own(held, from, 40);
        let id = level.mob_uuid(fox_id);
        if let Some(thrown) = level.just_spawned_item() {
            thrown.thrower = Some(id);
        }
        level.play_sound("minecraft:entity.fox.spit", at, 1.0, 1.0);
    }
    // `onItemPickup`, then `setItemSlot(MAINHAND, split(1))`, `setGuaranteedDrop`.
    level.on_item_pickup(fox, &before);
    if let Some(m) = level.parts().mobs.get_mut(fox) {
        set_item_stack(m, Slot::MainHand.index(), stack);
        set_drop_chance(m, Slot::MainHand.index(), 2.0);
        fox::took_item(m);
    }
    // `take(entity, count)` and `entity.discard()`.
    level.take(fox_id, item_key, &before);
    level.discard_item(item_key);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mob_level::{MobParts, test_store::TestStore};
    use std::sync::Arc;
    use sunrise_items::{
        blocks::BlockFacts,
        items::{ItemStack, Items},
    };
    use sunrise_level::world::World;
    use sunrise_sim::{
        entities::ItemEntity,
        mobs::{Anim, Brain, Mob, MobType},
        store::column::SlotColumn,
    };
    use sunrise_world::registry::BlockStateId;

    fn kind(id: &str, species: Species) -> Arc<MobType> {
        Arc::new(MobType {
            type_key: mod_api::__private::entity_types::vanilla_key(id)
                .unwrap_or(mod_api::__private::entity_types::MARKER),
            id: id.into(),
            species,
            width: 0.6,
            height: 0.7,
            eye_height: 0.4,
            category: "creature".into(),
            max_health: 10.0,
            speed: 0.3,
            flying_speed: 0.02,
            attack_damage: 2.0,
            attack_knockback: 0.0,
            follow_range: 16.0,
            step_height: 0.6,
            armor: 0.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            attributes: Default::default(),
            item_stack_limits: Default::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 80,
            flags: Default::default(),
            brain: Brain::Passive,
            anim: Anim::Rabbit,
            sounds: [""; 3],
            sound_overrides: Default::default(),
            food: Arc::default(),
            tempt: Arc::default(),
            passenger_attachments: Vec::new(),
        })
    }

    /// A level that records whose UUID the spat item asks for.
    struct RecordingLevel {
        store: TestStore,
        mobs: SlotColumn<Mob>,
        dropped: SlotColumn<ItemEntity>,
        items: Items,
        facts: BlockFacts,
        world: World,
        uuids_asked: Vec<u32>,
    }
    impl MobLevel for RecordingLevel {
        fn parts(&mut self) -> MobParts<'_> {
            MobParts {
                store: &self.store.store,
                mobs: &mut self.mobs,
                dropped: &mut self.dropped,
                next_entity: 10,
                items: &self.items,
                facts: &self.facts,
                world: &mut self.world,
                game_time: 0,
            }
        }
        fn was_ticked(&self, _key: EntityKey) -> bool {
            false
        }
        fn mob_griefing(&self) -> bool {
            true
        }
        fn entity_grief(&self, _entity: u32, rule: bool) -> bool {
            rule
        }
        fn spawn_item_own(
            &mut self,
            _stack: ItemStack,
            _at: [f64; 3],
            _pickup_delay: i32,
        ) -> [f64; 3] {
            [0.0; 3]
        }
        fn just_spawned_item(&mut self) -> Option<&mut ItemEntity> {
            None
        }
        fn mob_uuid(&mut self, id: u32) -> [i32; 4] {
            self.uuids_asked.push(id);
            [id as i32, 0, 0, 0]
        }
        fn play_sound(&mut self, _event: &str, _at: [f64; 3], _volume: f32, _pitch: f32) {}
        fn on_item_pickup(&mut self, _mob: EntityKey, _item: &ItemEntity) {}
        fn take(&mut self, _collector: u32, _item_key: EntityKey, _item: &ItemEntity) {}
        fn discard_item(&mut self, key: EntityKey) {
            self.store.remove(key);
            self.dropped.remove(key);
        }
    }

    /// The spat item asks the UUID of the fox that spat it, and the taken berries leave the ground.
    #[test]
    fn the_spit_asks_the_uuid_of_the_fox_that_spat() {
        let at = Vec3::new(0.5, 64.0, 0.5);
        let mut fox = Mob::new(kind("minecraft:fox", Species::Fox), 0.0);
        set_item_stack(
            &mut fox,
            Slot::MainHand.index(),
            ItemStack::new("minecraft:stick", 1),
        );
        let mut level = RecordingLevel {
            store: TestStore::new(),
            mobs: SlotColumn::default(),
            dropped: SlotColumn::default(),
            items: Items::empty(),
            facts: BlockFacts {
                states: vec![],
                air: BlockStateId(0),
                woods: Default::default(),
                sign_texts: Default::default(),
            },
            world: World::new(BlockStateId(0), 0),
            uuids_asked: Vec::new(),
        };
        let fox_key = level.store.spawn_mob(&mut level.mobs, 1, fox, at);
        let berries = level.store.spawn_item(
            &mut level.dropped,
            5,
            ItemStack::new("minecraft:sweet_berries", 1),
            at,
        );
        fox_pick_up(&mut level, fox_key, berries);
        assert_eq!(level.uuids_asked, vec![1]);
        assert!(level.dropped.is_empty(), "the berries were taken");
    }
}
