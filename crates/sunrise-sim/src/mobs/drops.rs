//! `LivingEntity.die`'s drops around the game's loot rolls: `death_prelude` before them, `finish_death` after.
use super::{Mob, MobSyncedWork, Species, equine, gear, raider};
use crate::items::ItemStack;
use std::sync::Arc;
use sunrise_core::{
    equipment_slot::EquipmentSlot,
    random::{LegacyRandom, RandomSource},
};
use sunrise_world::registry::BlockStateId;

/// `DropChances.DEFAULT_EQUIPMENT_DROP_CHANCE`.
pub const DEFAULT_DROP_CHANCE: f32 = 0.085;
/// `EquipmentSlot.VALUES`.
pub const SLOTS: [&str; 8] = [
    "mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle",
];

/// One thing a death leaves in the world, in spawn order.
#[derive(Clone, Debug, PartialEq)]
pub enum Drop {
    /// A whole stack (damage, name, components), dropped as it is.
    Item(ItemStack),
    /// `Enderman.dropCustomDeathLoot`: the carried block's own drops, rolled with `enderman::carried_block_tool` (`enderman::carried_block_roll`).
    CarriedBlock(BlockStateId),
    /// The experience the mob is worth (`getExperienceReward`), before `ExperienceOrb.award` splits it into orbs.
    Experience(i32),
    /// A custom death drop with an explicit initial item-entity age. Bypasses stack-only table modifiers; joins the captured living drops.
    Aged(ItemStack, i32),
}

/// `instanceof Monster` (Monster.shouldDropLoot/shouldDropExperience).
pub fn is_monster(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Blaze
            | S::Bogged
            | S::Breeze
            | S::CaveSpider
            | S::Creaking
            | S::Creeper
            | S::Drowned
            | S::ElderGuardian
            | S::Enderman
            | S::Endermite
            | S::Evoker
            | S::Giant
            | S::Guardian
            | S::Husk
            | S::Illusioner
            | S::Parched
            | S::Piglin
            | S::PiglinBrute
            | S::Pillager
            | S::Ravager
            | S::Silverfish
            | S::Skeleton
            | S::Spider
            | S::Stray
            | S::Vex
            | S::Vindicator
            | S::Warden
            | S::Witch
            | S::Wither
            | S::WitherSkeleton
            | S::Zoglin
            | S::Zombie
            | S::ZombieVillager
            | S::ZombifiedPiglin
    )
}
/// `Mob.xpReward` as the constructors set it.
fn xp_reward(m: &Mob) -> i32 {
    use Species as S;
    match m.species() {
        S::Blaze | S::Breeze | S::Guardian | S::ElderGuardian | S::Evoker => 10,
        S::Vex | S::Endermite => 3,
        S::PiglinBrute | S::Ravager => 20,
        S::Wither => 50,
        S::Creaking => 0,
        // Hoglin.setBaby.
        S::Hoglin if m.is_baby() => 3,
        S::Ghast | S::Hoglin | S::Phantom | S::Shulker => 5,
        // Slime.setSize / MagmaCube.setSize (unsized cubes keep 0).
        S::Slime | S::MagmaCube => m.extra.size.max(0),
        s if is_monster(s) => 5,
        _ => 0,
    }
}
/// The mobs that extend `Animal`.
pub fn is_animal(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Armadillo
            | S::Axolotl
            | S::Bee
            | S::Camel
            | S::CamelHusk
            | S::Cat
            | S::Chicken
            | S::Cow
            | S::Donkey
            | S::Fox
            | S::Frog
            | S::HappyGhast
            | S::Goat
            | S::Hoglin
            | S::Horse
            | S::Llama
            | S::Mooshroom
            | S::Mule
            | S::Nautilus
            | S::Ocelot
            | S::Panda
            | S::Parrot
            | S::Pig
            | S::PolarBear
            | S::Rabbit
            | S::Sheep
            | S::SkeletonHorse
            | S::Sniffer
            | S::Strider
            | S::TraderLlama
            | S::Turtle
            | S::Wolf
            | S::ZombieHorse
            | S::ZombieNautilus
    )
}
/// AgeableWaterCreature and WaterAnimal.
fn is_water_creature(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Dolphin
            | S::GlowSquid
            | S::Squid
            | S::Cod
            | S::Salmon
            | S::Pufferfish
            | S::TropicalFish
            | S::Tadpole
    )
}
fn zombie_family(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Zombie | S::Husk | S::Drowned | S::ZombieVillager | S::ZombifiedPiglin
    )
}
fn is_raider(s: Species) -> bool {
    use Species as S;
    matches!(
        s,
        S::Pillager | S::Vindicator | S::Evoker | S::Illusioner | S::Witch | S::Ravager
    )
}
/// The species whose body item Sunrise draws and handles as armour (and whose
/// sun-protection slot is the body): the equines (a horse's armour, a llama's
/// carpet, a camel's harness) and the wolf, happy ghast, nautilus and sulfur cube.
pub fn body_slot_species(s: Species) -> bool {
    super::species::body_slot(s) || equine::is_equine(s)
}

