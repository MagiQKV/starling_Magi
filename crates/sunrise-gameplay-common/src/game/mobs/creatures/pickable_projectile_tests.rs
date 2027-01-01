use super::{pickable_projectile_hit, pickable_projectile_hitboxes};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::random::LegacyRandom;
use sunrise_items::items::EntityTypeTags;
use sunrise_sim::mobs::Who;
use sunrise_sim::projectiles::{Hit, Projectile, ProjectileKind, ProjectileWorld};

/// Open air with nothing in it but `.0`.
struct Open(Vec<(Who, Aabb)>);
impl ProjectileWorld for Open {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &self.0
    }
}

/// `#minecraft:redirectable_projectile` bound to `members`, over the types these tests throw.
fn redirectable(members: &[&str]) -> EntityTypeTags {
    let mut ids: Vec<String> = [
        "minecraft:breeze_wind_charge",
        "minecraft:ender_pearl",
        "minecraft:fireball",
        "minecraft:small_fireball",
        "minecraft:wind_charge",
    ]
    .map(String::from)
    .into();
    ids.sort();
    EntityTypeTags::from_ordered(
        [(
            "minecraft:redirectable_projectile".into(),
            members.iter().map(|m| m.to_string()).collect(),
        )]
        .into(),
        ids.into(),
    )
}

/// Vanilla's default members of the tag.
const VANILLA: [&str; 3] = [
    "minecraft:fireball",
    "minecraft:wind_charge",
    "minecraft:breeze_wind_charge",
];

/// A fireball of `kind` standing at `at`, paired with that position.
fn fireball_at(kind: ProjectileKind, at: Vec3, dir: [f64; 3]) -> (Vec3, Projectile) {
    let mut velocity = Vec3::ZERO;
    (at, Projectile::fireball(kind, at, None, dir, &mut velocity))
}

/// Which of `list` another projectile (the one at 0) can strike under `tags`.
fn struck_under(list: &[(Vec3, Projectile)], tags: &EntityTypeTags) -> Vec<usize> {
    let alive = vec![true; list.len()];
    pickable_projectile_hitboxes(list, &alive, 0, tags)
        .iter()
        .map(|(who, _)| match who {
            Who::Mob(id) => pickable_projectile_hit(*id).expect("a pickable projectile id"),
            Who::Player => panic!("not a projectile"),
        })
        .collect()
}

/// Which of `list` another projectile (the one at 0) can strike under vanilla's tag.
fn struck(list: &[(Vec3, Projectile)]) -> Vec<usize> {
    struck_under(list, &redirectable(&VANILLA))
}

/// `Projectile.isPickable` is `#minecraft:redirectable_projectile`: a ghast's
/// fireball is in it, as both wind charges are, so another projectile's hit
/// test can strike it. A blaze's small fireball is not, and a projectile
/// that is stuck is no target.
#[test]
fn a_ghast_fireball_is_pickable_like_a_wind_charge() {
    let at = Vec3::new(0.0, 100.0, 0.0);
    let fired = |kind| fireball_at(kind, at, [1.0, 0.0, 0.0]);
    let mut stuck = fired(ProjectileKind::LargeFireball { power: 1 });
    stuck.1.stuck = true;
    let list = vec![
        (
            at,
            Projectile::new(ProjectileKind::EnderPearl, at, Some(Who::Player)),
        ),
        fired(ProjectileKind::LargeFireball { power: 1 }),
        fired(ProjectileKind::WindCharge),
        fired(ProjectileKind::BreezeWindCharge),
        fired(ProjectileKind::SmallFireball),
        stuck,
    ];
    assert_eq!(struck(&list), vec![1, 2, 3]);
}

/// The tag is read as bound: a data pack that takes the wind charge out of it leaves the
/// wind charge no target, and one that adds the blaze's small fireball makes it one.
#[test]
fn a_data_packs_tag_decides_which_projectiles_are_struck() {
    let at = Vec3::new(0.0, 100.0, 0.0);
    let fired = |kind| fireball_at(kind, at, [1.0, 0.0, 0.0]);
    let list = vec![
        (
            at,
            Projectile::new(ProjectileKind::EnderPearl, at, Some(Who::Player)),
        ),
        fired(ProjectileKind::WindCharge),
        fired(ProjectileKind::SmallFireball),
    ];
    let without_wind_charge = redirectable(&["minecraft:fireball"]);
    assert_eq!(
        struck_under(&list, &without_wind_charge),
        Vec::<usize>::new()
    );
    let with_small_fireball = redirectable(&[
        "minecraft:fireball",
        "minecraft:wind_charge",
        "minecraft:small_fireball",
    ]);
    assert_eq!(struck_under(&list, &with_small_fireball), vec![1, 2]);
}

/// A pearl thrown through a ghast's fireball strikes it (`Projectile.onHit`
/// then turns the fireball), where it used to fly on through.
#[test]
fn a_pearl_thrown_through_a_ghast_fireball_strikes_it() {
    let start = Vec3::new(0.0, 100.0, 0.0);
    let pearl = Projectile::new(ProjectileKind::EnderPearl, start, Some(Who::Player));
    let fireball = fireball_at(
        ProjectileKind::LargeFireball { power: 1 },
        Vec3::new(1.0, 99.5, 0.0),
        [0.0, 0.0, 1.0],
    );
    let list = vec![(start, pearl), fireball];
    let alive = vec![true; list.len()];
    let world = Open(pickable_projectile_hitboxes(
        &list,
        &alive,
        0,
        &redirectable(&VANILLA),
    ));
    let mut pearl = list[0].1.clone();
    let (mut position, mut velocity) = (start, Vec3::new(1.5, 0.0, 0.0));
    let mut random = LegacyRandom::new(0);
    let (keep, hit) = pearl.tick(&world, &mut position, &mut velocity, &mut random);
    assert!(!keep, "the pearl is spent on the hit");
    match hit {
        Hit::Entity {
            who: Who::Mob(id), ..
        } => assert_eq!(
            pickable_projectile_hit(id),
            Some(1),
            "it struck the fireball"
        ),
        other => panic!("the pearl flew through the fireball: {other:?}"),
    }
}
