use super::*;
use crate::game::api_values::{block_state, install_parts, resolve_block_definitions};
use mod_api::{
    BlockPart, CanSurviveEvent, CanSustainPlantEvent, Hooks, MayPlaceOnEvent, ModEntry, Mods,
    Registrar, RegistrationContext,
};
use native_worldgen_parts::{Publisher, publishing};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::{Direction, VoxelShape};
use sunrise_world::fluid::{FluidKind, FluidState as EngineFluid};
use sunrise_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};
use sunrise_world::native_survival_hooks::SurvivalHookMask;

const AIR: EngineState = EngineState(0);
const SAND: EngineState = EngineState(1);
const DIRT: EngineState = EngineState(2);
const STONE: EngineState = EngineState(3);
const DANDELION: EngineState = EngineState(4);
const POPPY: EngineState = EngineState(5);
const CACTUS: EngineState = EngineState(6);
const FACTS: &str = r#"{"defaults":{"minecraft:air":0,"minecraft:sand":1,"minecraft:dirt":2,"minecraft:stone":3,"minecraft:dandelion":4,"minecraft:poppy":5,"minecraft:cactus":6},"states":[["a",true,false,"","minecraft:air"],["s",false,false,"","minecraft:sand"],["s",false,false,"","minecraft:dirt"],["s",false,false,"","minecraft:stone"],["p",false,false,"","minecraft:dandelion"],["p",false,false,"","minecraft:poppy"],["p",false,false,"","minecraft:cactus"]]}"#;
const POS: [i32; 3] = [3, 64, 5];
const BELOW: [i32; 3] = [3, 63, 5];

/// One block at `BELOW` in the Nether, air around it.
struct Region(&'static BlockRegistry, EngineState);
impl SurvivalRead for Region {
    fn registry(&self) -> &'static BlockRegistry {
        self.0
    }
    fn level_key(&self) -> Option<LevelKey> {
        Some(LevelKey::NETHER)
    }
    fn block_state(&self, pos: [i32; 3]) -> Option<EngineState> {
        self.is_loaded(pos)
            .then_some(if pos == BELOW { self.1 } else { AIR })
    }
    fn fluid_state(&self, pos: [i32; 3]) -> Option<EngineFluid> {
        self.is_loaded(pos).then_some(EngineFluid::EMPTY)
    }
    fn fluid_in_tag(&self, _: &str, _: FluidKind) -> bool {
        false
    }
    fn is_loaded(&self, pos: [i32; 3]) -> bool {
        pos[0].abs() < 16 && pos[2].abs() < 16
    }
    fn build_height(&self) -> (i32, i32) {
        (0, 128)
    }
    fn face_sturdy(&self, pos: [i32; 3], _: Direction, _: EngineSupport) -> Option<bool> {
        Some(pos == BELOW)
    }
    fn collision_shape(&self, _: [i32; 3]) -> Option<VoxelShape> {
        None
    }
}

fn server(level: LevelSide<'_>) -> &dyn LevelHost {
    match level {
        LevelSide::Server(level) => level,
        LevelSide::Client(_) => panic!("world generation is a server's"),
    }
}

