//! Per-family entity tick notifications and Pre cancellation on the server.
use super::{
    ServerGame,
    native_entity_refs::tests::{prepare_entity_ticking_neighborhood, with_game},
};
use mod_api::{Hooks, HostSide};
use std::sync::{Arc, Mutex};
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_sim::entities::ArmorStand;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
};
use sunrise_sim::thrown_trident::ThrownTrident;

const AT: Vec3 = Vec3::new(4.5, 64.0, 4.5);
const STAND: u32 = 71;
const TRIDENT: u32 = 72;

fn ids(
    lp: &crate::game::server_side::ServerTurn,
    keys: impl Iterator<Item = EntityKey>,
) -> Vec<u32> {
    keys.map(|key| lp.common.lv.store.base(key).unwrap().id.get())
        .collect()
}

fn admit(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    kind: &str,
    bounds: sunrise_core::geometry::Aabb,
    insert: impl FnOnce(&mut sunrise_gameplay_common::game::resident_state::LevelBodies, EntityKey),
) {
    let kind = mod_api::__private::resolved_entity_type_key(kind).unwrap();
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        AT,
        DEFAULT_MAX_AIR,
    );
    crate::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        insert,
    )
    .unwrap();
}

fn admit_stand(game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
    let stand = ArmorStand::new(AT, 0.0);
    let bounds = stand.bounds_at(AT);
    admit(
        game,
        lp,
        id,
        "minecraft:armor_stand",
        bounds,
        |bodies, key| {
            bodies.armor_stands.insert(key, stand);
        },
    );
}

fn admit_trident(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
) {
    let trident = ThrownTrident::remote(AT, 0.0, 0.0);
    let bounds = trident.bounds_at(AT);
    admit(game, lp, id, "minecraft:trident", bounds, |bodies, key| {
        bodies.tridents.insert(key, trident);
    });
}

fn stand_ticks(lp: &crate::game::server_side::ServerTurn) -> u32 {
    let (key, _) = lp.common.lv.bodies.armor_stands.iter().next().unwrap();
    lp.common.lv.store.base(key).unwrap().tick_count
}

fn first_trident_age(lp: &crate::game::server_side::ServerTurn) -> u32 {
    lp.common.lv.bodies.tridents.iter().next().unwrap().1.age
}

/// What the listener heard, in order: the phase, the entity and its type.
type Heard = Arc<Mutex<Vec<(&'static str, u32, String)>>>;
/// The entities the listener cancels in Pre.
type Cancel = Arc<Mutex<Vec<u32>>>;
/// The entities the listener discards when told their Post.
type Discard = Arc<Mutex<Vec<u32>>>;

struct Listen {
    heard: Heard,
    cancel: Cancel,
    discard: Discard,
}

#[mod_api::__subscriptions]
impl Hooks for Listen {
    fn entity_tick_pre(
        &self,
        _: HostSide<'_>,
        event: &mut mod_api::EntityTickPreEvent<'_>,
    ) -> mod_api::Flow {
        let cancel = self.cancel.lock().unwrap();
        let mut heard = self.heard.lock().unwrap();
        heard.push(("pre", event.entity, event.kind.to_owned()));
        if cancel.contains(&event.entity) {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }

    fn entity_tick_post(
        &self,
        mut host: HostSide<'_>,
        event: &mut mod_api::EntityTickPostEvent<'_>,
    ) {
        self.heard
            .lock()
            .unwrap()
            .push(("post", event.entity, event.kind.to_owned()));
        let HostSide::Server(server) = &mut host else {
            return;
        };
        if self.discard.lock().unwrap().contains(&event.entity) {
            let entity = mod_api::prelude::EntitiesHost::entity(&**server, event.entity)
                .expect("the told entity is still there");
            assert!(entity.discard(*server));
        }
    }
}

fn with_families(
    test: impl FnOnce(
        &mut ServerGame<'_>,
        &mut crate::game::server_side::ServerTurn,
        &Heard,
        &Cancel,
        &Discard,
    ),
) {
    let heard = Heard::default();
    let cancel = Cancel::default();
    let discard = Discard::default();
    let listen = Listen {
        heard: heard.clone(),
        cancel: cancel.clone(),
        discard: discard.clone(),
    };
    let entry = mod_api::ModEntry::new("tick-families", Box::new(listen));
    mod_platform::testing::with_mods(Arc::from([entry]), || {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                game.build_registries();
                assert!(game.as_console(lp, |g, lp| g.run_command(lp, "forceload add 0 0")));
                game.sync_tick_chunks(lp);
                assert!(game.entity_ticking_area(lp)(4, 4));
                game.server.next_entity = 100;
                assert!(game.as_console(lp, |g, lp| {
                    g.run_command(lp, "summon minecraft:item_frame 8 100 8 {Facing:3b}")
                        && g.run_command(
                            lp,
                            "summon minecraft:glow_item_frame 10 100 8 {Facing:3b}",
                        )
                        && g.run_command(lp, "summon minecraft:painting 12 100 8 {facing:0b}")
                }));
                admit_stand(game, lp, STAND);
                admit_trident(game, lp, TRIDENT);
                test(game, lp, &heard, &cancel, &discard);
            });
        });
    });
}

fn heard(heard: &Heard) -> Vec<(&'static str, u32, String)> {
    std::mem::take(&mut *heard.lock().unwrap())
}

/// What the listener heard of the entities in `wanted`, in order.
fn heard_of(heard_list: &Heard, wanted: &[u32]) -> Vec<(&'static str, u32, String)> {
    heard(heard_list)
        .into_iter()
        .filter(|(_, id, _)| wanted.contains(id))
        .collect()
}

