//! Iconic vanilla 26.3 entity quirks reachable through the public `sunrise_sim` API.
use std::sync::Arc;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::random::{LegacyRandom, RandomSource};
use sunrise_sim::gossip::{GossipType, Gossips, REPUTATION_CHANGE_PER_EVENT};
use sunrise_sim::items::ItemStack;
use sunrise_sim::mobs::ai::requires_custom_persistence;
use sunrise_sim::mobs::drops::{self, DeathEquipment, EquipmentChoice};
use sunrise_sim::mobs::leash::Holder;
use sunrise_sim::mobs::turn::MobSyncedWork;
use sunrise_sim::mobs::{
    Anim, Brain, EmptyRides, Flags, Mob, MobRides, MobType, Species, Who, shulker, witch,
};
use sunrise_sim::projectiles::{Hit, Projectile, ProjectileKind, ProjectileWorld};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};

const PLAYER: [i32; 4] = [1, 2, 3, 4];

fn mob_type(species: Species, id: &str, category: &str) -> Arc<MobType> {
    Arc::new(MobType {
        id: id.into(),
        species,
        width: 0.6,
        height: 1.8,
        eye_height: 1.6,
        category: category.into(),
        max_health: 30.0,
        speed: 0.2,
        flying_speed: 0.4,
        attack_damage: 0.0,
        attack_knockback: 0.0,
        follow_range: 16.0,
        step_height: 0.6,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        attributes: Arc::new(
            [
                ("minecraft:safe_fall_distance".to_owned(), 3.0),
                ("minecraft:max_absorption".to_owned(), 0.0),
                ("minecraft:waypoint_transmit_range".to_owned(), 0.0),
            ]
            .into_iter()
            .collect(),
        ),
        item_stack_limits: Default::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 120,
        flags: Flags::default(),
        brain: Brain::Passive,
        anim: Anim::Rabbit,
        sounds: [""; 3],
        sound_overrides: Default::default(),
        food: Arc::default(),
        tempt: Arc::default(),
        passenger_attachments: Vec::new(),
        type_key: mod_api::__private::entity_types::COW,
    })
}

fn spawn(species: Species, id: &str, category: &str) -> (Mob, EntityBase, MobSyncedWork) {
    let mob = Mob::new(mob_type(species, id, category), 0.0);
    let base = EntityBase::new(
        mod_api::EntityId::new(1).unwrap(),
        mob.kind.type_key,
        [0; 4],
        Vec3::new(0.0, 64.0, 0.0),
        DEFAULT_MAX_AIR,
    );
    let synced = MobSyncedWork::for_mob(&mob, None);
    (mob, base, synced)
}

struct Plain;
impl DeathEquipment for Plain {
    fn prevents_drop(&self, _: &ItemStack) -> bool {
        false
    }
    fn max_damage(&self, _: &ItemStack) -> i32 {
        0
    }
    fn enchanted_chance(&mut self, chance: f32, _: &mut LegacyRandom) -> f32 {
        chance
    }
    fn choose(&mut self, choice: EquipmentChoice<'_>) -> f32 {
        choice.chance
    }
}

fn arm_mainhand(m: &mut Mob, stack: ItemStack) {
    m.extra.set_main_hand_stack(Some(stack));
    let mut chances = [0.0_f32; 8];
    chances[0] = 1.0;
    m.extra.drop_chances = Some(Box::new(chances));
}

fn die(m: &mut Mob, synced: &mut MobSyncedWork, killed_by_player: bool) -> Vec<drops::Drop> {
    let prelude = drops::death_prelude(m);
    drops::finish_death(
        m,
        synced,
        prelude,
        Vec::new(),
        true,
        killed_by_player,
        false,
        &mut Plain,
    )
}

fn first_draw_seed(draws_zero: bool) -> i64 {
    // Java's first nextInt(4) is the same for every seed below ~2800.
    (0..1 << 16)
        .find(|seed| {
            let mut random = LegacyRandom::new(*seed);
            (random.next_int_bound(4).unwrap_or(1) == 0) == draws_zero
        })
        .unwrap()
}