/// A dandelion that also stands on sand, and leaves any other ground to its own rule.
struct OnSand;
#[mod_api::sunrise_part]
impl BlockPart for OnSand {
    fn may_place_on(&self, level: LevelSide<'_>, event: &mut MayPlaceOnEvent) -> Option<bool> {
        let level = server(level);
        assert_eq!(event.ground_pos, block_pos(BELOW));
        (level.state_block(event.ground) == Some("minecraft:sand")).then_some(true)
    }
}
/// A block without a rule of its own, attached by tag, that reads the region to decide.
struct ReadsRegion;
#[mod_api::sunrise_part]
impl BlockPart for ReadsRegion {
    fn can_survive(&self, level: LevelSide<'_>, event: &mut CanSurviveEvent) -> Option<bool> {
        let level = server(level);
        assert_eq!(event.dimension, Dimension::Nether);
        let at = [event.pos.x, event.pos.y, event.pos.z];
        let below = [at[0], at[1] - 1, at[2]];
        // The candidate is not in the region yet, and every read answers without a game.
        assert_ne!(level.block_state(at), Some(event.state));
        assert_eq!((level.min_y(), level.height()), (0, 128));
        assert!(level.is_loaded(at) && !level.is_loaded([64, 64, 0]));
        assert_eq!(level.block_state([64, 64, 0]), None);
        assert_eq!(level.raw_brightness(at, 0), 0);
        assert_eq!(level.brightness(LightLayer::Sky, at), 0);
        assert_eq!(level.can_see_sky(at), Some(false));
        assert!(level.enabled_features().contains("vanilla"));
        assert!(!level.enabled_features().contains("redstone_experiments"));
        assert!(!level.is_raining_at(at));
        assert_eq!(level.fluid_state([64, 64, 0]), None);
        assert!(level.collision_shape(at).is_none());
        assert!(level.dimension().is_some());
        assert_eq!(
            level.block_face_sturdy(below, BlockFace::Up, SupportType::Full),
            Some(true)
        );
        assert_eq!(
            level.block_state_id("minecraft:poppy"),
            level.block_state_default(event.state.block())
        );
        let sand = level
            .tags()
            .key(&Identifier::parse("minecraft:sand").ok()?)?;
        let ground = level.block_state(below)?;
        assert!(level.tags().item_tag_names().is_none());
        match level.state_block(ground)? {
            "minecraft:stone" => Some(false),
            _ => level
                .tags()
                .block_in_tag(ground.block(), sand.typed())
                .filter(|sand| *sand),
        }
    }
}
/// Soil that keeps every plant but a poppy, which it refuses.
struct Soil;
#[mod_api::sunrise_part]
impl BlockPart for Soil {
    fn can_sustain_plant(
        &self,
        level: LevelSide<'_>,
        event: &mut CanSustainPlantEvent,
    ) -> Option<bool> {
        assert_eq!(event.ground_pos, block_pos(BELOW));
        Some(server(level).state_block(event.state) != Some("minecraft:poppy"))
    }
}
struct Broken;
#[mod_api::sunrise_part]
impl BlockPart for Broken {
    fn can_survive(&self, _: LevelSide<'_>, _: &mut CanSurviveEvent) -> Option<bool> {
        panic!("a broken survival rule")
    }
}
struct Always;
#[mod_api::sunrise_part]
impl BlockPart for Always {
    fn can_survive(&self, _: LevelSide<'_>, _: &mut CanSurviveEvent) -> Option<bool> {
        Some(true)
    }
}

struct Garden;
#[mod_api::__subscriptions]
impl Hooks for Garden {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let dandelion = r.block_key("minecraft:dandelion");
        r.block_part(dandelion, OnSand);
        r.block_part_tag("minecraft:small_flowers", ReadsRegion);
        let dirt = r.block_key("minecraft:dirt");
        r.block_part(dirt, Soil);
        let stone = r.block_key("minecraft:stone");
        r.block_part(stone, Broken);
    }
}
struct Desert;
#[mod_api::__subscriptions]
impl Hooks for Desert {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let cactus = r.block_key("minecraft:cactus");
        r.block_part(cactus, Always);
    }
}

/// Runs `test` over `FACTS` with the given mods published as a server does.
fn with_published_mods(
    mods: Mods,
    owners: &[(&str, &str)],
    tags: &HashMap<String, HashSet<String>>,
    test: impl FnOnce(
        &'static BlockRegistry,
        &Arc<block_state::Index>,
        Option<&mod_api::Parts>,
        &Publisher,
    ),
) {
    let _publishing = publishing();
    mod_platform::testing::with_mods(mods.clone(), || {
        mod_api::__private::install_content_owners(owners.iter().copied(), [], [], []);
        install_parts(&mods).unwrap();
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            BlockRegistry::from_facts_json(FACTS.as_bytes()).unwrap(),
        ));
        resolve_block_definitions(registry).unwrap();
        let parts = mod_api::__private::prepare_parts(
            tags,
            &Default::default(),
            mod_api::__private::KnownIds {
                block: &|id| registry.default_state(id).is_some(),
                item: &|_| false,
            },
        )
        .unwrap();
        let root = std::env::temp_dir().join("sunrise-survive-no-settings");
        let load = LoadContext::new(
            DataLoadOrigin::ServerDataLoad,
            Arc::new(LoadInputs::new(BTreeMap::new(), root)),
            [],
        );
        sunrise_world::native_worldgen_hooks::publish_context(Arc::new(load.worldgen_context([])));
        let index = block_state::current().unwrap();
        let publisher = Publisher::default();
        native_worldgen_parts::publish(
            &publisher,
            parts.as_ref(),
            &index,
            registry,
            Some(Arc::new(native_worldgen_parts::BlockTagTables::from_map(
                tags,
            ))),
            Arc::from(["minecraft:vanilla".to_owned()]),
        );
        test(registry, &index, parts.as_ref(), &publisher);
    });
}

fn default_tags() -> HashMap<String, HashSet<String>> {
    [
        ("minecraft:small_flowers", "minecraft:poppy"),
        ("minecraft:sand", "minecraft:sand"),
    ]
    .into_iter()
    .map(|(tag, block)| (tag.to_owned(), [block.to_owned()].into_iter().collect()))
    .collect()
}