/// `getItemBySlot` for an `EquipmentSlot` (by name): the whole stack the mob keeps there.
pub fn slot_item(m: &Mob, slot: &str) -> Option<ItemStack> {
    let index = SLOTS.iter().position(|s| *s == slot)?;
    let mut stack = super::finalize::equipment_stack(m, EquipmentSlot::ALL[index])
        .filter(|stack| stack.count > 0 && &*stack.item != "minecraft:air")?;
    // A panda keeps the whole stack it picked up in its mouth.
    if index == 0 && m.species() == Species::Panda {
        stack.count = super::panda::held_count(m);
    }
    Some(stack)
}
/// `setItemSlot(slot, EMPTY)`.
pub fn clear_slot(m: &mut Mob, slot: &str) {
    let index = match slot {
        "mainhand" => {
            m.extra.set_main_hand(None);
            gear::MAIN
        }
        "offhand" => {
            m.extra
                .set_slot_stack(sunrise_items::equipment::OFFHAND, None);
            gear::OFF
        }
        "head" => {
            m.extra.set_slot_stack(sunrise_items::equipment::HEAD, None);
            gear::HEAD
        }
        "chest" => {
            m.extra
                .set_slot_stack(sunrise_items::equipment::CHEST, None);
            gear::CHEST
        }
        "legs" => {
            m.extra.set_slot_stack(sunrise_items::equipment::LEGS, None);
            gear::LEGS
        }
        "feet" => {
            m.extra.set_slot_stack(sunrise_items::equipment::FEET, None);
            gear::FEET
        }
        "body" => {
            m.extra.set_body_stack(None);
            return;
        }
        "saddle" => {
            m.set_saddle(None);
            return;
        }
        _ => return,
    };
    if m.extra.gear.is_some() {
        gear::set(m, index, Vec::new());
    }
}
/// `Mob.dropChances.byEquipment(slot)`: the recorded chance, or the one the
/// game's spawn and equip paths give (saddles and body armour are put on by
/// `Equippable` and always drop; a captain's banner always drops; a vex
/// never drops its sword).
pub fn drop_chance(m: &Mob, slot: &str) -> f32 {
    let index = SLOTS.iter().position(|s| *s == slot).unwrap_or(0);
    if let Some(chances) = &m.extra.drop_chances {
        return chances[index];
    }
    match slot {
        // A saddle or a body-slot species' worn armour (put on by `Equippable`)
        // always drops; a body item elsewhere came from a command or a save.
        "saddle" => 2.0,
        "body" if body_slot_species(m.species()) => 2.0,
        "head" if is_raider(m.species()) && m.extra.head_id() == Some(raider::BANNER) => 2.0,
        "mainhand" if m.species() == Species::Vex => 0.0,
        _ => DEFAULT_DROP_CHANCE,
    }
}
/// `DropChances.isPreserved`: whether the slot's drop chance is > 1.0.
pub fn is_preserved(m: &Mob, slot: &str) -> bool {
    drop_chance(m, slot) > 1.0
}
/// `Mob.dropPreservedEquipment`: drops any equipped items whose drop chance is > 1.0.
pub fn drop_preserved_equipment(m: &mut Mob) -> Vec<ItemStack> {
    let mut dropped = Vec::new();
    for slot in SLOTS {
        if is_preserved(m, slot)
            && let Some(stack) = slot_item(m, slot)
        {
            clear_slot(m, slot);
            dropped.push(stack);
        }
    }
    dropped
}
/// What a mob clears on itself in `LivingEntity.die`, before any loot is
/// rolled: `Wolf.die` drops the wet flag and the shake animation, so a wolf
/// killed mid-shake does not shake on the ground.
pub fn death_state(m: &mut Mob) {
    if m.species() == Species::Wolf {
        super::tame::die(m);
    }
}
/// What `death_prelude` takes off the mob before the loot rolls.
pub struct DeathPrelude {
    /// The drops that come before the entity loot table's, in spawn order.
    pub drops: Vec<Drop>,
    allay_load: Option<(Arc<str>, i32)>,
}
/// `LivingEntity.die` before `dropFromLootTable`: what the mob clears on itself, a fox's mouth item, and the load an allay carries.
pub fn death_prelude(m: &mut Mob) -> DeathPrelude {
    death_state(m);
    let mut drops = Vec::new();
    let s = m.species();
    // Fox.dropAllDeathLoot: whatever it holds in its mouth comes out first.
    if s == Species::Fox
        && let Some(stack) = slot_item(m, "mainhand")
    {
        drops.push(Drop::Item(stack));
        clear_slot(m, "mainhand");
    }
    // Allay: what it carries (`ints[1]` of the held item) is its inventory.
    let allay_load = (s == Species::Allay)
        .then(|| {
            super::finalize::item(m, super::finalize::MAINHAND).map(|item| (item, m.extra.ints[1]))
        })
        .flatten();
    DeathPrelude { drops, allay_load }
}
/// The game's answers `finish_death` asks about the equipment a mob drops.
pub trait DeathEquipment {
    /// `EnchantmentHelper.has(stack, PREVENT_EQUIPMENT_DROP)`.
    fn prevents_drop(&self, stack: &ItemStack) -> bool;
    /// `ItemStack.getMaxDamage`; 0 for a stack that takes no damage.
    fn max_damage(&self, stack: &ItemStack) -> i32;
    /// `EnchantmentHelper.processEquipmentDropChance` for a living attacker.
    fn enchanted_chance(&mut self, chance: f32, victim_random: &mut LegacyRandom) -> f32;
    /// `GetEquipmentDropChanceEvent`: the chance a slot rolls with, asked just before its roll.
    fn choose(&mut self, choice: EquipmentChoice<'_>) -> f32;
}
/// What a mod may change about the chance of one equipment slot (`GetEquipmentDropChanceEvent`), asked before its roll.
pub struct EquipmentChoice<'a> {
    pub slot: usize,
    /// The stack that would drop (the mob's whole stack, damage as it is).
    pub stack: &'a Drop,
    /// `DropChances.byEquipment`, before the enchantments.
    pub original: f32,
    /// Whether the slot is preserved: it drops without a player kill.
    pub preserved: bool,
    /// The chance after the enchantments of the killer and the victim.
    pub chance: f32,
}
/// `LivingEntity.die` after the loot rolls: `out` holds the prelude's and the tables' drops. `Mob.dropCustomDeathLoot` (each slot's chance, roll and clear, in order) runs when a table rolled, then the species' extra item drops. Experience is independent of loot (`experience_reward`).
pub fn finish_death(
    m: &mut Mob,
    synced: &mut MobSyncedWork,
    prelude: DeathPrelude,
    mut out: Vec<Drop>,
    table_rolled: bool,
    killed_by_player: bool,
    living_attacker: bool,
    equipment: &mut dyn DeathEquipment,
) -> Vec<Drop> {
    let s = m.species();
    if table_rolled {
        for (index, slot) in SLOTS.iter().enumerate() {
            let original = drop_chance(m, slot);
            if original == 0.0 {
                continue;
            }
            let preserved = original > 1.0;
            let mut chance = if living_attacker {
                equipment.enchanted_chance(original, &mut m.random)
            } else {
                original
            };
            let Some(mut stack) = slot_item(m, slot) else {
                continue;
            };
            let considered = Drop::Item(stack.clone());
            chance = equipment.choose(EquipmentChoice {
                slot: index,
                stack: &considered,
                original,
                preserved,
                chance,
            });
            if equipment.prevents_drop(&stack) || !(killed_by_player || preserved) {
                continue;
            }
            if m.random.next_float() >= chance {
                continue;
            }
            let max = equipment.max_damage(&stack);
            if !preserved && max > 0 {
                let inner = m.random.next_int_bound((max - 3).max(1)).unwrap_or(0);
                let damage = max - m.random.next_int_bound(1 + inner).unwrap_or(0);
                stack.damage = damage.max(0) as u32;
            }
            out.push(Drop::Item(stack));
            clear_slot(m, slot);
        }
        // Enderman.dropCustomDeathLoot: after Monster's, the carried block.
        if s == Species::Enderman
            && let Some(state) = synced
                .read()
                .species()
                .and_then(|slots| slots.carried())
                .flatten()
        {
            out.push(Drop::CarriedBlock(BlockStateId(state.0 as u32)));
        }
        // WitherBoss.dropCustomDeathLoot: the star is spawned, then `setExtendedLifetime` gives it `age = -6000`, so it outlives the 6000-tick age discard by another 6000 ticks.
        if s == Species::Wither {
            out.push(Drop::Aged(
                ItemStack::new("minecraft:nether_star", 1),
                -6000,
            ));
        }
    }
    // Allay.dropEquipment: its inventory, its carried load, then the main-hand item unless it prevents equipment drops.
    if s == Species::Allay {
        if let Some(stack) = m.extra.allay.as_mut().and_then(|st| st.inventory.take()) {
            out.push(Drop::Item(stack));
        }
        if let Some((item, carried)) = prelude.allay_load
            && carried > 0
        {
            out.push(Drop::Item(ItemStack::new(&item, carried as u32)));
        }
        if let Some(stack) = slot_item(m, "mainhand")
            && !equipment.prevents_drop(&stack)
        {
            out.push(Drop::Item(stack));
            clear_slot(m, "mainhand");
        }
    }
    // Piglin.dropCustomDeathLoot: everything in its inventory.
    if s == Species::Piglin {
        out.extend(m.extra.inventory.drain(..).map(Drop::Item));
    }
    // dropEquipment: AbstractHorse's inventory, then a chested horse's chest.
    if equine::is_equine(s) {
        out.extend(
            m.extra
                .items
                .iter()
                .flatten()
                .filter(|stack| stack.count > 0)
                .cloned()
                .map(Drop::Item),
        );
        if synced.read().species().and_then(|slots| slots.chested()) == Some(true) {
            out.push(Drop::Item(ItemStack::new("minecraft:chest", 1)));
            if let Some(slots) = synced.species_mut() {
                slots.set_chested(false);
            }
        }
    }
    out
}

