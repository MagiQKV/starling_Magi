//! AI goals of native mod mob handles.
use super::commands::Target;
use super::native_mob_refs::{mob_body, mob_body_mut, mob_key};
use super::native_namespaced_id::namespaced;
use mod_api::{GoalSpec, MobFilter, MobGoalEntry, MobRef};
use sunrise_sim::mobs::{
    self, MobRows as _, Species,
    goals::{
        Avoid, AvoidEntity, BreathAir, Breed, ClimbOnTopOfPowderSnow, Cx, EatBlock, FleeSun, Float,
        FollowMob, FollowParent, Goal, HurtByTarget, LeapAtTarget, LookAtPlayer, MeleeAttack,
        NearestTarget, Panic, Prey, RandomLookAround, RestrictSun, Stroll, Tempt, TryFindWater,
    },
    nav::NavKind,
};
use sunrise_sim::store::key::EntityKey;

/// The goal's kind id ([`GoalSpec::id`]) of a registered goal, by its
/// internal name: the plain vanilla kinds map to their snake_case id, and a
/// species variant of one (a bee's `BeeHurtByOtherGoal`, a labeled stroll)
/// keeps its own vanilla name, as `goals` reads it and `remove_goal` takes
/// it to remove that one.
pub(in crate::game::server_side) fn goal_id(name: &str) -> &str {
    match name {
        "Float" => "float",
        "ClimbOnTopOfPowderSnow" => "climb_on_top_of_powder_snow",
        "Panic" => "panic",
        "Stroll" => "stroll",
        "LookAtPlayer" => "look_at_player",
        "RandomLookAround" => "random_look_around",
        "MeleeAttack" => "melee_attack",
        "LeapAtTarget" => "leap_at_target",
        "AvoidEntity" => "avoid_entity",
        "Tempt" => "tempt",
        "Breed" => "breed",
        "FollowParent" => "follow_parent",
        "FollowMobGoal" => "follow_mob",
        "RestrictSun" => "restrict_sun",
        "FleeSun" => "flee_sun",
        "EatBlock" => "eat_block",
        "BreathAir" => "breath_air",
        "TryFindWater" => "try_find_water",
        "NearestTarget" => "nearest_target",
        "HurtByTarget" => "hurt_by_target",
        other => other,
    }
}

/// The supported `Mob` classes that do not inherit `PathfinderMob`.
fn pathfinder(species: Species) -> bool {
    !matches!(species, Species::Bat | Species::Ghast | Species::Phantom)
}

