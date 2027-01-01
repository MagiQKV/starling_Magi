//! `Mob.finalizeSpawn(level, level.getCurrentDifficultyAt(pos), STRUCTURE, null)`
//! of the mobs structures place (StructureTemplate.placeEntities with
//! finalizeEntities, ocean ruin drowned, mansion illagers, witch huts,
//! monuments), run as decoration places them, with the WorldGenRegion's random.
use crate::{
    enchant::Enchantments,
    entity_nbt,
    fast_hash::{FxHashMap, FxHashSet},
    items::Items,
    mobs::{
        Mob, MobSyncedRef, MobSyncedWork, MobType, MobTypes,
        finalize::{self, Ctx, FinalizeLevel, Group, PendingRide},
        spawn_rules::Reason,
        spawning::{LocalDifficulty, MOON_BRIGHTNESS},
    },
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    },
};
use mod_api::EntityId;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicI64, AtomicU8, Ordering},
    },
};
use sunrise_core::{
    geometry::{Aabb, Vec3},
    random::{LegacyRandom, RandomSource, XoroshiroRandom},
};
use {
    sunrise_core::nbt::{Compound, Tag},
    sunrise_world::{
        item_defaults::{ItemData, ItemDefaults},
        worldgen::{generator::StructureMobs, structure::legacy::PieceRandom},
    },
};

struct Data {
    types: HashMap<String, Arc<MobType>>,
    biome_tags: FxHashMap<String, FxHashSet<String>>, // LOOKUP
    structure_tags: FxHashMap<String, FxHashSet<String>>, // LOOKUP
    variants: crate::mobs::variants::VariantTables,
    enchantments: Enchantments,
    items: Arc<Items>,
    camel_husk: (f32, f32),
}
type MobItems = OnceLock<Option<Arc<Items>>>;

struct CachedMobItems {
    root: PathBuf,
    item_data: Weak<ItemData>,
    items: Weak<MobItems>,
}

fn shared_mob_items(root: &std::path::Path, item_data: &Arc<ItemData>) -> Arc<MobItems> {
    static CACHE: Mutex<Vec<CachedMobItems>> = Mutex::new(Vec::new());
    let mut cache = CACHE.lock().unwrap();
    cache.retain(|entry| entry.items.strong_count() != 0);
    let item_data = Arc::downgrade(item_data);
    if let Some(items) = cache
        .iter()
        .filter(|entry| entry.root == root && entry.item_data.ptr_eq(&item_data))
        .find_map(|entry| entry.items.upgrade())
    {
        return items;
    }
    let items = Arc::new(OnceLock::new());
    cache.push(CachedMobItems {
        root: root.to_path_buf(),
        item_data,
        items: Arc::downgrade(&items),
    });
    items
}

fn load(root: &std::path::Path, defaults: &ItemDefaults, items: &MobItems) -> Option<Data> {
    let types = MobTypes::load(root).ok()?.types;
    let camel = types.get("minecraft:camel_husk")?;
    let camel_husk = (camel.width as f32, camel.height as f32);
    let tags = |kind: &str| {
        crate::items::load_tags(root, kind, &sunrise_world::loot::PackOverlay::NONE)
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().collect::<FxHashSet<_>>()))
            .collect::<FxHashMap<_, _>>()
    };
    Some(Data {
        types: types.into_iter().map(|(k, t)| (k, Arc::new(t))).collect(),
        biome_tags: tags("worldgen/biome"),
        structure_tags: tags("worldgen/structure"),
        variants: crate::mobs::variants::VariantTables::load_prepared(root),
        enchantments: Enchantments::load(root, defaults).ok()?,
        // Prepared tags preserve spawn enchantment selection across server overlays.
        items: items
            .get_or_init(|| {
                Items::catalog_for_mob_saves(
                    root,
                    &sunrise_world::loot::PackOverlay::NONE,
                    defaults,
                )
                .ok()
                .map(Arc::new)
            })
            .clone()?,
        camel_husk,
    })
}
/// Fills `cell` with `load()` on a thread of its own, unless something fills it
/// first. A `get_or_init` while it loads waits for it instead of loading again.
fn fill_behind<T: Send + Sync + 'static>(
    cell: &Arc<OnceLock<T>>,
    name: &str,
    load: impl FnOnce() -> T + Send + 'static,
) -> Option<std::thread::JoinHandle<()>> {
    let cell = Arc::downgrade(cell);
    let spawned = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            // The world closed before the thread ran: nothing to load for.
            if let Some(cell) = cell.upgrade() {
                cell.get_or_init(load);
            }
        });
    match spawned {
        Ok(handle) => Some(handle),
        Err(e) => {
            log::warn!("Sunrise: {name} not loaded ahead ({e}): loaded when first needed");
            None
        }
    }
}

