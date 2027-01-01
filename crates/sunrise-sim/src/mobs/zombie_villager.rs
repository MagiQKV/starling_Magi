//! Zombie villagers (`ZombieVillager`): the cure started by a golden apple on
//! a weakened one, the conversion clock that iron bars and beds speed up, and
//! the saved fields. Turning villagers into zombie villagers and back is done
//! by the game (`game/mobs/zombie_villagers.rs`), which owns entity creation.
use super::{Mob, MobEvent, MobSyncedRef, MobSyncedWork, MobWorld, Species, goals::Cx, villager};
use crate::store::base::EntityBase;
use sunrise_core::nbt::Tag;
use sunrise_core::random::RandomSource;

/// `VILLAGER_CONVERSION_WAIT_MIN` and the width of the random range.
pub const WAIT_MIN: i32 = 3600;
pub const WAIT_SPREAD: i32 = 2401;
/// `MAX_SPECIAL_BLOCKS_COUNT` and `SPECIAL_BLOCK_RADIUS`.
const MAX_SPECIAL_BLOCKS: i32 = 14;
const RADIUS: i32 = 4;
const SPEEDS_UP_CURING: &str = "minecraft:speeds_up_zombie_villager_curing";

/// A cure under way: ticks left and the player who started it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cure {
    pub time: i32,
    pub starter: Option<[i32; 4]>,
}

pub fn cure(m: &Mob) -> Option<&Cure> {
    villager::ext(m).and_then(|e| e.cure.as_ref())
}
/// `ZombieVillager.handleEntityEvent(16)`: the client's cure sound.
pub fn cure_sound(m: &mut Mob, base: &EntityBase, synced: MobSyncedRef<'_>) -> Option<MobEvent> {
    if m.species() != Species::ZombieVillager || synced.silent() {
        return None;
    }
    let volume = 1.0 + m.random.next_float();
    let pitch = m.random.next_float() * 0.7 + 0.3;
    let p = base.position();
    Some(MobEvent::Sound(
        "entity.zombie_villager.cure",
        [p.x, m.eye_y(base), p.z],
        volume,
        pitch,
    ))
}
/// `ZombieVillager.DATA_CONVERTING_ID` on a client: only `is_converting`
/// (the cure's shaking) reads the cure, so its time does not matter.
pub fn set_converting(m: &mut Mob, on: bool) {
    villager::ext_mut(m).cure = on.then_some(Cure {
        time: 0,
        starter: None,
    });
}
pub fn is_converting(m: &Mob) -> bool {
    m.species() == Species::ZombieVillager && cure(m).is_some()
}
/// `removeWhenFarAway`: curing ones and those with experience stay.
pub fn keeps_alive(m: &Mob) -> bool {
    m.species() == Species::ZombieVillager
        && (is_converting(m) || m.extra.trade.as_ref().is_some_and(|t| t.xp != 0))
}

/// `ZombieVillager.startConverting`: weakness gives way to strength for the
/// length of the cure and the cure sound plays (entity event 16).
pub fn start_converting(
    m: &mut Mob,
    base: &EntityBase,
    synced: &mut MobSyncedWork,
    starter: Option<[i32; 4]>,
    time: i32,
    events: &mut Vec<MobEvent>,
) {
    villager::ext_mut(m).cure = Some(Cure { time, starter });
    m.retain_effects(synced, |e| e.id != "minecraft:weakness");
    // Strength amplifier: min(difficulty id - 1, 0), always 0 with monsters.
    m.add_effect(synced, "minecraft:strength", time, 0);
    let p = base.position();
    events.push(MobEvent::EntityEvent {
        mob: base.id.get(),
        event: 16,
        at: [p.x, p.y, p.z],
    });
}

/// `getConversionProgress`: 1 per tick, plus a chance per nearby iron bars or
/// bed (up to 14 of them) found on one tick in a hundred.
fn progress(m: &mut Mob, base: &EntityBase, w: &MobWorld) -> i32 {
    let mut amount = 1;
    if m.random.next_float() < 0.01 {
        let mut special = 0;
        // `(int) getX()` truncates toward zero.
        let p = base.position();
        let (bx, by, bz) = (p.x as i32, p.y as i32, p.z as i32);
        'scan: for x in bx - RADIUS..bx + RADIUS {
            for y in by - RADIUS..by + RADIUS {
                for z in bz - RADIUS..bz + RADIUS {
                    if special >= MAX_SPECIAL_BLOCKS {
                        break 'scan;
                    }
                    if w.has_tag(SPEEDS_UP_CURING, w.block_name(x, y, z)) {
                        if m.random.next_float() < 0.3 {
                            amount += 1;
                        }
                        special += 1;
                    }
                }
            }
        }
    }
    amount
}