/// `LivingEntity.dropExperience`: eligibility and reward do not require a loot table. Called after equipment drops, which may change the mob's experience reward.
pub fn experience_reward(m: &mut Mob, player_killed: bool, mob_drops: bool) -> Option<i32> {
    (player_killed && drops_experience(m) && mob_drops).then(|| base_experience(m))
}

/// The loot table `die` rolls for `m` (`LivingEntity.getLootTable`), when it rolls one: none with `doMobLoot` off, nor for a baby that isn't a monster.
pub fn death_loot_table(m: &Mob, mob_drops: bool) -> Option<String> {
    (mob_drops && (is_monster(m.species()) || !m.is_baby())).then(|| mob_loot_table(m))
}

/// `Mob.getLootTable`, independent of whether its death would cause a drop.
pub fn mob_loot_table(m: &Mob) -> String {
    m.extra
        .death_loot_table
        .clone()
        .unwrap_or_else(|| entity_type_loot_table(&m.kind.id))
}

/// The default key of an entity type that has a loot table (`EntityType.getDefaultLootTable`).
pub fn entity_type_loot_table(kind: &str) -> String {
    let (namespace, path) = kind.split_once(':').unwrap_or(("minecraft", kind));
    format!("{namespace}:entities/{path}")
}
/// `LivingEntity.shouldDropExperience`: babies drop none, except monsters and hoglins; tadpoles never do.
pub fn drops_experience(m: &Mob) -> bool {
    match m.species() {
        Species::Tadpole => false,
        Species::Hoglin => true,
        s if is_monster(s) => true,
        _ => !m.is_baby(),
    }
}
/// `getBaseExperienceReward` (no vanilla enchantment changes mob experience).
pub fn base_experience(m: &mut Mob) -> i32 {
    use Species as S;
    let s = m.species();
    match s {
        // Chicken.getBaseExperienceReward.
        S::Chicken if m.extra.jockey => 10,
        S::SulfurCube if m.is_baby() => 0,
        S::SulfurCube => 1 + m.random.next_int_bound(2).unwrap_or(0),
        // Hoglin / Piglin: the reward without the equipment bonus.
        S::Hoglin | S::Piglin => xp_reward(m),
        s if is_animal(s) || is_water_creature(s) => 1 + m.random.next_int_bound(3).unwrap_or(0),
        _ => {
            let mut reward = xp_reward(m);
            // Zombie.getBaseExperienceReward: babies are worth 2.5 times as much.
            if zombie_family(s) && m.is_baby() {
                reward = (reward as f32 * 2.5) as i32;
            }
            if reward > 0 {
                let mut result = reward;
                for slot in SLOTS {
                    // EquipmentSlot.canIncreaseExperience: all but the saddle.
                    if slot != "saddle"
                        && slot_item(m, slot).is_some()
                        && drop_chance(m, slot) <= 1.0
                    {
                        result += 1 + m.random.next_int_bound(3).unwrap_or(0);
                    }
                }
                result
            } else {
                reward
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;

    fn mob(id: &str, species: Species) -> Mob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = id.into();
        k.species = species;
        Mob::new(kind, 0.0)
    }

    /// The game's answers for a death with no enchantments and no listener.
    struct Plain(Option<f32>, Vec<(usize, Drop, f32, bool, f32)>);
    impl DeathEquipment for Plain {
        fn prevents_drop(&self, _: &ItemStack) -> bool {
            false
        }
        fn max_damage(&self, _: &ItemStack) -> i32 {
            0
        }
        fn enchanted_chance(&mut self, chance: f32, _: &mut LegacyRandom) -> f32 {
            chance
        }
        fn choose(&mut self, c: EquipmentChoice<'_>) -> f32 {
            self.1
                .push((c.slot, c.stack.clone(), c.original, c.preserved, c.chance));
            self.0.unwrap_or(c.chance)
        }
    }

    fn dies(m: &mut Mob, player_killed: bool, equipment: &mut Plain) -> Vec<Drop> {
        let mut synced = MobSyncedWork::for_mob(m, None);
        let mut prelude = death_prelude(m);
        let out = std::mem::take(&mut prelude.drops);
        finish_death(
            m,
            &mut synced,
            prelude,
            out,
            true,
            player_killed,
            false,
            equipment,
        )
    }

    fn dropped(out: &[Drop], item: &str) -> bool {
        out.iter()
            .any(|d| matches!(d, Drop::Item(s) if &*s.item == item))
    }

    /// A wolf's armor is the body slot, with the durability it lost; a helmet beside it reads from the head slot.
    #[test]
    fn a_wolfs_slots_read_apart() {
        let mut wolf = mob("minecraft:wolf", Species::Wolf);
        wolf.extra.set_body(Some("minecraft:wolf_armor".into()));
        wolf.extra.set_body_damage(9);
        wolf.extra.set_slot_stack(
            sunrise_items::equipment::HEAD,
            Some(ItemStack::new("minecraft:iron_helmet", 1)),
        );
        let body = slot_item(&wolf, "body").unwrap();
        let head = slot_item(&wolf, "head").unwrap();
        assert_eq!((&*body.item, body.damage), ("minecraft:wolf_armor", 9));
        assert_eq!(&*head.item, "minecraft:iron_helmet");
        // The armor was put on by `Equippable`, so it always drops.
        assert_eq!(drop_chance(&wolf, "body"), 2.0);
    }

    /// A body item nothing equipped (a `/item replace ... armor.body` on a zombie) drops by the default chance, as vanilla's unequipped slot.
    #[test]
    fn a_zombies_body_item_drops_by_the_default_chance() {
        let mut zombie = mob("minecraft:zombie", Species::Zombie);
        zombie.extra.set_body(Some("minecraft:iron_helmet".into()));
        assert_eq!(drop_chance(&zombie, "body"), DEFAULT_DROP_CHANCE);
        let body = slot_item(&zombie, "body").unwrap();
        assert_eq!(&*body.item, "minecraft:iron_helmet");
        assert!(slot_item(&zombie, "head").is_none());
    }

    /// `GetEquipmentDropChanceEvent`: a slot is asked at its own point of `Mob.dropCustomDeathLoot` (with the stack, the original chance and the preserved flag), the chance a mod chooses replaces vanilla's, and the roll is drawn from the mob's random either way.
    #[test]
    fn a_chosen_equipment_drop_chance_replaces_the_roll_only() {
        let run = |chosen: Option<f32>| {
            let mut m = mob("minecraft:zombie", Species::Zombie);
            m.random.set_seed(1);
            m.extra.set_slot_stack(
                sunrise_items::equipment::MAINHAND,
                Some(ItemStack::new("minecraft:stick", 1)),
            );
            m.extra.set_slot_stack(
                sunrise_items::equipment::FEET,
                Some(ItemStack::new("minecraft:apple", 1)),
            );
            let mut equipment = Plain(chosen, Vec::new());
            let out = dies(&mut m, true, &mut equipment);
            (
                dropped(&out, "minecraft:stick"),
                equipment.1,
                m.random.next_float(),
            )
        };
        let (always, asked, after_always) = run(Some(1.0));
        let (never, _, after_never) = run(Some(0.0));
        let (_, _, after_default) = run(None);
        // Asked per item-holding slot, in order, before its roll.
        let asked: Vec<_> = asked
            .iter()
            .map(|(slot, stack, original, preserved, chance)| {
                let Drop::Item(stack) = stack else {
                    panic!("{stack:?}")
                };
                (*slot, &*stack.item, *original, *preserved, *chance)
            })
            .collect();
        assert_eq!(
            asked,
            [
                (
                    0,
                    "minecraft:stick",
                    DEFAULT_DROP_CHANCE,
                    false,
                    DEFAULT_DROP_CHANCE
                ),
                (
                    2,
                    "minecraft:apple",
                    DEFAULT_DROP_CHANCE,
                    false,
                    DEFAULT_DROP_CHANCE
                ),
            ]
        );
        assert!(always && !never);
        // The mob's random is where vanilla's roll leaves it, whatever is chosen.
        assert_eq!(after_always, after_never);
        assert_eq!(after_never, after_default);
    }

    /// `LivingEntity.dropExperience` and `Mob.dropCustomDeathLoot`: the memory timer (`playerKilled`) awards experience and equipment even when `LAST_DAMAGE_PLAYER` is gone (the player left).
    #[test]
    fn experience_and_equipment_follow_the_hurt_memory_not_the_player_entity() {
        let zombie = |helmet: bool| {
            let mut m = mob("minecraft:zombie", Species::Zombie);
            if helmet {
                m.extra.set_slot_stack(
                    sunrise_items::equipment::HEAD,
                    Some(ItemStack::new("minecraft:iron_helmet", 1)),
                );
                m.extra.drop_chances = Some(Box::new([1.0; 8]));
            }
            m
        };
        assert!(experience_reward(&mut zombie(false), true, true).is_some_and(|xp| xp > 0));
        assert_eq!(experience_reward(&mut zombie(false), false, true), None);
        let out = dies(&mut zombie(true), true, &mut Plain(None, Vec::new()));
        assert!(dropped(&out, "minecraft:iron_helmet"), "{out:?}");
        let out = dies(&mut zombie(true), false, &mut Plain(None, Vec::new()));
        assert!(!dropped(&out, "minecraft:iron_helmet"), "{out:?}");
    }

    #[test]
    fn preserved_equipment_drops_when_chance_exceeds_one() {
        let mut m = mob("minecraft:zombie", Species::Zombie);
        m.extra.set_slot_stack(
            sunrise_items::equipment::HEAD,
            Some(ItemStack::new("minecraft:iron_helmet", 1)),
        );
        m.extra.drop_chances = Some(Box::new([2.0; 8]));
        let drops = drop_preserved_equipment(&mut m);
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].item.as_ref(), "minecraft:iron_helmet");
        assert_eq!(m.extra.slot_stack(sunrise_items::equipment::HEAD), None);
    }
}
