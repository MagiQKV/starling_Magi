//! Endermen: anger from being stared at, teleporting (randomly in daylight,
//! when hit by projectiles or water, and towards a distant target), freezing
//! while looked at, and picking up / placing `enderman_holdable` blocks.
use super::{
    Damage, Mob, MobEvent, MobSyncedRef, MobWorld, Species, Who,
    anim::{Poses, State},
    goals::{
        Cx, Float, Goal, HurtByTarget, JUMP, LookAtPlayer, MOVE, MeleeAttack, NearestTarget,
        RandomLookAround, Stroll, TARGET, goal_clone, reduced,
    },
};
use crate::store::base::EntityBase;
use crate::store::synced::types::SlotBlockState;
use crate::{
    enchant::Enchantments,
    items::{BlockLootRoll, ItemStack, Items},
};
use sunrise_core::{
    geometry::{Aabb, Vec3},
    random::RandomSource,
};
use sunrise_game_data::tags::{DamageTypeTag, TagGeneration};
use sunrise_world::native_load_context::LoopContext;
use sunrise_world::registry::BlockStateId;

pub fn register(m: &mut Mob) {
    let g = &mut m.ai.goals;
    g.add(0, Float);
    g.add(1, FreezeWhenLookedAt);
    g.add(2, MeleeAttack::new(1.0, false));
    let mut stroll = Stroll::avoiding_water(1.0);
    stroll.water_avoiding = Some(0.0);
    g.add(7, stroll);
    g.add(8, LookAtPlayer::new(8.0));
    g.add(8, RandomLookAround::default());
    g.add(10, LeaveBlock);
    g.add(11, TakeBlock);
    m.ai.targets.add(
        1,
        LookForPlayer {
            pending: false,
            aggro: 0,
            teleport: 0,
        },
    );
    m.ai.targets.add(2, HurtByTarget::new());
    m.ai.targets.add(
        3,
        NearestTarget::species(&[Species::Endermite], true).reach(),
    );
    m.set_malus(super::path::PathType::Water, -1.0);
}
/// Enderman.isBeingStaredBy: the player's look within a cone of 0.025 / distance
/// of the eyes, with line of sight, and no head item in #minecraft:gaze_disguise_equipment (or
/// what a mod's `gaze_disguise` answers for it). Last, a mod may keep the enderman calm
/// (`EnderManAngerEvent`).
pub fn stared_at(m: &Mob, base: &EntityBase, w: &MobWorld) -> bool {
    let Some(p) = w.selected_player() else {
        return false;
    };
    if !p.alive {
        return false;
    }
    if super::ai::gaze_disguised(base.id.get(), p, w) {
        return false;
    }
    let look = p.look;
    let dir = [
        base.position().x - p.position.x,
        m.eye_y(base) - p.eye[1],
        base.position().z - p.position.z,
    ];
    let dist = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if dist < 1.0e-6 {
        return false;
    }
    let dot = (look[0] * dir[0] + look[1] * dir[1] + look[2] * dir[2]) / dist;
    dot > 1.0 - 0.025 / dist
        && w.line_of_sight(
            Vec3::new(p.eye[0], p.eye[1], p.eye[2]),
            Vec3::new(base.position().x, m.eye_y(base), base.position().z),
        )
        && !w
            .mob_hooks
            .is_some_and(|hooks| hooks.enderman_anger_suppressed(base.id.get(), p))
}
/// An enderman or a shulker is about to teleport on its own
/// (`EntityTeleportEvent.EnderEntity`). A mod may move `target` or cancel.
#[inline(never)]
pub fn native_ender_entity_teleport(
    context: &LoopContext,
    entity: u32,
    kind: &str,
    from: [f64; 3],
    target: &mut [f64; 3],
    cancel: &mut bool,
) {
    crate::native_client_hooks::ender_entity_teleport(context, entity, kind, from, target, cancel);
}
/// `Enderman.teleport(x, y, z)`: never while riding something, then
/// `LivingEntity.randomTeleport(x, y, z, true, #enderman_does_not_teleport_to)`:
/// the first `#entities_can_teleport_to` block below the spot is the ground,
/// and the enderman lands at the spot's own height less the blocks it went
/// down (`checkPositionAndTeleport`), unless the ground or a block in its new
/// box is one it does not teleport to, the box collides or holds a liquid.
pub fn teleport_to(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    x: f64,
    y: f64,
    z: f64,
    events: &mut Vec<MobEvent>,
) -> bool {
    if m.extra.passenger {
        return false;
    }
    // EntityTeleportEvent.EnderEntity: `Enderman.teleport` hands `randomTeleport`
    // the raw target, so the event sees every try, grounded or not.
    let (mut x, mut y, mut z) = (x, y, z);
    if crate::native_client_hooks::has_mods() {
        let mut target = [x, y, z];
        let mut cancel = false;
        native_ender_entity_teleport(
            w.loop_context,
            base.id.get(),
            &m.kind.id,
            [base.position().x, base.position().y, base.position().z],
            &mut target,
            &mut cancel,
        );
        if cancel {
            return false;
        }
        if target.iter().all(|v| v.is_finite()) {
            [x, y, z] = target;
        }
    }
    let old = base.position();
    let old_block = [
        base.position().x.floor() as i32,
        base.position().y.floor() as i32,
        base.position().z.floor() as i32,
    ];
    if !super::living::random_teleport(
        m,
        base,
        w,
        Vec3::new(x, y, z),
        Some("minecraft:enderman_does_not_teleport_to"),
        events,
    ) {
        return false;
    }
    let (x, ny, z) = (base.position().x, base.position().y, base.position().z);
    // Enderman.teleport: GameEvent.TELEPORT where it was, silent or not.
    events.push(MobEvent::GameEvent {
        event: "minecraft:teleport",
        at: [old.x, old.y, old.z],
        source: base.id.get(),
        state: sunrise_world::registry::BlockStateId(0),
    });
    if !synced.silent() {
        // Level event 2018: the portal trail, from the old block to the new
        // one, packed as `BlockUtil.clampedPackDifferenceInPosition` does.
        let new_block = [x.floor() as i32, ny.floor() as i32, z.floor() as i32];
        let packed = |k: usize| ((new_block[k] - old_block[k]).clamp(-127, 127) + 127) & 255;
        events.push(MobEvent::LevelEvent {
            id: 2018,
            pos: old_block,
            data: packed(0) << 16 | packed(1) << 8 | packed(2),
        });
        // Both sounds are at the new feet: `xo` was moved by snapTo, and
        // Entity.playSound plays at the position.
        let at = [base.position().x, base.position().y, base.position().z];
        events.push(MobEvent::Sound("entity.enderman.teleport", at, 1.0, 1.0));
        events.push(MobEvent::Sound("entity.enderman.teleport", at, 1.0, 1.0));
    }
    true
}
pub fn teleport_random(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) -> bool {
    if !synced.alive() {
        return false;
    }
    let x = base.position().x + (m.random.next_double() - 0.5) * 64.0;
    let y = base.position().y + f64::from(m.random.next_int_bound(64).unwrap_or(32) - 32);
    let z = base.position().z + (m.random.next_double() - 0.5) * 64.0;
    teleport_to(m, base, synced, w, x, y, z, events)
}
fn teleport_towards(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    at: Vec3,
    eye_y: f64,
    events: &mut Vec<MobEvent>,
) -> bool {
    let mut d = [
        base.position().x - at.x,
        base.position().y + f64::from(m.height()) * 0.5 - eye_y,
        base.position().z - at.z,
    ];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1.0e-9);
    d = d.map(|c| c / len);
    let x = base.position().x + (m.random.next_double() - 0.5) * 8.0 - d[0] * 16.0;
    let y =
        base.position().y + f64::from(m.random.next_int_bound(16).unwrap_or(8) - 8) - d[1] * 16.0;
    let z = base.position().z + (m.random.next_double() - 0.5) * 8.0 - d[2] * 16.0;
    teleport_to(m, base, synced, w, x, y, z, events)
}
/// `Enderman.SPEED_MODIFIER_ATTACKING` is held in the movement attribute map.
pub fn attacking_speed(m: &Mob) -> f64 {
    m.extra
        .attributes
        .as_ref()
        .and_then(|attributes| {
            attributes
                .transient
                .iter()
                .chain(attributes.modifiers.iter())
                .find(|modifier| {
                    modifier.attr == super::finalize::Attr::MovementSpeed
                        && modifier.id == "minecraft:attacking"
                })
        })
        .map_or(0.0, |modifier| modifier.amount)
}
/// `Enderman.playStareSound`: the client throttles the local sound to one
/// every 400 entity ticks, including a silent attempt.
pub fn stare_sound(m: &mut Mob, base: &EntityBase, synced: MobSyncedRef<'_>) -> Option<[f64; 3]> {
    if m.extra
        .last_stare_sound
        .is_some_and(|last| base.tick_count < last.saturating_add(400))
    {
        return None;
    }
    m.extra.last_stare_sound = Some(base.tick_count);
    (!synced.silent()).then(|| [base.position().x, m.eye_y(base), base.position().z])
}
/// Enderman.customServerAiStep: in daylight, flee by teleporting via `MobWorld::is_bright_outside`.
pub fn custom_server_ai_step(m: &mut Mob, cx: &mut Cx) {
    // The goals just ran: what `setTarget` did there.
    set_target_effects(m, cx.base, cx.synced.read(), cx.events);
    if cx.w.is_bright_outside() && cx.base.tick_count as i32 >= m.extra.counter + 600 {
        let br = super::hostile::mob_brightness(m, cx.base, cx.w);
        let (x, y, z) = (
            cx.base.position().x.floor() as i32,
            cx.base.position().y.floor() as i32,
            cx.base.position().z.floor() as i32,
        );
        if br > 0.5 && cx.w.can_see_sky(x, y, z) && m.random.next_float() * 30.0 < (br - 0.4) * 2.0
        {
            m.set_ai_target(cx.base, cx.synced.read(), cx.w, None);
            teleport_random(m, cx.base, cx.synced.read(), cx.w, cx.events);
        }
    }
    set_target_effects(m, cx.base, cx.synced.read(), cx.events);
}
/// `Enderman.setTarget`'s side effects, once the target differs from the
/// last call's: a target stamps `targetChangeTime` (`extra.counter`, which the
/// daylight flee reads) and sets `DATA_CREEPY` (`extra.flag`, the open mouth);
/// none zeroes the time and clears `DATA_CREEPY` and `DATA_STARED_AT`
/// (`extra.flag2`). A client runs `onSyncedDataUpdated` value by value in id
/// order, so it sees `DATA_CREEPY` change while `DATA_STARED_AT` still holds:
/// an anger a stare started plays the stare sound, and so does its end.
fn set_target_effects(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    events: &mut Vec<MobEvent>,
) {
    let creepy = m.ai.target.is_some();
    if creepy == m.extra.flag {
        return;
    }
    m.extra.flag = creepy;
    if m.extra.flag2 {
        play_stare_sound(m, base, synced, events);
    }
    if creepy {
        m.extra.counter = base.tick_count as i32;
    } else {
        m.extra.counter = 0;
        m.extra.flag2 = false;
    }
}
/// `Enderman.playStareSound`: at most once in 400 ticks (`lastStareSound`,
/// kept in `scratch[0]` as its tick + 1, 0 for never), stamped even when the
/// enderman is silent, which plays nothing; at the eyes.
fn play_stare_sound(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    events: &mut Vec<MobEvent>,
) {
    let now = base.tick_count as i32;
    let last = m.extra.scratch[0];
    if last != 0 && now < last - 1 + 400 {
        return;
    }
    m.extra.scratch[0] = now + 1;
    if !synced.silent() {
        events.push(MobEvent::Sound(
            "entity.enderman.stare",
            [base.position().x, m.eye_y(base), base.position().z],
            2.5,
            1.0,
        ));
    }
}
/// Whether a hit teleports the enderman away instead of hurting it: any
/// projectile, unless it rides something (`!isPassenger()`).
pub fn dodges(m: &Mob, source: &Damage, tags: &TagGeneration) -> bool {
    source.has(DamageTypeTag::IsProjectile, tags) && !m.extra.passenger
}
/// Enderman.hurtServer: projectiles miss (teleport away), others may teleport.
pub fn on_damage(m: &mut Mob, source: &Damage, tags: &TagGeneration) -> bool {
    if dodges(m, source, tags) {
        // repeatedlyTryToTeleport is applied by the next AI step.
        m.extra.counter2 = 64;
        return false;
    }
    true
}
pub fn after_hurt(m: &mut Mob, source: &Damage, explicit_direct: bool, tags: &TagGeneration) {
    // The built-in potion factory supplies a position and leaves the direct
    // entity to `damage_by` to handle. A sourced command or a hit with no
    // source at all is not inferred to be a potion based on its type alone.
    let infer_potion = source.kind == super::DamageKind::IndirectMagic
        && !explicit_direct
        && source.from.is_some();
    if !dodges(m, source, tags) && !infer_potion {
        teleport_chance(m, source);
    }
}
/// `Enderman.hurtServer`'s `!(source.getEntity() instanceof LivingEntity) &&
/// random.nextInt(10) != 0`: a teleport after the hurt.
pub fn teleport_chance(m: &mut Mob, source: &Damage) {
    if source.attacker.is_none() && m.random.next_int_bound(10).unwrap_or(0) != 0 {
        m.extra.counter2 = 1;
    }
}
/// Enderman.aiStep: never jumps; the teleports a hurt left run; then
/// `updatePersistentAnger(level, true)`: holding a target names it and keeps
/// 20 to 39 seconds of anger running, which outlast a lost target (a daylight
/// teleport, a reload).
pub fn ai_step(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    m.ai.jumping = false;
    run_pending_teleports(m, base, synced, w, events);
    super::tame::update_persistent_anger(m, base, synced, w);
}
/// `EndermanLookForPlayerGoal.isAngerInducing`: a player staring at it, or one
/// it is angry at (`NeutralMob.isAngryAt`).
fn anger_inducing(m: &Mob, base: &EntityBase, w: &MobWorld) -> bool {
    stared_at(m, base, w) || super::tame::angry_at_player(m, w)
}
/// The teleports `hurtServer` asked for (`teleport()`, or
/// `repeatedlyTryToTeleport`: up to 64 tries).
pub fn run_pending_teleports(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if m.extra.counter2 > 0 {
        let tries = m.extra.counter2;
        m.extra.counter2 = 0;
        // repeatedlyTryToTeleport (64 tries) returns before any draw while riding;
        // a single `teleport()` still draws its target first.
        let tries = if tries > 1 && m.extra.passenger {
            0
        } else {
            tries
        };
        for _ in 0..tries {
            if teleport_random(m, base, synced, w, events) {
                break;
            }
        }
    }
}
/// `EnderMan.getCarriedBlock`: the block in its hands, as the synced slot holds it.
fn carried(synced: MobSyncedRef<'_>) -> Option<BlockStateId> {
    synced
        .species()
        .and_then(|s| s.carried())
        .flatten()
        .map(|s| BlockStateId(s.0 as u32))
}
/// EndermanModel.setupAnim: half-speed clamped limbs, held-block arms, creepy head.
/// Humanoid riding pose runs first (`isPassenger`); only xRot is halved/clamped after.
pub fn anim(m: &Mob, synced: MobSyncedRef<'_>, s: &State, p: &mut Poses) {
    super::anim::humanoid_pub(p, s, m);
    for part in ["right_arm", "left_arm", "right_leg", "left_leg"] {
        let x = p.get(part)[3] * 0.5;
        p.xrot(part, x.clamp(-0.4, 0.4));
    }
    if carried(synced).is_some() {
        p.xrot("right_arm", -0.5);
        p.xrot("left_arm", -0.5);
        p.zrot("right_arm", 0.05);
        p.zrot("left_arm", -0.05);
    }
    if m.extra.flag {
        p.get("head")[1] -= 5.0;
        p.get("hat")[1] += 5.0;
    }
}
/// EndermanFreezeWhenLookedAt
#[derive(Clone, Debug)]
struct FreezeWhenLookedAt;
impl Goal for FreezeWhenLookedAt {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        JUMP | MOVE
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if m.ai.target != Some(Who::Player) {
            return false;
        }
        let Some(p) = cx.w.selected_player() else {
            return false;
        };
        m.distance_sqr(cx.base, p.position) <= 256.0 && stared_at(m, cx.base, cx.w)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(p) = cx.w.selected_player() {
            let at = [p.position.x, p.eye[1], p.position.z];
            m.look_at(at);
        }
    }
}
/// EndermanLookForPlayerGoal: anger after being stared at for 5 ticks,
/// teleport away when stared at close up, or towards a far target.
#[derive(Clone, Debug)]
struct LookForPlayer {
    pending: bool,
    aggro: i32,
    teleport: i32,
}
impl Goal for LookForPlayer {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        TARGET
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(p) = cx.w.selected_player() else {
            return false;
        };
        self.pending = p.alive
            && !p.creative
            && !p.spectator
            && m.distance_sqr(cx.base, p.position) <= m.attrs.follow_range.powi(2)
            && anger_inducing(m, cx.base, cx.w)
            // startAggroTargetConditions is forCombat(): in sight (a stare is).
            && m.sees(cx.base, cx.w, Who::Player);
        self.pending
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        self.aggro = reduced(5);
        self.teleport = 0;
        // `Enderman.setBeingStaredAt` syncs the stare; the target timer starts
        // only when a target is assigned.
        m.extra.flag2 = true;
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        self.pending = false;
        m.set_ai_target(cx.base, cx.synced.read(), cx.w, None);
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        let Some(p) = cx.w.selected_player().cloned() else {
            return false;
        };
        if self.pending {
            if !anger_inducing(m, cx.base, cx.w) {
                return false;
            }
            m.turn_to(cx.base, p.eye, 10.0, 10.0);
            return true;
        }
        // continueAggroTargetConditions: forCombat().ignoreLineOfSight(),
        // which has no range: the target is kept however far it goes.
        p.alive && !p.creative && !p.spectator && m.ai.target == Some(Who::Player)
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(p) = cx.w.selected_player().cloned() else {
            return;
        };
        if self.pending {
            self.aggro -= 1;
            if self.aggro <= 0 {
                self.pending = false;
                m.set_ai_target(cx.base, cx.synced.read(), cx.w, Some(Who::Player));
            }
        } else if m.ai.target == Some(Who::Player) && !m.extra.passenger {
            if stared_at(m, cx.base, cx.w) {
                if m.distance_sqr(cx.base, p.position) < 16.0 {
                    teleport_random(m, cx.base, cx.synced.read(), cx.w, cx.events);
                }
                self.teleport = 0;
            } else {
                let far = m.distance_sqr(cx.base, p.position) > 256.0;
                let t = self.teleport;
                if far {
                    self.teleport += 1;
                }
                if far
                    && t >= reduced(30)
                    && teleport_towards(
                        m,
                        cx.base,
                        cx.synced.read(),
                        cx.w,
                        p.position,
                        p.eye[1],
                        cx.events,
                    )
                {
                    self.teleport = 0;
                }
            }
        }
    }
}
/// EndermanTakeBlockGoal
#[derive(Clone, Debug)]
struct TakeBlock;
impl Goal for TakeBlock {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        0
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // EndermanTakeBlockGoal.canUse: needs mobGriefing, checked before the draw.
        carried(cx.synced.read()).is_none()
            && cx.w.can_grief(cx.base.id.get())
            && m.random.next_int_bound(reduced(20)).unwrap_or(1) == 0
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let x = (cx.base.position().x - 2.0 + m.random.next_double() * 4.0).floor() as i32;
        let y = (cx.base.position().y + m.random.next_double() * 3.0).floor() as i32;
        let z = (cx.base.position().z - 2.0 + m.random.next_double() * 4.0).floor() as i32;
        let state = cx.w.world.block(x, y, z);
        let name = cx.w.facts.get(state).name.to_string();
        if !cx.w.has_tag("minecraft:enderman_holdable", &name) {
            return;
        }
        // Reachable: the OUTLINE clip from the mob's column, at the block's
        // height, hits this block first; a miss reports the end's block, as
        // does a clip that starts where it ends.
        let from = Vec3::new(
            cx.base.position().x.floor() + 0.5,
            f64::from(y) + 0.5,
            cx.base.position().z.floor() + 0.5,
        );
        let to = Vec3::new(f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5);
        if cx
            .w
            .outline_hit(from, to)
            .is_some_and(|hit| hit != [x, y, z])
        {
            return;
        }
        cx.events.push(MobEvent::TakeBlock {
            mob: cx.base.id.get(),
            pos: [x, y, z],
            state,
        });
        // level.gameEvent(BLOCK_DESTROY, pos, Context.of(enderman, blockState)).
        cx.events.push(MobEvent::GameEvent {
            event: "minecraft:block_destroy",
            at: [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5],
            source: cx.base.id.get(),
            state,
        });
        if let Some(slots) = cx.synced.species_mut() {
            slots.set_carried(Some(SlotBlockState(state.0 as i32)));
        }
    }
}
/// EndermanLeaveBlockGoal
#[derive(Clone, Debug)]
struct LeaveBlock;
impl Goal for LeaveBlock {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        0
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // EndermanLeaveBlockGoal.canUse: needs mobGriefing, checked before the draw.
        carried(cx.synced.read()).is_some()
            && cx.w.can_grief(cx.base.id.get())
            && m.random.next_int_bound(reduced(2000)).unwrap_or(1) == 0
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(carried) = carried(cx.synced.read()) else {
            return;
        };
        let x = (cx.base.position().x - 1.0 + m.random.next_double() * 2.0).floor() as i32;
        let y = (cx.base.position().y + m.random.next_double() * 2.0).floor() as i32;
        let z = (cx.base.position().z - 1.0 + m.random.next_double() * 2.0).floor() as i32;
        let area = Aabb::new(
            Vec3::new(f64::from(x), f64::from(y), f64::from(z)),
            Vec3::new(f64::from(x + 1), f64::from(y + 1), f64::from(z + 1)),
        );
        // Keep the per-mob occupancy view: later mobs have not moved yet.
        // `getEntities(this.enderman, ..)` leaves the enderman out; the game
        // adds the entities that are not mobs.
        let occupants =
            cx.w.others_near(area)
                .filter(|s| s.id != cx.base.id.get())
                .map(|s| s.bounds)
                .collect();
        // Game owns the mutable level, its scheduled ticks, RNG and shape hooks.
        // Defer the complete attempt, including failed candidates' shape updates.
        cx.events.push(MobEvent::EndermanPlaceBlock {
            mob: cx.base.id.get(),
            pos: [x, y, z],
            carried,
            occupants,
        });
    }
}