/// Runs `test` over `FACTS` with both mods' Parts published as a server does; `desert` owns the cactus.
fn with_published(test: impl FnOnce(&'static BlockRegistry)) {
    let mods: Mods = vec![
        ModEntry::new("garden", Box::new(Garden)),
        ModEntry::new("desert", Box::new(Desert)),
    ]
    .into();
    let tags = default_tags();
    with_published_mods(
        mods,
        &[("minecraft:cactus", "desert")],
        &tags,
        |registry, _, _, _| test(registry),
    );
}

/// The three questions over several grounds, as a decoration asks them.
fn answers(registry: &'static BlockRegistry) -> Vec<SurvivalAnswer> {
    let plant = |plant, ground| {
        let level = Region(registry, ground);
        [
            (HOOKS.can_survive)(&level, plant, POS),
            (HOOKS.can_sustain_plant)(&level, plant, ground, BELOW, Direction::Up),
            (HOOKS.may_place_on)(&level, plant, ground, BELOW),
        ]
    };
    [
        plant(DANDELION, SAND),
        plant(DANDELION, DIRT),
        plant(DANDELION, STONE),
        plant(POPPY, SAND),
        plant(POPPY, DIRT),
        plant(POPPY, STONE),
    ]
    .concat()
}
const ANSWERS: [SurvivalAnswer; 18] = {
    use SurvivalAnswer::{Answer, Unanswered};
    [
        // The dandelion's key Part takes sand, and the soil's Part decides over dirt.
        Unanswered,
        Unanswered,
        Answer(true),
        Unanswered,
        Answer(true),
        Unanswered,
        Unanswered,
        Unanswered,
        Unanswered,
        // The poppy's tag Part reads the region.
        Answer(true),
        Unanswered,
        Unanswered,
        Unanswered,
        Answer(false),
        Unanswered,
        Answer(false),
        Unanswered,
        Unanswered,
    ]
};

#[test]
fn key_and_tag_parts_answer_from_the_region_and_none_leaves_the_rule() {
    with_published(|registry| {
        assert_eq!(listened(), SurvivalHookMask::ALL);
        assert_eq!(answers(registry), ANSWERS);
    });
    assert_eq!(listened(), SurvivalHookMask::NONE);
}

#[test]
fn a_worldgen_worker_gets_the_same_answers_as_the_server_thread() {
    with_published(|registry| {
        let on_worker = mod_api::testing::inherit_mods(move |_: &()| {
            // Nothing of a game is on the worker: not even its block-state index.
            assert!(block_state::current().is_err());
            answers(registry)
        });
        let worker = std::thread::spawn(move || on_worker(&())).join().unwrap();
        assert_eq!(worker, ANSWERS);
    });
}

#[test]
fn a_panicking_part_and_an_unknown_state_answer_nothing() {
    with_published(|registry| {
        let level = Region(registry, SAND);
        for _ in 0..2 {
            let answer = (HOOKS.can_survive)(&level, STONE, POS);
            assert_eq!(answer, SurvivalAnswer::Unanswered);
        }
        let unknown = EngineState(u32::MAX);
        assert_eq!(
            (HOOKS.can_survive)(&level, unknown, POS),
            SurvivalAnswer::Unanswered
        );
        assert_eq!(
            (HOOKS.may_place_on)(&level, DANDELION, unknown, BELOW),
            SurvivalAnswer::Unanswered
        );
    });
}

#[test]
fn a_disabled_mods_rule_never_allows_a_new_placement() {
    with_published(|registry| {
        let level = Region(registry, SAND);
        let cactus = || (HOOKS.can_survive)(&level, CACTUS, POS);
        assert_eq!(cactus(), SurvivalAnswer::Answer(true));
        assert!(mod_api::__private::set_mod_enabled("desert", false));
        assert_eq!(cactus(), SurvivalAnswer::Inert);
        // A disabled mod that does not own the plant just stops answering.
        assert!(mod_api::__private::set_mod_enabled("garden", false));
        assert_eq!(
            (HOOKS.may_place_on)(&level, DANDELION, SAND, BELOW),
            SurvivalAnswer::Unanswered
        );
        assert!(mod_api::__private::set_mod_enabled("desert", true));
        assert_eq!(cactus(), SurvivalAnswer::Answer(true));
    });
}

#[test]
fn non_up_facing_is_forwarded_to_can_sustain_plant() {
    struct FacingRecorder(Arc<Mutex<Vec<Direction>>>);
    #[mod_api::sunrise_part]
    impl BlockPart for FacingRecorder {
        fn can_sustain_plant(
            &self,
            _: LevelSide<'_>,
            event: &mut CanSustainPlantEvent,
        ) -> Option<bool> {
            self.0.lock().unwrap().push(event.facing);
            Some(true)
        }
    }
    struct FacingMod(Arc<Mutex<Vec<Direction>>>);
    #[mod_api::__subscriptions]
    impl Hooks for FacingMod {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let dirt = r.block_key("minecraft:dirt");
            r.block_part(dirt, FacingRecorder(self.0.clone()));
        }
    }
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new(
        "facing",
        Box::new(FacingMod(recorded.clone())),
    )]
    .into();
    let expected = [Direction::East, Direction::Down, Direction::Up];
    with_published_mods(mods, &[], &HashMap::new(), |registry, _, _, _| {
        let level = Region(registry, DIRT);
        for facing in expected {
            assert_eq!(
                (HOOKS.can_sustain_plant)(&level, DANDELION, DIRT, BELOW, facing),
                SurvivalAnswer::Answer(true)
            );
        }
    });
    assert_eq!(*recorded.lock().unwrap(), expected);
}

