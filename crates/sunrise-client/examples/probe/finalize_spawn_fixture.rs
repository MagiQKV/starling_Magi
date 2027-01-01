//! `Mob.finalizeSpawn` for differential tests against vanilla
//! (tools/test_finalize_spawn_parity.py): reads the cases of
//! `VanillaFinalizeSpawnOracle`, runs `mobs::finalize` with the same level
//! random and entity randoms, and prints every entity of the case in the
//! oracle's format.
//!
//! usage: finalize_spawn_fixture RESOURCES INPUT OUTPUT HALLOWEEN
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs,
    path::Path,
    sync::Arc,
};
use sunrise_client::{
    assets::Assets,
    blocks::BlockFacts,
    enchant::Enchantments,
    items::Items,
    mobs::{
        Mob, MobSyncedWork, MobTypes, Species,
        data::MobData,
        finalize::{self, Attr, Ctx, FinalizeLevel, SpawnData},
        gear,
        render::{DYE_NAMES, VILLAGER_TYPES},
        spawn_rules::Reason,
        spawning::LocalDifficulty,
    },
};
use sunrise_core::{
    geometry::{Aabb, Vec3},
    random::{LegacyRandom, RandomSource},
};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};
use sunrise_world::loot::PackOverlay;

fn placed(base: &EntityBase, pos: Vec3) -> EntityBase {
    let mut moved = *base;
    moved.set_unpublished_position(pos);
    moved
}

struct Level<'a> {
    types: &'a MobTypes,
    data: &'a MobData,
    structure_tags: &'a HashMap<String, HashSet<String>>,
    variants: &'a sunrise_client::mobs::variants::VariantTables,
    enchantments: &'a Enchantments,
    items: &'a Items,
    camel_husk_size: (f32, f32),
    biome: String,
    structure: Option<(String, [i32; 6])>,
    phase: usize,
    monsters: bool,
    peaceful: bool,
    time: i64,
    halloween: bool,
    roof: Option<i32>,
    eseed: i64,
    /// Every entity of the case in creation order (case chickens first).
    created: usize,
    /// The level's entities that can carry a zombie: (id, bounds, ridden).
    chickens: Vec<(mod_api::EntityId, Aabb, bool)>,
    rides: Vec<mod_api::EntityId>,
}
impl FinalizeLevel for Level<'_> {
    fn biome(&self, _pos: [i32; 3]) -> String {
        self.biome.clone()
    }
    fn biome_tag(&self, tag: &str, _pos: [i32; 3]) -> bool {
        self.data.biome_has(tag, &self.biome)
    }
    fn structures_with_piece_at(&self, pos: [i32; 3]) -> Vec<String> {
        match &self.structure {
            Some((id, b))
                if pos[0] >= b[0]
                    && pos[0] <= b[3]
                    && pos[1] >= b[1]
                    && pos[1] <= b[4]
                    && pos[2] >= b[2]
                    && pos[2] <= b[5] =>
            {
                vec![id.clone()]
            }
            _ => Vec::new(),
        }
    }
    fn structure_tag(&self, tag: &str, structure: &str) -> bool {
        self.structure_tags
            .get(tag)
            .is_some_and(|s| s.contains(structure))
    }
    fn moon_phase(&self, _pos: [i32; 3]) -> usize {
        self.phase
    }
    fn spawning_monsters(&self) -> bool {
        self.monsters
    }
    fn no_collision(&self, bounds: Aabb) -> bool {
        // A floor under the spawn point and an optional roof layer.
        self.roof.is_none_or(|y| {
            let (lo, hi) = (
                bounds.min(sunrise_core::geometry::Axis::Y),
                bounds.max(sunrise_core::geometry::Axis::Y),
            );
            !(lo < f64::from(y) + 1.0 && hi > f64::from(y))
        })
    }
    fn free_chicken(&self, bounds: Aabb) -> Option<mod_api::EntityId> {
        self.chickens
            .iter()
            .find(|(_, b, ridden)| !ridden && b.intersects(bounds))
            .map(|c| c.0)
    }
    fn ride_chicken(&mut self, chicken: mod_api::EntityId, _rider: mod_api::EntityId) {
        if let Some(c) = self
            .chickens
            .iter_mut()
            .find(|c| c.0.get() == chicken.get())
        {
            c.2 = true;
        }
        self.rides.push(chicken);
    }
    fn game_time(&self) -> i64 {
        self.time
    }
    fn halloween(&self) -> bool {
        self.halloween
    }
    fn create(
        &mut self,
        kind: &str,
        _reason: Reason,
    ) -> Option<(EntityBase, ColdBase, Mob, MobSyncedWork)> {
        let t = self.types.types.get(kind)?;
        if self.peaceful && !t.allowed_in_peaceful() {
            return None;
        }
        let t = Arc::new(t.clone());
        let index = self.created;
        self.created += 1;
        let base = EntityBase::new(
            mod_api::EntityId::new(index as u32 + 1)?,
            t.type_key,
            [0; 4],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        let mut m = Mob::new(t, 0.0);
        m.random.set_seed(self.eseed.wrapping_add(index as i64));
        let synced = MobSyncedWork::for_mob(&m, Some(self.variants));
        Some((base, ColdBase::default(), m, synced))
    }
    fn spawn_data(&self) -> SpawnData<'_> {
        SpawnData {
            variants: self.variants,
            enchantments: self.enchantments,
            items: self.items,
            camel_husk_size: self.camel_husk_size,
        }
    }
}