/// The tool `Enderman.dropCustomDeathLoot` rolls the carried block's drops
/// with: a diamond axe enchanted by `VanillaEnchantmentProviders.ENDERMAN_LOOT_DROP`
/// (`minecraft:enderman_loot_drop`).
pub fn carried_block_tool<R: RandomSource>(
    enchantments: &Enchantments,
    items: &Items,
    random: &mut R,
    special: f32,
) -> ItemStack {
    let mut axe = ItemStack::new("minecraft:diamond_axe", 1);
    for (id, level) in enchantments.enchant_from_provider(
        "minecraft:enderman_loot_drop",
        items,
        random,
        &axe,
        special,
    ) {
        axe.enchant(&id, level);
    }
    axe
}

/// `Enderman.dropCustomDeathLoot`: `BlockState.getDrops`' parameters for a
/// carried block, `tool` being [`carried_block_tool`] and the enderman `this`.
pub fn carried_block_roll(tool: &ItemStack) -> BlockLootRoll<'_> {
    BlockLootRoll {
        held: Some(tool),
        breaker: true,
        ..Default::default()
    }
}

/// `spawnAtLocation` leaves out empty stacks.
pub fn carried_block_drop_kept(stack: &ItemStack) -> bool {
    stack.count > 0 && &*stack.item != "minecraft:air"
}