/// `ZombieVillager.tick`: count the cure down, finishing it at zero.
pub fn step(m: &mut Mob, cx: &mut Cx) {
    if !cx.synced.read().alive() || !is_converting(m) {
        return;
    }
    let amount = progress(m, cx.base, cx.w);
    let Some(c) = villager::ext_mut(m).cure.as_mut() else {
        return;
    };
    c.time -= amount;
    if c.time <= 0 {
        cx.events.push(MobEvent::CureZombieVillager {
            mob: cx.base.id.get(),
        });
    }
}

/// `ConversionTime` (-1: not converting) and `ConversionPlayer`.
fn put_cure(map: &mut crate::entity_nbt::EntityTagWriter, cure: Option<Cure>) {
    map.insert(
        "ConversionTime".into(),
        Tag::Int(cure.map_or(-1, |c| c.time)),
    );
    if let Some(starter) = cure.and_then(|c| c.starter) {
        map.insert("ConversionPlayer".into(), Tag::IntArray(starter.to_vec()));
    }
}
fn parse_cure(tag: &Tag) -> Option<Cure> {
    let time = match tag.get("ConversionTime") {
        Some(Tag::Int(v)) => *v,
        _ => -1,
    };
    (time != -1).then(|| Cure {
        time,
        starter: crate::save::uuid_from_tag(tag.get("ConversionPlayer")),
    })
}
/// `ZombieVillager.initializeZombieVillagerData`: one
/// `VILLAGER_PROFESSION.getRandom` (15 of them) from the entity's own random.
/// The constructor makes that draw, so it advances the mob's random like
/// vanilla's does, and a finalized save with no `VillagerData` makes it again.
pub fn constructor_profession(m: &mut Mob) -> u8 {
    m.random.next_int_bound(15).unwrap_or(0) as u8
}