fn hex64(v: f64) -> String {
    format!("{:x}", v.to_bits())
}
fn hex32(v: f32) -> String {
    format!("{:x}", v.to_bits())
}
const HORSE: [&str; 7] = [
    "white",
    "creamy",
    "chestnut",
    "brown",
    "black",
    "gray",
    "dark_brown",
];
const MARKINGS: [&str; 5] = ["none", "white", "white_field", "white_dots", "black_dots"];
const RABBITS: [&str; 6] = ["brown", "white", "black", "white_splotched", "gold", "salt"];
const PARROTS: [&str; 5] = ["red_blue", "blue", "green", "yellow_blue", "gray"];
const AXOLOTLS: [&str; 5] = ["lucy", "wild", "gold", "cyan", "blue"];
const SALMON: [&str; 3] = ["small", "medium", "large"];
const GENES: [&str; 7] = [
    "normal",
    "lazy",
    "worried",
    "playful",
    "brown",
    "weak",
    "aggressive",
];
const MEMORIES: [&str; 7] = [
    "long_jump_cooling_down",
    "ram_cooldown_ticks",
    "attack_target_cooldown",
    "hunted_recently",
    "dig_cooldown",
    "is_emerging",
    "home",
];

fn variant(
    m: &Mob,
    synced: &MobSyncedWork,
    variants: &sunrise_client::mobs::variants::VariantTables,
    v: &mut Vec<String>,
) {
    use Species as S;
    let slots = synced.species();
    let s = m.species();
    match s {
        S::Pig => {
            let var = slots
                .and_then(|sp| sp.pig_variant())
                .and_then(|r| variants.pig.id(r))
                .unwrap_or("minecraft:temperate")
                .to_owned();
            let snd = slots
                .and_then(|sp| sp.pig_sound_variant())
                .and_then(|r| variants.pig_sound.id(r))
                .unwrap_or("minecraft:classic")
                .to_owned();
            v.push(var);
            v.push(snd);
        }
        S::Cow => {
            let var = slots
                .and_then(|sp| sp.cow_variant())
                .and_then(|r| variants.cow.id(r))
                .unwrap_or("minecraft:temperate")
                .to_owned();
            let snd = slots
                .and_then(|sp| sp.cow_sound_variant())
                .and_then(|r| variants.cow_sound.id(r))
                .unwrap_or("minecraft:classic")
                .to_owned();
            v.push(var);
            v.push(snd);
        }
        S::Mooshroom => v.push(if m.extra.variant == 0 { "red" } else { "brown" }.into()),
        S::Chicken => {
            let var = slots
                .and_then(|sp| sp.chicken_variant())
                .and_then(|r| variants.chicken.id(r))
                .unwrap_or("minecraft:temperate")
                .to_owned();
            let snd = slots
                .and_then(|sp| sp.chicken_sound_variant())
                .and_then(|r| variants.chicken_sound.id(r))
                .unwrap_or("minecraft:classic")
                .to_owned();
            v.push(var);
            v.push(snd);
            v.push(format!("jockey={}", m.extra.jockey));
        }
        S::Cat => {
            let var = slots
                .and_then(|sp| sp.cat_variant())
                .and_then(|r| variants.cat.id(r))
                .unwrap_or("minecraft:black")
                .to_owned();
            let snd = slots
                .and_then(|sp| sp.cat_sound_variant())
                .and_then(|r| variants.cat_sound.id(r))
                .unwrap_or("minecraft:classic")
                .to_owned();
            v.push(var);
            v.push(snd);
        }
        S::Wolf => {
            let var = slots
                .and_then(|sp| sp.wolf_variant())
                .and_then(|r| variants.wolf.id(r))
                .unwrap_or("minecraft:pale")
                .to_owned();
            let snd = slots
                .and_then(|sp| sp.wolf_sound_variant())
                .and_then(|r| variants.wolf_sound.id(r))
                .unwrap_or("minecraft:classic")
                .to_owned();
            v.push(var);
            v.push(snd);
        }
        S::Frog => {
            let var = slots
                .and_then(|sp| sp.frog_variant())
                .and_then(|r| variants.frog.id(r))
                .unwrap_or("minecraft:temperate")
                .to_owned();
            v.push(var);
        }
        S::ZombieNautilus => {
            let var = slots
                .and_then(|sp| sp.zombie_nautilus_variant())
                .and_then(|r| variants.zombie_nautilus.id(r))
                .unwrap_or("minecraft:temperate")
                .to_owned();
            v.push(var);
        }
        S::Sheep => v.push(DYE_NAMES[m.extra.color as usize & 15].into()),
        S::Horse => v.push(format!(
            "{}/{}",
            HORSE[m.extra.variant as usize % 7],
            MARKINGS[m.extra.variant2 as usize % 5]
        )),
        S::Llama | S::TraderLlama => v.push(format!(
            "{}/{}",
            sunrise_client::mobs::llama::VARIANTS[m.extra.variant as usize % 4],
            m.extra.variant2
        )),
        S::SkeletonHorse => v.push(format!("trap={}", m.extra.trap)),
        S::Fox => v.push(if m.extra.variant == 1 { "snow" } else { "red" }.into()),
        S::Rabbit => v.push(RABBITS[m.extra.variant as usize % 6].into()),
        S::Parrot => v.push(PARROTS[m.extra.variant as usize % 5].into()),
        S::Axolotl => v.push(AXOLOTLS[m.extra.variant as usize % 5].into()),
        S::TropicalFish => {
            let p = u32::from(m.extra.variant);
            let pattern = if p < 6 { p << 8 } else { 1 | (p - 6) << 8 };
            let packed = (pattern & 0xFFFF)
                | (u32::from(m.extra.variant2) & 0xFF) << 16
                | (u32::from(m.extra.variant3) & 0xFF) << 24;
            v.push((packed as i32).to_string());
        }
        S::Salmon => v.push(SALMON[m.extra.variant as usize % 3].into()),
        S::Panda => v.push(format!(
            "{}/{}",
            GENES[m.extra.variant as usize % 7],
            GENES[m.extra.variant2 as usize % 7]
        )),
        S::Goat => {
            let goat = slots.expect("a goat has species slots");
            let [left, right] = goat.horns().expect("a goat has horns");
            v.push(format!(
                "scream={} horns={left},{right}",
                goat.screaming().expect("a goat has screaming")
            ));
        }
        S::Slime | S::MagmaCube | S::SulfurCube => v.push(format!("size={}", m.extra.size.max(1))),
        S::Villager => v.push(format!(
            "minecraft:{}/minecraft:{}/{}",
            VILLAGER_TYPES[m.extra.variant as usize % 7],
            sunrise_client::mobs::villager::profession(m.extra.profession.index().unwrap_or(0)).id,
            m.extra.villager_level.max(1)
        )),
        S::ZombieVillager => v.push(format!(
            "minecraft:{}/{}",
            VILLAGER_TYPES[m.extra.variant as usize % 7],
            m.extra.villager_level.max(1)
        )),
        S::Phantom => v.push(format!("size={}", m.extra.size)),
        S::Turtle => v.push(format!(
            "home={}",
            m.extra
                .home
                .map_or("-".into(), |h| format!("{},{},{}", h[0], h[1], h[2]))
        )),
        S::Dolphin => v.push(format!("air={}", synced.air())),
        _ => {}
    }
    if matches!(
        s,
        S::Zombie | S::Husk | S::Drowned | S::ZombieVillager | S::ZombifiedPiglin
    ) {
        v.push(format!("doors={}", m.extra.can_break_doors));
    }
    if sunrise_client::mobs::raider::is_raider(s) {
        let st = sunrise_client::mobs::raider::state(m);
        v.push(format!(
            "leader={} patrolling={}",
            st.is_some_and(|s| s.patrol_leader),
            st.is_some_and(|s| s.patrolling)
        ));
        v.push(format!("raid={}", st.is_some_and(|s| s.can_join_raid)));
    }
    if s == S::Strider {
        v.push(format!("saddled={}", m.extra.saddled()));
    }
}