#[test]
fn a_shulker_bullet_queues_a_teleport_only_for_an_open_shell() {
    let (mut closed, _, _) = spawn(Species::Shulker, "minecraft:shulker", "monster");
    closed.extra.counter = 0;
    shulker::hit_by_bullet(&mut closed);
    assert!(!shulker::teleport_pending(&closed));

    let (mut open, _, _) = spawn(Species::Shulker, "minecraft:shulker", "monster");
    open.extra.counter = 30;
    shulker::hit_by_bullet(&mut open);
    assert!(open.extra.flag2);
    assert!(shulker::teleport_pending(&open));
}

#[test]
fn a_drawn_low_health_teleport_replaces_the_bullet_duplication() {
    let (mut m, _, _) = spawn(Species::Shulker, "minecraft:shulker", "monster");
    m.extra.counter = 30;
    m.extra.flag = true;
    shulker::hit_by_bullet(&mut m);
    assert!(!m.extra.flag2);
    assert!(shulker::teleport_pending(&m));
}

#[test]
fn a_shulker_below_half_health_teleports_on_a_one_in_four_draw() {
    let (mut hurt, base, mut synced) = spawn(Species::Shulker, "minecraft:shulker", "monster");
    synced.set_health(10.0);
    hurt.random = LegacyRandom::new(first_draw_seed(true));
    shulker::after_hurt(&mut hurt, &base, synced.read());
    assert!(hurt.extra.flag);

    let (mut missed, base, mut synced) = spawn(Species::Shulker, "minecraft:shulker", "monster");
    synced.set_health(10.0);
    missed.random = LegacyRandom::new(first_draw_seed(false));
    shulker::after_hurt(&mut missed, &base, synced.read());
    assert!(!missed.extra.flag);

    let (mut healthy, base, mut synced) = spawn(Species::Shulker, "minecraft:shulker", "monster");
    synced.set_health(20.0);
    healthy.random = LegacyRandom::new(first_draw_seed(true));
    shulker::after_hurt(&mut healthy, &base, synced.read());
    assert!(!healthy.extra.flag);
}

#[test]
fn a_witch_holds_every_drunk_potion_in_its_main_hand() {
    for item in [
        "minecraft:potion",
        "minecraft:water_breathing",
        "minecraft:fire_resistance",
        "minecraft:healing",
        "minecraft:swiftness",
    ] {
        assert!(witch::holds_potion(item), "{item}");
    }
    assert!(!witch::holds_potion("minecraft:glass_bottle"));
    assert!(!witch::holds_potion("minecraft:stick"));
}

#[test]
fn a_witch_killed_mid_drink_drops_its_main_hand_potion() {
    let (mut m, _, mut synced) = spawn(Species::Witch, "minecraft:witch", "monster");
    let potion = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:healing");
    arm_mainhand(&mut m, potion);
    m.extra.using_item = 32;
    m.extra.flag = true;
    let held = drops::slot_item(&m, "mainhand").expect("the drink stays in the main hand");
    assert!(witch::holds_potion(&held.item));

    assert!(die(&mut m, &mut synced, false).is_empty());
    assert!(drops::slot_item(&m, "mainhand").is_some());

    let dropped = die(&mut m, &mut synced, true);
    assert!(
        matches!(&dropped[..], [drops::Drop::Item(stack)] if &*stack.item == "minecraft:potion" && stack.count == 1),
        "{dropped:?}"
    );
    assert!(drops::slot_item(&m, "mainhand").is_none());
}

struct Field {
    targets: Vec<(Who, Aabb)>,
    tree: Vec<Who>,
}
impl ProjectileWorld for Field {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &self.targets
    }
    fn owner_tree_contains(&self, _: Who, candidate: Who) -> bool {
        self.tree.contains(&candidate)
    }
    fn outside_owner_collision_range(&self, _: Who, swept: Aabb) -> bool {
        !self
            .targets
            .iter()
            .any(|(who, bounds)| self.tree.contains(who) && bounds.intersects(swept))
    }
}

fn arrow(owner: Option<Who>) -> Projectile {
    let kind = ProjectileKind::Arrow {
        base_damage: 2.0,
        critical: false,
        effect: None,
    };
    Projectile::new(kind, Vec3::new(0.5, 100.5, 0.5), owner)
}

fn fly(p: &mut Projectile, field: &Field, velocity: Vec3) -> (bool, Hit, Vec3) {
    let mut pos = Vec3::new(0.5, 100.5, 0.5);
    let mut vel = velocity;
    let mut random = LegacyRandom::new(1);
    let (keep, hit) = p.tick(field, &mut pos, &mut vel, &mut random);
    (keep, hit, pos)
}

