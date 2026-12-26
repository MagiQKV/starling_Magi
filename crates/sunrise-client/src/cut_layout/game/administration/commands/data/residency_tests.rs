use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::commands::data::set_key;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_mod_runtime::attachments::{AttachmentLifetime, Attachments, index::AttachmentIndex};
use sunrise_sim::join_seq::JoinSeq;

fn identity<'a>(
    game: &'a mut sunrise_gameplay::game::ServerGame<'_>,
    target: Target,
) -> (&'a mut JoinSeq, &'a mut AttachmentLifetime) {
    macro_rules! fields {
        ($list:expr, $id:expr $(, $core:ident)?) => {{
            let entity = $list.iter_mut().find(|entity| entity.$($core .)?id == $id).unwrap();
            (&mut entity.$($core .)?join, &mut entity.attachment_lifetime)
        }};
    }
    match target {
        Target::Mob(id) => fields!(game.entities.mobs, id, core),
        Target::Item(id) => fields!(game.entities.dropped, id, core),
        Target::Stand(id) => fields!(game.entities.armor_stands, id, core),
        Target::Frame(id) => fields!(game.entities.item_frames, id),
        _ => unreachable!("fixture only admits the four decoder-replacement kinds"),
    }
}

fn reload_preserves_runtime_identity(kind: &str) {
    with_game(|game| {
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
            .spawn_entity_from_nbt(raw)
            .expect("fixture entity loads");
        match target {
            Target::Mob(id) => {
                let mob = game
                    .entities
                    .mobs
                    .iter_mut()
                    .find(|mob| mob.core.id == id)
                    .unwrap();
                mob.age = 17;
                mob.invulnerable = 9;
                mob.last_hurt = 2.0;
            }
            Target::Item(id) => {
                game.entities
                    .dropped
                    .iter_mut()
                    .find(|item| item.core.id == id)
                    .unwrap()
                    .bob_offset = 2.25
            }
            _ => {}
        }
        let mut map = Attachments::default();
        let index = std::sync::Arc::new(std::sync::Mutex::new(AttachmentIndex::default()));
        let (join, lifetime) = identity(game, target);
        let original_join = *join;
        assert!(original_join.is_joined());
        *lifetime = AttachmentLifetime::new(map.bind_index(&index, 1u32));
        let original_registration = lifetime.registration().unwrap();
        let mut tag = game.entity_nbt_in_level(target).unwrap();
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
        game.apply_entity_nbt(target, tag).unwrap();
        assert_eq!(
            game.entity_nbt_in_level(target).unwrap().get("Pos"),
            Some(&moved)
        );
        match target {
            Target::Mob(id) => {
                let mob = game
                    .entities
                    .mobs
                    .iter()
                    .find(|mob| mob.core.id == id)
                    .unwrap();
                assert_eq!((mob.age, mob.invulnerable, mob.last_hurt), (17, 9, 2.0));
            }
            Target::Item(id) => assert_eq!(
                game.entities
                    .dropped
                    .iter()
                    .find(|item| item.core.id == id)
                    .unwrap()
                    .bob_offset,
                2.25
            ),
            _ => {}
        }
        let (join, lifetime) = identity(game, target);
        assert_eq!(*join, original_join, "{kind} changed its join on data load");
        assert!(
            lifetime
                .registration()
                .is_some_and(|current| current.same_registration(&original_registration)),
            "{kind} lost its original owner registration"
        );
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
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("summon cow 8.5 65 8.5"));
        let id = game
            .entities
            .mobs
            .iter()
            .find(|m| m.species() == sunrise_sim::mobs::Species::Cow)
            .unwrap()
            .core
            .id;
        let health = |game: &sunrise_gameplay::game::ServerGame<'_>| {
            game.entities
                .mobs
                .iter()
                .find(|m| m.core.id == id)
                .unwrap()
                .health
        };
        assert!(game.run_command("damage @e[type=cow,limit=1] 4 minecraft:generic"));
        assert_eq!(health(game), 6.0);
        assert!(game.run_command("data merge entity @e[type=cow,limit=1] {Silent:1b}"));
        assert!(!game.run_command("damage @e[type=cow,limit=1] 2 minecraft:generic"));
        assert_eq!(
            health(game),
            6.0,
            "a weaker hit during cooldown does no damage"
        );
        assert!(game.run_command("damage @e[type=cow,limit=1] 6 minecraft:generic"));
        assert_eq!(
            health(game),
            4.0,
            "a stronger hit only deals the difference"
        );
        assert!(game.run_command("data merge entity @e[type=cow,limit=1] {invulnerable_time:7}"));
        let mob = game.entities.mobs.iter().find(|m| m.core.id == id).unwrap();
        assert_eq!(mob.invulnerable, 20);
        assert_eq!(mob.invulnerable_time, 7);
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
