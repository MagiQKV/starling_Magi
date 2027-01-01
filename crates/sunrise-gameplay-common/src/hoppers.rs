//! Hopper state and the item-column caches, with the block queries they share.
use sunrise_core::{
    geometry::{Aabb, Direction, Vec3},
    position::BlockPos,
};
use sunrise_items::items::ItemStack;
use sunrise_level::{containers::BlockEntity, world::World};
use sunrise_sim::store::{
    column::OccupantKey,
    entity_store::{EntityStore, FamilyBody},
};
use sunrise_world::registry::BlockStateId;

pub type Pos = (i32, i32, i32);

/// `HopperBlockEntity` transient state (`TransferCooldown`, `tickedGameTime`).
#[derive(Clone, Copy, Debug)]
pub struct HopperState {
    pub cooldown: i32,
    pub ticked: i64,
}
impl Default for HopperState {
    fn default() -> Self {
        Self {
            cooldown: -1,
            ticked: 0,
        }
    }
}

impl HopperState {
    /// A transferred holder keeps its cooldown and starts with a fresh ticker timestamp.
    pub fn with_cooldown(cooldown: i32) -> Self {
        Self {
            cooldown,
            ticked: 0,
        }
    }

    /// `HopperBlockEntity.loadAdditional`: only the cooldown is saved; the
    /// last tick time starts at zero for the new block entity.
    pub fn load(tag: &sunrise_core::nbt::Tag) -> Self {
        let canonical = sunrise_game_data::block_entity_nbt::canonical(tag);
        let cooldown = match canonical.as_ref().and_then(|t| t.get("TransferCooldown")) {
            Some(sunrise_core::nbt::Tag::Int(value)) => *value,
            _ => -1,
        };
        Self::with_cooldown(cooldown)
    }
}

/// The cooldown of the hopper at `pos`, from its state or its saved block entity, over the hoppers' state and the world.
pub fn hopper_cooldown_in(
    hoppers: &std::collections::HashMap<Pos, HopperState>,
    world: &sunrise_level::world::World,
    pos: Pos,
) -> i32 {
    hoppers.get(&pos).map_or_else(
        || {
            world
                .chunks
                .get(&(pos.0 >> 4, pos.2 >> 4))
                .and_then(|c| c.saved.as_deref())
                .and_then(|s| s.block_entity_sources.iter().find(|(p, _)| *p == pos))
                .map_or(-1, |(_, tag)| HopperState::load(tag).cooldown)
        },
        |s| s.cooldown,
    )
}

pub fn dir_from_name(name: &str) -> Option<Direction> {
    Some(match name {
        "down" => Direction::Down,
        "up" => Direction::Up,
        "north" => Direction::North,
        "south" => Direction::South,
        "west" => Direction::West,
        "east" => Direction::East,
        _ => return None,
    })
}
pub fn step(d: Direction) -> [i32; 3] {
    match d {
        Direction::Down => [0, -1, 0],
        Direction::Up => [0, 1, 0],
        Direction::North => [0, 0, -1],
        Direction::South => [0, 0, 1],
        Direction::West => [-1, 0, 0],
        Direction::East => [1, 0, 0],
    }
}
pub fn offset(p: Pos, d: Direction) -> Pos {
    let s = step(d);
    (p.0 + s[0], p.1 + s[1], p.2 + s[2])
}

/// Physical room for this item and components, in an empty or matching stack
/// (`HopperBlockEntity.canMergeItems`).
pub fn room(limit: u32, current: Option<&ItemStack>, stack: &ItemStack) -> u32 {
    match current {
        None => limit,
        Some(current) if current.same_item_same_components(stack) => {
            limit.saturating_sub(current.count)
        }
        Some(_) => 0,
    }
}

/// The boxes of the live item entities in `store`.
fn item_boxes<O: OccupantKey>(store: &EntityStore<O>) -> impl Iterator<Item = Aabb> + '_ {
    store
        .iter_live_keys()
        .filter(|&key| matches!(store.body(key), Some(FamilyBody::Item(_))))
        .filter_map(|key| store.bounds(key))
}

