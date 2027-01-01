use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::commands::data::set_key;
use sunrise_gameplay::game::native_entity_refs::tests::{with_game, with_resident_game};
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_mod_runtime::attachments::{AttachmentLifetime, Attachments, index::AttachmentIndex};
use sunrise_sim::store::family::Family;

fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn attachment_lifetime_of(
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    target: Target,
) -> &mut AttachmentLifetime {
    let (family, id) = match target {
        Target::Mob(id) => (Family::Mob, id),
        Target::Item(id) => (Family::Item, id),
        Target::Stand(id) => (Family::ArmorStand, id),
        Target::Frame(id) => (Family::ItemFrame, id),
        _ => unreachable!("fixture only admits the four decoder-replacement kinds"),
    };
    let key = entity_key(lp, id).unwrap();
    lp.common
        .lv
        .bodies
        .attachment_lifetime_mut(family, key)
        .unwrap()
}

fn reload_preserves_runtime_identity(kind: &str) {
    with_game(|game| {
        game.with_turn(|game, lp| {
            let position =
                |x: f64| Tag::List([x, 65.0, 8.5].map(|v| Tag::Double(v.to_bits())).to_vec());
            let raw = Tag::Compound(
                [
                    ("id".into(), Tag::String(kind.into())),
                    ("Pos".into(), position(8.5)),
                    (
                        "Item".into(),
                        Tag::Compound(
                            [
                                ("id".into(), Tag::String("minecraft:stone".into())),
                                ("count".into(), Tag::Int(1)),
                            ]
                            .into_iter()
                            .collect(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            );
            let target = game
                .spawn_entity_from_nbt(lp, raw)
                .expect("fixture entity loads");
            match target {
                Target::Mob(id) => {
                    let key = entity_key(lp, id).unwrap();
                    let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                    mob.invulnerable = 9;
                    mob.last_hurt = 2.0;
                    let mut base = *lp.common.lv.store.base(key).unwrap();
                    base.tick_count = 17;
                    game.commit_base(lp, key, &base);
                }
                Target::Item(id) => {
                    let key = entity_key(lp, id).unwrap();
                    lp.common.lv.bodies.items.get_mut(key).unwrap().bob_offset = 2.25
                }
                _ => {}
            }
            let mut map = Attachments::default();
            let index = std::sync::Arc::new(std::sync::Mutex::new(AttachmentIndex::default()));
            let lifetime = attachment_lifetime_of(lp, target);
            *lifetime = AttachmentLifetime::new(map.bind_index(&index, 1u32));
            let original_registration = lifetime.registration().unwrap();
            let mut tag = game.entity_nbt_in_level(lp, target).unwrap();
            let Tag::List(mut coords) = tag.get("Pos").cloned().unwrap() else {
                panic!("saved position list")
            };
            let Tag::Double(x) = coords[0] else {
                panic!("saved position coordinate")
            };
            coords[0] = Tag::Double((f64::from_bits(x) + 1.0).to_bits());
            let moved = Tag::List(coords);
            set_key(&mut tag, "Pos", moved.clone());
            if matches!(target, Target::Frame(_)) {
                let Tag::IntArray(mut anchor) = tag.get("block_pos").cloned().unwrap() else {
                    panic!("saved frame anchor")
                };
                anchor[0] += 1;
                set_key(&mut tag, "block_pos", Tag::IntArray(anchor));
            }
            game.apply_entity_nbt(lp, target, tag).unwrap();
            assert_eq!(
                game.entity_nbt_in_level(lp, target).unwrap().get("Pos"),
                Some(&moved)
            );
            match target {
                Target::Mob(id) => {
                    let key = entity_key(lp, id).unwrap();
                    let mob = lp.common.lv.bodies.mobs.get(key).unwrap();
                    let tick_count = lp.common.lv.store.base(key).unwrap().tick_count;
                    assert_eq!((tick_count, mob.invulnerable, mob.last_hurt), (17, 9, 2.0));
                }
                Target::Item(id) => assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .items
                        .get(entity_key(lp, id).unwrap())
                        .unwrap()
                        .bob_offset,
                    2.25
                ),
                _ => {}
            }
            let lifetime = attachment_lifetime_of(lp, target);
            assert!(
                lifetime
                    .registration()
                    .is_some_and(|current| current.same_registration(&original_registration)),
                "{kind} lost its original owner registration"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn mob_data_load_keeps_runtime_identity() {
    reload_preserves_runtime_identity("minecraft:pig");
}

#[test]
#[ignore = "daily"]
fn item_data_load_keeps_runtime_identity() {
    reload_preserves_runtime_identity("minecraft:item");
}

#[test]
#[ignore = "daily"]
fn stand_data_load_keeps_runtime_identity() {
    reload_preserves_runtime_identity("minecraft:armor_stand");
}

#[test]
#[ignore = "daily"]
fn frame_data_load_keeps_runtime_identity() {
    reload_preserves_runtime_identity("minecraft:item_frame");
}

/// Loading saved fields must not reopen LivingEntity's damage cooldown. The
/// separate Entity immunity field remains writable through its saved NBT key.
#[test]
#[ignore = "daily"]
fn data_edits_keep_hit_cooldown_separate_from_saved_immunity() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            assert!(game.run_command(lp, "summon cow 8.5 65 8.5"));
            let key = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .find(|(_, m)| m.species() == sunrise_sim::mobs::Species::Cow)
                .unwrap()
                .0;
            let health =
                |_game: &sunrise_gameplay::game::ServerGame<'_>,
                 lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                        .unwrap()
                        .health()
                };
            assert!(game.run_command(lp, "damage @e[type=cow,limit=1] 4 minecraft:generic"));
            assert_eq!(health(game, lp), 6.0);
            assert!(game.run_command(lp, "data merge entity @e[type=cow,limit=1] {Silent:1b}"));
            assert!(!game.run_command(lp, "damage @e[type=cow,limit=1] 2 minecraft:generic"));
            assert_eq!(
                health(game, lp),
                6.0,
                "a weaker hit during cooldown does no damage"
            );
            assert!(game.run_command(lp, "damage @e[type=cow,limit=1] 6 minecraft:generic"));
            assert_eq!(
                health(game, lp),
                4.0,
                "a stronger hit only deals the difference"
            );
            assert!(game.run_command(
                lp,
                "data merge entity @e[type=cow,limit=1] {invulnerable_time:7}"
            ));
            let mob = lp.common.lv.bodies.mobs.get(key).unwrap();
            assert_eq!(mob.invulnerable, 20);
            assert_eq!(mob.invulnerable_time, 7);
        });
    });
}

/// A wolf summoned in a ticking column, with its key.
fn summon_wolf(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    nbt: &str,
) -> sunrise_sim::store::key::EntityKey {
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command(lp, &format!("summon wolf 8.5 65 8.5 {nbt}")));
    lp.common
        .lv
        .bodies
        .mobs
        .iter()
        .find(|(_, m)| m.species() == sunrise_sim::mobs::Species::Wolf)
        .unwrap()
        .0
}

/// The mob's max health and health.
fn health_of(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    key: sunrise_sim::store::key::EntityKey,
) -> (f32, f32) {
    let max = lp.common.lv.bodies.mobs.get(key).unwrap().attrs.max_health;
    let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap();
    (max, synced.health())
}

/// `Entity.load` overlays the saved attributes on the live ones, so an omitted max health stays.
#[test]
#[ignore = "daily"]
fn removing_attributes_keeps_a_tamed_wolfs_max_health() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let key = summon_wolf(game, lp, "{NoAI:1b,NoGravity:1b}");
            game.with_mob_turn(lp, key, |t| {
                sunrise_sim::mobs::tame::set_tame(t.mob, t.synced, true);
                t.mob.extra.owner = Some([1, 2, 3, 4]);
                t.synced.set_health(31.0);
            })
            .unwrap();
            assert!(game.run_command(lp, "data remove entity @e[type=wolf,limit=1] attributes"));
            assert_eq!(health_of(lp, key), (40.0, 31.0));
            assert!(game.run_command(
                lp,
                "attribute @e[type=wolf,limit=1] minecraft:max_health modifier add test:boost 4 add_value"
            ));
            assert!(game.run_command(
                lp,
                r#"data remove entity @e[type=wolf,limit=1] attributes[{id:"minecraft:max_health"}]"#
            ));
            assert_eq!(health_of(lp, key), (44.0, 31.0));
        });
    });
}

/// `setTame(false, true)` lowers the base after Health loaded; the first tick's `refreshDirtyAttributes` clamps.
#[test]
#[ignore = "daily"]
fn an_ownerless_wolf_saved_above_eight_health_is_clamped_on_its_first_tick() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let key = summon_wolf(
                game,
                lp,
                r#"{NoAI:1b,NoGravity:1b,Health:20f,attributes:[{id:"minecraft:max_health",base:20d}]}"#,
            );
            assert_eq!(health_of(lp, key), (8.0, 20.0));
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(health_of(lp, key), (8.0, 8.0));
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
