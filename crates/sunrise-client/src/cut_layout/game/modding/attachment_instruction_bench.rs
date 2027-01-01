use mod_api::EntityId;
use std::sync::{Arc, Mutex};
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use {
    sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

struct BenchMod(Arc<Mutex<Option<mod_api::AttachmentKey<u32>>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for BenchMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let key = r
            .register_attachment_type(mod_api::AttachmentDescriptor::new(
                "bench:tick_state",
                || 0u32,
            ))
            .unwrap();
        *self.0.lock().unwrap() = Some(key);
    }
}

#[test]
#[ignore = "callgrind fixture; needs SUNRISE_TEST_RESOURCES"]
fn attachment_instruction_count() {
    let Some(passes) = std::env::var("ATTACHMENT_PASSES")
        .ok()
        .and_then(|passes| passes.parse::<usize>().ok())
    else {
        eprintln!("refused, needs ATTACHMENT_PASSES; run by the parity harness");
        return;
    };
    let key_slot = Arc::new(Mutex::new(None));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "bench",
        Box::new(BenchMod(key_slot.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let key = key_slot
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("BenchMod registered");
                game.options.dedicated = Some(Vec::new());
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                sunrise_gameplay::game::attachment_index::bind_level_attachments(
                    &mut game.attachment_indexes,
                    &mut lp.common.lv,
                    level,
                );
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let mut holders = Vec::new();
                for id in 100..400 {
                    let mob = Mob::new(kind.clone(), 0.0);
                    let base = EntityBase::new(
                        EntityId::new(id).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::ZERO,
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    holders.push(mod_api::Holder::Entity(id));
                }
                for z in (0..40).step_by(2) {
                    for x in 0..20 {
                        lp.common.lv.world.block_entities.insert(
                            (x, 201, z),
                            sunrise_gameplay_common::game::BlockEntity::Chest(vec![None; 5]),
                        );
                        holders.push(mod_api::Holder::BlockEntity([x, 201, z]));
                    }
                }
                for &holder in &holders {
                    key.set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        holder,
                        0,
                    )
                    .unwrap_or_else(|e| panic!("warm holder {holder:?}: {e:?}"));
                }
                assert_eq!(
                    game.attachment_indexes[&lp.common.lv.dim()]
                        .lock()
                        .unwrap()
                        .snapshot_named("bench", "tick_state")
                        .len(),
                    700
                );
                attachment_measured_passes(game, lp, &key, &holders, passes);
                for &holder in &holders {
                    assert_eq!(
                        key.get(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            holder,
                            Clone::clone
                        )
                        .unwrap(),
                        passes as u32
                    );
                }
            })
        });
    });
}

#[inline(never)]
fn attachment_measured_passes(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    key: &mod_api::AttachmentKey<u32>,
    holders: &[mod_api::Holder],
    passes: usize,
) {
    for _ in 0..passes {
        for &holder in holders {
            let value = key
                .get(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    holder,
                    Clone::clone,
                )
                .unwrap();
            key.set(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                holder,
                std::hint::black_box(value.wrapping_add(1)),
            )
            .unwrap();
        }
    }
}