pub struct StructureMobFinalizer {
    root: PathBuf,
    item_data: Arc<ItemData>,
    dimension: String,
    items: Arc<MobItems>,
    /// Shared with the thread `load_behind` starts.
    data: Arc<OnceLock<Option<Data>>>,
    /// The level's difficulty (0 peaceful to 3 hard) and overworld clock.
    difficulty: AtomicU8,
    day_time: AtomicI64,
    mob_maps: std::sync::RwLock<Arc<crate::neoforge_mob_maps::NeoForgeMobMaps>>,
}
impl StructureMobFinalizer {
    pub fn new(root: PathBuf, dimension: &str, item_data: Arc<ItemData>) -> Self {
        Self {
            items: shared_mob_items(&root, &item_data),
            root,
            item_data,
            dimension: dimension.to_owned(),
            data: Arc::new(OnceLock::new()),
            difficulty: AtomicU8::new(2),
            day_time: AtomicI64::new(0),
            mob_maps: std::sync::RwLock::new(Arc::clone(
                crate::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
            )),
        }
    }
    pub fn set_mob_maps(&self, snapshot: &Arc<crate::neoforge_mob_maps::NeoForgeMobMaps>) {
        *self.mob_maps.write().unwrap() = Arc::clone(snapshot);
    }
    pub fn set_conditions(&self, difficulty: u8, day_time: i64) {
        self.difficulty.store(difficulty, Ordering::Relaxed);
        self.day_time.store(day_time, Ordering::Relaxed);
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn conditions(&self) -> (u8, i64) {
        (
            self.difficulty.load(Ordering::Relaxed),
            self.day_time.load(Ordering::Relaxed),
        )
    }
}

struct Level<'a> {
    data: &'a Data,
    mob_maps: &'a crate::neoforge_mob_maps::NeoForgeMobMaps,
    biome: &'a str,
    structures: &'a [String],
    difficulty: u8,
    day_time: i64,
    next_id: u32,
    /// Chunk-generation candidates draw their UUIDs; structure template records do not.
    generated: bool,
}
impl FinalizeLevel for Level<'_> {
    fn mob_maps(&self) -> &crate::neoforge_mob_maps::NeoForgeMobMaps {
        self.mob_maps
    }
    fn biome(&self, _: [i32; 3]) -> String {
        self.biome.to_owned()
    }
    fn biome_tag(&self, tag: &str, _: [i32; 3]) -> bool {
        self.data
            .biome_tags
            .get(tag)
            .is_some_and(|b| b.contains(self.biome))
    }
    fn structures_with_piece_at(&self, _: [i32; 3]) -> Vec<String> {
        self.structures.to_vec()
    }
    fn structure_tag(&self, tag: &str, structure: &str) -> bool {
        self.data
            .structure_tags
            .get(tag)
            .is_some_and(|s| s.contains(structure))
    }
    fn moon_phase(&self, _: [i32; 3]) -> usize {
        self.day_time.div_euclid(24000).rem_euclid(8) as usize
    }
    fn spawning_monsters(&self) -> bool {
        self.difficulty != 0
    }
    // No block collision: only a husk's camel asks, and no structure places husks.
    fn no_collision(&self, _: Aabb) -> bool {
        true
    }
    // WorldGenRegion holds no entities.
    fn free_chicken(&self, _: Aabb) -> Option<EntityId> {
        None
    }
    fn ride_chicken(&mut self, _: EntityId, _: EntityId) {}
    fn game_time(&self) -> i64 {
        self.day_time
    }
    fn halloween(&self) -> bool {
        finalize::is_halloween()
    }
    fn create(
        &mut self,
        kind: &str,
        _: Reason,
    ) -> Option<(EntityBase, ColdBase, Mob, MobSyncedWork)> {
        let t = self.data.types.get(kind)?;
        if self.difficulty == 0 && !t.allowed_in_peaceful() {
            return None;
        }
        let t = t.clone();
        self.next_id += 1;
        let id = EntityId::new(self.next_id)?;
        let (random, uuid) = if self.generated {
            crate::mobs::living_random()
        } else {
            (crate::mobs::entity_random(self.next_id, Vec3::ZERO), [0; 4])
        };
        let mut mob = Mob::with_random(t, 0.0, random);
        let base = EntityBase::new(id, mob.kind.type_key, uuid, Vec3::ZERO, DEFAULT_MAX_AIR);
        mob.init_positioned(&base);
        let synced = MobSyncedWork::for_mob(&mob, Some(&self.data.variants));
        Some((base, ColdBase::new(), mob, synced))
    }
    fn spawn_data(&self) -> finalize::SpawnData<'_> {
        finalize::SpawnData {
            variants: &self.data.variants,
            enchantments: &self.data.enchantments,
            items: &self.data.items,
            camel_husk_size: self.data.camel_husk,
        }
    }
}

fn run<R: RandomSource>(
    level: &mut Level<'_>,
    random: &mut R,
    difficulty: LocalDifficulty,
    (base, m, synced): (&mut EntityBase, &mut Mob, &mut MobSyncedWork),
    reason: Reason,
    group: &mut Option<Group>,
) -> Finalized {
    let mut cx = Ctx {
        level,
        random,
        difficulty,
        created: Vec::new(),
        rides: Vec::new(),
        jockey_rider: None,
    };
    *group = cx.finalize(m, base, synced, reason, group.take());
    if let Some((rider_base, rider, rider_synced)) = cx.jockey_rider {
        debug_assert_eq!(rider_base.id, base.id);
        *base = rider_base;
        *m = rider;
        *synced = rider_synced;
    }
    (cx.created, cx.rides)
}

/// The mobs a finalizeSpawn created and the rides it made.
type Finalized = (
    Vec<(EntityBase, ColdBase, Mob, MobSyncedWork)>,
    Vec<PendingRide>,
);

fn run_with_region_random(
    level: &mut Level<'_>,
    random: &mut dyn PieceRandom,
    difficulty: LocalDifficulty,
    body: (&mut EntityBase, &mut Mob, &mut MobSyncedWork),
    reason: Reason,
    group: &mut Option<Group>,
) -> Option<Finalized> {
    let any = random.as_any();
    if let Some(r) = any.downcast_mut::<LegacyRandom>() {
        Some(run(level, r, difficulty, body, reason, group))
    } else if let Some(r) = any.downcast_mut::<XoroshiroRandom>() {
        Some(run(level, r, difficulty, body, reason, group))
    } else {
        log::error!("Sunrise: unknown region random, structure mobs are finalized when loaded");
        None
    }
}