fn told(id: u32, kind: &str) -> [(&'static str, u32, String); 2] {
    [("pre", id, kind.to_owned()), ("post", id, kind.to_owned())]
}

#[test]
#[ignore = "daily"]
fn item_and_glow_item_frames_are_told_their_tick() {
    with_families(|game, lp, listened, _, _| {
        assert_eq!(lp.common.lv.bodies.item_frames.iter().len(), 2);
        // Summoned in this order: the item frame, then the glow item frame.
        let frames = ids(
            lp,
            lp.common.lv.bodies.item_frames.iter().map(|(key, _)| key),
        );
        let (frame, glow) = (frames[0], frames[1]);
        heard(listened);
        game.tick_entities_walk(lp, true).unwrap();
        let expected = [
            told(frame, "minecraft:item_frame"),
            told(glow, "minecraft:glow_item_frame"),
        ]
        .concat();
        assert_eq!(heard_of(listened, &frames), expected);
        assert!(
            lp.common
                .lv
                .bodies
                .item_frames
                .iter()
                .all(|(_, f)| f.ticks == 1)
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_painting_is_told_its_tick() {
    with_families(|game, lp, listened, _, _| {
        let id = ids(lp, lp.common.lv.bodies.paintings.iter().map(|(key, _)| key))[0];
        heard(listened);
        game.tick_entities_walk(lp, true).unwrap();
        assert_eq!(heard_of(listened, &[id]), told(id, "minecraft:painting"));
        assert_eq!(
            lp.common.lv.bodies.paintings.iter().next().unwrap().1.ticks,
            1
        );
    });
}

#[test]
#[ignore = "daily"]
fn an_armor_stand_is_told_its_tick() {
    with_families(|game, lp, listened, _, _| {
        heard(listened);
        game.tick_entities_walk(lp, true).unwrap();
        assert_eq!(
            heard_of(listened, &[STAND]),
            told(STAND, "minecraft:armor_stand")
        );
        assert_eq!(stand_ticks(lp), 1);
    });
}

#[test]
#[ignore = "daily"]
fn a_thrown_trident_is_told_its_tick() {
    with_families(|game, lp, listened, _, _| {
        let age = first_trident_age(lp);
        heard(listened);
        game.tick_entities_walk(lp, true).unwrap();
        assert_eq!(
            heard_of(listened, &[TRIDENT]),
            told(TRIDENT, "minecraft:trident")
        );
        assert_eq!(first_trident_age(lp), age + 1);
    });
}

#[test]
#[ignore = "daily"]
fn a_canceled_pre_skips_the_tick_and_the_post_of_each_family() {
    with_families(|game, lp, listened, cancel, _| {
        let frames = ids(
            lp,
            lp.common.lv.bodies.item_frames.iter().map(|(key, _)| key),
        );
        let painting = ids(lp, lp.common.lv.bodies.paintings.iter().map(|(key, _)| key))[0];
        let age = first_trident_age(lp);
        let cancelled: Vec<u32> = frames
            .iter()
            .copied()
            .chain([painting, STAND, TRIDENT])
            .collect();
        cancel.lock().unwrap().extend(cancelled.iter().copied());
        heard(listened);
        game.tick_entities_walk(lp, true).unwrap();
        let phases = heard_of(listened, &cancelled);
        assert_eq!(phases.len(), frames.len() + 3);
        assert!(phases.iter().all(|(phase, _, _)| *phase == "pre"));
        assert!(
            lp.common
                .lv
                .bodies
                .item_frames
                .iter()
                .all(|(_, f)| f.ticks == 0)
        );
        assert_eq!(
            lp.common.lv.bodies.paintings.iter().next().unwrap().1.ticks,
            0
        );
        assert_eq!(stand_ticks(lp), 0);
        assert_eq!(first_trident_age(lp), age);
    });
}

/// How often `id` was told `phase` in `phases`.
fn times(phases: &[(&'static str, u32, String)], phase: &str, id: u32) -> usize {
    phases
        .iter()
        .filter(|(told, entity, _)| *told == phase && *entity == id)
        .count()
}

/// The first of three entities per family is discarded in its Post; the others are still told once each.
#[test]
#[ignore = "daily"]
fn discarding_the_first_in_its_post_spares_the_other_frames_paintings_and_tridents() {
    with_families(|game, lp, listened, _, discard| {
        assert!(game.as_console(lp, |g, lp| {
            g.run_command(lp, "summon minecraft:item_frame 6 102 8 {Facing:3b}")
                && g.run_command(lp, "summon minecraft:painting 6 100 8 {facing:0b}")
                && g.run_command(lp, "summon minecraft:painting 2 100 8 {facing:0b}")
        }));
        admit_trident(game, lp, TRIDENT + 1);
        admit_trident(game, lp, TRIDENT + 2);
        let frames = ids(
            lp,
            lp.common.lv.bodies.item_frames.iter().map(|(key, _)| key),
        );
        let paintings = ids(lp, lp.common.lv.bodies.paintings.iter().map(|(key, _)| key));
        let tridents = ids(lp, lp.common.lv.bodies.tridents.iter().map(|(key, _)| key));
        for family in [&frames, &paintings, &tridents] {
            assert_eq!(family.len(), 3);
            discard.lock().unwrap().push(family[0]);
        }
        heard(listened);
        game.tick_entities_walk(lp, true).unwrap();
        let phases = heard(listened);
        for family in [&frames, &paintings, &tridents] {
            for &id in &family[1..] {
                assert_eq!(times(&phases, "pre", id), 1);
                assert_eq!(times(&phases, "post", id), 1);
            }
        }
    });
}
