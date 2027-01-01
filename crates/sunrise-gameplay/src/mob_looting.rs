//! `Mob.aiStep`'s looting block: what a mob that can pick up loot takes and wears, on `MobLevel`.
use crate::mob_level::MobLevel;
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    mobs::{
        Species,
        equip::{self, Facts, ItemTags, Slot},
        finalize::{self, set_drop_chance, set_item_stack, stored_drop_chance},
    },
    store::key::EntityKey,
};

/// What looting asks of the level beyond `MobLevel`: the mod hooks and the tables only the game holds.
pub trait LootingLevel: MobLevel {
    /// `EntityMobGriefingEvent` has listeners: `Game::grief_hooked`, `fn(&self) -> bool`.
    fn grief_hooked(&self) -> bool;
    /// `Mob.isEquippableInSlot`'s own answer: `Game::stations().enchantments.entity_tags` with `equip::equippable_in_slot`.
    fn equippable_in_slot(&self, stack: &ItemStack, slot: &str, kind: &str) -> bool;
    /// `IItemExtension.canEquip`: `Game::can_equip(&self, &EquipStack, &str, u32, &str, bool) -> bool`.
    fn can_equip(&self, stack: &ItemStack, slot: &str, entity: u32, kind: &str, data: bool)
    -> bool;
    /// `Level.gameEvent(EQUIP)` of a mob: `Game::mob_equip_event(&mut self, u32, [f64; 3], bool)`.
    fn mob_equip_event(&mut self, id: u32, at: [f64; 3], equip: bool);
    /// The numbers `Mob.compareArmor` and `compareWeapons` read for mob `key`: `Game::stack_facts(&self, &Mob, &ItemStack, Slot) -> Facts`.
    fn stack_facts(&self, key: EntityKey, stack: &ItemStack, slot: Slot) -> Facts;
}

/// `Mob.aiStep`'s looting block, once per mob per tick.
pub fn tick_mob_looting(level: &mut impl LootingLevel) {
    let griefing = level.mob_griefing();
    if level.parts().dropped.is_empty() || (!griefing && !level.grief_hooked()) {
        return;
    }
    let mobs: Vec<EntityKey> = level.parts().mobs.iter().map(|(key, _)| key).collect();
    for key in mobs {
        if !level.was_ticked(key) {
            continue;
        }
        let (id, reach, species, baby, passenger) = {
            let p = level.parts();
            let Some(read) = sunrise_sim::mobs::mob_read(p.mobs, p.store, key) else {
                continue;
            };
            let (m, base) = (read.mob, read.base);
            if !m.can_pick_up_loot() || !read.synced.alive() || base.is_removed() {
                continue;
            }
            // `Mob.ITEM_PICKUP_REACH`.
            (
                base.id.get(),
                m.bounds(base).inflate(Vec3::new(1.0, 0.0, 1.0)),
                m.species(),
                m.is_baby(),
                m.extra.passenger,
            )
        };
        if !level.entity_grief(id, griefing) {
            continue;
        }
        // `Level.getEntitiesOfClass` is one list for the whole loop; an item a hook removed meanwhile is skipped.
        let near = level.parts().dropped_in(reach);
        for item_key in near {
            let (stack, tags) = {
                let p = level.parts();
                let Some(e) = p.dropped.get(item_key) else {
                    continue;
                };
                if p.store.base(item_key).is_none_or(|base| base.is_removed()) || e.pickup_delay > 0
                {
                    continue;
                }
                let stack = e.stack.clone();
                let item = &stack.item;
                let tags = ItemTags {
                    spear: p.items.item_in_tag("minecraft:spears", item),
                    egg: p.items.item_in_tag("minecraft:eggs", item),
                    disliked_weapon: p
                        .items
                        .item_in_tag("minecraft:wither_skeleton_disliked_weapons", item),
                };
                (stack, tags)
            };
            if !equip::wants_to_pick_up(species, baby, passenger, &stack.item, tags) {
                continue;
            }
            // `Mob.pickUpItem`: nothing leaves the ground what it cannot use.
            let Some((slot, taken)) = equip_decision(level, key, &stack) else {
                continue;
            };
            apply_equip(level, key, &stack, slot, taken);
            let Some(before) = level.parts().dropped.get(item_key).cloned() else {
                continue;
            };
            level.take(id, item_key, &before);
            level.on_item_pickup(key, &before);
            let p = level.parts();
            let Some(e) = p.dropped.get_mut(item_key) else {
                continue;
            };
            e.stack.count = e.stack.count.saturating_sub(taken);
            if e.stack.count == 0 {
                level.discard_item(item_key);
            } else {
                level.sync_item_stack(item_key);
            }
        }
    }
}

