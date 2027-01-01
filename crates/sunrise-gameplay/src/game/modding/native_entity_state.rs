//! An entity's state flags for native server mods, through an `EntityRef`
//! (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387): sneaking and
//! sprinting, water and lava, fire and air, silence, invisibility and pose.
//! Players and mobs have them all; the other kinds have the ones Sunrise
//! keeps for them (an armor stand's fire and invisibility, an item's fire),
//! and `None` for the rest, as for a stale handle. Secondary use also reads
//! the local client's live semantic sneak state; fire and underwater reads also
//! use the client's own cached state.
//! Ticks lived (`Entity.tickCount`) are read for players, mobs, items, orbs and minecarts.
use super::commands::{Target, body_by_id, entity_key_of};
use super::native_mob_refs::{mob_key, mob_read_row};
use mod_api::EntityRef;
use sunrise_gameplay_common::game::native_entity_state_common::Body;
use sunrise_sim::mobs::{MobSyncedWork, sync};
use sunrise_sim::pose::Pose;

/// `Pose`'s serialized names by id (`Pose.STANDING` is 0).
pub(in crate::game) const POSES: [&str; 18] = [
    "standing",
    "fall_flying",
    "sleeping",
    "swimming",
    "spin_attack",
    "crouching",
    "long_jumping",
    "dying",
    "croaking",
    "using_tongue",
    "sitting",
    "roaring",
    "sniffing",
    "emerging",
    "digging",
    "sliding",
    "shooting",
    "inhaling",
];

/// A player's pose as `Pose` names it.
fn player_pose(pose: Pose) -> &'static str {
    match pose {
        Pose::Standing => "standing",
        Pose::Crouching => "crouching",
        Pose::Swimming => "swimming",
        Pose::FallFlying => "fall_flying",
        Pose::SpinAttack => "spin_attack",
        Pose::Sleeping => "sleeping",
    }
}

