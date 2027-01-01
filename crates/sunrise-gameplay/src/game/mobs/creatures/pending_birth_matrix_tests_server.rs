use super::*;
use sunrise_core::random::LegacyRandom;
use sunrise_sim::mobs::MobSyncedWork;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
    cold::ColdBase,
    key::EntityKey,
};

fn admit_mob(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    mob: Mob,
    at: Vec3,
) -> EntityKey {
    let synced = MobSyncedWork::for_mob(&mob, Some(world_variants!(game)));
    admit_mob_with_synced(game, lp, id, mob, &synced, at)
}

fn admit_mob_with_synced(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    mob: Mob,
    synced: &MobSyncedWork,
    at: Vec3,
) -> EntityKey {
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, synced)
}

fn clear_mobs(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) {
    let keys: Vec<EntityKey> = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .map(|(key, _)| key)
        .collect();
    for key in keys {
        game.edit_server(lp).remove(key, RemovalReason::Discarded);
        lp.common.lv.bodies.mobs.remove(key);
    }
}

pub const SEED: i64 = 2;
pub const AT: [f64; 3] = [10.0, 64.0, 20.0];

pub fn breed_pair(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    kind: &str,
) -> (u32, u32, Option<u32>) {
    breed_pair_credited(game, lp, kind, false)
}

/// [`breed_pair`] with the host player credited for feeding the parents into love (what the
/// goal records in `love_cause`), when `credited`.
pub fn breed_pair_credited(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    kind: &str,
    credited: bool,
) -> (u32, u32, Option<u32>) {
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let base = game.server.next_entity;
    game.server.next_entity += 2;
    let parent_key = admit_mob(
        game,
        lp,
        base + 1,
        Mob::new(kind.clone(), 0.0),
        Vec3::new(0.0, 64.0, 0.0),
    );
    let partner_key = admit_mob(
        game,
        lp,
        base + 2,
        Mob::new(kind, 0.0),
        Vec3::new(1.0, 64.0, 0.0),
    );
    game.native_joins_skip(lp);
    if credited {
        game.set_living_love(lp, parent_key, Some(None));
    }
    let parent = lp.common.lv.bodies.mobs.get_mut(parent_key).unwrap();
    parent.random = LegacyRandom::new(0);
    let live_baby = !matches!(
        parent.species(),
        Species::Turtle | Species::Frog | Species::Sniffer
    );
    if mod_api::__private::listened(mod_api::HookId::BabyEntitySpawn) && live_baby {
        // The listener sees the initiating parent before its deferred cooldown.
        parent.extra.age = 0;
        parent.extra.in_love = 600;
    } else {
        parent.extra.age = 6000;
    }
    let partner = lp.common.lv.bodies.mobs.get_mut(partner_key).unwrap();
    partner.extra.in_love = 600;
    let child = game.breed(
        lp,
        base + 1,
        base + 2,
        None,
        None,
        None,
        sunrise_sim::mobs::BreedExperience::Deferred,
        true,
    );
    (base + 1, base + 2, child)
}

/// A dying cube mob of `kind` and `size` whose own random is `new Random(seed)`.
pub fn cube(
    game: &mut crate::game::ServerGame<'_>,
    kind: &str,
    size: i32,
    seed: i64,
) -> (Mob, MobSyncedWork) {
    game.server.next_entity += 1;
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let mut mob = Mob::new(kind, 0.0);
    let mut synced = MobSyncedWork::for_mob(&mob, Some(world_variants!(game)));
    if mob.species() == Species::SulfurCube {
        sunrise_sim::mobs::sulfur_cube::set_size(&mut mob, &mut synced, size, true);
    } else {
        sunrise_sim::mobs::cube::set_size(&mut mob, &mut synced, size);
    }
    mob.random = LegacyRandom::new(seed);
    (mob, synced)
}

/// Two cows bred by the real route; the parent's id ends in `mode`.
pub fn breed(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    mode: u32,
) -> (u32, u32, Option<u32>) {
    clear_mobs(game, lp);
    game.server.next_entity = next_parent_id(game, mode) - 1;
    breed_pair(game, lp, "minecraft:cow")
}

/// Select the fixture mode without reusing an ID issued to an earlier mob or breeding orb.
pub(in crate::game::server_side) fn next_parent_id(
    game: &crate::game::ServerGame<'_>,
    mode: u32,
) -> u32 {
    (game.server.next_entity + 1).next_multiple_of(10) + mode
}

/// A size-4 slime whose entity id ends in `mode`, split by the real route.
pub fn split(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    mode: u32,
) -> Vec<Mob> {
    clear_mobs(game, lp);
    let (mut dying, dying_synced) = cube(game, "minecraft:slime", 4, SEED);
    game.server.next_entity = next_parent_id(game, mode);
    let dying_id = game.server.next_entity;
    let dying_key = admit_mob_with_synced(
        game,
        lp,
        dying_id,
        dying.clone(),
        &dying_synced,
        Vec3::new(AT[0], AT[1], AT[2]),
    );
    let base = *lp.common.lv.store.base(dying_key).unwrap();
    game.split_cube_children(lp, &mut dying, &base, dying_synced.read());
    lp.common
        .lv
        .bodies
        .mobs
        .iter()
        .filter(|(key, _)| *key != dying_key)
        .map(|(_, mob)| mob.clone())
        .collect()
}