impl crate::game::ServerGame<'_> {
    /// `GoalSelector.addGoal(priority, goal)` on a mob's goal selector.
    /// Refuses a stale or unavailable mob, a client, and the dragon (it
    /// keeps no selector); a goal the mob's vanilla class does not hold (a
    /// `PathfinderMob` goal for a bat, ghast or phantom, `BreedGoal` or
    /// `FollowParentGoal` for a mob that is no animal); and non-finite
    /// numbers, negative speeds and distances, a probability outside
    /// 0..=1, a negative interval, and an unknown species id (in `prey`,
    /// `what` or `only`) or empty `items`. The target selector's kinds
    /// (`nearest_target`, `hurt_by_target`) go in through
    /// `add_target_goal`; both selectors take them, as vanilla's two
    /// selectors do.
    pub fn mob_add_goal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: MobRef,
        priority: i32,
        goal: &GoalSpec,
    ) -> bool {
        let Some(Target::Mob(id)) = self.native_entity_target(lp, mob.entity()) else {
            return false;
        };
        let Some((species, navigation)) = mob_body(lp, id).map(|m| (m.species(), m.ai.nav.kind))
        else {
            return false;
        };
        let Some(goal) = self.boxed_goal(species, navigation, goal) else {
            return false;
        };
        let Some(m) = mob_body_mut(lp, id) else {
            return false;
        };
        m.ai.goals.add_boxed(priority, goal);
        true
    }

    /// `GoalSelector.addGoal` on the mob's target selector. The same rules
    /// as `add_goal`.
    pub fn mob_add_target_goal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: MobRef,
        priority: i32,
        goal: &GoalSpec,
    ) -> bool {
        let Some(Target::Mob(id)) = self.native_entity_target(lp, mob.entity()) else {
            return false;
        };
        let Some((species, navigation)) = mob_body(lp, id).map(|m| (m.species(), m.ai.nav.kind))
        else {
            return false;
        };
        let Some(goal) = self.boxed_goal(species, navigation, goal) else {
            return false;
        };
        let Some(m) = mob_body_mut(lp, id) else {
            return false;
        };
        m.ai.targets.add_boxed(priority, goal);
        true
    }

    /// `GoalSelector.removeGoal` on the goal selector, by kind: every goal
    /// whose id, as `goals` reads it, is `id` goes (`removeAllGoals`), a
    /// running one stopped first. How many went; None for a stale or
    /// unavailable mob, a client, and the dragon. Nothing in a mob's tick
    /// resolves, as its copy is held out there: add what a mod needs in
    /// `entity_join`, which fires for a loaded chunk's mobs too.
    pub(in crate::game) fn mob_remove_goal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: MobRef,
        id: &str,
    ) -> Option<usize> {
        let Some(Target::Mob(entity)) = self.native_entity_target(lp, mob.entity()) else {
            return None;
        };
        let key = mob_key(lp, entity)?;
        self.remove_from_selector(lp, key, id, false)
    }

    /// `GoalSelector.removeGoal` on the target selector, by kind, as
    /// `remove_goal` does on the goal selector.
    pub(in crate::game) fn mob_remove_target_goal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: MobRef,
        id: &str,
    ) -> Option<usize> {
        let Some(Target::Mob(entity)) = self.native_entity_target(lp, mob.entity()) else {
            return None;
        };
        let key = mob_key(lp, entity)?;
        self.remove_from_selector(lp, key, id, true)
    }

    /// `GoalSelector.getRunningGoals` read wider: every goal of the goal
    /// selector as a `MobGoalEntry` (the priority, the kind id and
    /// whether it runs), in registration order. None for a stale or
    /// unavailable mob, a client, and the dragon.
    pub(in crate::game) fn mob_goals(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mob: MobRef,
    ) -> Option<Vec<MobGoalEntry>> {
        let Some(Target::Mob(id)) = self.native_entity_target(lp, mob.entity()) else {
            return None;
        };
        let m = mob_body(lp, id)?;
        Some(
            m.ai.goals
                .entries()
                .map(|(priority, name, running)| MobGoalEntry {
                    priority,
                    id: goal_id(name),
                    running,
                })
                .collect(),
        )
    }

    /// Every goal of the target selector, as `goals` reads the goal
    /// selector's.
    pub(in crate::game) fn mob_target_goals(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mob: MobRef,
    ) -> Option<Vec<MobGoalEntry>> {
        let Some(Target::Mob(id)) = self.native_entity_target(lp, mob.entity()) else {
            return None;
        };
        let m = mob_body(lp, id)?;
        Some(
            m.ai.targets
                .entries()
                .map(|(priority, name, running)| MobGoalEntry {
                    priority,
                    id: goal_id(name),
                    running,
                })
                .collect(),
        )
    }

    /// Runs `removeGoal` with lent mob rows so `stop` sees tick `Cx`; returns `None` if random is lent.
    fn remove_from_selector(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: &str,
        targets: bool,
    ) -> Option<usize> {
        let snapshot: Vec<_> = {
            let lv = &lp.common.lv;
            let rides = self.mob_rides(lp);
            lv.bodies
                .mobs
                .iter()
                .filter_map(|(key, m)| {
                    let base = lv.store.base(key)?;
                    let synced = sunrise_sim::mobs::mob_synced_ref(&lv.store, key)?;
                    Some(m.seen(
                        base,
                        synced,
                        &rides,
                        self.common.level.player_uuid,
                        self.items(),
                    ))
                })
                .collect()
        };
        let (removed, events) = self.with_lent_mobs(lp, |game, lp, mobs| {
            let pos = mobs.row(key)?.base.position();
            let mut lent = sunrise_sim::health::LentLevel::take(&mut lp.common.lv.world).ok()?;
            let mob_at = crate::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let mut w = mob_at.mob_world_base(&snapshot);
            w.difficulty = game
                .common
                .local_difficulty(&lp.common, [pos.x, pos.y, pos.z]);
            let mut events = Vec::new();
            let removed = {
                let mut level = sunrise_sim::health::DamageLevel::lent(
                    &lp.common.lv.world,
                    game.common.level_data.game_time,
                    game.common.pack.assets.registry,
                    &mut lent,
                    Some(world_items!(game)),
                    Some(&game.common.pack.block_registries),
                    &game.common.damage_hooks,
                    server_damage_tags!(game),
                    w.rides,
                )
                .with_clocks(game.common.ui.clocks.loot_values())
                .with_variants(world_variants!(game))
                .with_reads(crate::game::server_side::entity_server::hit_reads_of!(lp; game));
                let removed = mobs.row_mut(key).map(|t| {
                    let mut selector = if targets {
                        std::mem::take(&mut t.mob.ai.targets)
                    } else {
                        std::mem::take(&mut t.mob.ai.goals)
                    };
                    let mut cx = Cx {
                        w: &w,
                        level: &mut level,
                        events: &mut events,
                        base: t.base,
                        synced: t.synced,
                    };
                    let removed = selector.remove_all(|g| goal_id(g.name()) == id, t.mob, &mut cx);
                    if targets {
                        t.mob.ai.targets = selector;
                    } else {
                        t.mob.ai.goals = selector;
                    }
                    removed
                });
                mobs::apply_brain_events(mobs, &mut level, &mut events, 0, w.teams);
                removed
            };
            drop(w);
            lent.give_back(&mut lp.common.lv.world).ok()?;
            Some((removed?, events))
        })?;
        self.handle_mob_events(lp, events).ok();
        Some(removed)
    }

    /// The goal `goal` names, built as the species code builds it, for a
    /// mob of `species`: None when the numbers are not ones vanilla's
    /// constructor takes or the mob's class does not hold the goal. The
    /// species ids of a filter resolve through the mob type table, a bare
    /// id in `minecraft:`'s, as the effects' ids read.
    pub fn boxed_goal(
        &self,
        species: Species,
        navigation: NavKind,
        goal: &GoalSpec,
    ) -> Option<Box<dyn Goal>> {
        let needs_pathfinder = !matches!(
            goal,
            GoalSpec::Float
                | GoalSpec::ClimbOnTopOfPowderSnow
                | GoalSpec::LookAtPlayer { .. }
                | GoalSpec::RandomLookAround
                | GoalSpec::LeapAtTarget { .. }
                | GoalSpec::EatBlock
                | GoalSpec::FollowMob { .. }
                | GoalSpec::NearestTarget { .. }
        );
        if needs_pathfinder && !pathfinder(species) {
            return None;
        }
        if matches!(goal, GoalSpec::FollowMob { .. })
            && !matches!(
                navigation,
                NavKind::Ground | NavKind::WallClimber | NavKind::Flying
            )
        {
            return None;
        }
        let animal_only = matches!(goal, GoalSpec::Breed { .. } | GoalSpec::FollowParent { .. });
        if animal_only && !mobs::drops::is_animal(species) {
            return None;
        }
        match goal {
            GoalSpec::Float => Some(Box::new(Float)),
            GoalSpec::ClimbOnTopOfPowderSnow => Some(Box::new(ClimbOnTopOfPowderSnow)),
            GoalSpec::Panic { speed, water_range } => {
                if !speed.is_finite() || *speed < 0.0 || water_range.is_some_and(|r| r < 0) {
                    return None;
                }
                let mut g = Panic::new(*speed);
                g.water_range = *water_range;
                Some(Box::new(g))
            }
            GoalSpec::Stroll {
                speed,
                interval,
                water_avoiding,
                swim,
                flying,
            } => {
                if !speed.is_finite()
                    || *speed < 0.0
                    || *interval < 0
                    || water_avoiding.is_some_and(|p| !p.is_finite() || !(0.0..=1.0).contains(&p))
                {
                    return None;
                }
                let mut g = Stroll::new(*speed);
                g.interval = *interval;
                g.water_avoiding = *water_avoiding;
                g.swim = *swim;
                g.flying = *flying;
                Some(Box::new(g))
            }
            GoalSpec::LookAtPlayer {
                range,
                probability,
                only_horizontal,
                mobs,
                only,
            } => {
                if !range.is_finite()
                    || *range < 0.0
                    || !probability.is_finite()
                    || !(0.0..=1.0).contains(probability)
                {
                    return None;
                }
                let only = match only {
                    None => None,
                    Some(id) => Some(self.species_of(id)?),
                };
                let mut g = if *mobs {
                    LookAtPlayer::mobs(*range)
                } else {
                    LookAtPlayer::new(*range)
                };
                g.probability = *probability;
                g.only_horizontal = *only_horizontal;
                g.only = only;
                Some(Box::new(g))
            }
            GoalSpec::RandomLookAround => Some(Box::new(RandomLookAround::default())),
            GoalSpec::MeleeAttack {
                speed,
                follow_unseen,
            } => {
                if !speed.is_finite() || *speed < 0.0 {
                    return None;
                }
                Some(Box::new(MeleeAttack::new(*speed, *follow_unseen)))
            }
            GoalSpec::LeapAtTarget { yd } => {
                if !yd.is_finite() {
                    return None;
                }
                Some(Box::new(LeapAtTarget::new(*yd)))
            }
            GoalSpec::AvoidEntity {
                what,
                max_dist,
                walk,
                sprint,
            } => {
                if !max_dist.is_finite()
                    || *max_dist < 0.0
                    || !walk.is_finite()
                    || *walk < 0.0
                    || !sprint.is_finite()
                    || *sprint < 0.0
                {
                    return None;
                }
                let what = match what {
                    MobFilter::Player => Avoid::Player,
                    MobFilter::Species(ids) => Avoid::Species(self.species_list(ids)?),
                    _ => unreachable!("&MobFilter: unhandled variant"),
                };
                Some(Box::new(AvoidEntity::new(what, *max_dist, *walk, *sprint)))
            }
            GoalSpec::Tempt {
                speed,
                items,
                can_scare,
            } => {
                if !speed.is_finite() || *speed < 0.0 || items.is_empty() {
                    return None;
                }
                let items: Vec<String> = items.iter().map(|id| namespaced(id)).collect::<Vec<_>>();
                Some(Box::new(Tempt::new(*speed, items.into(), *can_scare)))
            }
            GoalSpec::Breed { speed } => {
                if !speed.is_finite() || *speed < 0.0 {
                    return None;
                }
                Some(Box::new(Breed::new(*speed)))
            }
            GoalSpec::FollowParent { speed } => {
                if !speed.is_finite() || *speed < 0.0 {
                    return None;
                }
                Some(Box::new(FollowParent::new(*speed)))
            }
            GoalSpec::FollowMob { speed, stop, area } => {
                if !speed.is_finite()
                    || *speed < 0.0
                    || !stop.is_finite()
                    || *stop < 0.0
                    || !area.is_finite()
                    || *area < 0.0
                {
                    return None;
                }
                Some(Box::new(FollowMob::new(*speed, *stop, *area)))
            }
            GoalSpec::RestrictSun => Some(Box::new(RestrictSun)),
            GoalSpec::FleeSun { speed } => {
                if !speed.is_finite() || *speed < 0.0 {
                    return None;
                }
                Some(Box::new(FleeSun::new(*speed)))
            }
            GoalSpec::EatBlock => Some(Box::new(EatBlock::default())),
            GoalSpec::BreathAir => Some(Box::new(BreathAir::default())),
            GoalSpec::TryFindWater => Some(Box::new(TryFindWater::default())),
            GoalSpec::NearestTarget {
                prey,
                must_see,
                must_reach,
                interval,
            } => {
                if *interval < 0 {
                    return None;
                }
                let prey = match prey {
                    MobFilter::Player => Prey::Player,
                    MobFilter::Species(ids) => Prey::Species(self.species_list(ids)?),
                    _ => unreachable!("&MobFilter: unhandled variant"),
                };
                let mut g = NearestTarget::new(prey, *must_see);
                g.must_reach = *must_reach;
                g.interval = *interval;
                Some(Box::new(g))
            }
            GoalSpec::HurtByTarget { alert } => {
                let mut g = HurtByTarget::new();
                g.alert = *alert;
                Some(Box::new(g))
            }
            _ => unreachable!("&GoalSpec: unhandled variant"),
        }
    }

    /// Every species id of a filter, all of them known; None when one is
    /// not. Bare ids read as `minecraft:`'s.
    fn species_list(&self, ids: &[String]) -> Option<Vec<Species>> {
        if ids.is_empty() {
            return None;
        }
        ids.iter().map(|id| self.species_of(id)).collect()
    }

    /// The species of the mob type `id` names (`minecraft:zombie`).
    fn species_of(&self, id: &str) -> Option<Species> {
        self.common
            .res
            .mob_types()
            .get(&namespaced(id))
            .map(|t| t.species)
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