fn equip_decision(
    level: &mut impl LootingLevel,
    key: EntityKey,
    stack: &ItemStack,
) -> Option<(Slot, u32)> {
    let worn = equip::equippable(level.parts().items, stack).map(|e| e.slot);
    let mut slot = equip::slot_for(worn)?;
    let (id, kind) = {
        let p = level.parts();
        let (m, base) = (p.mobs.get(key)?, p.store.base(key)?);
        (base.id.get(), m.kind.clone())
    };
    let data = level.equippable_in_slot(stack, slot.name(), &kind.id);
    if !level.can_equip(stack, slot.name(), id, &kind.id, data) {
        return None;
    }
    let mut replace = can_replace(level, key, stack, slot);
    // An armour piece that beats nothing worn falls back to an empty main hand.
    if slot.is_armor() && !replace {
        slot = Slot::MainHand;
        replace = level
            .parts()
            .mobs
            .get(key)
            .is_some_and(|m| m.extra.main_hand_id().is_none());
    }
    if !replace {
        return None;
    }
    // `EquipmentSlot.limit`: an armour slot takes one item, a hand takes the whole stack.
    let taken = if slot.is_armor() {
        1
    } else {
        stack.count.max(1)
    };
    Some((slot, taken))
}

fn apply_equip(
    level: &mut impl LootingLevel,
    key: EntityKey,
    stack: &ItemStack,
    slot: Slot,
    taken: u32,
) {
    let p = level.parts();
    let (Some(m), Some(base)) = (p.mobs.get_mut(key), p.store.base(key)) else {
        return;
    };
    let old = finalize::item_stack(m, slot.index());
    let chance = stored_drop_chance(m, slot.index());
    // `DropChances.byEquipment` against the roll the equip makes.
    let drop_old = old.is_some() && (m.random.next_float() - 0.1).max(0.0) < chance;
    let mut equipped = stack.clone();
    equipped.count = taken;
    set_item_stack(m, slot.index(), equipped);
    // `setItemSlotAndDropWhenKilled`, then `persistenceRequired`.
    set_drop_chance(m, slot.index(), 2.0);
    m.persistent = true;
    let pos = base.position();
    let at = [pos.x, pos.y, pos.z];
    let id = base.id.get();
    if drop_old && let Some(old) = old {
        level.spawn_item_own(old, at, 10);
    }
    level.mob_equip_event(id, at, true);
}

/// `Mob.equipItemIfPossible`: how many items of `stack` the mob takes, `None` when it has no use for it.
pub fn equip_item_if_possible(
    level: &mut impl LootingLevel,
    key: EntityKey,
    stack: &ItemStack,
) -> Option<u32> {
    let (slot, taken) = equip_decision(level, key, stack)?;
    apply_equip(level, key, stack, slot, taken);
    Some(taken)
}

