//! Mod goals on mobs (arismoko/horizon#1077): the parts a mod attaches to an
//! entity type register their goals at every `Mob` construction, right after
//! the species' own, and the engine wraps each in a [`ModGoal`] that gives the
//! mod its own mob, the tick's read view, its random and its writes.
//!
//! The read view answers through the generated `Backend` impl at the bottom:
//! the ticking mob itself, the player the tick sees and the tick's snapshot of
//! the other entities; entity data the snapshot does not carry is refused its
//! typed refusal, and every other backend read forwards to the real backend of
//! the game host behind the tick. The engine's own goals are
//! untouched, and a mob whose type no mod attached a part to pays nothing.
use super::{
    Mob, MobRead, MobSyncedRef, MobWorld,
    goals::{Cx, Goal as EngineGoal, GoalSelector},
};
use crate::store::base::EntityBase;
use mod_api::WorldEpoch;

/// The native side a mod goal runs against (the `mob_hooks` pattern): the
/// game's facts for the tick's read view, and the one call that runs a goal
/// with its live context, which only the game side can build. Handed to
/// the mob tick once beside `mob_world_base`, `None` in `MobWorld::goal_host`
/// wherever no mod attached an entity part — so no other side runs one.
pub trait GoalHost {
    /// The handles' epoch: a handle of an earlier world refuses.
    fn epoch(&self) -> Option<WorldEpoch>;
    /// Whether a merchant lent to this tick remains available to server hooks.
    fn merchant_is_live(&self, base: &EntityBase) -> bool;
    /// Read the current offers, including a guest's more recent trade session.
    fn merchant_offers_lent(
        &self,
        mob: &Mob,
        base: &EntityBase,
    ) -> Option<Vec<mod_api::MerchantOffer>>;
    /// Resolve the player currently trading with the lent merchant.
    fn merchant_trading_player_lent(
        &self,
        mob: &Mob,
        base: &EntityBase,
    ) -> Option<mod_api::PlayerRef>;
    /// Current XP and level, including an open guest's trading session.
    fn merchant_trade_state_lent(&self, mob: &Mob, base: &EntityBase) -> (i32, i32);
    /// Lend a vehicle's player seats in source order. True if the visitor stopped the visit.
    fn visit_player_passenger_seats(
        &self,
        vehicle: u32,
        visit: &mut dyn FnMut(i64, u32) -> bool,
    ) -> bool;
    /// The next rider of an object that was not lent to the mob tick, including retained riders.
    fn next_passenger_seat(&self, vehicle: u32, after: Option<u32>) -> Option<u32>;
    /// The actual parent of an object that was not lent, even if it has no handle.
    fn passenger_vehicle(&self, rider: u32) -> Option<u32>;
    /// Whether this player steers the lent mob.
    fn mob_player_controls(&self, mob: &Mob, player: u32) -> bool;
    /// Dismount location using a mob lent out of the game list.
    fn mob_dismount_location(
        &self,
        vehicle: Option<(&Mob, &EntityBase)>,
        vehicle_id: u32,
        rider: Option<MobRead<'_>>,
        passenger: mod_api::EntityRef,
    ) -> Option<[f64; 3]>;
    /// The game's complete portal eligibility, including player passengers.
    fn mob_can_use_portal(&self, mob: MobRead<'_>) -> bool;
    /// Compute climbing from the game's collision and climbing registry.
    fn mob_is_climbing(&self, mob: MobRead<'_>) -> bool;
    /// The raw `setLastHurtMob` record (target id, holder tick) of a living holder that
    /// resolves in the ordinary game view during the tick: a player, or an armor stand or the
    /// dragon of this level. Its target is resolved in the tick's view, where a lent mob is visible.
    fn living_last_hurt_record(&self, living: mod_api::LivingRef) -> Option<(u32, i32)>;
    /// Player credit for a mob, distinguishing absent credit from an unresolved player.
    fn mob_player_credit(&self, mob: &Mob, base: &EntityBase) -> Option<Option<u32>>;
    /// The mob `attacker` that hurt a lent mob, when it is not in this level
    /// under that id: in another loaded level, or under the id a dimension
    /// change gave it.
    fn mob_attacker_elsewhere(&self, attacker: u32) -> Option<mod_api::EntityRef>;
    /// Whether `entity` is a mob resident in another loaded level, whose
    /// identity reads the game answers (a credited mob that changed dimension).
    fn mob_in_other_level(&self, entity: mod_api::EntityRef) -> bool;
    /// Read a lent mob's current target with the game's target validation.
    fn mob_target(
        &self,
        mob: MobRead<'_>,
        actor: MobRead<'_>,
        world: &MobWorld<'_>,
    ) -> Option<mod_api::LivingRef>;
    /// Saved tags borrowed from the host for a mob currently lent to the tick.
    fn mob_tags(&self, mob: &Mob, base: &EntityBase) -> Option<mod_api::EntityTags<'_>>;
    /// Display name of a mob currently lent to the tick.
    fn mob_name(&self, mob: MobRead<'_>, actor: MobRead<'_>, world: &MobWorld<'_>) -> String;
    /// Whether a mob currently lent to the tick has joined its level.
    fn mob_added_to_level(&self, mob: &Mob, base: &EntityBase) -> bool;
    /// Portal cooldown of a mob currently lent to the tick.
    fn mob_portal_cooldown(&self, mob: &Mob, base: &EntityBase) -> i32;
    /// Whether a mob currently lent to the tick refuses a damage type.
    fn mob_invulnerable_to_damage(&self, mob: MobRead<'_>, damage_type: &str) -> bool;
    /// A lent mob's supporting block, or the block just below its feet.
    fn mob_on_block(&self, mob: &Mob, base: &EntityBase) -> [i32; 3];
    /// Whether two validated entities may damage each other through teams.
    fn entities_team_damage_allowed(
        &self,
        entity: mod_api::EntityRef,
        entity_mob: Option<MobRead<'_>>,
        source: mod_api::EntityRef,
        source_mob: Option<MobRead<'_>>,
        actor: MobRead<'_>,
        world: &MobWorld<'_>,
    ) -> Option<bool>;
    /// Run `goal`'s `op` on the mob in hand with the tick's `MobWorld`, naming
    /// `mod_id`'s `part` in a panic. None where this side runs no mod goals.
    fn run_goal(
        &self,
        goal: &mut Box<dyn mod_api::Goal>,
        m: &mut Mob,
        base: &mut EntityBase,
        synced: MobSyncedRef<'_>,
        w: &MobWorld<'_>,
        op: GoalOp,
        mod_id: &'static str,
        part: &'static str,
    ) -> Option<bool>;
    /// Run `behavior`'s `op` on the mob in hand with the tick's `MobWorld`,
    /// naming `mod_id`'s `part` in a panic, over the same mob-tick view a
    /// goal gets (#824). None where this side runs no mod behaviors.
    fn run_behavior(
        &self,
        behavior: &mut Box<dyn mod_api::Behavior>,
        m: &mut Mob,
        base: &mut EntityBase,
        synced: MobSyncedRef<'_>,
        w: &MobWorld<'_>,
        op: BehaviorOp,
        mod_id: &'static str,
        part: &'static str,
    ) -> Option<bool>;
}

/// One mod goal call the engine's selectors make.
#[derive(Clone, Copy, Debug)]
pub enum GoalOp {
    /// `Goal::can_use`.
    CanUse,
    /// `Goal::can_continue`.
    CanContinue,
    /// `Goal::start`.
    Start,
    /// `Goal::stop`.
    Stop,
    /// `Goal::tick`.
    Tick,
}

/// One mod behavior call the ported brains make (#824), as [`GoalOp`] names
/// a goal's.
#[derive(Clone, Copy, Debug)]
pub enum BehaviorOp {
    /// `Behavior::check_extra_start_conditions`.
    CheckExtraStartConditions,
    /// `Behavior::start`.
    Start,
    /// `Behavior::can_still_use`.
    CanStillUse,
    /// `Behavior::tick`.
    Tick,
    /// `Behavior::stop`.
    Stop,
}

/// Staged `register_goals` additions collected at the owning `Game` boundary and
/// applied to the mob's original two selectors inside the listener's transaction.
pub struct StagedGoals {
    mob_entity: u32,
    mob_id: String,
    goals: Vec<(i32, ModGoal)>,
    targets: Vec<(i32, ModGoal)>,
}

impl StagedGoals {
    /// Start an empty staged goal buffer for mob `mob_entity` of entity type `mob_id`.
    pub fn new(mob_entity: u32, mob_id: String) -> Self {
        Self {
            mob_entity,
            mob_id,
            goals: Vec::new(),
            targets: Vec::new(),
        }
    }

    /// Apply every accepted staged goal to the mob's goal and target selectors.
    pub fn apply_to(self, goals: &mut GoalSelector, targets: &mut GoalSelector) {
        for (priority, goal) in self.goals {
            goals.add_boxed(priority, Box::new(goal));
        }
        for (priority, goal) in self.targets {
            targets.add_boxed(priority, Box::new(goal));
        }
    }

    /// Discard all staged goals behind each registering mod's panic fence.
    pub fn discard(self) {
        for (_, goal) in self.goals.into_iter().chain(self.targets) {
            mod_api::runtime::discard_registration(
                (mod_api::HookId::RegisterGoals, "register_goals"),
                Some(goal.mod_id),
                goal,
            );
        }
    }
}

impl mod_api::GoalRegistrarBackend for StagedGoals {
    fn add_goal(
        &mut self,
        mod_id: &'static str,
        part: &'static str,
        priority: i32,
        goal: Box<dyn mod_api::Goal>,
    ) {
        let goal = ModGoal::new(self.mob_entity, mod_id, part, goal);
        self.goals.push((priority, goal));
    }

    fn add_target_goal(
        &mut self,
        mod_id: &'static str,
        part: &'static str,
        priority: i32,
        goal: Box<dyn mod_api::Goal>,
    ) {
        let goal = ModGoal::new(self.mob_entity, mod_id, part, goal);
        self.targets.push((priority, goal));
    }

    fn mob_id(&self) -> &str {
        &self.mob_id
    }

    fn checkpoint(&self) -> (usize, usize) {
        (self.goals.len(), self.targets.len())
    }

    fn rollback(&mut self, (goals_len, targets_len): (usize, usize)) {
        let discarded_goals = self.goals.split_off(goals_len);
        let discarded_targets = self.targets.split_off(targets_len);
        for (_, goal) in discarded_goals.into_iter().chain(discarded_targets) {
            mod_api::runtime::discard_registration(
                (mod_api::HookId::RegisterGoals, "register_goals"),
                Some(goal.mod_id),
                goal,
            );
        }
    }
}

/// One mod goal, wrapped for the engine's selectors: the mob it runs on, the
/// mod and part a panic in it names, and the goal itself. A clone of the mob
/// (a corpse kept for its death events) keeps the wrapper's shape with the
/// goal left out — a mod goal's state is its own and no copy of it exists, and
/// a corpse runs no goals.
pub struct ModGoal {
    mob: u32,
    mod_id: &'static str,
    part: &'static str,
    goal: Option<Box<dyn mod_api::Goal>>,
}

impl ModGoal {
    fn new(
        mob: u32,
        mod_id: &'static str,
        part: &'static str,
        goal: Box<dyn mod_api::Goal>,
    ) -> Self {
        Self {
            mob,
            mod_id,
            part,
            goal: Some(goal),
        }
    }

    /// Run `op` on the goal through the tick's goal host, which builds the
    /// context and names the mod in a panic. None — the caller's idle answer —
    /// where the goal is gone (a clone) or the side ticking is not the
    /// native-authoritative one (`goal_host`, as `mob_hooks` asks nothing
    /// there).
    fn run(&mut self, m: &mut Mob, cx: &mut Cx, op: GoalOp) -> Option<bool> {
        let goal = self.goal.as_mut()?;
        cx.w.goal_host?.run_goal(
            goal,
            m,
            cx.base,
            cx.synced.read(),
            cx.w,
            op,
            self.mod_id,
            self.part,
        )
    }
}

impl std::fmt::Debug for ModGoal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModGoal")
            .field("mob", &self.mob)
            .field("goal", &self.goal.as_ref().map(|goal| goal.name()))
            .finish()
    }
}

impl EngineGoal for ModGoal {
    fn flags(&self) -> u8 {
        self.goal.as_ref().map_or(0, |goal| goal.flags().bits())
    }

    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.run(m, cx, GoalOp::CanUse).unwrap_or(false)
    }

    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        self.run(m, cx, GoalOp::CanContinue).unwrap_or(false)
    }

    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        let _ = self.run(m, cx, GoalOp::Start);
    }

    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        let _ = self.run(m, cx, GoalOp::Stop);
    }

    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let _ = self.run(m, cx, GoalOp::Tick);
    }

    fn every_tick(&self) -> bool {
        self.goal
            .as_ref()
            .is_some_and(|goal| goal.requires_update_every_tick())
    }

    fn interruptable(&self) -> bool {
        self.goal
            .as_ref()
            .is_some_and(|goal| goal.is_interruptable())
    }

    fn box_clone(&self) -> Box<dyn EngineGoal> {
        Box::new(ModGoal {
            mob: self.mob,
            mod_id: self.mod_id,
            part: self.part,
            goal: None,
        })
    }

    fn name(&self) -> &'static str {
        self.goal.as_ref().map_or("ModGoal", |goal| goal.name())
    }
}