/// A chunk-generation body with its save state; `id` is the provisional id its pack's mounts name.
pub struct GeneratedMob {
    pub id: u32,
    /// The provisional id of the vehicle finalizeSpawn seated it on.
    pub mount: Option<u32>,
    pub body: Mob,
    pub synced: MobSyncedWork,
    pub uuid: [i32; 4],
    pub tag: Compound,
}

fn saved_mob(
    m: &Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    raw: Option<&Tag>,
    dimension: &str,
    items: &Items,
    variants: &crate::mobs::variants::VariantTables,
) -> Compound {
    // No block registry here: a carried block stays as the template had it.
    let mut retained = raw
        .cloned()
        .unwrap_or_else(|| Tag::Compound(Compound::new()));
    entity_nbt::write_ai_paused(m.ai.ai_paused, &mut retained);
    let mut out = entity_nbt::EntityTagWriter::from_saved(retained);
    entity_nbt::write_mob(
        m,
        base,
        synced,
        &mut out,
        None,
        |_| None,
        items,
        entity_nbt::MobSave {
            variants: Some(variants),
            ..Default::default()
        },
    );
    let saved = out.finish();
    let Tag::Compound(mut c) = saved else {
        return Compound::new();
    };
    // Keys in vanilla's templates that no entity reads: the chunk keeps the
    // entity as its save writes it (ProtoChunk.addEntity), without them.
    for key in [
        "CatType",
        "OwnerUUID",
        "Riches",
        "Willing",
        "food_level",
        "lastRestock",
    ] {
        c.remove(&key.into());
    }
    crate::mobs::brain::put_brain(&mut c, m, dimension);
    c
}

/// The saved compound of mob `i` with the mobs riding it under `Passengers`, in ride order.
fn tree(
    mobs: &[(EntityBase, Mob, MobSyncedWork, Option<Tag>)],
    rides: &[PendingRide],
    i: usize,
    dimension: &str,
    items: &Items,
    variants: &crate::mobs::variants::VariantTables,
) -> Compound {
    let (base, m, synced, raw) = &mobs[i];
    let mut c = saved_mob(
        m,
        base,
        synced.read(),
        raw.as_ref(),
        dimension,
        items,
        variants,
    );
    c.remove_str("UUID");
    let riders: Vec<Tag> = rides
        .iter()
        .filter(|r| r.vehicle == base.id.get())
        .filter_map(|r| mobs.iter().position(|(b, _, _, _)| b.id.get() == r.rider))
        .map(|j| Tag::Compound(tree(mobs, rides, j, dimension, items, variants)))
        .collect();
    if !riders.is_empty() {
        c.insert("Passengers".into(), Tag::List(riders));
    }
    c
}

impl StructureMobs for StructureMobFinalizer {
    fn finalize(
        &self,
        nbt: &mut Compound,
        biome: &str,
        structures: &[String],
        random: &mut dyn PieceRandom,
    ) -> bool {
        let Some(data) = self.data() else {
            return false;
        };
        let mut raw = Tag::Compound(nbt.clone());
        if let Tag::Compound(c) = &mut raw {
            c.remove_str("sunrise:finalize");
        }
        let Some((base, mob, synced)) =
            entity_nbt::mob_from_nbt_with_variants(&raw, &data.types, 1, None, &data.variants)
        else {
            // Not a mob: vanilla finalizes only Mob instances.
            return true;
        };
        let reason = Reason::Structure;
        match self.finish(
            data,
            (base, mob, synced),
            Some(raw),
            biome,
            structures,
            random,
            reason,
            &mut None,
        ) {
            Some(saved) => {
                *nbt = saved;
                true
            }
            None => false,
        }
    }
}