#[cfg(test)]
#[path = "enderman_anger_tests.rs"]
mod anger_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::{DamageKind, MobSyncedWork};
    use std::sync::Arc;
    use sunrise_world::registry::BlockRegistry;

    fn enderman() -> (Mob, EntityBase, MobSyncedWork) {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = Species::Enderman;
        let mut m = Mob::new(Arc::new(kind), 0.0);
        m.random = sunrise_core::random::LegacyRandom::new(1);
        let base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
        let synced = MobSyncedWork::for_mob(&m, None);
        (m, base, synced)
    }

    #[test]
    fn explicit_indirect_magic_is_not_assumed_to_be_a_thrown_potion() {
        let tags = sunrise_entity_data::damage::test_generation(&[]);
        let (mut m, _, _) = enderman();
        m.random = sunrise_core::random::LegacyRandom::new(1);
        let positioned = Damage::indirect_magic("minecraft:splash_potion", None, [0.0; 3]);
        after_hurt(&mut m, &positioned, false, &tags);
        assert_eq!(m.extra.counter2, 0, "the built-in potion path handles this");
        after_hurt(&mut m, &positioned, true, &tags);
        assert_eq!(m.extra.counter2, 1, "an explicit hit at a position rolls");
        m.extra.counter2 = 0;
        m.random = sunrise_core::random::LegacyRandom::new(1);
        after_hurt(&mut m, &Damage::of(DamageKind::IndirectMagic), false, &tags);
        assert_eq!(m.extra.counter2, 1, "a hit without a source also rolls");
    }

    /// Enderman.hurtServer: a projectile makes a free enderman teleport away
    /// unhurt, but one that rides something (`isPassenger`) takes the hit.
    #[test]
    fn projectiles_hit_a_seated_enderman() {
        let tags = sunrise_entity_data::damage::test_generation(&[]);
        for kind in [DamageKind::Arrow, DamageKind::Thrown, DamageKind::Fireball] {
            let (mut free, _, _) = enderman();
            assert!(!on_damage(&mut free, &Damage::of(kind), &tags), "{kind:?}");
            assert_eq!(free.extra.counter2, 64);
            // The arrow handler keeps the arrow flying when the enderman dodges.
            assert!(dodges(&free, &Damage::of(kind), &tags), "{kind:?}");

            let (mut seated, _, _) = enderman();
            seated.extra.passenger = true;
            assert!(on_damage(&mut seated, &Damage::of(kind), &tags), "{kind:?}");
            assert_eq!(seated.extra.counter2, 0, "no teleport while seated");
            assert!(!dodges(&seated, &Damage::of(kind), &tags), "{kind:?}");
        }
    }

    /// Enderman.teleport(x, y, z) fails for a passenger (#4865: one in a boat
    /// played the teleport sound every tick and snapped back to its seat).
    /// `repeatedlyTryToTeleport` returns before drawing; `teleport()` still
    /// draws its three values first.
    #[test]
    #[ignore = "daily"]
    fn a_seated_enderman_never_teleports() {
        let build = |world: &mut crate::world::World, registry: &BlockRegistry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -2..2 {
                for cz in -2..2 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -32..32 {
                for z in -32..32 {
                    world.set(x, -1, z, stone).unwrap();
                }
            }
        };
        crate::mobs::world::with_built_test_world(&[], build, |w, _| {
            let mut events = Vec::new();
            let (mut free, mut free_base, free_synced) = enderman();
            assert!((0..64).any(|_| teleport_random(
                &mut free,
                &mut free_base,
                free_synced.read(),
                w,
                &mut events
            )));
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, MobEvent::EntityEvent { event: 46, .. })),
                "entity event 46: {events:?}"
            );

            // No mod installed: a teleport try draws its three values and nothing else.
            let (mut tried, mut tried_base, tried_synced) = enderman();
            let mut expected = enderman().0.random;
            teleport_random(
                &mut tried,
                &mut tried_base,
                tried_synced.read(),
                w,
                &mut events,
            );
            expected.next_double();
            expected.next_int_bound(64).unwrap();
            expected.next_double();
            assert_eq!(tried.random.next_int(), expected.next_int());

            let (mut seated, mut seated_base, seated_synced) = enderman();
            seated.extra.passenger = true;
            events.clear();
            assert!(!(0..64).any(|_| teleport_random(
                &mut seated,
                &mut seated_base,
                seated_synced.read(),
                w,
                &mut events
            )));
            assert!(events.is_empty());
            assert_eq!(seated_base.position(), Vec3::ZERO);

            for tries in [64, 1] {
                let (mut seated, mut seated_base, seated_synced) = enderman();
                seated.extra.passenger = true;
                let mut expected = enderman().0.random;
                if tries == 1 {
                    expected.next_double();
                    expected.next_int_bound(64).unwrap();
                    expected.next_double();
                }
                seated.extra.counter2 = tries;
                ai_step(
                    &mut seated,
                    &mut seated_base,
                    seated_synced.read(),
                    w,
                    &mut events,
                );
                assert!(events.is_empty(), "{tries}");
                assert_eq!(seated.random.next_int(), expected.next_int(), "{tries}");
            }
        });
    }

    /// LivingEntity.randomTeleport clamps the target into the world border
    /// (`WorldBorder.clampVec3ToBound`), so an enderman never lands outside
    /// it (#7080). A border of size 10 around the origin ends at x = 5.
    #[test]
    #[ignore = "daily"]
    fn an_enderman_teleports_inside_the_world_border() {
        let build = |world: &mut crate::world::World, registry: &BlockRegistry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -2..2 {
                for cz in -2..2 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -32..32 {
                for z in -32..32 {
                    world.set(x, -1, z, stone).unwrap();
                }
            }
        };
        let border =
            sunrise_core::geometry::border::BorderGeometry::new([0.0, 0.0], 10.0, 29_999_984)
                .unwrap();
        crate::mobs::world::with_built_test_world(&[], build, |w, _| {
            let (mut free, mut free_base, free_synced) = enderman();
            assert!(teleport_to(
                &mut free,
                &mut free_base,
                free_synced.read(),
                w,
                20.5,
                0.0,
                0.5,
                &mut Vec::new()
            ));
            assert_eq!(free_base.position(), Vec3::new(20.5, 0.0, 0.5), "no border");

            let w = MobWorld {
                side: crate::motion::dry_side(),
                variant_tables: None,
                goal_host: None,
                border: Some(&border),
                ..w.clone()
            };
            let (mut bounded, mut bounded_base, bounded_synced) = enderman();
            assert!(teleport_to(
                &mut bounded,
                &mut bounded_base,
                bounded_synced.read(),
                &w,
                20.5,
                0.0,
                -20.5,
                &mut Vec::new()
            ));
            // Mth.clamp to [min, max - 1.0E-5F] on x and z.
            let edge = 5.0 - f64::from(1.0e-5_f32);
            assert_eq!(bounded_base.position(), Vec3::new(edge, 0.0, -5.0));
        });
    }

    /// Enderman.dropCustomDeathLoot (#3513): the carried block is rolled as broken by its axe.
    #[test]
    fn a_carried_block_is_rolled_as_broken_by_the_enderman_axe() {
        let axe = ItemStack::new("minecraft:diamond_axe", 1);
        let roll = carried_block_roll(&axe);
        assert!(roll.held.is_some_and(|held| std::ptr::eq(held, &axe)));
        assert!(roll.breaker);
        assert!(!roll.keep_empty);
        assert!(roll.dynamic.is_empty());
        assert_eq!(roll.explosion, None);
    }

    /// `spawnAtLocation` leaves out empty stacks and air.
    #[test]
    fn carried_stacks_leave_out_empty_and_air() {
        assert!(carried_block_drop_kept(&ItemStack::new(
            "minecraft:grass_block",
            1
        )));
        assert!(!carried_block_drop_kept(&ItemStack::new(
            "minecraft:grass_block",
            0
        )));
        assert!(!carried_block_drop_kept(&ItemStack::new(
            "minecraft:air",
            1
        )));
    }

    /// `EndermanLookForPlayerGoal` finds its player with
    /// `TargetingConditions.forCombat()`, which never picks a spectator: a
    /// spectator staring at an enderman does not start the anger goal.
    #[test]
    #[ignore = "daily"]
    fn a_spectator_staring_does_not_anger_an_enderman() {
        use crate::mobs::world::{test_player, with_test_world};
        let mut outcomes = Vec::new();
        if !with_test_world(&[], |w, _| {
            for spectator in [false, true] {
                let mut world = w.clone();
                let (mut m, mut base, mut synced) = enderman();
                crate::mobs::set_base_position(&mut base, Vec3::new(0.5, 64.0, 0.5));
                let mut p = test_player(Vec3::new(2.5, 64.0, 0.5));
                p.spectator = spectator;
                let dx = base.position().x - p.position.x;
                let dy = m.eye_y(&base) - p.eye[1];
                let dz = base.position().z - p.position.z;
                let len = (dx * dx + dy * dy + dz * dz).sqrt();
                p.look = [dx / len, dy / len, dz / len];
                world.player = Some(p);
                m.ai.goals.add(
                    1,
                    LookForPlayer {
                        pending: false,
                        aggro: 0,
                        teleport: 0,
                    },
                );
                let mut lr = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut cx = Cx {
                    base: &mut base,
                    synced: &mut synced,
                    w: &world,
                    level: &mut lr.level(),
                    events: &mut events,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(&mut m, &mut cx);
                outcomes.push(goals.is_running("LookForPlayer"));
                m.ai.goals = goals;
            }
        }) {
            return;
        }
        assert_eq!(
            outcomes,
            vec![true, false],
            "a survival player's stare angers it; a spectator's does not"
        );
    }

    #[test]
    fn carried_block_tool_uses_pack_enderman_loot_drop_provider() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("items.json"),
            serde_json::json!({"minecraft:diamond_axe": {}}).to_string(),
        )
        .unwrap();
        let defaults = sunrise_world::item_defaults::read(root.path()).unwrap();
        let files = [
            (
                "enchantment/minecraft:fortune".into(),
                vec![
                    serde_json::json!({
                        "description": "Fortune",
                        "weight": 2,
                        "max_level": 3,
                        "anvil_cost": 4,
                        "min_cost": {"base": 15, "per_level_above_first": 9},
                        "max_cost": {"base": 65, "per_level_above_first": 9},
                        "supported_items": "minecraft:diamond_axe",
                        "slots": ["mainhand"]
                    })
                    .to_string()
                    .into_bytes(),
                ],
            ),
            (
                "enchantment_provider/minecraft:enderman_loot_drop".into(),
                vec![
                    serde_json::json!({
                        "type": "minecraft:single",
                        "enchantment": "minecraft:fortune",
                        "level": 3
                    })
                    .to_string()
                    .into_bytes(),
                ],
            ),
        ];
        let overlay = sunrise_world::loot::PackOverlay::new(&files);
        let (packed, admitted) = crate::lan::data::SyncData::stage_registry_definitions(
            root.path(),
            &defaults,
            &overlay,
            &Default::default(),
            &Default::default(),
            |_| true,
        );
        admitted.unwrap();
        let mut items = Items::tags_only(root.path(), &overlay, &defaults).unwrap();
        packed
            .install_items(&mut items, root.path(), &overlay, &defaults)
            .unwrap();
        let mut rng = sunrise_core::random::LegacyRandom::new(0);
        let tool = carried_block_tool(&items.enchantments, &items, &mut rng, 0.0);
        assert_eq!(&*tool.item, "minecraft:diamond_axe");
        assert_eq!(tool.enchantment_level("minecraft:fortune"), 3);
        assert_eq!(tool.enchantment_level("minecraft:silk_touch"), 0);
    }
}
#[cfg(test)]
#[path = "enderman_block_stare_tests.rs"]
mod block_stare_tests;