fn box_at(who: Who, min_x: f64, max_x: f64) -> (Who, Aabb) {
    let bounds = Aabb::new(Vec3::new(min_x, 100.0, 0.0), Vec3::new(max_x, 101.0, 1.0));
    (who, bounds)
}

#[test]
fn an_arrow_cannot_hit_its_owner_before_it_has_left_them() {
    let field = Field {
        targets: vec![box_at(Who::Player, 0.6, 1.4)],
        tree: vec![Who::Player],
    };
    let mut fresh = arrow(Some(Who::Player));
    assert!(!fresh.left_owner);
    let (keep, hit, _) = fly(&mut fresh, &field, Vec3::new(1.0, 0.0, 0.0));
    assert!(keep);
    assert_eq!(hit, Hit::None);
    assert!(!fresh.left_owner);
}

#[test]
fn an_arrow_hits_its_owner_once_it_has_left_them() {
    let field = Field {
        targets: vec![box_at(Who::Player, 0.6, 1.4)],
        tree: vec![Who::Player],
    };
    let mut p = arrow(Some(Who::Player));
    p.left_owner = true;
    let (keep, hit, _) = fly(&mut p, &field, Vec3::new(1.0, 0.0, 0.0));
    assert!(!keep);
    assert!(
        matches!(
            hit,
            Hit::Entity {
                who: Who::Player,
                ..
            }
        ),
        "{hit:?}"
    );
}

#[test]
fn a_fast_arrow_sets_left_owner_the_tick_it_clears_the_owner_box() {
    let field = Field {
        targets: vec![box_at(Who::Player, 0.0, 1.0)],
        tree: vec![Who::Player],
    };
    let mut slow = arrow(Some(Who::Player));
    fly(&mut slow, &field, Vec3::new(0.1, 0.0, 0.0));
    assert!(!slow.left_owner);

    let mut boosted = arrow(Some(Who::Player));
    let (keep, hit, pos) = fly(&mut boosted, &field, Vec3::new(2.0, 0.0, 0.0));
    assert!(keep);
    assert_eq!(hit, Hit::None);
    assert!((pos.x - 2.5).abs() < 1e-9, "{pos:?}");
    assert!(boosted.left_owner);
}

#[test]
fn an_arrow_ignores_its_owners_root_vehicle_until_it_has_left_the_tree() {
    let field = Field {
        targets: vec![box_at(Who::Mob(7), 0.6, 1.4)],
        tree: vec![Who::Player, Who::Mob(7)],
    };
    let mut p = arrow(Some(Who::Player));
    p.owner_vehicle = Some(7);
    let (keep, hit, _) = fly(&mut p, &field, Vec3::new(1.0, 0.0, 0.0));
    assert!(keep);
    assert_eq!(hit, Hit::None);
    assert!(!p.left_owner);

    let mut left = arrow(Some(Who::Player));
    left.owner_vehicle = Some(7);
    left.left_owner = true;
    let (keep, hit, _) = fly(&mut left, &field, Vec3::new(1.0, 0.0, 0.0));
    assert!(!keep);
    assert!(
        matches!(
            hit,
            Hit::Entity {
                who: Who::Mob(7),
                ..
            }
        ),
        "{hit:?}"
    );
}

struct Ridden;
impl MobRides for Ridden {
    fn vehicle(&self, _: u32) -> Option<u32> {
        None
    }
    fn first_passenger(&self, _: u32) -> Option<u32> {
        Some(99)
    }
    fn passenger_count(&self, _: u32) -> usize {
        1
    }
}

struct Passenger;
impl MobRides for Passenger {
    fn vehicle(&self, _: u32) -> Option<u32> {
        Some(5)
    }
    fn first_passenger(&self, _: u32) -> Option<u32> {
        None
    }
    fn passenger_count(&self, _: u32) -> usize {
        0
    }
}

#[test]
fn a_mob_on_a_climbable_block_is_not_pushable() {
    let (mut m, _, synced) = spawn(Species::Cow, "minecraft:cow", "creature");
    assert!(m.pushable(synced.read(), 1, &EmptyRides));
    m.on_climbable = true;
    assert!(!m.pushable(synced.read(), 1, &EmptyRides));
}