impl StructureMobFinalizer {
    fn data(&self) -> Option<&Data> {
        self.data
            .get_or_init(|| {
                let data = load(&self.root, self.item_data.defaults(), &self.items);
                if data.is_none() {
                    log::error!("Sunrise: no mob data, structure mobs are finalized when loaded");
                }
                data
            })
            .as_ref()
    }
    pub fn load_behind(&self) {
        let root = self.root.clone();
        let item_data = self.item_data.clone();
        let items = self.items.clone();
        let _ = fill_behind(&self.data, "Structure mobs", move || {
            load(&root, item_data.defaults(), &items)
        });
    }
    /// Finalize the candidate that passed the generation position check, and return
    /// the same bodies for admission, in vehicle-before-passenger order.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_generated(
        &self,
        (mut base, mut cold, mut mob, mut synced): (EntityBase, ColdBase, Mob, MobSyncedWork),
        biome: &str,
        random: &mut dyn PieceRandom,
        group: &mut Option<Group>,
        prepare: impl FnOnce(
            &mut EntityBase,
            &mut ColdBase,
            &mut Mob,
            &mut MobSyncedWork,
            LocalDifficulty,
            &mut Option<Group>,
        ) -> (finalize::SpawnEvent, LocalDifficulty),
    ) -> Option<Vec<GeneratedMob>> {
        let data = self.data()?;
        let maps = Arc::clone(&self.mob_maps.read().unwrap());
        let (mut level, difficulty) = self.context(data, &maps, biome, &[]);
        // The finalizer uses local ids; the primary's provisional id came from the
        // level running position checks and cannot alias a generated passenger.
        level.next_id = 1;
        level.generated = true;
        let (event, difficulty) = prepare(
            &mut base,
            &mut cold,
            &mut mob,
            &mut synced,
            difficulty,
            group,
        );
        let (created, mut rides) = if event.skip_initialization {
            *group = None;
            (Vec::new(), Vec::new())
        } else {
            run_with_region_random(
                &mut level,
                random,
                difficulty,
                (&mut base, &mut mob, &mut synced),
                Reason::ChunkGeneration,
                group,
            )?
        };
        let primary_id = base.id.get();
        let mut bodies: Vec<(EntityBase, Mob, MobSyncedWork)> = created
            .into_iter()
            .map(|(base, _, mob, synced)| (base, mob, synced))
            .collect();
        if event.veto_admission {
            rides.retain(|r| r.rider != primary_id && r.vehicle != primary_id);
        } else {
            bodies.push((base, mob, synced));
        }
        let mount_of = |id: u32| rides.iter().find(|r| r.rider == id).map(|r| r.vehicle);
        let mut admitted = Vec::with_capacity(bodies.len());
        while !bodies.is_empty() {
            let index = bodies
                .iter()
                .position(|(base, _, _)| {
                    mount_of(base.id.get()).is_none_or(|mount| {
                        !bodies.iter().any(|(other, _, _)| other.id.get() == mount)
                    })
                })
                .expect("finalization creates acyclic mount links");
            let (base, mut body, synced) = bodies.remove(index);
            let mut tag = saved_mob(
                &body,
                &base,
                synced.read(),
                None,
                &self.dimension,
                &data.items,
                &data.variants,
            );
            if !body.extra.spawn_tags.is_empty() {
                tag.insert(
                    "Tags".into(),
                    Tag::List(
                        std::mem::take(&mut body.extra.spawn_tags)
                            .into_iter()
                            .map(|tag| Tag::String(tag.as_str().into()))
                            .collect(),
                    ),
                );
            }
            admitted.push(GeneratedMob {
                id: base.id.get(),
                mount: mount_of(base.id.get()),
                body,
                synced,
                uuid: base.uuid,
                tag,
            });
        }
        // WorldGenRegion can refuse residency without making NaturalSpawner retry the member.
        Some(admitted)
    }

    fn context<'a>(
        &self,
        data: &'a Data,
        mob_maps: &'a crate::neoforge_mob_maps::NeoForgeMobMaps,
        biome: &'a str,
        structures: &'a [String],
    ) -> (Level<'a>, LocalDifficulty) {
        let base = self.difficulty.load(Ordering::Relaxed);
        let day_time = self.day_time.load(Ordering::Relaxed);
        let level = Level {
            data,
            mob_maps,
            biome,
            structures,
            difficulty: base,
            day_time,
            next_id: 1,
            generated: false,
        };
        let moon = MOON_BRIGHTNESS[level.moon_phase([0; 3])];
        // WorldGenRegion.getCurrentDifficultyAt: no inhabited time.
        (level, LocalDifficulty::new(base, day_time, 0, moon))
    }
    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        data: &Data,
        (mut base, mut m, mut synced): (EntityBase, Mob, MobSyncedWork),
        raw: Option<Tag>,
        biome: &str,
        structures: &[String],
        random: &mut dyn PieceRandom,
        reason: Reason,
        group: &mut Option<Group>,
    ) -> Option<Compound> {
        // Release the publication lock before any finalize body runs.
        let maps = Arc::clone(&self.mob_maps.read().unwrap());
        let (mut level, difficulty) = self.context(data, &maps, biome, structures);
        let body = (&mut base, &mut m, &mut synced);
        let (created, rides) =
            run_with_region_random(&mut level, random, difficulty, body, reason, group)?;
        let mut mobs = vec![(base, m, synced, raw)];
        mobs.extend(
            created
                .into_iter()
                .map(|(base, _, m, synced)| (base, m, synced, None)),
        );
        let root = mobs
            .iter()
            .position(|(base, _, _, _)| !rides.iter().any(|r| r.rider == base.id.get()))
            .unwrap_or(0);
        Some(tree(
            &mobs,
            &rides,
            root,
            &self.dimension,
            &data.items,
            &data.variants,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::prepared_test_support::WORLDGEN_INPUTS;
    use sunrise_world::native_load_context::DataLoadOrigin;

    const FINALIZER_INPUTS: &[&str] = &["entity-types.json", "items.json"];

    #[test]
    #[ignore = "daily"]
    fn mob_save_catalog_keeps_structure_mob_nbt_byte_identical() {
        use crate::{
            items::ItemStack,
            merchant::{ItemCost, MerchantOffer, Trader},
            mobs::villager,
        };
        use sunrise_core::nbt::{Limits, NamedTag, write_named};
        use sunrise_items::equipment::{MAINHAND, OFFHAND};

        let root = crate::prepared_test_root::prepared_root(&[FINALIZER_INPUTS]);
        let item_data =
            crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).unwrap();
        let defaults = item_data.defaults();
        let mut data = load(&root, defaults, &OnceLock::new()).unwrap();
        let hook =
            StructureMobFinalizer::new(root.clone(), "minecraft:overworld", item_data.clone());
        hook.set_conditions(3, 1_536_000);

        let write = |data: &Data| {
            let mob = |id, kind: &str| {
                let mut m = Mob::with_random(
                    data.types[kind].clone(),
                    0.0,
                    LegacyRandom::new(i64::from(id)),
                );
                let id = EntityId::new(id).unwrap();
                let base =
                    EntityBase::new(id, m.kind.type_key, [0; 4], Vec3::ZERO, DEFAULT_MAX_AIR);
                m.init_positioned(&base);
                let synced = MobSyncedWork::for_mob(&m, Some(&data.variants));
                (base, m, synced)
            };
            let (villager_base, mut villager, villager_synced) = mob(1, "minecraft:villager");
            let Tag::Compound(stack) = Tag::compound([
                ("id", Tag::String("minecraft:diamond_pickaxe".into())),
                ("count", Tag::Int(1)),
                (
                    "components",
                    Tag::compound([
                        ("minecraft:damage", Tag::Int(0)),
                        ("!minecraft:tool", Tag::Compound(Compound::new())),
                        ("!minecraft:food", Tag::Compound(Compound::new())),
                    ]),
                ),
            ]) else {
                unreachable!();
            };
            let patched = ItemStack::from_nbt(&stack).unwrap();
            let unbound = crate::save::item_to_nbt(&patched, &Items::default());
            let unbound = unbound.get("components").unwrap();
            assert!(unbound.get("!minecraft:food").is_some());
            assert_eq!(unbound.get("minecraft:damage"), Some(&Tag::Int(0)));
            villager::ext_mut(&mut villager).inventory.push(patched);
            let mut tool = ItemStack::new("minecraft:diamond_pickaxe", 1);
            tool.damage = 12;
            villager.extra.trade = Some(Box::new(Trader {
                offers: vec![MerchantOffer {
                    base_cost_a: ItemCost {
                        stack: ItemStack::new("minecraft:emerald", 7),
                    },
                    cost_b: None,
                    result: tool.clone(),
                    uses: 0,
                    max_uses: 4,
                    reward_exp: true,
                    special_price_diff: 0,
                    demand: 0,
                    price_multiplier: 0.0,
                    xp: 3,
                }],
                ..Trader::default()
            }));
            let (mut passenger_base, mut passenger, mut passenger_synced) =
                mob(2, "minecraft:pillager");
            assert!(passenger.extra.equipment.get(MAINHAND).is_none());
            passenger.extra.equipment.set(OFFHAND, Some(tool));
            let maps = crate::neoforge_mob_maps::NeoForgeMobMaps::vanilla();
            let (mut level, difficulty) = hook.context(data, maps, "minecraft:plains", &[]);
            let mut random = LegacyRandom::new(4096);
            #[cfg(feature = "rng-trace")]
            sunrise_core::random::trace::set(true);
            let (created, rides) = run_with_region_random(
                &mut level,
                &mut random,
                difficulty,
                (&mut passenger_base, &mut passenger, &mut passenger_synced),
                Reason::Structure,
                &mut None,
            )
            .unwrap();
            #[cfg(feature = "rng-trace")]
            let draws = {
                sunrise_core::random::trace::set(false);
                let draws = sunrise_core::random::trace::take();
                assert!(!draws.is_empty());
                draws
            };
            #[cfg(not(feature = "rng-trace"))]
            let draws = Vec::<String>::new();
            assert!(created.is_empty());
            assert!(rides.is_empty());
            let rides = [PendingRide {
                rider: passenger_base.id.get(),
                vehicle: villager_base.id.get(),
            }];

            let tag = Tag::Compound(tree(
                &[
                    (villager_base, villager, villager_synced, None),
                    (passenger_base, passenger, passenger_synced, None),
                ],
                &rides,
                0,
                "minecraft:overworld",
                &data.items,
                &data.variants,
            ));
            assert!(matches!(
                tag.get("Offers").and_then(|offers| offers.get("Recipes")),
                Some(Tag::List(recipes)) if recipes.len() == 1
            ));
            let Some(Tag::List(inventory)) = tag.get("Inventory") else {
                panic!("missing inventory");
            };
            let [stack] = inventory.as_slice() else {
                panic!("expected one stack");
            };
            let components = stack.get("components").unwrap();
            assert!(components.get("!minecraft:tool").is_some());
            assert!(components.get("!minecraft:food").is_none());
            assert!(components.get("minecraft:damage").is_none());
            let Some(Tag::List(passengers)) = tag.get("Passengers") else {
                panic!("missing passenger");
            };
            let [passenger] = passengers.as_slice() else {
                panic!("expected one passenger");
            };
            let equipment = passenger.get("equipment").unwrap();
            let weapon = equipment.get("mainhand").unwrap();
            assert_eq!(
                weapon.get("id"),
                Some(&Tag::String("minecraft:crossbow".into()))
            );
            assert!(matches!(
                weapon.get("components").and_then(|patch| patch.get("minecraft:enchantments")),
                Some(Tag::Compound(enchantments)) if !enchantments.is_empty()
            ));
            let damage = equipment
                .get("offhand")
                .and_then(|stack| stack.get("components"))
                .and_then(|components| components.get("minecraft:damage"));
            assert_eq!(damage, Some(&Tag::Int(12)));
            let bytes = write_named(
                &NamedTag {
                    name: "".into(),
                    tag,
                },
                Limits::templates(),
            )
            .unwrap();
            (bytes, random.state(), draws)
        };

        let actual = write(&data);
        let legacy =
            Items::catalog(&root, &sunrise_world::loot::PackOverlay::NONE, defaults).unwrap();
        assert_eq!(data.items.item_tags, legacy.item_tags);
        data.items = Arc::new(legacy);
        assert_eq!(actual, write(&data));
    }

    #[test]
    #[ignore = "daily"]
    fn structure_mob_catalog_is_shared_across_dimensions() {
        let root = crate::prepared_test_root::prepared_root(&[FINALIZER_INPUTS]);
        let item_data =
            crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).unwrap();
        let overworld =
            StructureMobFinalizer::new(root.clone(), "minecraft:overworld", item_data.clone());
        let nether = StructureMobFinalizer::new(root, "minecraft:the_nether", item_data);
        let items = &overworld.data().unwrap().items;
        assert!(Arc::ptr_eq(items, &nether.data().unwrap().items));
        let items = Arc::downgrade(items);
        drop(overworld);
        drop(nether);
        assert!(items.upgrade().is_none());
    }

    #[test]
    #[ignore = "daily"]
    fn structure_maps_reload_without_cross_world_bleed() {
        use crate::neoforge_mob_maps::NeoForgeMobMaps;
        use std::collections::BTreeMap;
        let root = PathBuf::from(
            std::env::var_os("SUNRISE_TEST_RESOURCES").expect("explicit fixture resources"),
        );
        let item_data =
            crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).unwrap();
        let first =
            StructureMobFinalizer::new(root.clone(), "minecraft:overworld", item_data.clone());
        let mut second = StructureMobFinalizer::new(root, "minecraft:overworld", item_data);
        // Resource decoding can be shared; the two worlds' published snapshots cannot.
        second.data = first.data.clone();
        let mut desert = NeoForgeMobMaps::default();
        desert.set_villager_types(BTreeMap::from([("minecraft:plains".into(), 1)]));
        let desert = Arc::new(desert);
        let mut snow = NeoForgeMobMaps::default();
        snow.set_villager_types(BTreeMap::from([("minecraft:plains".into(), 4)]));
        let snow = Arc::new(snow);
        let mut removed = NeoForgeMobMaps::default();
        removed.set_villager_types(BTreeMap::new());
        let removed = Arc::new(removed);
        first.set_mob_maps(&desert);
        second.set_mob_maps(&snow);
        for (world, snapshot, expected) in [
            (&first, None, "minecraft:desert"),
            (&second, None, "minecraft:snow"),
            (&first, Some(&removed), "minecraft:plains"),
            (&second, None, "minecraft:snow"),
            (&first, Some(&desert), "minecraft:desert"),
        ] {
            if let Some(snapshot) = snapshot {
                world.set_mob_maps(snapshot);
            }
            let Tag::Compound(mut nbt) = Tag::compound([
                ("id", Tag::String("minecraft:villager".into())),
                (
                    "Pos",
                    Tag::List(vec![
                        Tag::Double(0.0f64.to_bits()),
                        Tag::Double(64.0f64.to_bits()),
                        Tag::Double(0.0f64.to_bits()),
                    ]),
                ),
            ]) else {
                unreachable!()
            };
            assert!(world.finalize(
                &mut nbt,
                "minecraft:plains",
                &[],
                &mut LegacyRandom::new(12345)
            ));
            let result = Tag::Compound(nbt);
            assert!(
                matches!(result.get("VillagerData").and_then(|value| value.get("type")), Some(Tag::String(value)) if value.to_string_lossy() == expected),
                "{result:?}"
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn structure_zombie_preserves_unknown_profession() {
        let root = crate::prepared_test_root::prepared_root(&[FINALIZER_INPUTS]);
        let item_data =
            crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).unwrap();
        let hook = StructureMobFinalizer::new(root, "minecraft:overworld", item_data);
        let mut nbt = match Tag::compound([
            ("id", Tag::String("minecraft:zombie_villager".into())),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(0.0_f64.to_bits()),
                    Tag::Double(64.0_f64.to_bits()),
                    Tag::Double(0.0_f64.to_bits()),
                ]),
            ),
            (
                "VillagerData",
                Tag::compound([
                    ("type", Tag::String("minecraft:plains".into())),
                    ("profession", Tag::String("example:engineer".into())),
                    ("level", Tag::Int(1)),
                ]),
            ),
        ]) {
            Tag::Compound(c) => c,
            _ => unreachable!(),
        };
        assert!(hook.finalize(
            &mut nbt,
            "minecraft:plains",
            &[],
            &mut LegacyRandom::new(12345)
        ));
        let result = Tag::Compound(nbt);
        assert!(
            matches!(result.get("VillagerData").and_then(|v| v.get("profession")), Some(Tag::String(s)) if s.to_string_lossy() == "example:engineer")
        );
    }

    /// The bastion's crossbow piglin keeps its crossbow (STRUCTURE skips
    /// createSpawnWeapon) and saves what Piglin.addAdditionalSaveData writes.
    #[test]
    #[ignore = "daily"]
    fn bastion_crossbow_piglin_finalizes_as_structure() {
        let template = "worldgen/structure/minecraft/bastion/mobs/crossbow_piglin.nbt";
        let root = crate::prepared_test_root::prepared_root(&[FINALIZER_INPUTS, &[template]]);
        let file = root.join(template);
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut flate2::read::GzDecoder::new(std::fs::File::open(file).unwrap()),
            &mut bytes,
        )
        .unwrap();
        let limits = sunrise_core::nbt::Limits::templates();
        let template = sunrise_core::nbt::read_named(&bytes, limits).unwrap().0.tag;
        let Some(Tag::List(entities)) = template.get("entities") else {
            panic!("no entities");
        };
        let Some(Tag::Compound(mut nbt)) = entities[0].get("nbt").cloned() else {
            panic!("no nbt");
        };
        nbt.remove_str("UUID");
        let item_data =
            crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).unwrap();
        let hook = StructureMobFinalizer::new(root, "minecraft:the_nether", item_data);
        let mut random = LegacyRandom::new(12345);
        hook.finalize(&mut nbt, "minecraft:nether_wastes", &[], &mut random);
        let keys: Vec<String> = {
            let mut k: Vec<String> = nbt.keys().map(|k| k.to_string_lossy()).collect();
            k.sort();
            k
        };
        assert_eq!(
            keys,
            [
                "AbsorptionAmount",
                "Air",
                "Brain",
                "CanPickUpLoot",
                "CannotHunt",
                "DeathTime",
                "FallFlying",
                "Fire",
                "Health",
                "HurtTime",
                "Inventory",
                "Invulnerable",
                "IsBaby",
                "IsImmuneToZombification",
                "LeftHanded",
                "Motion",
                "OnGround",
                "PersistenceRequired",
                "PortalCooldown",
                "Pos",
                "Rotation",
                "TimeInOverworld",
                "attributes",
                "current_impulse_context_reset_grace_time",
                "equipment",
                "fall_distance",
                "id",
            ]
        );
        let tag = Tag::Compound(nbt);
        let held = tag.get("equipment").and_then(|e| e.get("mainhand"));
        assert!(
            matches!(held.and_then(|h| h.get("id")), Some(Tag::String(s)) if s.to_string_lossy() == "minecraft:crossbow")
        );
        let hunted = tag
            .get("Brain")
            .and_then(|b| b.get("memories"))
            .and_then(|m| m.get("minecraft:hunted_recently"));
        assert!(matches!(
            hunted.and_then(|h| h.get("ttl")),
            Some(Tag::Long(600..=2400))
        ));
        let Some(Tag::List(attributes)) = tag.get("attributes") else {
            panic!("no attributes");
        };
        assert!(attributes.iter().any(|a| {
            matches!(a.get("id"), Some(Tag::String(s)) if s.to_string_lossy() == "minecraft:follow_range")
                && matches!(a.get("modifiers"), Some(Tag::List(m)) if m.len() == 1)
        }));
    }

    fn id(t: Option<&Tag>) -> String {
        match t.and_then(|t| t.get("id")) {
            Some(Tag::String(s)) => s.to_string_lossy().trim_start_matches("minecraft:").into(),
            _ => "-".into(),
        }
    }
    /// `Mob.finalizeSpawn`'s follow range bonus in the saved attributes.
    fn spawn_bonus(mob: &Tag) -> Option<f64> {
        let named = |t: &Tag, want: &str| matches!(t.get("id"), Some(Tag::String(s)) if s.to_string_lossy() == want);
        let Some(Tag::List(attrs)) = mob.get("attributes") else {
            return None;
        };
        let range = attrs.iter().find(|a| named(a, "minecraft:follow_range"))?;
        let Some(Tag::List(modifiers)) = range.get("modifiers") else {
            return None;
        };
        let bonus = modifiers
            .iter()
            .find(|m| named(m, "minecraft:random_spawn_bonus"))?;
        match bonus.get("amount") {
            Some(Tag::Double(v)) => Some(f64::from_bits(*v)),
            Some(Tag::Float(v)) => Some(f32::from_bits(*v) as f64),
            _ => None,
        }
    }
    /// What a vanilla world saves of a structure mob that finalizeSpawn decides.
    fn describe(mob: &Tag) -> String {
        let eq = mob.get("equipment");
        let gear: Vec<String> = ["mainhand", "head", "chest", "legs", "feet"]
            .iter()
            .map(|slot| id(eq.and_then(|e| e.get(slot))))
            .collect();
        let ttl = match mob
            .get("Brain")
            .and_then(|b| b.get("memories"))
            .and_then(|m| m.get("minecraft:hunted_recently"))
            .and_then(|h| h.get("ttl"))
        {
            Some(Tag::Long(t)) => t.to_string(),
            _ => "-".into(),
        };
        let bonus = spawn_bonus(mob).unwrap_or(f64::NAN);
        let flag = |k: &str| matches!(mob.get(k), Some(Tag::Byte(1)));
        let riders = match mob.get("Passengers") {
            Some(Tag::List(p)) => format!(
                " [{}]",
                p.iter().map(describe).collect::<Vec<_>>().join("; ")
            ),
            _ => String::new(),
        };
        format!(
            "{} {} ttl={ttl} bonus={bonus:.6} left={} baby={}{riders}",
            id(Some(mob)),
            gear.join(","),
            flag("LeftHanded"),
            flag("IsBaby") || matches!(mob.get("Age"), Some(Tag::Int(a)) if *a < 0),
        )
    }
    /// The described entities of chunk (x, z) after decorating the 3x3 around it.
    fn chunk_mobs(seed: i64, dimension: &str, x: i32, z: i32) -> Vec<String> {
        use sunrise_level::chunk_streamer::{ChunkGenerator, Proto};
        let root =
            crate::prepared_test_root::prepared_root(&[WORLDGEN_INPUTS, &["entity-types.json"]]);
        let assets = crate::assets::Assets::load(&root).unwrap();
        let biomes = crate::biome::Biomes::load(
            &sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        )
        .unwrap();
        let item_data =
            crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad).unwrap();
        let terrain_resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain =
            super::super::VanillaTerrain::for_dimension(terrain_resources, seed, dimension)
                .unwrap();
        let mut worker = terrain.worker();
        let mut region: [Proto; 9] = std::array::from_fn(|i| {
            terrain
                .proto(&mut worker, x + i as i32 % 3 - 1, z + i as i32 / 3 - 1)
                .unwrap()
        });
        terrain.decorate(&mut worker, &mut region);
        let center = std::mem::replace(&mut region[4], Box::new(()));
        let mut got: Vec<String> = terrain
            .finish(center)
            .entities
            .iter()
            .map(describe)
            .collect();
        got.sort();
        got
    }
    /// Seed 12345's bastion at chunk (-21, 8): the mobs of chunk (-23, 8) as two
    /// vanilla 26.3 runs saved them (weapons and armour, hunting memory, follow
    /// range bonus, handedness), from the region random of that chunk. The
    /// memories are as placed: vanilla saved them 13 brain ticks later.
    #[test]
    #[ignore = "daily"]
    fn bastion_chunk_mobs_match_vanilla() {
        if !crate::fresh_process::in_fresh_test_process(
            "vanillagen::structure_mobs::tests::bastion_chunk_mobs_match_vanilla",
        ) {
            return;
        }

        let got = chunk_mobs(12345, "minecraft:the_nether", -23, 8);
        let mut expected = [
            "piglin golden_sword,-,golden_chestplate,-,- ttl=1760 bonus=0.013784",
            "piglin crossbow,-,-,-,- ttl=806 bonus=-0.011458",
            "piglin golden_sword,-,-,-,- ttl=1315 bonus=-0.084585",
            "piglin golden_sword,-,-,-,- ttl=1489 bonus=-0.038292",
            "piglin_brute golden_axe,-,-,-,- ttl=- bonus=-0.020574",
            "piglin crossbow,-,-,-,- ttl=1620 bonus=-0.079135",
            "hoglin -,-,-,-,- ttl=- bonus=-0.012052",
            "piglin golden_sword,-,-,-,- ttl=783 bonus=-0.077071",
            "piglin crossbow,-,-,golden_leggings,- ttl=1431 bonus=0.007058",
        ]
        .map(|e| format!("{e} left=false baby=false"));
        expected.sort();
        assert_eq!(got, expected);
    }

    /// Seed 12345's ocean ruin at (53, 39, 424): Drowned.finalizeSpawn mounts the
    /// trident drowned on a zombie nautilus, as vanilla saved chunk (3, 26).
    #[test]
    #[ignore = "daily"]
    fn ocean_ruin_drowned_match_vanilla() {
        if !crate::fresh_process::in_fresh_test_process(
            "vanillagen::structure_mobs::tests::ocean_ruin_drowned_match_vanilla",
        ) {
            return;
        }

        let got = chunk_mobs(12345, "minecraft:overworld", 3, 26);
        let d = |gear: &str, bonus: &str| {
            format!("drowned {gear},-,-,-,- ttl=- bonus={bonus} left=false baby=false")
        };
        let mut expected = vec![
            d("-", "0.001996"),
            format!(
                "zombie_nautilus -,-,-,-,- ttl=- bonus=-0.044983 left=false baby=false [{}]",
                d("trident", "-0.045604")
            ),
            d("fishing_rod", "-0.059079"),
            d("-", "0.021658"),
        ];
        expected.sort();
        assert_eq!(got, expected);
    }

    /// A caller that needs the data while the thread reads it waits for that
    /// read, and it is read once.
    #[test]
    fn fill_behind_is_awaited_not_repeated() {
        use std::sync::{atomic::AtomicUsize, mpsc};
        use std::time::Duration;
        let cell = Arc::new(OnceLock::new());
        let loads = Arc::new(AtomicUsize::new(0));
        let (started_tx, started) = mpsc::channel();
        let (open, gate) = mpsc::channel::<()>();
        let handle = {
            let loads = loads.clone();
            fill_behind(&cell, "fill test", move || {
                started_tx.send(()).unwrap();
                gate.recv().unwrap();
                loads.fetch_add(1, Ordering::SeqCst);
                7u32
            })
            .unwrap()
        };
        started.recv().unwrap();
        let (done_tx, done) = mpsc::channel();
        let waiter = {
            let (cell, loads) = (cell.clone(), loads.clone());
            std::thread::spawn(move || {
                let got = *cell.get_or_init(|| {
                    loads.fetch_add(1, Ordering::SeqCst);
                    0
                });
                done_tx.send(got).unwrap();
            })
        };
        // The read isn't finished: the caller is still waiting.
        assert!(done.recv_timeout(Duration::from_millis(50)).is_err());
        open.send(()).unwrap();
        assert_eq!(done.recv_timeout(Duration::from_secs(10)), Ok(7));
        handle.join().unwrap();
        waiter.join().unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    /// A read that fails leaves the same answer as a failed read on the tick:
    /// no data, kept, and not read again.
    #[test]
    fn fill_behind_keeps_a_failed_read() {
        let cell: Arc<OnceLock<Option<u32>>> = Arc::new(OnceLock::new());
        fill_behind(&cell, "fill test", || None)
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(cell.get(), Some(&None));
        assert_eq!(*cell.get_or_init(|| Some(1)), None);
    }

    /// Without resources the finalizer has no data, read ahead or not.
    #[test]
    fn load_behind_without_resources_has_no_data() {
        let dir = std::env::temp_dir().join("sunrise-structure-mobs-none");
        // The item data is a separate load from the (absent) structure resources.
        let items = std::env::temp_dir().join("sunrise-structure-mobs-items");
        std::fs::create_dir_all(&items).unwrap();
        std::fs::write(items.join("items.json"), "{}").unwrap();
        let item_data = crate::test_resources::item_data(
            &items,
            sunrise_world::native_load_context::DataLoadOrigin::ServerDataLoad,
        )
        .unwrap();
        let finalizer = StructureMobFinalizer::new(dir, "minecraft:overworld", item_data);
        finalizer.load_behind();
        // The thread has to fill the cell on its own, before anyone asks.
        for _ in 0..1000 {
            if finalizer.data.get().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(finalizer.data.get().is_some(), "the thread filled nothing");
        assert!(finalizer.data().is_none());
    }
}