fn describe(
    id: u32,
    m: &Mob,
    synced: &MobSyncedWork,
    all: &[(EntityBase, Mob, MobSyncedWork)],
    rides: &[sunrise_client::mobs::finalize::PendingRide],
    variants: &sunrise_client::mobs::variants::VariantTables,
) -> String {
    let mut t = vec![m.kind.id.clone()];
    let vehicle = rides
        .iter()
        .rev()
        .find(|r| r.rider == id)
        .and_then(|r| all.iter().position(|(b, _, _)| b.id.get() == r.vehicle))
        .map_or("-".to_owned(), |i| i.to_string());
    t.push(format!("veh={vehicle}"));
    if finalize::ageable(m.species()) {
        t.push(format!("age={}", m.extra.age));
    } else {
        t.push(format!("baby={}", m.is_baby()));
    }
    t.push(format!("hp={}", hex32(synced.health())));
    t.push(format!("lh={}", synced.left_handed()));
    t.push(format!("loot={}", m.can_pick_up_loot()));
    t.push(format!("persist={}", m.persistent));
    let mut eq = Vec::new();
    for (slot, name) in finalize::SLOT_NAMES.iter().enumerate() {
        let Some(id) = finalize::item(m, slot) else {
            continue;
        };
        let mut text = id.to_string();
        let g = match slot {
            0 => Some(gear::MAIN),
            1 => Some(gear::OFF),
            2 => Some(gear::FEET),
            3 => Some(gear::LEGS),
            4 => Some(gear::CHEST),
            5 => Some(gear::HEAD),
            _ => None,
        };
        if let (Some(g), Some(levels)) = (g, gear::gear(m)) {
            let mut list: Vec<String> = levels.slots[g]
                .iter()
                .map(|(e, l)| format!("{e}={l}"))
                .collect();
            list.sort();
            if !list.is_empty() {
                let _ = write!(text, "[{}]", list.join(","));
            }
        }
        // The ominous banner's components, read from the stack the mob wears.
        if slot == 5
            && m.extra
                .slot_stack(sunrise_items::equipment::HEAD)
                .and_then(|s| s.data())
                .is_some_and(|d| d.ominous_banner)
        {
            text.push_str("*4");
        }
        eq.push(format!("{name}:{text}"));
    }
    t.push(format!(
        "eq={}",
        if eq.is_empty() {
            "-".into()
        } else {
            eq.join(";")
        }
    ));
    let drops: Vec<String> = finalize::SLOT_NAMES
        .iter()
        .enumerate()
        .filter_map(|(i, name)| {
            let d = finalize::stored_drop_chance(m, i);
            (d != 0.085).then(|| format!("{name}:{}", hex32(d)))
        })
        .collect();
    t.push(format!(
        "drop={}",
        if drops.is_empty() {
            "-".into()
        } else {
            drops.join(";")
        }
    ));
    let attrs: Vec<String> = [
        Attr::MaxHealth,
        Attr::MovementSpeed,
        Attr::FollowRange,
        Attr::AttackDamage,
        Attr::KnockbackResistance,
        Attr::SpawnReinforcements,
        Attr::JumpStrength,
    ]
    .into_iter()
    .filter(|a| finalize::default_value(m, *a).is_some())
    .map(|a| format!("{}:{}", a.name(), hex64(finalize::value(m, a))))
    .collect();
    t.push(format!("a={}", attrs.join(",")));
    let mut fx: Vec<String> = m
        .extra
        .effects
        .iter()
        .map(|effect| format!("{}:{}:{}", effect.id, effect.amplifier, effect.duration))
        .collect();
    fx.sort();
    t.push(format!(
        "fx={}",
        if fx.is_empty() {
            "-".into()
        } else {
            fx.join(",")
        }
    ));
    let mem: Vec<String> = MEMORIES
        .iter()
        .filter_map(|name| {
            let (_, value, ttl) = m.extra.memories.iter().find(|x| x.0 == *name)?;
            let text = match *name {
                "hunted_recently" => "true".to_owned(),
                "dig_cooldown" | "is_emerging" => "INSTANCE".to_owned(),
                "home" => m
                    .extra
                    .home
                    .map_or("-".into(), |h| format!("{},{},{}", h[0], h[1], h[2])),
                _ => value.to_string(),
            };
            Some(format!("{name}:{text}:{ttl}"))
        })
        .collect();
    if !mem.is_empty() {
        t.push(format!("mem={}", mem.join(",")));
    }
    let mut v = Vec::new();
    variant(m, synced, variants, &mut v);
    if !v.is_empty() {
        t.push(format!("v={}", v.join(" ").replace(' ', "_")));
    }
    t.join(" ")
}