/// The own-random draws of a fresh entity's construction, in vanilla's order:
/// `Entity.<init>` takes the UUID's two draws, calls `defineSynchedData` last
/// (this kind's profession) and only then runs `LivingEntity`'s yaw, which
/// every spawn path replaces. The yaw is drawn here rather than in
/// `living_random` so that the profession lands between the two.
pub fn constructor_draws(m: &mut Mob) {
    if m.species() == Species::ZombieVillager {
        m.extra.profession =
            super::villager::ProfessionState::from_index(constructor_profession(m));
    }
    let _yaw = m.random.next_float();
    // `LivingEntity.<init>` makes the brain right after the yaw.
    super::piglin::brain_sensor_draws(m);
}
/// The subclass fields after `Zombie.addAdditionalSaveData` and `VillagerData`.
pub fn write_nbt(
    m: &Mob,
    map: &mut crate::entity_nbt::EntityTagWriter,
    items: &crate::items::Items,
) {
    let finalized = villager::ext(m).is_some_and(|e| e.data_finalized);
    map.insert(
        "VillagerDataFinalized".into(),
        Tag::Byte(i8::from(finalized)),
    );
    crate::entity_nbt::put_offers(map, m, items);
    if let Some(e) = villager::ext(m)
        && !e.gossips.is_empty()
    {
        map.insert("Gossips".into(), e.gossips.to_nbt());
    }
    put_cure(map, cure(m).copied());
    let xp = m.extra.trade.as_deref().map_or(0, |t| t.xp);
    map.insert("Xp".into(), Tag::Int(xp));
}
/// `ZombieVillager.readAdditionalSaveData`: a save with neither
/// `VillagerDataFinalized` nor `VillagerData` keeps the constructor's random
/// profession and stays unfinalized.
pub fn read_nbt(m: &mut Mob, base: &EntityBase, synced: &mut MobSyncedWork, tag: &Tag) {
    let saved = tag.get("VillagerData").is_some();
    let finalized = saved || crate::entity_nbt::flag(tag, "VillagerDataFinalized");
    // `readAdditionalSaveData` redraws only for a finalized save that carries
    // no `VillagerData` (`orElseGet(initializeZombieVillagerData)`); every
    // other save keeps the profession the constructor drew.
    if finalized && !saved {
        m.extra.profession =
            super::villager::ProfessionState::from_index(constructor_profession(m));
    }
    let cure = parse_cure(tag);
    let e = villager::ext_mut(m);
    e.data_finalized = finalized;
    e.cure = None;
    e.gossips = tag
        .get("Gossips")
        .map(crate::gossip::Gossips::from_nbt)
        .unwrap_or_default();
    // Vanilla calls `startConverting` from the load itself (strength replaces
    // weakness); the entity event has no viewer yet, so it is dropped.
    if let Some(c) = cure {
        start_converting(m, base, synced, c.starter, c.time, &mut Vec::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::{geometry::Vec3, random::LegacyRandom};

    fn kind() -> std::sync::Arc<super::super::MobType> {
        let mut kind = super::super::sensor_scan_tests::kind();
        let data = std::sync::Arc::make_mut(&mut kind);
        data.id = "minecraft:zombie_villager".into();
        data.species = Species::ZombieVillager;
        data.eye_height = 1.5;
        kind
    }

    fn zombie_villager() -> crate::mobs::TestMob {
        let mut m = crate::mobs::TestMob::new(42, kind(), Vec3::new(1.25, 2.0, 3.75), 0.0);
        m.random.set_seed(0);
        m
    }

    fn seeded(seed: i64, position: Vec3) -> crate::mobs::TestMob {
        let kind = kind();
        let base = EntityBase::new(
            mod_api::EntityId::new(1).unwrap(),
            kind.type_key,
            [0; 4],
            position,
            crate::store::base::DEFAULT_MAX_AIR,
        );
        let mob = Mob::with_random(kind, 0.0, LegacyRandom::new(seed));
        let synced = crate::mobs::MobSyncedWork::for_mob(&mob, None);
        crate::mobs::TestMob { mob, base, synced }
    }

    /// `ZombieVillager.defineSynchedData` draws the profession from the
    /// entity's own random, once, at construction (#14857). The expected
    /// values are `java.util.Random(seed).nextInt(15)`, worked out from Java's
    /// algorithm rather than from `LegacyRandom`.
    #[test]
    fn a_zombie_villager_draws_its_profession_at_construction() {
        for (seed, first) in [(1, 0), (42, 5), (12345, 1)] {
            let mut after = LegacyRandom::new(seed);
            let _ = after.next_int_bound(15);
            // `LivingEntity`'s yaw, drawn after `defineSynchedData`.
            let _ = after.next_float();
            let m = seeded(seed, Vec3::ZERO);
            assert_eq!(
                i32::from(m.extra.profession.index().unwrap()),
                first,
                "seed {seed}"
            );
            // That one draw and no other: the mob's random sits where
            // vanilla's does after `initializeZombieVillagerData`.
            assert_eq!(m.random.state(), after.state(), "seed {seed}");
        }
    }

    /// `readAdditionalSaveData` redraws the profession only for a finalized
    /// save that carries no `VillagerData`; a plain save keeps the
    /// constructor's draw and leaves the mob's random where it was.
    #[test]
    fn only_a_finalized_save_without_villager_data_redraws_the_profession() {
        let load = |m: &mut crate::mobs::TestMob, snbt: &str| {
            let tag = sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
            read_nbt(&mut m.mob, &m.base, &mut m.synced, &tag);
        };
        // Seed 42: the constructor's draw is 5, its second draw 3.
        let mut kept = seeded(42, Vec3::ZERO);
        let before = kept.random.state();
        load(&mut kept, "{}");
        assert_eq!(kept.extra.profession.index(), Some(5));
        assert_eq!(kept.random.state(), before);
        let mut redrawn = seeded(42, Vec3::ZERO);
        load(&mut redrawn, "{VillagerDataFinalized:1b}");
        assert_eq!(redrawn.extra.profession.index(), Some(3));
    }

    #[test]
    fn loading_a_cure_starts_converting() {
        let mut m = zombie_villager();
        m.mob
            .add_effect(&mut m.synced, "minecraft:weakness", 400, 0);
        let mut map = sunrise_core::nbt::Compound::new();
        map.insert("ConversionTime".into(), Tag::Int(7));
        read_nbt(&mut m.mob, &m.base, &mut m.synced, &Tag::Compound(map));
        assert!(is_converting(&m));
        assert!(m.extra.effects.iter().all(|e| e.id != "minecraft:weakness"));
        assert!(
            m.extra
                .effects
                .iter()
                .any(|e| e.id == "minecraft:strength" && e.duration == 7)
        );
    }
    #[test]
    fn a_cure_round_trips_through_nbt() {
        let cure = Cure {
            time: 4200,
            starter: Some([1, 2, 3, 4]),
        };
        let mut map = crate::entity_nbt::EntityTagWriter::new(None);
        put_cure(&mut map, Some(cure));
        assert_eq!(parse_cure(&map.finish()), Some(cure));
    }
    /// `ZombieVillager.tick` counts the cure down before `Zombie.tick`,
    /// whatever the AI: a `NoAI` zombie villager finishes curing too (#3429).
    #[test]
    fn a_no_ai_zombie_villager_still_cures() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        if !root.join("entity-types.json").exists()
            || !root.join("movement-properties.nbt").exists()
        {
            return;
        }
        let assets = crate::assets::Assets::load(&root).unwrap();
        let registry = assets.registry;
        let facts = crate::blocks::BlockFacts::load(&root, registry).unwrap();
        let motion = crate::motion::MotionResources::load(&root, &assets).unwrap();
        let data = super::super::MobData::load(
            &sunrise_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
            facts.states.len(),
        )
        .unwrap();
        let types = super::super::MobTypes::load(&root).unwrap();
        let biomes = crate::biome::Biomes::load(
            &sunrise_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )
        .unwrap();
        let defaults = sunrise_world::item_defaults::read(&root).unwrap();
        let items = crate::items::Items::load(
            &root,
            registry,
            &facts,
            &sunrise_world::loot::PackOverlay::NONE,
            &defaults,
        )
        .unwrap();
        let collision = std::sync::Arc::new(crate::collisions::load(&root, registry).unwrap());
        let suffocation =
            crate::mobs::suffocation::bind(collision.clone(), &motion.causes_suffocation).unwrap();
        let air = registry.default_state("minecraft:air").unwrap();
        let world = crate::world::World::new(air, 0);
        let lid_openers = std::collections::HashMap::new();
        let board = crate::scoreboard::Scoreboard::default();
        let w = MobWorld {
            side: crate::motion::dry_side(),
            variant_tables: None,
            mob_maps: crate::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
            goal_host: None,
            live_mobs: None,
            teams: crate::mobs::TeamsView::new(&board, &crate::mobs::teams::NoActors),
            professions: crate::mobs::villager::profession_table(),
            loop_context: crate::test_resources::server_loop_context(),
            world: &world,
            chunk_cursor: None,
            registry,
            facts: &facts,
            fluid_tables: &motion.fluids,
            attributes: motion.attributes(),
            movement: &motion.blocks,
            collision: &collision,
            suffocation: &suffocation,
            data: &data,
            player: None,
            player_identity: None,
            player_selection: None,
            controlling_player_movement: None,
            nearest_player: None,
            others: &[],
            dragon: None,
            armor_stands: None,
            leash_boats: &[],
            who_lookup: None,
            others_grid: None,
            others_index: None,
            passenger_objects: &[],
            rides: &crate::mobs::EmptyRides,
            others_villagers: None,
            others_solid: None,
            daylight: true,
            monsters_burn: false,
            env: crate::mobs::world::MobEnv {
                sky_darken: 0,
                bees_stay_in_hive: false,
                inputs: None,
            },
            game_time: 1000,
            day_time: 18000,
            raining: false,
            thundering: false,
            level: sunrise_core::LevelKey::OVERWORLD,
            block_tags: &items.block_tags,
            block_tag_flags: items.block_tag_flags.bits(),
            landing: &motion.landing,
            biomes: &biomes,
            mob_griefing: true,
            universal_anger: false,
            pvp: false,
            mob_drops: true,
            max_entity_cramming: 24,
            difficulty: super::super::spawning::LocalDifficulty::new(2, 18000, 0, 0.0),
            dimension_type: sunrise_world::dimension_type::DimensionFacts::overworld(),
            world_seed: 0,
            sea_level: 63,
            items: Some(&items),
            lid_openers: &lid_openers,
            mod_effects: None,
            mob_hooks: None,
            asks_animal_tame: false,
            asks_living_destroy_block: false,
            asks_baby_spawn: false,
            border: None,
            section_writer: None,
            trading_players: None,
            tags: None,
        };
        for no_ai in [false, true] {
            let kind = std::sync::Arc::new(types.types["minecraft:zombie_villager"].clone());
            let mut m = crate::mobs::TestMob::new(
                1,
                kind,
                sunrise_core::geometry::Vec3::new(0.5, 0.0, 0.5),
                0.0,
            );
            m.persistent = true;
            m.synced.set_no_ai(no_ai);
            start_converting(&mut m.mob, &m.base, &mut m.synced, None, 3, &mut Vec::new());
            let mut test_level = crate::health::TestLevel::new(0);
            let level = &mut test_level.level();
            let mut ticks = 0;
            while ticks < 10 {
                let mut events = Vec::new();
                m.mob
                    .tick(&mut m.base, &mut m.synced, &w, level, &mut events);
                ticks += 1;
                if events
                    .iter()
                    .any(|e| matches!(e, MobEvent::CureZombieVillager { mob: 1 }))
                {
                    break;
                }
            }
            assert!(
                ticks <= 3,
                "no_ai={no_ai}: the cure must finish within its 3 ticks, took {ticks}"
            );
        }
    }
    #[test]
    fn no_cure_saves_minus_one() {
        let mut map = crate::entity_nbt::EntityTagWriter::new(None);
        put_cure(&mut map, None);
        let tag = map.finish();
        assert_eq!(tag.get("ConversionTime"), Some(&Tag::Int(-1)));
        assert_eq!(parse_cure(&tag), None);
    }

    #[test]
    fn starting_a_cure_broadcasts_even_when_silent_without_drawing_sound_randomness() {
        for silent in [false, true] {
            let mut m = zombie_villager();
            m.synced.set_silent(silent);
            m.add_effect("minecraft:weakness", 100, 0);
            let mut random = m.random.clone();
            let starter = Some([1, 2, 3, 4]);
            let mut events = Vec::new();

            start_converting(
                &mut m.mob,
                &m.base,
                &mut m.synced,
                starter,
                4000,
                &mut events,
            );

            assert_eq!(
                cure(&m),
                Some(&Cure {
                    time: 4000,
                    starter
                })
            );
            assert!(!m.has_effect("minecraft:weakness"));
            assert!(m.extra.effects.contains(&crate::mobs::StoredEffect::new(
                "minecraft:strength",
                4000,
                0
            )));
            assert_eq!(events.len(), 1);
            let MobEvent::EntityEvent { mob, event, at } = events[0] else {
                panic!("Starting a cure must broadcast an entity event");
            };
            assert_eq!((mob, event, at), (42, 16, [1.25, 2.0, 3.75]));
            assert_eq!(m.random.next_long(), random.next_long());
        }
    }

    #[test]
    fn cure_sound_draws_volume_before_pitch_at_eye_height() {
        let mut m = zombie_villager();
        let Some(MobEvent::Sound(name, at, volume, pitch)) =
            cure_sound(&mut m.mob, &m.base, m.synced.read())
        else {
            panic!("A non-silent zombie villager must play the cure sound");
        };
        assert_eq!(name, "entity.zombie_villager.cure");
        assert_eq!(at, [1.25, 3.5, 3.75]);
        // The first two java.util.Random(0) floats, volume before pitch.
        assert_eq!(volume.to_bits(), 0x3fdd_905a);
        assert_eq!(pitch.to_bits(), 0x3f61_cb52);
        assert_eq!(m.random.next_float().to_bits(), 0x3e76_4f2c);
    }

    #[test]
    fn silent_or_other_mobs_do_not_play_the_cure_sound_or_draw_randomness() {
        let mut silent = zombie_villager();
        silent.synced.set_silent(true);
        let other =
            crate::mobs::TestMob::new(43, super::super::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        for mut m in [silent, other] {
            let mut random = m.random.clone();
            assert!(cure_sound(&mut m.mob, &m.base, m.synced.read()).is_none());
            assert_eq!(m.random.next_long(), random.next_long());
        }
    }
}
