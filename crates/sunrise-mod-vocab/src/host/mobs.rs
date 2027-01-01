//! Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;
/// The host's methods both sides share of the `mobs` area, implemented by the game and reached through [`Host`].
#[sunrise_mod_api_macros::host_area]
pub trait MobsHost {
    /// Side: both.
    /// The entity as a vanilla Mob: a mob or the ender dragon. Players, armor
    /// stands, stale handles and clients are rejected. Mobs taken out for
    /// ticking are unavailable.
    fn mob(&self, entity: EntityRef) -> Option<MobRef>;
}
/// The server host's methods of the `mobs` area, implemented by the game and reached through [`ServerHost`].
#[sunrise_mod_api_macros::host_area]
pub trait MobsServerHost {
    /// Side: server.
    /// The entity as the ender dragon, or None for another kind, a stale
    /// handle or a client.
    fn dragon(&self, entity: EntityRef) -> Option<DragonRef>;
}
/// The handles' reads of the `mobs` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[sunrise_mod_api_macros::host_area]
pub trait MobsBackend {
    /// Side: server.
    /// `EnderDragonPhaseManager.getCurrentPhase`.
    fn dragon_phase(&self, dragon: DragonRef) -> Option<DragonPhase>;
    /// Side: server.
    /// `EnderDragonFight.aliveCrystals`: the crystals the last scan found
    /// (every 100 ticks). None for a stale handle, a client, or a dragon
    /// outside the End or whose fight is not loaded.
    fn dragon_alive_crystals(&self, dragon: DragonRef) -> Option<i32>;
    /// Side: server.
    /// `EnderDragonFight.hasPreviouslyKilledDragon`. None as
    /// `alive_crystals` is.
    fn dragon_previously_killed(&self, dragon: DragonRef) -> Option<bool>;
    /// Side: server.
    /// `GoalSelector.getRunningGoals` read wider: every goal of the goal
    /// selector as a `MobGoalEntry` (the priority, the kind id and
    /// whether it runs), in registration order. None for a stale or
    /// unavailable mob, a client, and the dragon.
    fn mob_goals(&self, mob: MobRef) -> Option<Vec<MobGoalEntry>>;
    /// Side: server.
    /// Every goal of the target selector, as `goals` reads the goal
    /// selector's.
    fn mob_target_goals(&self, mob: MobRef) -> Option<Vec<MobGoalEntry>>;
    /// Side: server.
    /// `PathNavigation.isDone`; None for a stale or unavailable mob, or on a
    /// client, and for the dragon (no navigation).
    fn mob_is_done(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `PathNavigation.getSpeedModifier`: the multiplier the current path
    /// is followed at (1.0 is the mob's normal speed; 0 until a path sets
    /// one). This is not the mob's movement-speed attribute. None for a
    /// stale or unavailable mob, or on a client, and for the dragon.
    fn mob_navigation_speed(&self, mob: MobRef) -> Option<f64>;

    /// Side: server.
    /// Whether this navigation may open doors.
    /// None for a stale handle, a client, a mob held out of the level,
    /// or a mob with no ground or flying navigation (water and amphibious refuse).
    fn mob_can_open_doors(&self, mob: MobRef) -> Option<bool>;

    /// Side: server.
    /// Whether this navigation may pass doors.
    /// None for a stale handle, a client, a mob held out of the level,
    /// or a mob with no ground or flying navigation (water and amphibious refuse).
    fn mob_can_pass_doors(&self, mob: MobRef) -> Option<bool>;

    /// Side: server.
    /// Whether this navigation may float.
    /// None for a stale handle, a client, a mob held out of the level,
    /// or a mob with no ground or flying navigation (water and amphibious refuse).
    fn mob_can_float(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `MoveControl.getWantedX/Y/Z`: the stored wish, even after consumption.
    /// None for a stale mob, a client, the dragon or a mob held out of the level.
    fn mob_wanted_position(&self, mob: MobRef) -> Option<[f64; 3]>;
    /// Side: server.
    /// `MoveControl.getSpeedModifier`: the stored move-control speed.
    /// None for a stale mob, a client, the dragon or a mob held out of the level.
    fn mob_speed_modifier(&self, mob: MobRef) -> Option<f64>;

    /// Side: server.
    /// `Mob.getPathfindingMalus`: what a node of `kind` costs this mob's
    /// pathfinder — its own override, else the kind's default (a negative
    /// malus closes the kind). None for a stale or unavailable mob, the
    /// dragon, or on a client.
    fn mob_pathfinding_malus(&self, mob: MobRef, kind: PathType) -> Option<f32>;
    /// Side: both.
    /// The existing portal decision for an available mob in the current level.
    fn mob_can_use_portal(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `Mob.getTarget`. Brain-backed mobs read their attack memory; piglins
    /// and hoglins use Sunrise's `ai.target` stand-in. Invalid targets, an
    /// unavailable mob or player binding, or a target without a living handle
    /// read as None. The dragon reads what a mod set, while it stays a valid
    /// target (`EnderDragon.canAttack`); its flight never sets one.
    fn mob_target(&self, mob: MobRef) -> Option<LivingRef>;
    /// Side: server.
    /// `Mob.isAggressive`, the synced mob flag (the dragon's reaches its
    /// clients as `DATA_MOB_FLAGS_ID`).
    fn mob_is_aggressive(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `TamableAnimal.isInSittingPose`: the synced sitting pose, apart from
    /// `TamableAnimal.isOrderedToSit` (the order the AI keeps and the save
    /// stores). None for a horse, another mob kind, the dragon, a stale or
    /// removed handle, or a client.
    fn mob_is_in_sitting_pose(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `Mob.isPersistenceRequired`. The dragon never despawns
    /// (`EnderDragon.checkDespawn` is empty), but keeps and saves the flag
    /// (`PersistenceRequired`).
    fn mob_persistence_required(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `Mob.requiresCustomPersistence` and its species overrides: passengers,
    /// leashed mobs and species-specific reasons to stay, such as an enderman
    /// carrying a block. Independent of `PersistenceRequired` and `NoAI`.
    /// None for an unavailable mob or the separately modeled dragon.
    fn mob_requires_custom_persistence(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `Mob.isNoAi`: the mob skips its goals and normal self-travel. Mobs in
    /// `minecraft:burn_in_daylight` can still burn in daylight, and horses
    /// still swish their tails. Saved with it as `NoAI`. None for anything
    /// but a mob.

    fn mob_no_ai(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// Whether a mod paused the mob's AI step with `set_ai_paused`. False
    /// for a mob no mod paused, whether or not it has `NoAI`. None for a
    /// stale or held-out handle, anything but a mob, the dragon, or on a
    /// client.
    fn mob_ai_paused(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `Mob.getRestrictCenter`: the restriction's block position, kept
    /// after `clear_restriction` and after a load (`[0, 0, 0]` for a mob
    /// that never had one, vanilla's `ZERO`). None for a stale or
    /// unavailable mob, a client, and the dragon.
    fn mob_restrict_center(&self, mob: MobRef) -> Option<[i32; 3]>;
    /// Side: server.
    /// `Mob.getRestrictRadius`: `-1` while the mob has no restriction.
    /// None for a stale or unavailable mob, a client, and the dragon.
    fn mob_restrict_radius(&self, mob: MobRef) -> Option<i32>;
    /// Side: server.
    /// `Mob.hasRestriction`. None for a stale or unavailable mob, a client,
    /// and the dragon.
    fn mob_has_restriction(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `Mob.isWithinRestriction(pos)`: whether the block position is inside
    /// the home area; a mob without a restriction is within everywhere, as
    /// in vanilla. None for a stale or unavailable mob, a client, and the
    /// dragon.
    fn mob_is_within_restriction(&self, mob: MobRef, at: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// `Mob.isLeftHanded`: whether the mob holds things in its left hand
    /// (the mob flags in its entity data). None for anything but a mob.
    fn mob_left_handed(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `Mob.canPickUpLoot`, with the overrides of an allay (holding
    /// something) and a sulfur cube (with no block). None for anything but
    /// a mob.
    fn mob_can_pick_up_loot(&self, mob: MobRef) -> Option<bool>;
    /// Side: server.
    /// `LivingEntity.getNoActionTime`: the ticks since the mob last had a
    /// reason to stay (a player near, a hit). Despawning and a raid's
    /// recruiting read it. None for a stale or unavailable mob, the dragon,
    /// or on a client.
    fn mob_no_action_time(&self, mob: MobRef) -> Option<i32>;
    /// Side: server.
    /// `Raider.getCurrentRaid`: the raid a raider belongs to, even a stopped
    /// one. None for a mob that is no raider or in no raid.
    fn mob_raid(&self, mob: MobRef) -> Option<RaidRef>;
}
/// The handles' writes of the `mobs` area, implemented by the game and reached through [`BackendMut`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[sunrise_mod_api_macros::host_area]
pub trait MobsBackendMut {
    // hidden: a scoped pending-child editor completes construction via the listener's host loan.
    #[doc(hidden)]
    fn initialize_pending_child(
        &mut self,
        child: UnspawnedMob,
        action: u64,
    ) -> Result<UnspawnedMob, UnspawnedMobError>;

    /// Side: server.
    /// `EnderDragonPhaseManager.setPhase`: the dragon ends its phase and
    /// begins the new one fresh (targets and counters cleared), and the
    /// clients get the synced `DATA_PHASE`. Setting the phase it holds does
    /// nothing, as in vanilla (a strafing dragon keeps its player). No
    /// random draw. False for a stale handle or a client. The new phase
    /// runs from the dragon's next tick.
    fn dragon_set_phase(&mut self, dragon: DragonRef, phase: DragonPhase) -> bool;
    /// Side: server.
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
    fn mob_add_goal(&mut self, mob: MobRef, priority: i32, goal: &GoalSpec) -> bool;
    /// Side: server.
    /// `GoalSelector.addGoal` on the mob's target selector. The same rules
    /// as `add_goal`.
    fn mob_add_target_goal(&mut self, mob: MobRef, priority: i32, goal: &GoalSpec) -> bool;
    /// Side: server.
    /// `GoalSelector.removeGoal` on the goal selector, by kind: every goal
    /// whose id, as `goals` reads it, is `id` goes (`removeAllGoals`), a
    /// running one stopped first. How many went; None for a stale or
    /// unavailable mob, a client, and the dragon. Nothing in a mob's tick
    /// resolves, as its copy is held out there: add what a mod needs in
    /// `entity_join`, which fires for a loaded chunk's mobs too.
    fn mob_remove_goal(&mut self, mob: MobRef, id: &str) -> Option<usize>;
    /// Side: server.
    /// `GoalSelector.removeGoal` on the target selector, by kind, as
    /// `remove_goal` does on the goal selector.
    fn mob_remove_target_goal(&mut self, mob: MobRef, id: &str) -> Option<usize>;
    /// Side: server.
    /// `PathNavigation.moveTo(x, y, z, speed)`: true if a path was started.
    /// Refuses a stale or unavailable mob, a client, non-finite arguments,
    /// and coordinates too large for safe block arithmetic. As in vanilla,
    /// the mob's own goals may replace the path next tick. False for the
    /// dragon, which flies by its phase and keeps no navigation.
    fn mob_move_to(&mut self, mob: MobRef, at: [f64; 3], speed: f64) -> bool;
    /// `PathNavigation.moveTo(Path, speed)`: follow a path the mod computed.
    /// Each [`PathNode`] is floored to its block, and the engine classifies
    /// the node's [`PathType`] on submit (the mod gives no types); the
    /// classification is information for the follower, never a filter: a node
    /// it calls blocked is not refused, moved or dropped, so the path is
    /// followed as given. As every `moveTo`, this trims the path: a node in a
    /// cauldron is raised onto its rim, and with avoid-sun a ground navigation
    /// cuts at the first node that can see the sky. The path is finished once
    /// its next-node index reaches the node count; [`mob_is_done`](MobsBackend::mob_is_done)
    /// is true when there is no path or it is finished. As in vanilla, taking
    /// the path leaves the navigation's recompute target (the target it last
    /// searched for) as it was: a block change on the path re-searches to that
    /// target, and with none the path is kept. The stuck check and the per-node
    /// timeout drop it, as they drop any path. Only non-finite coordinates and
    /// speeds are refused; there is no cap on the node count, and unloaded or
    /// out-of-world nodes are neither refused nor clamped: a finite coordinate
    /// at the edge of the `i32` range saturates when it is floored to its
    /// block, and every block step after it (the classifier's neighbours, the
    /// floor under a node, the follower's waypoint) saturates too, so no mod
    /// input panics the engine. As in vanilla, the mob's own goals may replace
    /// the path next tick. Refuses
    /// with a [`MoveToPathError`]: `NotFinite` for such a coordinate or speed,
    /// `Unavailable` for a stale or unavailable mob, a client, and the dragon
    /// (which flies by its phase and keeps no navigation), and `Empty` when
    /// the path has no node left to follow after the trim.
    fn mob_move_to_path(
        &mut self,
        mob: MobRef,
        nodes: Vec<PathNode>,
        speed: f64,
    ) -> Result<(), MoveToPathError>;
    /// Side: server.
    /// `PathNavigation.stop`. False for a stale or unavailable mob, or on a
    /// client, and for the dragon (no navigation).
    fn mob_stop(&mut self, mob: MobRef) -> bool;
    /// Side: server.
    /// `PathNavigation.setSpeedModifier`: sets the multiplier the current
    /// path is followed at, as `move_to`'s speed argument does. The mob's
    /// own AI — a goal's or a brain species' next `moveTo` — sets its own
    /// again, as in vanilla. False for a non-finite speed, a stale or
    /// unavailable mob, or on a client, and for the dragon.
    fn mob_set_navigation_speed(&mut self, mob: MobRef, speed: f64) -> bool;

    /// Side: server.
    /// `PathNavigation.setCanOpenDoors`: sets the navigation can_open_doors flag.
    /// Changes only this flag, leaving the current path intact. The mob's
    /// own setup may set it again. Write from `entity_join`.
    /// False for a stale handle, a client, a mob held out of the level,
    /// or a mob with no ground or flying navigation (water and amphibious refuse).
    fn mob_set_can_open_doors(&mut self, mob: MobRef, value: bool) -> bool;

    /// Side: server.
    /// `PathNavigation.setCanPassDoors`: sets the navigation can_pass_doors flag.
    /// Changes only this flag, leaving the current path intact. The mob's
    /// own setup may set it again. Write from `entity_join`.
    /// False for a stale handle, a client, a mob held out of the level,
    /// or a mob with no ground or flying navigation (water and amphibious refuse).
    fn mob_set_can_pass_doors(&mut self, mob: MobRef, value: bool) -> bool;

    /// Side: server.
    /// `PathNavigation.setCanFloat`: sets the navigation can_float flag.
    /// Changes only this flag, leaving the current path intact. The mob's
    /// own setup may set it again. Write from `entity_join`.
    /// False for a stale handle, a client, a mob held out of the level,
    /// or a mob with no ground or flying navigation (water and amphibious refuse).
    fn mob_set_can_float(&mut self, mob: MobRef, value: bool) -> bool;
    /// Side: server.
    /// `Mob.setPathfindingMalus`: what the mob's next paths cost through
    /// `kind` (negative closes it, as the species' own overrides do); not
    /// saved, as in vanilla, so a reload or conversion keeps the species'
    /// own. False for a malus that is not finite, a stale or unavailable mob,
    /// the dragon, or on a client.
    fn mob_set_pathfinding_malus(&mut self, mob: MobRef, kind: PathType, malus: f32) -> bool;
    /// Side: server.
    /// `Mob.setTarget`; None clears it. Only mobs and players whose binding
    /// can be stored in the current level are supported; armor stands are
    /// refused. The dragon stores a mob or a player, which its flight ignores
    /// and its save does not keep (vanilla keeps no target either). Brain-backed mobs refuse writes: vanilla's setter
    /// does not update their brain memory. A fox, an enderman or a
    /// zombified piglin stores the target with its own `setTarget` side
    /// effects (`Mob::set_target`).
    /// Invalid targets are refused (false, mob unchanged); vanilla instead
    /// stores `asValidTarget(target)`, clearing the target when it is invalid.
    /// False also means a stale handle, client, or an unavailable mob/player.
    fn mob_set_target(&mut self, mob: MobRef, target: Option<LivingRef>) -> bool;
    /// Side: server.
    /// `Mob.setAggressive`. False for an unavailable mob.
    fn mob_set_aggressive(&mut self, mob: MobRef, value: bool) -> bool;
    /// Side: server.
    /// `Mob.setPersistenceRequired`, which sets the flag and cannot clear it.
    /// False for an unavailable mob.
    fn mob_set_persistence_required(&mut self, mob: MobRef) -> bool;
    /// Side: server.
    /// `TamableAnimal.setInSittingPose`: writes the synced sitting pose and
    /// marks the mob for sync. The saved order is left alone, so the pet's
    /// own sit goal may write the pose again on its next tick, as vanilla.
    /// False for a horse, another mob kind, the dragon, a stale or removed
    /// handle, or a client.
    fn mob_set_in_sitting_pose(&mut self, mob: MobRef, sitting: bool) -> bool;
    /// Side: server.
    /// `Mob.setNoAi`: whether the mob's own AI runs. With no AI the mob
    /// stands (what NoAI keeps in vanilla still runs), and the flag is
    /// saved with it as `NoAI`. False for anything but a mob.
    fn mob_set_no_ai(&mut self, mob: MobRef, no_ai: bool) -> bool;
    /// Side: server.
    /// Pauses (`true`) or resumes the mob's AI step while its physics runs
    /// on, as vanilla's `isImmobile` does (a dying mob, a stunned ravager).
    /// A paused mob skips `Mob.serverAiStep` whole: its Brain or its goal and
    /// target selectors, its navigation and its move, look and jump
    /// controls, for brain and goal mobs alike. `LivingEntity.aiStep` still
    /// runs with every move input (`xxa`, `yya`, `zza`) and the jump flag
    /// zeroed, so it travels with gravity, through fluids, and is pushed,
    /// knocked back, hurt and killed. Its path, move target, target, running
    /// goals and brain memories are kept and resume on the next AI step; the
    /// navigation timeout does not count the pause. `NoAI` is neither read nor
    /// written, and the per-species `isNoAi` checks outside the AI step still
    /// read only `NoAI`. Saved with the entity as an attachment-style value
    /// (`sunrise:attachments`, `sunrise` / `ai_paused`), never a vanilla key,
    /// and read back on load. Refused, with nothing changed, as
    /// `MobAiPauseRefusal` names.
    fn mob_set_ai_paused(&mut self, mob: MobRef, paused: bool) -> Result<(), MobAiPauseRefusal>;
    /// Side: server.
    /// `Mob.setBaby` through the species' setter: ageable mobs use their
    /// baby start age (`-48000` for sniffers, otherwise `-24000`) or `0`,
    /// including age-boundary attribute and AI setup changes. Non-ageable
    /// babies, such as zombies, keep their non-growing baby state instead.
    /// Leaves `NoAI` and `PersistenceRequired` unchanged. False, with no
    /// changes, for an unavailable mob or a species with no baby form.
    fn mob_set_baby(&mut self, mob: MobRef, baby: bool) -> bool;
    /// Side: server.
    /// `LookControl.setLookAt`, by the mob's `lookAt` path: the wanted
    /// position its look control rotates the head toward over the next
    /// ticks. As `move_to`'s path, the mob's own AI — a goal's look, or a
    /// brain species' `LookAtTargetSink`, which writes through this same
    /// control — may issue its own and replace this one; no species refuses.
    /// A creaking being looked at, an angry bee and an axolotl playing dead
    /// hold their look control, as in vanilla: the wanted position waits
    /// until it runs again. False for non-finite coordinates, a stale or
    /// unavailable mob, a client, and the dragon.
    fn mob_look_at(&mut self, mob: MobRef, at: [f64; 3]) -> bool;
    /// Side: server.
    /// `MoveControl.setWantedPosition`: a momentary wish consumed by the mob's
    /// own movement. Its AI may replace it next tick. Unloaded positions and
    /// finite negative speeds are accepted. Non-finite inputs return named
    /// errors without changing the wish. Ok(false) for a stale mob, a client,
    /// the dragon or a mob held out of the level.
    fn mob_set_wanted_position(
        &mut self,
        mob: MobRef,
        at: [f64; 3],
        speed: f64,
    ) -> Result<bool, WantedPositionError>;
    /// Side: server.
    /// `Slime.SlimeMoveControl.setDirection(yRot, isAggressive)` followed by
    /// `setWantedMovement(speed)`, the pair `SlimeAttackGoal`,
    /// `SlimeRandomDirectionGoal` and `SlimeKeepOnJumpingGoal` steer with:
    /// the yaw (degrees) the slime turns to and hops toward, whether it hops
    /// often (the aggressive jump delay, a third as long), and the speed
    /// modifier it hops at. A slime ignores `mob_set_wanted_position` because
    /// its move control reads only these. The mob's own goals may replace the
    /// wish on their next tick. Applies to a slime, a magma cube, a sulfur
    /// cube and mod mobs on those templates. False, with nothing changed,
    /// for any other mob, a non-finite yaw or speed, a stale or unavailable
    /// mob, a client, and the dragon.
    fn mob_set_slime_direction(
        &mut self,
        mob: MobRef,
        yaw: f32,
        aggressive: bool,
        speed: f64,
    ) -> bool;

    /// Side: server.
    /// `JumpControl.jump`: the mob jumps on its next own tick by its own
    /// jump path — no velocity is written, and the control consumes the
    /// wish on that tick (a rabbit's jump control reads it too). The mob's
    /// own wishes (a slime's hop, a swimming brain's) are the same flag; no
    /// species refuses. A creaking being looked at holds its jump control,
    /// as in vanilla: the wish waits until it runs again. False for a stale
    /// or unavailable mob, a client, and the dragon.
    fn mob_jump(&mut self, mob: MobRef) -> bool;
    /// Side: server.
    /// `Mob.doHurtTarget(level, target)`, the strike a melee goal ends with, on a target the mod
    /// chooses, as a NeoForge or Fabric mod calls it: the attack damage of the mob and its
    /// weapon (`EnchantmentHelper.modifyDamage`), the hurt with a `mob_attack` source and every
    /// damage hook it fires, the `attack_knockback` push and the mob's slow-down after it, the
    /// weapon's enchantment effects (fire aspect...), `setLastHurtMob` and the attack sound,
    /// with each species' override (`Zombie`'s fire, `IronGolem`'s toss, `Bee`'s sting,
    /// `Hoglin`'s throw, `Warden`'s sonic boom cooldown, `Creeper`'s, which does nothing and
    /// answers true...). Nothing else of the goal runs: no swing (the goal's
    /// `swingForAttack`), reach, sight or cooldown check.
    ///
    /// Answers vanilla's `wasHurt`: whether the target took the hit. The target is a player
    /// or a mob of the mob's level. Refused with [`AttackRefused`] before anything runs:
    /// `Stale` (also for the dragon and on a client), `OtherLevel`, `Busy` (a player's turn,
    /// a transaction or another such call is running, or the mob is held out of the level for
    /// its own tick) and `Unsupported` (the mob itself, or a target that is neither a player
    /// nor a mob: an armor stand, a boat, an item frame...).
    fn mob_do_hurt_target(&mut self, mob: MobRef, target: EntityRef)
    -> Result<bool, AttackRefused>;
    /// Side: server.
    /// `CrossbowItem.tryLoadProjectiles` for the `minecraft:crossbow` in the mob's `hand`,
    /// drawing from `ammo`, a stack the mod holds: an arrow (`#minecraft:arrows`) or a firework
    /// rocket. The crossbow's `charged_projectiles` takes what
    /// `ProjectileWeaponItem.draw` makes of it: one projectile, and more by its enchantments
    /// (Multishot), the extra ones intangible.
    ///
    /// `Ok(taken)` once loaded: the mod takes `taken` items off its own stack (1 from vanilla's
    /// crossbow; 0 when an enchantment's `ammo_use` says so). The host never changes `ammo`.
    /// The crossbow is written at once, so take the items in the same call. Every refusal
    /// ([`MobCrossbowError`]) changes nothing, and `Busy` is answered inside any open
    /// transaction, since that write would not roll back with it.
    ///
    /// The mod chose the ammunition, so `living_get_projectile` is not asked. No sound plays and
    /// no use starts or ends: those are `CrossbowItem.onUseTick`'s, which a mod runs itself.
    fn mob_load_crossbow(
        &mut self,
        mob: MobRef,
        hand: Hand,
        ammo: &ItemStack,
    ) -> Result<u32, MobCrossbowError>;
    /// Side: server.
    /// `CrossbowItem.performShooting` for the loaded crossbow in the mob's `hand`, along `aim`
    /// (a finite vector that can be normalised) at `power` in `0..=10` with `inaccuracy` in `0..=100`: anything
    /// outside is `InvalidShot`. Vanilla's mobs shoot at power 1.6 with inaccuracy
    /// `14 - 4 * difficulty`, aiming a third of the way up the target and lifting the aim by a
    /// fifth of the horizontal distance.
    ///
    /// The crossbow is emptied, then each projectile leaves from below the mob's eyes with the
    /// mob as owner, so hits and kills are its own: arrows are not critical and take piercing,
    /// Multishot fans them by `projectile_spread`, and rockets fly as rockets. Each plays
    /// `item.crossbow.shoot` before it joins and wears the crossbow (1, a rocket 3); a crossbow
    /// that breaks stops the rest. Unlike a goal's shot, the mob does not turn to the aim.
    ///
    /// The volley stops, with what has flown so far, when a hook removes or kills the mob, or
    /// changes what its hand holds: the rest stays spent and nothing else is worn. While it
    /// runs, this mob's crossbow answers `Busy` to either call.
    ///
    /// `Ok` lists the projectiles that joined the level; one a mod's `entity_join_level` kept out
    /// is spent, as in vanilla, and left out. Every refusal ([`MobCrossbowError`]) changes
    /// nothing. Like loading, it is `Busy` inside any open transaction, so a mod's debit of its
    /// own stack never rolls back apart from the crossbow.
    fn mob_shoot_crossbow(
        &mut self,
        mob: MobRef,
        hand: Hand,
        aim: [f64; 3],
        power: f32,
        inaccuracy: f32,
    ) -> Result<Vec<ProjectileRef>, MobCrossbowError>;
    /// Side: server.
    /// `Mob.restrictTo(pos, radius)`: the home area the mob keeps to — its
    /// own stroll and wander goals pick their positions inside it, as a
    /// lead's and a guardian's home do. Radius `-1` clears the restriction
    /// while keeping `pos` as the center, `clear_restriction`'s shape. The
    /// area is saved with the mob (`home_pos`, `home_radius`). False for a
    /// stale or unavailable mob, a client, and the dragon.
    fn mob_restrict_to(&mut self, mob: MobRef, at: [i32; 3], radius: i32) -> bool;
    /// Side: server.
    /// `Mob.clearRestriction`: the restriction goes, the center stays (its
    /// own goals read no restriction, as vanilla's `-1` radius). False for
    /// a stale or unavailable mob, a client, and the dragon.
    fn mob_clear_restriction(&mut self, mob: MobRef) -> bool;
    /// Side: server.
    /// `Mob.setLeftHanded`: sets the mob flag the players around get with
    /// the mob's next entity data and see in its swing and held items.
    /// Saved with the mob as `LeftHanded`. False for anything but a mob.
    fn mob_set_left_handed(&mut self, mob: MobRef, left_handed: bool) -> bool;
    /// Side: server.
    /// `Mob.setCanPickUpLoot`: whether the mob picks up the items it sees
    /// (saved with it as `CanPickUpLoot`; clients are not told, as in
    /// vanilla). An allay and a sulfur cube decide for themselves. False
    /// for anything but a mob.
    fn mob_set_can_pick_up_loot(&mut self, mob: MobRef, can_pick_up: bool) -> bool;
    /// Side: server.
    /// `LivingEntity.setNoActionTime`: the count the mob's own tick carries
    /// on from (a far-away mob's despawn chance starts past 600). Not saved,
    /// as in vanilla. False for a stale or unavailable mob, the dragon, or
    /// on a client.
    fn mob_set_no_action_time(&mut self, mob: MobRef, ticks: i32) -> bool;
    /// Side: server.
    /// `Brain.setMemory(ATTACK_TARGET, target)`, or `eraseMemory` for None:
    /// the target a brain-driven mob — an axolotl, a breeze, a creaking, a
    /// hoglin, a piglin or piglin brute, a warden or a zoglin — reads instead
    /// of `Mob.setTarget`'s. A plain, non-expiring memory write: the
    /// brain's own behaviours act on it from the next tick (a target the
    /// species may not attack is dropped there, as vanilla's
    /// `StopAttackingIfTargetInvalid` drops it), and none of a species' own
    /// setter effects run — a warden's `setAttackTarget` roar, reach and
    /// sonic-boom bookkeeping stays with its own sensing. A frog refuses: its
    /// target belongs to the running tongue attack, which starts from the
    /// nearest attackable, so a written one would not be pursued.
    /// False for a fake player, a player in another level, a mob without an
    /// attack-target brain (`MobRef::set_target` writes those), a stale or
    /// unavailable mob, the dragon, or on a client.
    fn mob_set_brain_target(&mut self, mob: MobRef, target: Option<LivingRef>) -> bool;
}