/// The block columns item boxes reach for one pass where items stay put; a newer entity id rebuilds them.
#[derive(Default)]
pub struct ItemColumns {
    built_at: Option<u32>,
    cells: sunrise_level::fast_hash::FxHashSet<(i32, i32)>, // LOOKUP
}
impl ItemColumns {
    /// Whether an item's box may reach into column (x, z); `newest` is the id of the level's newest entity.
    pub fn may_reach<O: OccupantKey>(
        &mut self,
        store: &EntityStore<O>,
        newest: u32,
        x: i32,
        z: i32,
    ) -> bool {
        if self.built_at != Some(newest) {
            self.built_at = Some(newest);
            self.cells.clear();
            for b in item_boxes(store) {
                let (lo, hi) = (b.min_position(), b.max_position());
                for cx in lo.x.floor() as i32..=hi.x.floor() as i32 {
                    for cz in lo.z.floor() as i32..=hi.z.floor() as i32 {
                        self.cells.insert((cx, cz));
                    }
                }
            }
        }
        self.cells.contains(&(x, z))
    }
}

/// Whether any item entity's box may reach a column of x0..=x1, z0..=z1, for a pass in which items move.
pub fn items_reach_area<O: OccupantKey>(
    store: &EntityStore<O>,
    (x0, x1): (i32, i32),
    (z0, z1): (i32, i32),
) -> bool {
    item_boxes(store).any(|b| {
        let (lo, hi) = (b.min_position(), b.max_position());
        (lo.x.floor() as i32) <= x1
            && (hi.x.floor() as i32) >= x0
            && (lo.z.floor() as i32) <= z1
            && (hi.z.floor() as i32) >= z0
    })
}
/// `ChestBlock.isCatSittingOnChest`: a sitting cat whose box meets the block above `key`.
pub fn cat_sitting_above(
    store: crate::game::LevelEntities<'_>,
    bodies: &crate::game::resident_state::LevelBodies,
    key: Pos,
) -> bool {
    let area = Aabb::new(
        Vec3::new(f64::from(key.0), f64::from(key.1 + 1), f64::from(key.2)),
        Vec3::new(
            f64::from(key.0 + 1),
            f64::from(key.1 + 2),
            f64::from(key.2 + 1),
        ),
    );
    bodies.mobs.iter().any(|(entity, m)| {
        m.species() == sunrise_sim::mobs::Species::Cat
            && store
                .mob_synced(entity)
                .is_some_and(|synced| synced.alive())
            && sunrise_sim::mobs::tame::cat_sitting(m)
            && store
                .base(entity)
                .is_some_and(|base| m.bounds(base).intersects(area))
    })
}
/// `ChiseledBookShelfBlock.getAnalogOutputSignal` and
/// `ShelfBlock.getAnalogOutputSignal`, from the block entity Sunrise keeps as
/// it was loaded; `None` for any other block. `direction` points from the
/// block to the comparator.
pub fn shelf_signal(
    world: &World,
    registry: &'static sunrise_world::registry::BlockRegistry,
    state: BlockStateId,
    pos: BlockPos,
    direction: Direction,
) -> Option<i32> {
    let info = registry.state(state)?;
    let chiseled = info.name == "minecraft:chiseled_bookshelf";
    if !chiseled && !info.name.ends_with("_shelf") {
        return None;
    }
    if chiseled {
        // The last slot touched, plus one (`lastInteractedSlot` starts at -1).
        return Some(match world.block_entities.get(&(pos.x, pos.y, pos.z)) {
            Some(BlockEntity::ChiseledBookshelf(b)) => b.last_slot + 1,
            _ => 0,
        });
    }
    // Only read from the back: a bit for each of the three slots in use.
    let facing = info.properties.get("facing").and_then(|f| dir_from_name(f));
    if facing.map(Direction::opposite) != Some(direction) {
        return Some(0);
    }
    let Some(BlockEntity::Shelf(shelf)) = world.block_entities.get(&(pos.x, pos.y, pos.z)) else {
        return Some(0);
    };
    Some(
        shelf
            .items
            .iter()
            .enumerate()
            .map(|(slot, item)| i32::from(item.is_some()) << slot)
            .sum(),
    )
}