pub fn main() -> sunrise_client::Result<()> {
    let args: Vec<String> = crate::args().collect();
    let root = Path::new(
        args.get(1)
            .ok_or("usage: finalize_spawn_fixture RESOURCES INPUT OUTPUT HALLOWEEN")?,
    );
    let input = fs::read_to_string(args.get(2).ok_or("missing INPUT")?)?;
    let halloween = args.get(4).is_some_and(|h| h == "true");
    let assets = Assets::load(root)?;
    let facts = BlockFacts::load(root, assets.registry)?;
    let mob_data = MobData::load(
        &sunrise_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        facts.states.len(),
    )?;
    let defaults = sunrise_world::item_defaults::read(root)?;
    let items = Items::tags_only(root, &PackOverlay::NONE, &defaults)?;
    let enchantments = Enchantments::load(root, &defaults)?;
    let types = MobTypes::load(root)?;
    let structure_tags =
        sunrise_client::items::load_tags(root, "worldgen/structure", &PackOverlay::NONE)
            .unwrap_or_default();
    let variants = sunrise_client::mobs::variants::VariantTables::load_prepared(root);
    let camel = &types.types["minecraft:camel_husk"];
    let camel_husk_size = (camel.width as f32, camel.height as f32);
    let mut out = format!("halloween {halloween}\n");
    for line in input.lines().filter(|l| !l.trim().is_empty()) {
        let mut c: HashMap<&str, &str> = HashMap::new();
        let mut name = "";
        for token in line.split_whitespace() {
            match token.split_once('=') {
                Some((k, v)) => {
                    c.insert(k, v);
                }
                None => name = token,
            }
        }
        let get =
            |k: &str, d: &'static str| -> String { c.get(k).copied().unwrap_or(d).to_owned() };
        let p: Vec<f64> = get("pos", "0,0,0")
            .split(',')
            .map(|x| x.parse().unwrap_or(0.0))
            .collect();
        let pos = Vec3::new(p[0], p[1], p[2]);
        let block = [
            p[0].floor() as i32,
            p[1].floor() as i32,
            p[2].floor() as i32,
        ];
        let base = match get("difficulty", "normal").as_str() {
            "peaceful" => 0,
            "easy" => 1,
            "hard" => 3,
            _ => 2,
        };
        let phase: usize = get("phase", "0").parse().unwrap_or(0);
        let time: i64 = get("time", "0").parse().unwrap_or(0);
        let inhabited: i64 = get("inhabited", "0").parse().unwrap_or(0);
        let difficulty = LocalDifficulty::new(
            base,
            time,
            inhabited,
            sunrise_client::mobs::spawning::MOON_BRIGHTNESS[phase & 7],
        );
        let mut level = Level {
            types: &types,
            data: &mob_data,
            structure_tags: &structure_tags,
            variants: &variants,
            enchantments: &enchantments,
            items: &items,
            camel_husk_size,
            biome: get("biome", "minecraft:plains"),
            structure: c.get("structure").map(|s| {
                (
                    (*s).to_owned(),
                    [
                        block[0] - 8,
                        block[1] - 8,
                        block[2] - 8,
                        block[0] + 8,
                        block[1] + 8,
                        block[2] + 8,
                    ],
                )
            }),
            phase,
            monsters: get("monsters", "1") != "0",
            peaceful: base == 0,
            time,
            halloween,
            roof: c
                .get("roof")
                .and_then(|r| r.parse::<i32>().ok())
                .map(|r| block[1] + r),
            eseed: get("eseed", "0").parse().unwrap_or(0),
            created: 0,
            chickens: Vec::new(),
            rides: Vec::new(),
        };
        let mut all: Vec<(EntityBase, Mob, MobSyncedWork)> = Vec::new();
        let mut all_rides = Vec::new();
        let chickens: usize = get("chickens", "0").parse().unwrap_or(0);
        for i in 0..chickens {
            if let Some((base, _, chicken, synced)) =
                level.create("minecraft:chicken", Reason::Load)
            {
                let base = placed(&base, Vec3::new(pos.x + i as f64, pos.y, pos.z));
                level.chickens.push((base.id, chicken.bounds(&base), false));
                all.push((base, chicken, synced));
            }
        }
        let kind = get("type", "minecraft:pig");
        let reason = reason_named(&get("reason", "NATURAL"));
        let pack: usize = get("pack", "1").parse().unwrap_or(1);
        let mut random = LegacyRandom::new(get("seed", "0").parse().unwrap_or(0));
        let mut group = None;
        for _ in 0..pack {
            let Some((base, _, mut mob, mut synced)) = level.create(&kind, reason) else {
                break;
            };
            let mut base = placed(&base, pos);
            let mut cold = ColdBase::default();
            mob.set_server_old_pos(pos);
            let mut cx = Ctx {
                level: &mut level,
                random: &mut random,
                difficulty,
                created: Vec::new(),
                rides: Vec::new(),
                jockey_rider: None,
            };
            group = finalize::finalize(
                &mut cx,
                &mut base,
                &mut cold,
                &mut mob,
                &mut synced,
                reason,
                group,
            );
            let created = std::mem::take(&mut cx.created);
            all_rides.extend(cx.rides);
            all.push((base, mob, synced));
            all.extend(created.into_iter().map(|(b, _, m, s)| (b, m, s)));
        }
        for chicken in std::mem::take(&mut level.rides) {
            if let Some((_, c, _)) = all.iter_mut().find(|(b, _, _)| b.id.get() == chicken.get()) {
                c.extra.jockey = true;
            }
        }
        all.sort_by_key(|(b, _, _)| b.id.get());
        let mut parts: Vec<String> = all
            .iter()
            .map(|(b, m, s)| describe(b.id.get(), m, s, &all, &all_rides, &variants))
            .collect();
        for (_, m, _) in &mut all {
            parts.push(format!("rng {}", m.random.next_long()));
        }
        parts.push(format!("next {}", random.next_long()));
        let _ = writeln!(out, "{name} {}", parts.join(" | "));
    }
    fs::write(args.get(3).ok_or("missing OUTPUT")?, out)?;
    Ok(())
}

/// `EntitySpawnReason` by its vanilla constant name; an unknown name is `NATURAL`.
fn reason_named(name: &str) -> Reason {
    match name {
        "CHUNK_GENERATION" => Reason::ChunkGeneration,
        "SPAWNER" => Reason::Spawner,
        "STRUCTURE" => Reason::Structure,
        "BREEDING" => Reason::Breeding,
        "MOB_SUMMONED" => Reason::MobSummoned,
        "JOCKEY" => Reason::Jockey,
        "EVENT" => Reason::Event,
        "CONVERSION" => Reason::Conversion,
        "REINFORCEMENT" => Reason::Reinforcement,
        "TRIGGERED" => Reason::Triggered,
        "BUCKET" => Reason::Bucket,
        "SPAWN_ITEM_USE" => Reason::SpawnItemUse,
        "COMMAND" => Reason::Command,
        "DISPENSER" => Reason::Dispenser,
        "PATROL" => Reason::Patrol,
        "TRIAL_SPAWNER" => Reason::TrialSpawner,
        "LOAD" => Reason::Load,
        "DIMENSION_TRAVEL" => Reason::DimensionTravel,
        _ => Reason::Natural,
    }
}