impl crate::game::ServerGame<'_> {
    pub fn entity_is_sitting(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        match self.native_target_body(lp, self.native_entity_read_target(lp, entity)?)? {
            Body::Mob(mob, _) => mob.sitting(),
            Body::Player(_) | Body::Other(_) => None,
        }
    }
    /// Writes a synced slot of mob `id` and marks it needing sync, out of any turn.
    fn mob_write_synced(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        write: impl FnOnce(&mut MobSyncedWork),
    ) -> bool {
        let Some(key) = mob_key(lp, id) else {
            return false;
        };
        self.with_mob_turn(lp, key, |t| {
            write(t.synced);
            t.request_sync(sunrise_sim::store::entity_store::SyncBits::NEEDS);
        })
        .is_some()
    }
    /// The player's body or the mob a handle names, or its target.
    fn native_entity_body<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<Body<'a>> {
        self.native_target_body(lp, self.native_entity_target(lp, entity)?)
    }

    pub(in crate::game) fn server_entity_is_shift_key_down(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        Some(match self.native_entity_body(lp, entity)? {
            Body::Player(p) => p.shift_key_down,
            _ => false,
        })
    }

    pub(in crate::game) fn server_entity_main_arm(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<mod_api::MainHand> {
        let left = match self.native_entity_target(lp, entity)? {
            Target::Player => return self.guest_main_arm(self.server.players.actor_conn()?),
            Target::Guest(conn) => return self.guest_main_arm(conn),
            Target::Mob(id) => mob_read_row(lp, id)?.synced.main_arm_left(),
            Target::Stand(_) | Target::Dragon(_) => false,
            _ => return None,
        };
        Some(if left {
            mod_api::MainHand::Left
        } else {
            mod_api::MainHand::Right
        })
    }
    /// A server's player's main arm, from the Main Hand its client last reported.
    fn guest_main_arm(&self, conn: u32) -> Option<mod_api::MainHand> {
        Some(super::lan::main_hand(
            self.command_guest(conn)?.info.main_hand,
        ))
    }
    /// Whether the entity crouches (`Entity.isCrouching`: the crouching
    /// pose).
    pub(in crate::game) fn entity_is_crouching(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        if !self.common.is_logical_server()
            && self.native_entity_read_target(lp, entity)? == Target::Player
        {
            return Some(lp.common.pl.player.as_ref()?.local_crouching);
        }
        Some(self.entity_pose(lp, entity)? == "crouching")
    }
    /// Whether the entity sprints (`Entity.isSprinting`): a player, or a
    /// cat or ocelot dashing after its target (their shared sprinting flag);
    /// false for the other kinds.
    pub fn entity_is_sprinting(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        Some(
            match self.native_target_body(lp, self.native_entity_read_target(lp, entity)?)? {
                Body::Player(p) => p.sprinting,
                Body::Mob(_, synced) => synced.sprinting(),
                _ => false,
            },
        )
    }
    /// `Entity.setSprinting` for a player (the flag and the speed modifier) or a mob (the
    /// flag, sent to the clients). False for other kinds, a stale handle and a client.
    pub fn entity_set_sprinting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        sprinting: bool,
    ) -> bool {
        if !self.common.is_logical_server() {
            return false;
        }
        match self.native_entity_target(lp, entity) {
            // The acting body is the guest's own, so metadata publishes the flag with it.
            Some(Target::Player) => lp
                .common
                .pl
                .player
                .as_mut()
                .is_some_and(|player| player.set_sprinting(sprinting).is_ok()),
            // A parked guest: the body's flag and speed modifier.
            Some(target @ Target::Guest(_)) => self
                .player_motion_mut(lp, target)
                .is_some_and(|(_, body)| body.set_sprinting(sprinting).is_ok()),
            Some(Target::Mob(id)) => self.mob_write_synced(lp, id, |w| w.set_sprinting(sprinting)),
            _ => false,
        }
    }
    /// `Entity.setPose` for a player (`hold` keeps it through `updatePlayerPose`) or a mob (its
    /// synched pose). False for other kinds, a stale handle, a client, a pose a player cannot
    /// take, and a mob whose pose its species derives (`sync::pose_settable`).
    pub fn entity_set_pose(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        pose: mod_api::Pose,
        hold: bool,
    ) -> bool {
        if !self.common.is_logical_server() {
            return false;
        }
        // A player takes `Avatar`'s stances only: the pose must survive the round trip.
        let avatar = Pose::from(pose);
        let player_pose = (mod_api::Pose::from(avatar) == pose).then_some(avatar);
        let set_body = |body: &mut sunrise_sim::motion::PlayerMotion| {
            player_pose.is_some_and(|avatar| {
                let set = body.set_pose(avatar).is_ok();
                if set {
                    body.held_pose = hold.then_some(avatar);
                }
                set
            })
        };
        match self.native_entity_target(lp, entity) {
            // The acting body: a guest's turn hands its own body over, with the hold on it.
            Some(Target::Player) => lp.common.pl.player.as_deref_mut().is_some_and(set_body),
            Some(target @ Target::Guest(_)) => {
                self.player_motion_mut(lp, target).is_some_and(|(_, body)| {
                    let done = set_body(body);
                    if done {
                        body.request_sync(sunrise_sim::store::entity_store::SyncBits::NEEDS);
                    }
                    done
                })
            }
            Some(Target::Mob(id)) => {
                let Some(key) = mob_key(lp, id) else {
                    return false;
                };
                if !lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .is_some_and(sync::pose_settable)
                {
                    return false;
                }
                self.with_mob_turn(lp, key, |t| {
                    t.mob.extra.pose = pose.id() as u8;
                    t.request_sync(sunrise_sim::store::entity_store::SyncBits::NEEDS);
                })
                .is_some()
            }
            _ => false,
        }
    }
    /// Whether the entity is in lava (`Entity.isInLava`): players and mobs.
    pub(in crate::game) fn entity_is_in_lava(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let target = self.native_entity_read_target(lp, entity)?;
        match self.native_target_body(lp, target)? {
            Body::Player(p) => Some(p.is_in_lava()),
            Body::Mob(..) => {
                let Target::Mob(id) = target else {
                    return None;
                };
                let key = self.native_target_key(lp, id)?;
                Some(
                    lp.common
                        .lv
                        .store
                        .base(key)?
                        .flags
                        .contains(sunrise_sim::store::base::BaseFlags::IN_LAVA),
                )
            }
            Body::Other(Target::General(id)) => Some(
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.general, id)?
                    .fluids
                    .in_lava,
            ),
            Body::Other(_) => None,
        }
    }

    pub(in crate::game) fn entity_set_fire_immunity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        immune: bool,
    ) -> bool {
        self.native_entity_target(lp, entity)
            .is_some_and(|target| self.set_fire_immunity_for(lp, target, immune))
    }

    fn set_fire_immunity_for(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        immune: bool,
    ) -> bool {
        let server = self.common.is_logical_server();
        let (grant, ticks) = match target {
            Target::Mob(id) => {
                let Some(key) = mob_key(lp, id) else {
                    return false;
                };
                if lp.common.lv.store.base(key).is_none_or(|b| b.is_removed()) {
                    return false;
                }
                let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    return false;
                };
                let changed = server && mob.mod_fire_immune != immune;
                mob.mod_fire_immune = immune;
                if immune && server {
                    let ticks = lp
                        .common
                        .lv
                        .store
                        .base(key)
                        .map_or(0, |b| b.fire_ticks)
                        .min(0);
                    let _ = self.set_store_fire_ticks(lp, key, ticks);
                }
                if changed {
                    self.edit_server(lp)
                        .request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
                }
                if server {
                    self.write_back_mob(lp, key, None);
                }
                return true;
            }
            Target::Stand(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
                    return false;
                };
                stand.mod_fire_immune = immune;
                let burning = lp.common.lv.store.base(key).map_or(0, |b| b.fire_ticks);
                return !(immune && server && burning > 0) || self.set_store_fire_ticks(lp, key, 0);
            }
            Target::Player | Target::Guest(_) => {
                let Some(player) = self.native_player_body_mut(lp, target) else {
                    return false;
                };
                (&mut player.mod_fire_immune, &mut player.fire_ticks)
            }
            _ => return false,
        };
        *grant = immune;
        // Remote mobs and stands keep the server's fire bit in this field. Mask it
        // while rendering, but keep the copy so revocation needs no new packet.
        if immune && (server || matches!(target, Target::Player)) {
            *ticks = (*ticks).min(0);
        }
        true
    }

    /// The ticks the entity burns for (`Entity.getRemainingFireTicks`), for every kind.
    pub(in crate::game) fn entity_fire_ticks(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<i32> {
        let target = self.native_entity_target(lp, entity)?;
        Some(self.read_entity_base(lp, target)?.base.fire_ticks)
    }
    /// `Entity.getPortalCooldown`: a player's own portal state, the falling
    /// block's, a pearl's End gateway state, or the level's for the other
    /// kinds its portal walk carries (zero when it keeps no state for one).
    pub(in crate::game) fn entity_portal_cooldown(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<i32> {
        let id = match self.native_entity_target(lp, entity)? {
            // The acting guest's state is in place for its turn (the entry of `guest_turn`).
            Target::Player => return Some(lp.common.pl.portal_player.cooldown),
            Target::Guest(conn) => {
                let play = self.server.players.by_conn(self.server.lan.as_ref()?, conn);
                return Some(play.map_or(0, |p| p.common.portal_player.cooldown));
            }
            Target::Falling(id) => {
                return Some(
                    body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.falling, id)?
                        .portal
                        .cooldown,
                );
            }
            Target::Projectile(id) => {
                let p = body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.projectiles, id)?;
                if matches!(p.kind, sunrise_sim::projectiles::ProjectileKind::EnderPearl) {
                    return Some(self.pearl_portal_cooldown(id));
                }
                if !super::nether_portal::is_arrow(p)
                    && !super::nether_portal::is_portal_projectile(p)
                {
                    return None;
                }
                id
            }
            Target::Mob(id)
            | Target::Item(id)
            | Target::Orb(id)
            | Target::Boat(id)
            | Target::Cart(id)
            | Target::Tnt(id)
            | Target::Rocket(id)
            | Target::Trident(id) => id,
            _ => return None,
        };
        Some(
            lp.lv
                .portal_states
                .entities
                .get(&id)
                .map_or(0, |p| p.cooldown),
        )
    }
    /// `Entity.setPortalCooldown`: writes the value `entity_portal_cooldown`
    /// reads, where that read keeps it — the level's portal state for the
    /// kinds its portal walk carries (mobs, items, experience orbs, boats,
    /// minecarts, primed TNT, fireworks, tridents, arrows and the thrown
    /// items and fireballs a chunk saves). Server-only; a negative value or a
    /// client-side write is refused. A positive value blocks portal entry on
    /// the next tick (and is refilled while the entity stands in a portal);
    /// 0 lets it enter at once. The write refuses a player, an acting guest,
    /// a falling block and an ender pearl: their cooldown lives in a store of
    /// its own (the player and guest portal states, the falling block's saved
    /// field, an End gateway traveller) that this write does not own, so it
    /// needs its own owner decision before it can reach them. False for a kind
    /// the read refuses or a stale handle.
    pub(in crate::game) fn entity_set_portal_cooldown(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        ticks: i32,
    ) -> bool {
        if ticks < 0 || !self.common.is_logical_server() {
            return false;
        }
        match self.native_entity_target(lp, entity) {
            Some(Target::Projectile(id)) => {
                let Some(projectile) =
                    body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.projectiles, id)
                else {
                    return false;
                };
                if matches!(
                    projectile.kind,
                    sunrise_sim::projectiles::ProjectileKind::EnderPearl
                ) || (!super::nether_portal::is_arrow(projectile)
                    && !super::nether_portal::is_portal_projectile(projectile))
                {
                    return false;
                }
                lp.lv.portal_states.entities.entry(id).or_default().cooldown = ticks;
                true
            }
            Some(Target::Mob(id))
            | Some(Target::Item(id))
            | Some(Target::Orb(id))
            | Some(Target::Boat(id))
            | Some(Target::Cart(id))
            | Some(Target::Tnt(id))
            | Some(Target::Rocket(id))
            | Some(Target::Trident(id)) => {
                lp.lv.portal_states.entities.entry(id).or_default().cooldown = ticks;
                true
            }
            _ => false,
        }
    }
    /// Sets the remaining fire ticks (`Entity.setRemainingFireTicks`), for every kind.
    pub(in crate::game) fn entity_set_remaining_fire_ticks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        ticks: i32,
    ) -> bool {
        self.native_entity_target(lp, entity)
            .is_some_and(|target| self.update_entity_base(lp, target, |b| b.fire_ticks = ticks))
    }
    /// Clears positive fire ticks while retaining fire immunity (`Entity.clearFire`).
    pub(in crate::game) fn entity_clear_fire(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> bool {
        let Some(ticks) = self.entity_fire_ticks(lp, entity) else {
            return false;
        };
        self.entity_set_remaining_fire_ticks(lp, entity, ticks.min(0))
    }
    /// Sets the entity's air (`Entity.setAirSupply`).
    pub(in crate::game) fn entity_set_air_supply(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        air: i32,
    ) -> bool {
        match self.native_entity_target(lp, entity) {
            Some(Target::Player) => match lp.common.pl.player.as_mut() {
                Some(player) => {
                    player.air = air;
                    true
                }
                None => false,
            },
            Some(target @ Target::Guest(_)) => {
                match self.player_motion_mut(lp, target).map(|(_, body)| body) {
                    Some(player) => {
                        player.air = air;
                        true
                    }
                    None => false,
                }
            }
            Some(Target::Mob(id)) => self.mob_write_synced(lp, id, |w| w.set_air(air)),
            _ => false,
        }
    }
    /// Whether the entity makes no sounds (`Entity::isSilent`, its `Silent` tag), for every kind.
    pub(in crate::game) fn entity_is_silent(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let target = self.native_entity_target(lp, entity)?;
        Some(self.read_entity_base(lp, target)?.base.silent)
    }
    /// Silences the entity or lets it make sounds again (`Entity.setSilent`), for every kind.
    pub(in crate::game) fn entity_set_silent(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        silent: bool,
    ) -> bool {
        self.native_entity_target(lp, entity)
            .is_some_and(|target| self.update_entity_base(lp, target, |b| b.silent = silent))
    }
    /// Whether the entity's model is hidden (`Entity.isInvisible`): the
    /// invisibility effect on a player or a mob, a mob's or an armor stand's
    /// flag.
    pub fn entity_is_invisible(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        match self.native_entity_target(lp, entity)? {
            Target::Player => Some(lp.common.pl.potion_effects.get("invisibility").is_some()),
            Target::Guest(conn) => Some(
                self.command_guest_read(lp, conn)?
                    .progress
                    .effects
                    .get("invisibility")
                    .is_some(),
            ),
            Target::Mob(id) => Some(mob_read_row(lp, id)?.synced.invisible()),
            Target::Stand(id) => Some(
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.armor_stands, id)?.invisible,
            ),
            Target::Frame(id) => Some(
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.item_frames, id)?.invisible,
            ),
            _ => None,
        }
    }
    /// Sets the entity's frozen ticks (`Entity.setTicksFrozen`).
    pub(in crate::game) fn entity_set_ticks_frozen(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        ticks: i32,
    ) -> bool {
        match self.native_entity_target(lp, entity) {
            Some(Target::Player) => lp.common.pl.player.as_mut().is_some_and(|p| {
                p.ticks_frozen = ticks;
                true
            }),
            Some(target @ Target::Guest(_)) => self
                .player_motion_mut(lp, target)
                .map(|(_, body)| body)
                .is_some_and(|p| {
                    p.ticks_frozen = ticks;
                    true
                }),
            Some(Target::Mob(id)) => self.mob_write_synced(lp, id, |w| w.set_ticks_frozen(ticks)),
            _ => false,
        }
    }
    /// The persistent glowing tag (`Entity.hasGlowingTag`), for every kind.
    pub(in crate::game) fn entity_glowing(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let target = self.native_entity_target(lp, entity)?;
        Some(self.read_entity_base(lp, target)?.base.glowing)
    }
    /// The no-gravity flag (`Entity.isNoGravity`), for every kind.
    pub(in crate::game) fn entity_no_gravity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let target = self.native_entity_target(lp, entity)?;
        Some(self.read_entity_base(lp, target)?.base.no_gravity)
    }
    /// Sets the persistent glowing tag (`Entity.setGlowingTag`), for every kind.
    pub(in crate::game) fn entity_set_glowing(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        glowing: bool,
    ) -> bool {
        self.native_entity_target(lp, entity)
            .is_some_and(|target| self.update_entity_base(lp, target, |b| b.glowing = glowing))
    }
    /// Sets the no-gravity flag (`Entity.setNoGravity`), for every kind.
    pub(in crate::game) fn entity_set_no_gravity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        no_gravity: bool,
    ) -> bool {
        self.native_entity_target(lp, entity).is_some_and(|target| {
            self.update_entity_base(lp, target, |b| b.no_gravity = no_gravity)
        })
    }
    /// Sets the entity's shared invisibility flag (`Entity.setInvisible`) on a mob, an armor
    /// stand or an item frame. Returns false for players, guests and other kinds.
    pub fn entity_set_invisible(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        invisible: bool,
    ) -> bool {
        match self.native_entity_target(lp, entity) {
            Some(Target::Mob(id)) => self.mob_write_synced(lp, id, |w| w.set_invisible(invisible)),
            Some(Target::Stand(id)) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
                    return false;
                };
                stand.invisible = invisible;
                self.sync_stand_slots(lp, key);
                true
            }
            // `ItemFrame` saves the flag with its chunk.
            Some(Target::Frame(id)) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(frame) = lp.common.lv.bodies.item_frames.get_mut(key) else {
                    return false;
                };
                frame.invisible = invisible;
                let pos = frame.pos;
                lp.common
                    .lv
                    .world
                    .modified
                    .insert((pos[0] >> 4, pos[2] >> 4));
                self.sync_frame_slots(lp, key);
                true
            }
            _ => false,
        }
    }
    /// The entity's pose (`Entity.getPose`) as `Pose` names it: `standing`,
    /// `crouching`, `swimming`, `sleeping`, a warden's `roaring`... Kinds
    /// with no pose stand.
    pub(in crate::game) fn entity_pose(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<&'static str> {
        Some(
            match self.native_target_body(lp, self.native_entity_read_target(lp, entity)?)? {
                Body::Player(p) => player_pose(p.pose),
                Body::Mob(m, _) if &*m.kind.id == "minecraft:mannequin" => {
                    player_pose(m.extra.avatar_pose)
                }
                Body::Mob(m, _) => POSES.get(usize::from(sync::pose_id(m))).copied()?,
                Body::Other(_) => POSES[0],
            },
        )
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    #[cfg(test)]
    use super::super::native_mob_refs::mob_body;
    use super::*;
    #[cfg(test)]
    use std::ops::ControlFlow;
    #[cfg(test)]
    use sunrise_core::geometry::Vec3;
    #[cfg(test)]
    use sunrise_gameplay_common::game::SideGame as _;
    #[cfg(test)]
    use sunrise_gameplay_common::game::native_entity_state_common::{
        eye_fluid, max_air, visit_touched_fluids,
    };
    #[cfg(test)]
    use sunrise_sim::mobs::{Mob, Species};
    use sunrise_sim::motion::PlayerMotion;
    #[cfg(test)]
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    #[cfg(test)]
    fn test_base(kind: mod_api::EntityTypeKey, id: u32) -> EntityBase {
        EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        )
    }

    #[cfg(test)]
    fn add_test_projectile(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        projectile: sunrise_sim::projectiles::Projectile,
    ) -> u32 {
        // The next entity id is distinct per call, so no two projectiles draw the same UUID.
        let random = sunrise_core::random::EntityRandom::own(
            sunrise_core::random::LegacyRandom::new(i64::from(game.server.next_entity)),
        );
        game.add_projectile(
            lp,
            projectile,
            Vec3::ZERO,
            sunrise_sim::save::Constructed::from_random(random),
        )
        .expect("a test projectile is admitted")
        .1
    }

    #[cfg(test)]
    fn first_item_id(lp: &crate::game::server_side::ServerTurn) -> u32 {
        let (key, _) = lp.common.lv.bodies.items.iter().next().unwrap();
        lp.common.lv.store.base(key).unwrap().id.get()
    }

    #[cfg(test)]
    fn first_projectile_id(lp: &crate::game::server_side::ServerTurn) -> u32 {
        let (key, _) = lp.common.lv.bodies.projectiles.iter().next().unwrap();
        wire_id(lp, key)
    }

    #[cfg(test)]
    fn wire_id(
        lp: &crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
    ) -> u32 {
        lp.common.lv.store.base(key).unwrap().id.get()
    }

    #[cfg(test)]
    fn move_to(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
        to: sunrise_core::geometry::Vec3,
    ) {
        use sunrise_sim::store::occupant::ServerOccupant;
        game.ensure_host_store_scope(lp);
        let pin = game
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
            .unwrap();
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server(game.server.levels.0.directory_mut(), pin);
        edit.set_position(ServerOccupant::Entity(key), to);
        edit.commit();
    }

    #[cfg(test)]
    /// The reads' order: highest first, water before lava in a tie, an untouched fluid left
    /// out even with a height, and nothing for an entity in neither.
    #[test]
    fn fluid_reads_list_the_touched_fluids_highest_first() {
        let (water, lava) = ("minecraft:water", "minecraft:lava");
        let touched_fluids = |water, lava| {
            let mut fluids = Vec::new();
            let result = visit_touched_fluids(water, lava, &mut |id, depth| {
                fluids.push((id.to_owned(), depth));
                ControlFlow::Continue(())
            });
            assert_eq!(result, ControlFlow::Continue(()));
            fluids
        };
        assert_eq!(
            touched_fluids((0.5, true), (1.25, true)),
            [(lava.to_owned(), 1.25), (water.to_owned(), 0.5)]
        );
        assert_eq!(
            touched_fluids((0.75, true), (0.75, true)),
            [(water.to_owned(), 0.75), (lava.to_owned(), 0.75)]
        );
        assert_eq!(
            touched_fluids((0.4, true), (0.2, false)),
            [(water.to_owned(), 0.4)]
        );
        assert!(touched_fluids((0.0, false), (0.0, false)).is_empty());

        // A break visits only the first contact. Total order treats +0.0 as higher than -0.0.
        let mut first = Vec::new();
        assert_eq!(
            visit_touched_fluids((-0.0, true), (0.0, true), &mut |id, depth| {
                first.push((id.to_owned(), depth.to_bits()));
                ControlFlow::Break(())
            }),
            ControlFlow::Break(())
        );
        assert_eq!(first, [(lava.to_owned(), 0.0_f64.to_bits())]);
        assert_eq!(eye_fluid(true, true), Some(water));
        assert_eq!(eye_fluid(false, true), Some(lava));
        assert_eq!(eye_fluid(false, false), None);
    }

    #[cfg(test)]
    #[test]
    fn poses_keep_vanillas_ids() {
        assert_eq!(POSES[usize::from(sync::SITTING)], "sitting");
        assert_eq!(POSES[usize::from(sync::INHALING)], "inhaling");
        for pose in [
            Pose::Standing,
            Pose::Crouching,
            Pose::Swimming,
            Pose::FallFlying,
            Pose::SpinAttack,
            Pose::Sleeping,
        ] {
            let id = POSES.iter().position(|p| *p == player_pose(pose));
            assert_eq!(id.map(|i| Pose::from_id(i as i32)), Some(pose));
        }
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn mob_setters_update_stored_state() {
        use super::super::native_entity_refs::tests::with_resident_game;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mob = Mob::new(kind, 0.0);
                let key = game.admit_new_mob(
                    lp,
                    test_base(mob.kind.type_key, 9001),
                    ColdBase::new(),
                    mob,
                );
                let id = wire_id(lp, key);
                let entity = game.entity(lp, id).unwrap();
                assert!(entity.set_air_supply(&mut game.at(lp), -7));
                assert_eq!(mob_read_row(lp, id).unwrap().synced.air(), -7);
                assert!(entity.set_remaining_fire_ticks(&mut game.at(lp), 37));
                assert_eq!(lp.common.lv.store.base(key).unwrap().fire_ticks, 37);
                assert!(entity.clear_fire(&mut game.at(lp)));
                assert_eq!(lp.common.lv.store.base(key).unwrap().fire_ticks, 0);
                assert!(game.entity_set_remaining_fire_ticks(lp, entity, -12));
                assert!(game.entity_clear_fire(lp, entity));
                assert_eq!(lp.common.lv.store.base(key).unwrap().fire_ticks, -12);
                assert!(entity.set_ticks_frozen(&mut game.at(lp), 31));
                assert_eq!(mob_read_row(lp, id).unwrap().synced.ticks_frozen(), 31);
                assert!(entity.set_invisible(&mut game.at(lp), true));
                assert!(mob_read_row(lp, id).unwrap().synced.invisible());
                game.with_mob_turn(lp, key, |t| {
                    t.mob.add_effect(t.synced, "minecraft:invisibility", 100, 0);
                })
                .unwrap();
                assert!(entity.set_invisible(&mut game.at(lp), false));
                assert_eq!(entity.is_invisible(&game.at_ref(lp)), Some(false));
                assert!(entity.set_glowing(&mut game.at(lp), true));
                assert!(mob_body(lp, id).unwrap().has_glowing_tag);
                assert!(entity.set_no_gravity(&mut game.at(lp), true));
                assert!(mob_read_row(lp, id).unwrap().synced.no_gravity());
                assert!(lp.common.lv.store.sync(key).is_some_and(|s| {
                    s.contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
                }));
            })
        });
    }

    #[cfg(test)]
    /// `Entity.setNoGravity` and `Entity.isNoGravity` reach a live dropped item, not only a
    /// mob; a kind that is neither still refuses both, as does a stale handle (#5011, #3938
    /// item 47).
    #[test]
    #[ignore = "daily"]
    fn no_gravity_reads_and_writes_a_live_dropped_item() {
        use super::super::native_entity_refs::tests::with_resident_game;
        use mod_api::WorldEpoch;
        use sunrise_core::geometry::Vec3;
        use sunrise_items::items::ItemStack;
        use sunrise_sim::entities::ArmorStand;

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.spawn_item(
                    lp,
                    ItemStack {
                        item: "minecraft:stone".into(),
                        count: 1,
                        damage: 0,
                        extra: None,
                    },
                    [0.0; 3],
                    [0.0; 3],
                    0,
                );
                let item_id = first_item_id(lp);
                let item = game.entity(lp, item_id).unwrap();
                assert_eq!(item.no_gravity(&game.at_ref(lp)), Some(false));

                assert!(item.set_no_gravity(&mut game.at(lp), true));
                let (item_key, dropped) = lp.common.lv.bodies.items.iter().next().unwrap();
                assert!(dropped.no_gravity);
                assert!(
                    dropped
                        .sync_delta()
                        .contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
                        && lp.common.lv.store.sync(item_key).is_some_and(
                            |s| s.contains(sunrise_sim::store::entity_store::SyncBits::NEEDS)
                        )
                );
                assert_eq!(item.no_gravity(&game.at_ref(lp)), Some(true));

                // Every kind keeps the flag (#5082): a stand too.
                let stand_key = game.admit_new_armor_stand(
                    lp,
                    test_base(mod_api::__private::entity_types::ARMOR_STAND, 9002),
                    ColdBase::new(),
                    ArmorStand::new(Vec3::ZERO, 0.0),
                );
                let stand_id = wire_id(lp, stand_key);
                let stand = game.entity(lp, stand_id).unwrap();
                assert_eq!(stand.no_gravity(&game.at_ref(lp)), Some(false));
                assert!(stand.set_no_gravity(&mut game.at(lp), true));
                assert_eq!(stand.no_gravity(&game.at_ref(lp)), Some(true));

                let stale = EntityRef::new(
                    WorldEpoch::new(item.epoch().get() + 1),
                    item.id(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(stale.no_gravity(&game.at_ref(lp)), None);
                assert!(!stale.set_no_gravity(&mut game.at(lp), true));
            })
        });
    }

    pub fn with_player(
        test: impl FnOnce(
            &mut crate::game::ServerGame<'_>,
            &mut crate::game::server_side::ServerTurn,
            EntityRef,
        ),
    ) {
        use super::super::native_entity_refs::tests::with_resident_game;
        use sunrise_core::geometry::Vec3;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let console_body = Box::new(PlayerMotion::new(game.motion, Vec3::ZERO));
                game.with_console_body(lp, console_body, |game, lp| {
                    crate::game::native_entity_refs::tests::bind_local_player(game, lp, 20, 123);
                    let player = game.entity(lp, 20).unwrap();
                    test(game, lp, player);
                })
            })
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn a_granted_player_does_not_burn_or_take_damage_in_lava() {
        use std::sync::Arc;
        use sunrise_core::geometry::Vec3;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::motion::MotionWorld;

        with_player(|game, lp, player| {
            // `EntityFluidInteraction.update` needs the chunks around the box loaded as well.
            for chunk in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert(chunk, Arc::new(Chunk::empty(chunk.0, chunk.1)));
            }
            let lava = game
                .pack
                .assets
                .registry
                .default_state("minecraft:lava")
                .unwrap();
            assert!(lp.common.lv.world.set_stored(0, 64, 0, lava));
            lp.common.pl.player.as_mut().unwrap().position = Vec3::new(0.5, 64.0, 0.5);
            let tick_lava =
                |game: &mut crate::game::ServerGame<'_>,
                 lp: &mut crate::game::server_side::ServerTurn| {
                    let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                    let side = game_side!(lp; game);
                    let mut world = MotionWorld {
                        side: &side,
                        entities: &[],
                        player: lp.common.pl.player.as_mut().unwrap(),
                        scene: &mut lp.common.lv.world,
                        assets: &game.common.pack.assets,
                        collision_binding: game.common.collision,
                        resources: game.common.motion,
                        game_time: game.common.level_data.game_time,
                        health_rules: game.common.level_data.health_rules,
                        health: &game.common.health_resources,
                        tag_items: Some(server_world_items!(game)),
                        damage_tags: &damage_tags,
                        loop_context: &game.common.loop_context,
                        damage_hooks: &game.common.damage_hooks,
                        block_registries: None,
                    };
                    world.fluid_base_tick().unwrap();
                    assert!(world.player.is_in_lava());
                    world.tick_environment_damage().unwrap();
                };
            let health = |lp: &crate::game::server_side::ServerTurn| {
                lp.common.pl.player.as_ref().unwrap().health.health()
            };
            let before = health(lp);
            assert_eq!(player.fire_immune(&game.at_ref(lp)), Some(false));
            assert!(player.set_fire_immunity(&mut game.at(lp), true));
            assert_eq!(player.fire_immune(&game.at_ref(lp)), Some(true));
            game.hurt_player_by(lp, "minecraft:on_fire", 2.0);
            assert_eq!(health(lp), before, "direct fire damage is also refused");
            tick_lava(game, lp);
            assert_eq!(player.is_on_fire(&game.at_ref(lp)), Some(false));
            assert_eq!(health(lp), before);

            assert!(player.set_fire_immunity(&mut game.at(lp), false));
            tick_lava(game, lp);
            assert_eq!(player.is_on_fire(&game.at_ref(lp)), Some(true));
            assert!(health(lp) < before);
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn fire_ticks_reads_every_kind_and_refuses_a_stale_handle() {
        use mod_api::WorldEpoch;
        use sunrise_core::geometry::Vec3;
        use sunrise_items::items::ItemStack;
        use sunrise_sim::entities::ArmorStand;

        with_player(|game, lp, player| {
            lp.common.pl.player.as_mut().unwrap().fire_ticks = 0;
            assert_eq!(player.fire_ticks(&game.at_ref(lp)), Some(0));
            lp.common.pl.player.as_mut().unwrap().fire_ticks = -12;
            assert_eq!(player.fire_ticks(&game.at_ref(lp)), Some(-12));

            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let zombie = Mob::new(kind, 0.0);
            let mob_key = game.admit_new_mob(
                lp,
                test_base(zombie.kind.type_key, 9001),
                ColdBase::new(),
                zombie,
            );
            let mob_id = wire_id(lp, mob_key);
            let _ = game.edit_actor(lp, mob_key, |actor| actor.set_fire_ticks(37));
            let mob = game.entity(lp, mob_id).unwrap();
            assert_eq!(mob.fire_ticks(&game.at_ref(lp)), Some(37));

            let stand_key = game.admit_new_armor_stand(
                lp,
                test_base(mod_api::__private::entity_types::ARMOR_STAND, 9002),
                ColdBase::new(),
                ArmorStand::new(Vec3::ZERO, 0.0),
            );
            assert!(game.set_store_fire_ticks(lp, stand_key, 23));
            let stand = game.entity(lp, wire_id(lp, stand_key)).unwrap();
            assert_eq!(stand.fire_ticks(&game.at_ref(lp)), Some(23));

            game.spawn_item(
                lp,
                ItemStack {
                    item: "minecraft:stone".into(),
                    count: 1,
                    damage: 0,
                    extra: None,
                },
                [0.0; 3],
                [0.0; 3],
                0,
            );
            let item_id = first_item_id(lp);
            let item_key = entity_key_of(&lp.common.lv.store, item_id).unwrap();
            assert!(game.set_store_fire_ticks(lp, item_key, 19));
            let item = game.entity(lp, item_id).unwrap();
            assert_eq!(item.fire_ticks(&game.at_ref(lp)), Some(19));

            let mut snowball = sunrise_sim::projectiles::Projectile::new(
                sunrise_sim::projectiles::ProjectileKind::Snowball,
                Vec3::ZERO,
                None,
            );
            snowball.fire_ticks = 159;
            let snowball_id = add_test_projectile(game, lp, snowball);
            let proj = game.entity(lp, snowball_id).unwrap();
            assert_eq!(proj.fire_ticks(&game.at_ref(lp)), Some(159));
            assert_eq!(proj.is_on_fire(&game.at_ref(lp)), Some(true));
            assert!(proj.set_remaining_fire_ticks(&mut game.at(lp), 40));
            assert_eq!(proj.fire_ticks(&game.at_ref(lp)), Some(40));

            let mut arrow = sunrise_sim::projectiles::Projectile::new(
                sunrise_sim::projectiles::ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::ZERO,
                None,
            );
            arrow.arrow.as_mut().unwrap().fire_ticks = 80;
            let arrow_id = add_test_projectile(game, lp, arrow);
            let arrow_ref = game.entity(lp, arrow_id).unwrap();
            assert_eq!(arrow_ref.fire_ticks(&game.at_ref(lp)), Some(80));
            assert_eq!(arrow_ref.is_on_fire(&game.at_ref(lp)), Some(true));
            assert!(arrow_ref.clear_fire(&mut game.at(lp)));
            assert_eq!(arrow_ref.fire_ticks(&game.at_ref(lp)), Some(0));

            let boat_body = super::super::boats_common::Boat::new("oak".into(), Vec3::ZERO, 0.0);
            let boat_base = test_base(boat_body.kind(), 9003);
            let boat_key = game.admit_new_boat(lp, boat_base, ColdBase::new(), boat_body);
            let boat = game.entity(lp, wire_id(lp, boat_key)).unwrap();
            // A boat keeps the base state every `Entity` has (#5082).
            assert_eq!(boat.fire_ticks(&game.at_ref(lp)), Some(0));
            assert!(boat.set_remaining_fire_ticks(&mut game.at(lp), 5));
            assert_eq!(boat.fire_ticks(&game.at_ref(lp)), Some(5));
            let stale = EntityRef::new(
                WorldEpoch::new(mob.epoch().get() + 1),
                mob.id(),
                mod_api::Incarnation::ENTITY,
            );
            assert_eq!(stale.fire_ticks(&game.at_ref(lp)), None);
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_blocks_entry_and_counts_down() {
        use super::super::native_entity_refs::tests::with_resident_game;
        use std::sync::Arc;
        use sunrise_core::geometry::Vec3;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::motion::PlayerMotion;

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                game.server.settings.simulation_distance = 4;
                game.server.settings.render_distance = 12;
                let registry = game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let portal = registry.default_state("minecraft:nether_portal").unwrap();
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let console_body =
                    Box::new(PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5)));
                game.with_console_body(lp, console_body, |game, lp| {
                    for z in [8, 12] {
                        lp.common.lv.world.set(0, 63, z, stone).unwrap();
                    }
                    lp.common.lv.world.set(0, 64, 8, portal).unwrap();
                    lp.common.lv.world.set(0, 65, 8, portal).unwrap();
                    let mob = Mob::new(zombie, 0.0);
                    let mob_key = game.admit_new_mob(
                        lp,
                        test_base(mob.kind.type_key, 9001),
                        ColdBase::new(),
                        mob,
                    );
                    move_to(game, lp, mob_key, Vec3::new(0.5, 64.0, 8.5));
                    let mob_id = wire_id(lp, mob_key);
                    use sunrise_gameplay_common::game::GameGameExt1 as _;
                    lp.common.load_ticking_neighbourhood(0, 0);
                    game.update_chunk_tickets(lp);
                    assert!(
                        game.entity_ticking_area(lp)(0, 8),
                        "the mob's chunk ticks entities"
                    );
                    let mob = game.entity(lp, mob_id).unwrap();

                    // A written positive value blocks the portal: the mob stays, and
                    // standing in the portal refills the countdown.
                    assert!(mob.set_portal_cooldown(&mut game.at(lp), 40));
                    assert_eq!(mob.portal_cooldown(&game.at_ref(lp)), Some(40));
                    game.find_entity_portals(lp);
                    game.handle_entity_portals(lp);
                    let root = crate::game::server_side::actors::ActorRef::Entity(mob.id());
                    assert!(
                        lp.common.lv.bodies.mobs.contains(mob_key)
                            && !game.server.portals.is_pending(root),
                        "the mob stays in its portal"
                    );
                    let held = mob.portal_cooldown(&game.at_ref(lp)).unwrap();
                    assert_eq!(
                        held,
                        sunrise_sim::nether_portal::ENTITY_DELAY - 1,
                        "standing in the portal refills the cooldown before the tick"
                    );

                    // Out of the portal, the value counts down one per tick.
                    move_to(game, lp, mob_key, Vec3::new(0.5, 64.0, 12.5));
                    game.handle_entity_portals(lp);
                    assert_eq!(mob.portal_cooldown(&game.at_ref(lp)), Some(held - 1));

                    // A negative value is refused and leaves the value alone.
                    assert!(!mob.set_portal_cooldown(&mut game.at(lp), -1));
                    assert_eq!(mob.portal_cooldown(&game.at_ref(lp)), Some(held - 1));

                    // 0 lets it enter on the next tick.
                    move_to(game, lp, mob_key, Vec3::new(0.5, 64.0, 8.5));
                    assert!(mob.set_portal_cooldown(&mut game.at(lp), 0));
                    assert_eq!(mob.portal_cooldown(&game.at_ref(lp)), Some(0));
                    game.find_entity_portals(lp);
                    game.handle_entity_portals(lp);
                    // The source keeps the mob until the destination loads, so the crossing is the answer.
                    assert!(
                        game.server.portals.is_pending(root),
                        "0 lets the mob through"
                    );
                })
            })
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_is_refused_for_a_player() {
        with_player(|game, lp, player| {
            lp.common.pl.portal_player.cooldown = 7;
            assert!(!player.set_portal_cooldown(&mut game.at(lp), 40));
            assert_eq!(lp.common.pl.portal_player.cooldown, 7);
            assert_eq!(player.portal_cooldown(&game.at_ref(lp)), Some(7));
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_is_refused_for_a_falling_block() {
        use super::super::FallingBlock;
        use super::super::native_entity_refs::tests::with_resident_game;
        use sunrise_core::{geometry::Vec3, position::BlockPos};
        use sunrise_sim::nether_portal::PortalState;

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let state = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sand")
                    .unwrap();
                let key = game.admit_new_falling(
                    lp,
                    test_base(mod_api::__private::entity_types::FALLING_BLOCK, 9001),
                    ColdBase::new(),
                    FallingBlock {
                        size_answer: None,
                        ground: Default::default(),
                        fire_ticks: 0,
                        sync_delta: Default::default(),
                        attachment_lifetime: Default::default(),
                        rotation: [0.0, 0.0],
                        state,
                        blocks_building: true,
                        start_pos: BlockPos::default(),
                        previous: Vec3::ZERO,
                        age: 0,
                        no_gravity: false,
                        portal: PortalState {
                            cooldown: 25,
                            process: None,
                        },
                        drop_item: false,
                        fall_distance: 0.0,
                        stuck: Vec3::ZERO,
                        damage: sunrise_sim::falling_block::Damage::falling("minecraft:sand"),
                        saved: None,
                    },
                );
                let falling = game.entity(lp, wire_id(lp, key)).unwrap();
                assert!(!falling.set_portal_cooldown(&mut game.at(lp), 40));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .falling
                        .get(key)
                        .unwrap()
                        .portal
                        .cooldown,
                    25
                );
                assert_eq!(falling.portal_cooldown(&game.at_ref(lp)), Some(25));
            })
        });
    }

    // `portal_cooldown_write_is_refused_on_a_client` is now enforced at compile time
    // (`ClientGame` does not implement `ServerHost`).

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_reaches_an_item() {
        use super::super::native_entity_refs::tests::with_resident_game;
        use sunrise_items::items::ItemStack;

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.spawn_item(
                    lp,
                    ItemStack {
                        item: "minecraft:stone".into(),
                        count: 1,
                        damage: 0,
                        extra: None,
                    },
                    [0.0; 3],
                    [0.0; 3],
                    0,
                );
                let item = game.entity(lp, first_item_id(lp)).unwrap();
                assert!(item.set_portal_cooldown(&mut game.at(lp), 40));
                assert_eq!(item.portal_cooldown(&game.at_ref(lp)), Some(40));
            })
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_reaches_an_arrow() {
        use super::super::native_entity_refs::tests::with_resident_game;
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::projectiles::{Projectile, ProjectileKind};

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                add_test_projectile(
                    game,
                    lp,
                    Projectile::new(
                        ProjectileKind::Arrow {
                            base_damage: 2.0,
                            critical: false,
                            effect: None,
                        },
                        Vec3::ZERO,
                        None,
                    ),
                );
                let arrow = game.entity(lp, first_projectile_id(lp)).unwrap();
                assert!(arrow.set_portal_cooldown(&mut game.at(lp), 40));
                assert_eq!(arrow.portal_cooldown(&game.at_ref(lp)), Some(40));
            })
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_is_refused_for_a_non_portal_projectile() {
        use super::super::native_entity_refs::tests::with_resident_game;
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::projectiles::{Projectile, ProjectileKind};

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                add_test_projectile(
                    game,
                    lp,
                    Projectile::new(ProjectileKind::WindCharge, Vec3::ZERO, None),
                );
                let charge = game.entity(lp, first_projectile_id(lp)).unwrap();
                assert!(!charge.set_portal_cooldown(&mut game.at(lp), 40));
                assert_eq!(charge.portal_cooldown(&game.at_ref(lp)), None);
            })
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn player_invisibility_write_is_refused() {
        with_player(|game, lp, player| assert!(!player.set_invisible(&mut game.at(lp), true)));
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn player_glowing_write_is_kept_in_its_saved_data() {
        with_player(|game, lp, player| {
            assert!(player.set_glowing(&mut game.at(lp), true));
            assert_eq!(player.glowing(&game.at_ref(lp)), Some(true));
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn player_no_gravity_write_is_kept_in_its_saved_data() {
        with_player(|game, lp, player| {
            assert!(player.set_no_gravity(&mut game.at(lp), true));
            assert_eq!(player.no_gravity(&game.at_ref(lp)), Some(true));
        });
    }

    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn player_frozen_write_updates_server_state() {
        with_player(|game, lp, player| {
            assert!(player.set_ticks_frozen(&mut game.at(lp), 53));
            assert_eq!(lp.common.pl.player.as_ref().unwrap().ticks_frozen, 53);
        });
    }

    #[cfg(test)]
    #[test]
    fn max_air_follows_the_species() {
        assert_eq!(max_air(None), 300);
        assert_eq!(max_air(Some(Species::Dolphin)), 4800);
        assert_eq!(max_air(Some(Species::Axolotl)), 6000);
        assert_eq!(max_air(Some(Species::Zombie)), 300);
    }

    // `EntityRef::main_arm` (`LivingEntity.getMainArm`) on a client and on a server.
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::native_entity_state_common::NativeEntityStateCommonGameExt1 as _;