#[test]
fn listened_tracks_each_survival_hook_bit_and_retire_clears_it() {
    struct OnlySustain;
    #[mod_api::__subscriptions]
    impl Hooks for OnlySustain {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let dirt = r.block_key("minecraft:dirt");
            r.block_part(dirt, Soil);
        }
    }
    struct OnlyMayPlaceOn;
    #[mod_api::__subscriptions]
    impl Hooks for OnlyMayPlaceOn {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let dandelion = r.block_key("minecraft:dandelion");
            r.block_part(dandelion, OnSand);
        }
    }
    let check = |mods: Mods, expected: SurvivalHookMask| {
        with_published_mods(mods, &[], &HashMap::new(), |_, _, _, publisher| {
            let mask = listened();
            assert_eq!(mask, expected);
            assert!(!mask.is_empty());
            for bit in [
                SurvivalHookMask::CAN_SURVIVE,
                SurvivalHookMask::CAN_SUSTAIN_PLANT,
                SurvivalHookMask::MAY_PLACE_ON,
            ] {
                assert_eq!(mask.contains(bit), expected.contains(bit));
            }
            publisher.retire();
            assert_eq!(listened(), SurvivalHookMask::NONE);
            assert!(listened().is_empty());
        });
    };
    check(
        vec![ModEntry::new("desert", Box::new(Desert))].into(),
        SurvivalHookMask::CAN_SURVIVE,
    );
    check(
        vec![ModEntry::new("soil", Box::new(OnlySustain))].into(),
        SurvivalHookMask::CAN_SUSTAIN_PLANT,
    );
    check(
        vec![ModEntry::new("place", Box::new(OnlyMayPlaceOn))].into(),
        SurvivalHookMask::MAY_PLACE_ON,
    );
    check(
        vec![
            ModEntry::new("desert", Box::new(Desert)),
            ModEntry::new("soil", Box::new(OnlySustain)),
        ]
        .into(),
        SurvivalHookMask::CAN_SURVIVE.union(SurvivalHookMask::CAN_SUSTAIN_PLANT),
    );
}

#[test]
fn session_scoped_dispatch_ignores_unbound_and_retired_sessions() {
    let tags = default_tags();
    let mods: Mods = vec![
        ModEntry::new("garden", Box::new(Garden)),
        ModEntry::new("desert", Box::new(Desert)),
    ]
    .into();
    with_published_mods(
        mods,
        &[("minecraft:cactus", "desert")],
        &tags,
        |registry, index, parts, active| {
            let block_tags = Arc::new(native_worldgen_parts::BlockTagTables::from_map(&tags));
            let features: Arc<[String]> = Arc::from(["minecraft:vanilla".to_owned()]);
            let retired = Publisher::default();
            active.retire();
            native_worldgen_parts::publish(
                &retired,
                parts,
                index,
                registry,
                Some(block_tags.clone()),
                features.clone(),
            );
            retired.retire();
            assert_eq!(listened(), SurvivalHookMask::NONE);
            native_worldgen_parts::publish(
                active,
                parts,
                index,
                registry,
                Some(block_tags),
                features,
            );
            let level = Region(registry, SAND);
            for session in [Some(0), Some(retired.id())] {
                native_worldgen_parts::in_feature_for(session, || {
                    assert_eq!(listened(), SurvivalHookMask::NONE);
                    assert_eq!(
                        (HOOKS.can_survive)(&level, POPPY, POS),
                        SurvivalAnswer::Unanswered
                    );
                    assert_eq!(
                        (HOOKS.can_sustain_plant)(&level, DANDELION, DIRT, BELOW, Direction::Up),
                        SurvivalAnswer::Unanswered
                    );
                    assert_eq!(
                        (HOOKS.may_place_on)(&level, DANDELION, SAND, BELOW),
                        SurvivalAnswer::Unanswered
                    );
                });
            }
            native_worldgen_parts::in_feature_for(Some(active.id()), || {
                assert_eq!(listened(), SurvivalHookMask::ALL);
                assert_eq!(answers(registry), ANSWERS);
            });
        },
    );
}

#[path = "reload_tests.rs"]
mod reload;