#[test]
fn bats_shulkers_and_the_dead_are_never_pushable() {
    let (bat, _, synced) = spawn(Species::Bat, "minecraft:bat", "ambient");
    assert!(!bat.pushable(synced.read(), 1, &EmptyRides));
    let (shell, _, synced) = spawn(Species::Shulker, "minecraft:shulker", "monster");
    assert!(!shell.pushable(synced.read(), 1, &EmptyRides));
    let (cow, _, mut synced) = spawn(Species::Cow, "minecraft:cow", "creature");
    synced.set_health(0.0);
    assert!(!cow.pushable(synced.read(), 1, &EmptyRides));
}

#[test]
fn a_ridden_horse_is_not_pushable_but_a_ridden_cow_is() {
    let (horse, _, synced) = spawn(Species::Horse, "minecraft:horse", "creature");
    assert!(horse.pushable(synced.read(), 1, &EmptyRides));
    assert!(!horse.pushable(synced.read(), 1, &Ridden));
    let (cow, _, synced) = spawn(Species::Cow, "minecraft:cow", "creature");
    assert!(cow.pushable(synced.read(), 1, &Ridden));
}

#[test]
fn repeated_cures_cap_major_positive_gossip_at_twenty() {
    assert_eq!(GossipType::MajorPositive.max(), 20);
    let mut one = Gossips::default();
    one.add(
        PLAYER,
        GossipType::MajorPositive,
        REPUTATION_CHANGE_PER_EVENT,
    );
    assert_eq!(one.get(PLAYER, GossipType::MajorPositive), 20);
    assert_eq!(one.reputation(PLAYER), 100);

    let mut many = Gossips::default();
    for _ in 0..10 {
        many.add(
            PLAYER,
            GossipType::MajorPositive,
            REPUTATION_CHANGE_PER_EVENT,
        );
        assert!(many.get(PLAYER, GossipType::MajorPositive) <= 20);
    }
    assert_eq!(many.get(PLAYER, GossipType::MajorPositive), 20);
    assert_eq!(many.reputation(PLAYER), one.reputation(PLAYER));
}

#[test]
fn capped_major_positive_gossip_never_fades_with_the_days() {
    let mut g = Gossips::default();
    for _ in 0..3 {
        g.add(
            PLAYER,
            GossipType::MajorPositive,
            REPUTATION_CHANGE_PER_EVENT,
        );
    }
    for _ in 0..30 {
        g.decay();
    }
    assert_eq!(g.get(PLAYER, GossipType::MajorPositive), 20);
    assert_eq!(g.reputation(PLAYER), 100);
}

#[test]
fn an_angry_zombified_piglin_gives_no_player_credit_without_a_hit() {
    let (mut m, _, mut synced) = spawn(
        Species::ZombifiedPiglin,
        "minecraft:zombified_piglin",
        "monster",
    );
    m.ai.target = Some(Who::Player);
    m.extra.anger = 400;
    m.extra.angry_at = Some(Who::Player);
    m.extra.flag2 = true;
    assert_eq!(m.ai.last_hurt_by_player, 0);

    let credited = m.ai.last_hurt_by_player > 0;
    assert_eq!(drops::experience_reward(&mut m, credited, true), None);

    m.ai.last_hurt_by_player = 100;
    let credited = m.ai.last_hurt_by_player > 0;
    assert_eq!(drops::experience_reward(&mut m, credited, true), Some(5));
    assert_eq!(drops::experience_reward(&mut m, credited, false), None);

    m.ai.last_hurt_by_player = 0;
    arm_mainhand(&mut m, ItemStack::new("minecraft:golden_sword", 1));
    assert!(die(&mut m, &mut synced, false).is_empty());
    assert!(drops::slot_item(&m, "mainhand").is_some());
}

#[test]
fn passengers_leashed_and_ordinary_mobs_differ_in_custom_persistence() {
    let (mut m, _, synced) = spawn(Species::Zombie, "minecraft:zombie", "monster");
    assert!(!requires_custom_persistence(
        1,
        &m,
        synced.read(),
        &EmptyRides
    ));
    assert!(requires_custom_persistence(
        1,
        &m,
        synced.read(),
        &Passenger
    ));
    m.extra.leash = Some(Holder::Player);
    assert!(requires_custom_persistence(
        1,
        &m,
        synced.read(),
        &EmptyRides
    ));
}