/// `Mob.canReplaceCurrentItem` for what mob `key` wears or holds in `slot`.
fn can_replace(
    level: &mut impl LootingLevel,
    key: EntityKey,
    stack: &ItemStack,
    slot: Slot,
) -> bool {
    let (worn_stack, species) = {
        let p = level.parts();
        let Some(m) = p.mobs.get(key) else {
            return false;
        };
        let Some(worn_stack) = finalize::item_stack(m, slot.index()) else {
            return true;
        };
        (worn_stack, m.species())
    };
    let current = worn_stack.item.clone();
    // `Drowned.canReplaceCurrentItem` never parts with a nautilus shell.
    if species == Species::Drowned && &*current == "minecraft:nautilus_shell" {
        return false;
    }
    let new = level.stack_facts(key, stack, slot);
    let worn = level.stack_facts(key, &worn_stack, slot);
    let items = level.parts().items;
    let preferred = equip::preferred_weapon_tag(species).map(|tag| {
        (
            items.item_in_tag(tag, &stack.item),
            items.item_in_tag(tag, &current),
        )
    });
    equip::can_replace_current_item(&new, Some(&worn), slot, preferred)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mob_level::{MobParts, test_store::TestStore};
    use std::sync::Arc;
    use sunrise_core::nbt::Tag;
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

    fn zombie_kind() -> Arc<MobType> {
        Arc::new(MobType {
            type_key: mod_api::__private::entity_types::ZOMBIE,
            id: "minecraft:zombie".into(),
            species: Species::Zombie,
            width: 0.6,
            height: 1.95,
            eye_height: 1.74,
            category: "monster".into(),
            max_health: 20.0,
            speed: 0.23,
            flying_speed: 0.02,
            attack_damage: 3.0,
            attack_knockback: 0.0,
            follow_range: 35.0,
            step_height: 0.6,
            armor: 2.0,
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
            anim: Anim::Humanoid { zombie_arms: false },
            sounds: [""; 3],
            sound_overrides: Default::default(),
            food: Arc::default(),
            tempt: Arc::default(),
            passenger_attachments: Vec::new(),
        })
    }

    fn sword_stack() -> ItemStack {
        ItemStack::new("minecraft:iron_sword", 1)
    }

    fn helmet_stack() -> ItemStack {
        let mut stack = ItemStack::new("minecraft:iron_helmet", 1);
        stack.data_mut().set_other(
            "minecraft:equippable",
            Some(Tag::compound(vec![("slot", Tag::String("head".into()))])),
        );
        stack
    }

    fn chestplate_stack() -> ItemStack {
        let mut stack = ItemStack::new("minecraft:iron_chestplate", 1);
        stack.data_mut().set_other(
            "minecraft:equippable",
            Some(Tag::compound(vec![("slot", Tag::String("chest".into()))])),
        );
        stack
    }

    fn near() -> Vec3 {
        Vec3::new(4.0, 66.0, 4.0)
    }

    fn far() -> Vec3 {
        Vec3::new(80.5, 64.0, 80.5)
    }

    struct HookLevel {
        store: TestStore,
        mobs: SlotColumn<Mob>,
        dropped: SlotColumn<ItemEntity>,
        items: Items,
        facts: BlockFacts,
        world: World,
        zombie: EntityKey,
        move_on_equip: Option<(EntityKey, Vec3)>,
        remove_all_on_equip: bool,
        remove_all_on_discard: bool,
        equip_fired: usize,
        next_id: u32,
    }

    impl HookLevel {
        fn new() -> Self {
            let mut zombie = Mob::new(zombie_kind(), 0.0);
            zombie.extra.pick_up_loot = true;
            let mut store = TestStore::new();
            let mut mobs = SlotColumn::default();
            let zombie = store.spawn_mob(&mut mobs, 1, zombie, near());
            Self {
                store,
                mobs,
                dropped: SlotColumn::default(),
                items: Items::empty(),
                facts: BlockFacts {
                    states: vec![],
                    air: BlockStateId(0),
                    woods: Default::default(),
                    sign_texts: Default::default(),
                },
                world: World::new(BlockStateId(0), 0),
                zombie,
                move_on_equip: None,
                remove_all_on_equip: false,
                remove_all_on_discard: false,
                equip_fired: 0,
                next_id: 10,
            }
        }

        fn drop_at(&mut self, stack: ItemStack, at: Vec3) -> EntityKey {
            self.next_id += 1;
            self.store
                .spawn_item(&mut self.dropped, self.next_id, stack, at)
        }

        fn remove_every_drop(&mut self) {
            let keys: Vec<EntityKey> = self.dropped.iter().map(|(key, _)| key).collect();
            for key in keys {
                self.store.remove(key);
                self.dropped.remove(key);
            }
        }

        fn worn(&self, slot: Slot) -> Option<String> {
            let zombie = self.mobs.get(self.zombie).expect("the zombie");
            finalize::item(zombie, slot.index()).map(|item| item.to_string())
        }
    }

    impl MobLevel for HookLevel {
        fn parts(&mut self) -> MobParts<'_> {
            MobParts {
                store: &self.store.store,
                mobs: &mut self.mobs,
                dropped: &mut self.dropped,
                next_entity: 100,
                items: &self.items,
                facts: &self.facts,
                world: &mut self.world,
                game_time: 0,
            }
        }
        fn was_ticked(&self, key: EntityKey) -> bool {
            key == self.zombie
        }
        fn mob_griefing(&self) -> bool {
            true
        }
        fn entity_grief(&self, _entity: u32, rule: bool) -> bool {
            rule
        }
        fn spawn_item_own(&mut self, _stack: ItemStack, _at: [f64; 3], _delay: i32) -> [f64; 3] {
            [0.0; 3]
        }
        fn just_spawned_item(&mut self) -> Option<&mut ItemEntity> {
            None
        }
        fn mob_uuid(&mut self, id: u32) -> [i32; 4] {
            [id as i32, 0, 0, 0]
        }
        fn play_sound(&mut self, _event: &str, _at: [f64; 3], _volume: f32, _pitch: f32) {}
        fn on_item_pickup(&mut self, _mob: EntityKey, _item: &ItemEntity) {}
        fn take(&mut self, _collector: u32, _item_key: EntityKey, _item: &ItemEntity) {}
        fn discard_item(&mut self, key: EntityKey) {
            self.store.remove(key);
            self.dropped.remove(key);
            if std::mem::take(&mut self.remove_all_on_discard) {
                self.remove_every_drop();
            }
        }
    }

    impl LootingLevel for HookLevel {
        fn grief_hooked(&self) -> bool {
            false
        }
        fn equippable_in_slot(&self, stack: &ItemStack, slot: &str, kind: &str) -> bool {
            equip::equippable_in_slot(&self.items, stack, slot, kind)
        }
        fn can_equip(
            &self,
            _stack: &ItemStack,
            _slot: &str,
            _entity: u32,
            _kind: &str,
            data: bool,
        ) -> bool {
            data
        }
        fn mob_equip_event(&mut self, _id: u32, _at: [f64; 3], equip: bool) {
            if !equip {
                return;
            }
            self.equip_fired += 1;
            if std::mem::take(&mut self.remove_all_on_equip) {
                self.remove_every_drop();
            }
            if let Some((key, to)) = self.move_on_equip.take() {
                self.store.move_to(key, to);
            }
        }
        fn stack_facts(&self, _key: EntityKey, _stack: &ItemStack, _slot: Slot) -> Facts {
            Facts {
                armor: 0.0,
                armor_toughness: 0.0,
                attack_damage: 0.0,
                enchantments: 0,
                damage: 0,
                custom_name: false,
                prevents_armor_change: false,
            }
        }
    }

    #[test]
    fn equip_hook_moving_a_far_drop_near_leaves_it_for_the_next_pass() {
        let mut level = HookLevel::new();
        level.drop_at(helmet_stack(), near());
        level.drop_at(ItemStack::new("minecraft:stone", 1), far());
        let sword = level.drop_at(sword_stack(), far());
        level.move_on_equip = Some((sword, near()));
        tick_mob_looting(&mut level);
        assert_eq!(level.equip_fired, 1);
        assert_eq!(
            level.worn(Slot::Head).as_deref(),
            Some("minecraft:iron_helmet")
        );
        assert_eq!(level.worn(Slot::MainHand), None);
        assert_eq!(level.dropped.len(), 2);
        tick_mob_looting(&mut level);
        assert_eq!(level.equip_fired, 2);
        assert_eq!(
            level.worn(Slot::MainHand).as_deref(),
            Some("minecraft:iron_sword")
        );
        assert_eq!(level.dropped.len(), 1);
    }

    #[test]
    fn every_drop_in_reach_is_taken_in_one_pass() {
        let mut level = HookLevel::new();
        level.drop_at(chestplate_stack(), near());
        level.drop_at(helmet_stack(), near());
        level.drop_at(sword_stack(), near());
        tick_mob_looting(&mut level);
        assert_eq!(level.equip_fired, 3);
        assert_eq!(
            level.worn(Slot::Head).as_deref(),
            Some("minecraft:iron_helmet")
        );
        assert_eq!(
            level.worn(Slot::Chest).as_deref(),
            Some("minecraft:iron_chestplate")
        );
        assert_eq!(
            level.worn(Slot::MainHand).as_deref(),
            Some("minecraft:iron_sword")
        );
        assert!(level.dropped.is_empty());
    }

    #[test]
    fn equip_hook_removing_every_drop_ends_the_pass_with_one_item_worn() {
        let mut level = HookLevel::new();
        level.drop_at(chestplate_stack(), near());
        level.drop_at(helmet_stack(), near());
        level.drop_at(sword_stack(), near());
        level.remove_all_on_equip = true;
        tick_mob_looting(&mut level);
        assert_eq!(level.equip_fired, 1);
        let worn = [Slot::Head, Slot::Chest, Slot::MainHand]
            .into_iter()
            .filter(|slot| level.worn(*slot).is_some())
            .count();
        assert_eq!(worn, 1);
        assert!(level.dropped.is_empty());
    }

    #[test]
    fn discard_hook_removing_every_drop_skips_the_rest_of_the_list() {
        let mut level = HookLevel::new();
        level.drop_at(chestplate_stack(), near());
        level.drop_at(helmet_stack(), near());
        level.drop_at(sword_stack(), near());
        level.remove_all_on_discard = true;
        tick_mob_looting(&mut level);
        assert_eq!(level.equip_fired, 1);
        assert!(level.dropped.is_empty());
    }

    #[test]
    fn a_drop_with_a_pickup_delay_stays_while_the_others_are_taken() {
        let mut level = HookLevel::new();
        level.drop_at(helmet_stack(), near());
        let delayed = level.drop_at(sword_stack(), near());
        level
            .dropped
            .get_mut(delayed)
            .expect("the delayed drop")
            .pickup_delay = 10;
        level.drop_at(chestplate_stack(), near());
        tick_mob_looting(&mut level);
        assert_eq!(level.equip_fired, 2);
        assert_eq!(
            level.worn(Slot::Head).as_deref(),
            Some("minecraft:iron_helmet")
        );
        assert_eq!(
            level.worn(Slot::Chest).as_deref(),
            Some("minecraft:iron_chestplate")
        );
        assert_eq!(level.worn(Slot::MainHand), None);
        assert_eq!(level.dropped.len(), 1);
    }
}
