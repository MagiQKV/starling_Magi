use super::*;
use crate::mobs::{MobSyncedWork, Species, sensor_scan_tests::kind};

/// A wolf, whose anger is `NeutralMob`'s, so its save carries `angry_at`.
/// No resources are needed: only the species decides that.
fn wolf() -> Mob {
    let mut kind = (*kind()).clone();
    kind.id = "minecraft:wolf".into();
    kind.species = Species::Wolf;
    let mut m = Mob::new(Arc::new(kind), 0.0);
    m.extra.anger = 400;
    m.extra.anger_end = 3000;
    m
}

fn saved(m: &Mob, id: u32, uuid: [i32; 4], uuid_of: impl FnMut(u32) -> Option<[i32; 4]>) -> Tag {
    let mut base = crate::mobs::living::test_base(m, id, Vec3::ZERO);
    base.uuid = uuid;
    let synced = MobSyncedWork::for_mob(m, None);
    mob_to_nbt(
        m,
        &base,
        synced.read(),
        None,
        None,
        uuid_of,
        &Default::default(),
    )
}

/// A mob's anger at another mob is saved as that mob's UUID, which the game
/// layer answers for (`Who` itself carries none).
#[test]
fn a_mob_anger_target_is_saved_as_its_uuid() {
    let mut m = wolf();
    m.extra.angry_at = Some(Who::Mob(7));
    let target = [7, 0, 0, 3];
    let tag = saved(&m, 1, [1, 2, 3, 4], |id| (id == 7).then_some(target));
    assert_eq!(tag.get("angry_at"), Some(&Tag::IntArray(target.to_vec())));
    assert_eq!(number(tag.get("anger_end_time")), Some(3000));
}

/// A target the map does not know (a mob that left the level) is not named:
/// nothing is written rather than a made-up UUID no entity answers for.
#[test]
fn an_unknown_anger_target_writes_no_angry_at() {
    let mut m = wolf();
    m.extra.angry_at = Some(Who::Mob(7));
    let tag = saved(&m, 1, [1, 2, 3, 4], |_| None);
    assert_eq!(tag.get("angry_at"), None);
    assert_eq!(number(tag.get("anger_end_time")), Some(3000));
}

/// The player is not an id: its UUID needs no map from the caller.
#[test]
fn a_player_anger_target_needs_no_map() {
    let mut m = wolf();
    m.extra.angry_at = Some(Who::Player);
    let tag = saved(&m, 1, [1, 2, 3, 4], |_| None);
    assert_eq!(
        tag.get("angry_at"),
        Some(&Tag::IntArray(player_uuid().to_vec()))
    );
}

/// A mob's UUID written through the save seam is the one the wolf's `angry_at` names.
#[test]
fn a_saved_mob_uuid_is_the_one_its_anger_names() {
    let mut wolf = wolf();
    let (wolf_uuid, pig_uuid) = ([1, 2, 3, 4], [9, 0, 0, 1]);
    let uuids: HashMap<u32, [i32; 4]> = HashMap::from([(1, wolf_uuid), (9, pig_uuid)]);
    wolf.extra.angry_at = Some(Who::Mob(9));
    let tag = saved(&wolf, 1, wolf_uuid, |id| uuids.get(&id).copied());
    let Some(Tag::IntArray(stored)) = tag.get("angry_at") else {
        panic!("anger at a mob is saved as that mob's UUID");
    };
    assert_eq!(stored, &pig_uuid.to_vec());
}
