//! Tridents: `TridentItem.releaseUsing` (throw after 10 ticks, or Riptide in
//! water or rain) and `ThrownTrident` (arrow flight with 0.99 water inertia,
//! 8 damage plus Impaling, the reversed bounce off a hit, sticking, Loyalty's
//! return to the owner, pickup) with `ThrownTridentRenderer`, and Channeling's
//! lightning on a hit (`channeling.json`).
use super::commands::Target;
use mod_api::{__private::TransactionFrame, EntityId, SoundSource};
use sunrise_core::{
    geometry::Vec3,
    position::BlockPos,
    random::{EntityRandom, RandomSource},
};
use sunrise_gameplay_common::game::{dragon_common::SPECIAL, level_sounds_common::LevelSound};
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    entities::arrows::{Pickup, clip_block_hit},
    mobs::{Damage, DamageKind, Species, Who},
    projectiles::Hit,
    store::{
        base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase, RemovalReason, SHARED_FLAG_ON_FIRE},
        classes_generated::{AbstractArrowC, EntityC, ThrownTridentC},
        cold::ColdBase,
        entity_store::FamilyBody,
        key::EntityKey,
        occupant::ServerOccupant,
    },
};

use super::deflect::{ARROW_FLAG_CRIT, ARROW_FLAG_NO_PHYSICS, with_flag};
use crate::game::server_side::creatures_server::borrowed_tick::{
    drain_effect_latches, lend_mob_synced, mob_read, mob_synced_ref,
};
use sunrise_gameplay::trident::breeze_deflect;
use sunrise_sim::thrown_trident::ThrownTrident;

/// What a thrown trident syncs, read off its domain state: Loyalty, foil, arrow flags, in-ground, ground, fire and no-gravity.
#[derive(Clone, Copy)]
pub(in crate::game) struct TridentSlots {
    loyalty: i8,
    foil: bool,
    critical: bool,
    no_physics: bool,
    in_ground: bool,
    no_gravity: bool,
    on_ground: bool,
    on_fire: bool,
    fire_ticks: i32,
    fall_distance: f64,
}

impl TridentSlots {
    pub(in crate::game) fn of(t: &ThrownTrident) -> Self {
        Self {
            loyalty: t.loyalty as i8,
            foil: t.stack.has_foil(None),
            critical: t.critical,
            no_physics: t.no_physics,
            in_ground: t.in_ground,
            no_gravity: t.no_gravity,
            on_ground: t.ground.on_ground,
            on_fire: t.fire_ticks > 0,
            fire_ticks: t.fire_ticks,
            fall_distance: t.fall_distance,
        }
    }

    /// `flags` with the crit and no-physics bits set from these slots.
    fn arrow_flags(self, flags: i8) -> i8 {
        let flags = with_flag(flags, ARROW_FLAG_CRIT, self.critical);
        with_flag(flags, ARROW_FLAG_NO_PHYSICS, self.no_physics)
    }
}

/// A player a trident can return to (its owner) or that can pick it up: this
/// game's own, or a server's guest in this level, which is all a server has.
pub(in crate::game) struct Catcher {
    /// The guest's connection; `None` for this game's player.
    pub(in crate::game) guest: Option<u32>,
    /// The guest's entity id (unused for this game's player).
    pub(in crate::game) id: i32,
    pub(in crate::game) feet: Vec3,
    pub(in crate::game) eye: Vec3,
    /// `Player.aiStep` touches things only while alive and not a spectator.
    pub(in crate::game) touches: bool,
    pub(in crate::game) creative: bool,
    pub(in crate::game) uuid: Option<[i32; 4]>,
}

/// The live trident's own random (`Entity::random`).
fn trident_random(
    lp: &mut crate::game::server_side::ServerTurn,
    key: EntityKey,
) -> &mut EntityRandom {
    lp.common
        .lv
        .store
        .random_mut(key)
        .expect("a live trident has its random")
}

/// The store's position and motion of `key`.
fn stored_pose(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> Option<(Vec3, Vec3)> {
    let base = lp.common.lv.store.base(key)?;
    Some((base.position(), base.velocity))
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn server_in_rain(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
        top: f64,
    ) -> bool {
        self.in_rain(lp, at, top)
    }
    /// `TridentItem.releaseUsing`.
    pub fn release_trident(&mut self, lp: &mut crate::game::server_side::ServerTurn, ticks: u32) {
        if ticks < 10 {
            return;
        }
        let Some(stack) = self.common.held(&lp.common).cloned() else {
            return;
        };
        let Some(eye) = self.common.eye_position(&lp.common) else {
            return;
        };
        let riptide = stack.enchantment_level("minecraft:riptide");
        // `releaseUsing` checks the wet/passenger conditions, then nextDamageWillBreak again.
        if riptide > 0
            && (!self.in_water_or_rain(lp) || self.server_acting_vehicle_id(lp).is_some())
        {
            return;
        }
        if stack.damage >= self.trident_max_damage(&stack).saturating_sub(1) {
            return;
        }
        let at = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        // Counted on the server before the throw or the spin.
        self.award_stat(lp, "used", "minecraft:trident", 1);
        if riptide > 0 {
            self.hurt_held_without_breaking(lp, 1);
            // trident_spin_attack_strength: 1.5 + 0.75 per level above the first.
            let spin_stack = self.common.held(&lp.common).cloned();
            let strength = 1.5 + 0.75 * (riptide as f32 - 1.0);
            // TridentItem.releaseUsing: the look in floats from Mth's sine table, scaled to
            // the strength by its float length (Mth.sqrt), then Entity.push.
            use sunrise_core::geometry::trig;
            let (y, x) = (
                f64::from(lp.common.pl.yaw * trig::DEG_TO_RAD),
                f64::from(lp.common.pl.pitch * trig::DEG_TO_RAD),
            );
            let xd = -trig::sin(y) * trig::cos(x);
            let yd = -trig::sin(x);
            let zd = trig::cos(y) * trig::cos(x);
            let scale = strength / f64::from(xd * xd + yd * yd + zd * zd).sqrt() as f32;
            if let Some(p) = lp.common.pl.player.as_mut() {
                p.velocity = Vec3::new(
                    p.velocity.x + f64::from(xd * scale),
                    p.velocity.y + f64::from(yd * scale),
                    p.velocity.z + f64::from(zd * scale),
                );
                // Player.startAutoSpinAttack(20, 8, stack).
                p.auto_spin_attack_ticks = 20;
                p.auto_spin_attack_dmg = 8.0;
                p.auto_spin_attack_item = spin_stack;
            }
            // `player.move(SELF, (0, 1.1999999, 0))` when on the ground: the player's own move
            // (LocalPlayer.move, through the move gate, #2414), which stops at a ceiling and whose
            // end writes the ground state, so the rest of the tick travels in the air.
            if let Some(before) = lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|p| p.ground.on_ground)
                .map(|p| p.position.components())
            {
                let lift = self.move_local_player(
                    lp,
                    sunrise_world::entity_move::MoverType::SelfMovement,
                    Vec3::new(0.0, f64::from(1.1999999f32), 0.0),
                    true,
                );
                if matches!(lift, Ok(Some(_)))
                    && let (Some(conn), Some(body), Some(host)) = (
                        self.server.players.actor_conn(),
                        lp.common.pl.player.as_ref(),
                        self.server.lan.as_mut(),
                    )
                {
                    // ServerPlayer inherits Entity.move: commit the lift to its server record,
                    // not as a teleport in leave_guest. The client runs the same move and still
                    // has its own push; it reports its position after travelling.
                    host.hub.update_guest(conn, |g| {
                        // Leave a teleport by a listener for the normal guest turn sync.
                        if !body.teleported {
                            g.moved |= before != body.position.components();
                            g.rests_on_ground = body.collision.below;
                        }
                    });
                }
            }
            let sound = format!("minecraft:item.trident.riptide_{}", riptide.min(3));
            // level.playSound(null, player, sound, PLAYERS, 1, 1).
            match (self.server.players.actor_entity(), at) {
                (Some(player), Some(at)) => {
                    let sound =
                        LevelSound::new(&sound, at, 1.0, 1.0).in_source(SoundSource::Players);
                    self.play_bound_sound(sound, player, None);
                }
                _ => {
                    if let Some(at) = at {
                        self.server_play_sound(&sound, at, 1.0, 1.0);
                    }
                }
            }
            if let (Some(player), Some(name)) = (
                self.server.players.actor_uuid(),
                self.server.players.actor_name().map(str::to_owned),
            ) {
                self.native_player_riptide(lp, player, &name);
            }
            return;
        }
        // hurtWithoutBreaking (Unbreaking applies), then the thrown copy.
        self.hurt_held_without_breaking(lp, 1);
        let thrown = self.common.held(&lp.common).cloned().unwrap_or(stack);
        if !lp.common.pl.creative {
            *self.common.held_mut(&mut lp.common) = None;
        }
        let start = Vec3::new(eye[0], eye[1] - 0.1, eye[2]);
        let (v, on_ground) = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or((Vec3::ZERO, true), |p| {
                (self.known_player_movement(lp), p.ground.on_ground)
            });
        let owner_uuid = self.acting_player_uuid(lp);
        let mut own = sunrise_sim::save::Constructed::fresh();
        let (mut base, mut trident) = self.new_trident(lp, start, thrown, &mut own);
        trident.pickup = if lp.common.pl.creative {
            Pickup::CreativeOnly
        } else {
            Pickup::Allowed
        };
        trident.set_owner_uuid(Some(owner_uuid));
        trident.guest = self.server.players.actor_conn();
        let mut shot = sunrise_sim::projectiles::Projectile::new(
            sunrise_sim::projectiles::ProjectileKind::Snowball,
            start,
            Some(Who::Player),
        );
        let mut velocity = Vec3::ZERO;
        shot.shoot_from_rotation(
            &mut velocity,
            &mut own.random,
            lp.common.pl.pitch,
            lp.common.pl.yaw,
            0.0,
            2.5,
            1.0,
            v,
            on_ground,
        );
        base.velocity = velocity;
        base.yaw = shot.yaw;
        base.pitch = shot.pitch;
        trident.yaw = shot.yaw;
        trident.pitch = shot.pitch;
        // Projectile.shoot ends with yRotO = getYRot(), xRotO = getXRot().
        trident.previous_yaw = trident.yaw;
        trident.previous_pitch = trident.pitch;
        let id = base.id.get();
        let Some(key) = self.spawn_trident(lp, base, trident, own.random) else {
            return;
        };
        self.lan_add_joined(lp, key);
        self.player_projectile_shot(lp);
        // level.playSound(null, trident, sound, PLAYERS, 1, 1).
        let throw = LevelSound::new(
            "minecraft:item.trident.throw",
            [start.x, start.y, start.z],
            1.0,
            1.0,
        )
        .in_source(SoundSource::Players);
        self.play_bound_sound(throw, id, None);
    }
    /// A thrown trident's id, base and body at `at`: the UUID and the Loyalty draw come from `own`, in that order.
    pub fn new_trident(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
        stack: ItemStack,
        own: &mut sunrise_sim::save::Constructed,
    ) -> (EntityBase, ThrownTrident) {
        let id = EntityId::new(self.take_entity_id()).expect("take_entity_id mints non-zero ids");
        let base = EntityBase::new(
            id,
            mod_api::__private::entity_types::TRIDENT,
            own.uuid,
            at,
            DEFAULT_MAX_AIR,
        );
        let mut trident = ThrownTrident::remote(at, 0.0, 0.0);
        trident.stack = stack;
        self.resolve_trident_loyalty(lp, &mut trident, &mut own.random);
        (base, trident)
    }
    /// Admits a thrown trident to the level with the random its constructor and shot drew from.
    pub fn spawn_trident(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        base: EntityBase,
        trident: ThrownTrident,
        random: EntityRandom,
    ) -> Option<EntityKey> {
        let bounds = trident.bounds_at(base.position());
        let body = FamilyBody::for_kind(base.kind);
        let cold = ColdBase::with_random(random);
        let slots = TridentSlots::of(&trident);
        let key = crate::game::server_side::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            bounds,
            body,
            &[],
            true,
            |bodies, key| {
                bodies.tridents.insert(key, trident);
            },
        )?;
        self.sync_trident_slots(lp, key, slots);
        Some(key)
    }
    /// Writes the trident `key`'s synced slots from `slots`, then drains the latches they set.
    pub(in crate::game) fn sync_trident_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        slots: TridentSlots,
    ) {
        let visual_fire = lp
            .common
            .lv
            .store
            .base(key)
            .is_some_and(|b| b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
        let at = ServerOccupant::Entity(key);
        self.edit_server_with_bodies(lp, |edit, bodies| {
            if let Some((mut actor, _)) = edit.turn_view(key) {
                actor.set_on_ground(slots.on_ground);
                actor.set_fire_ticks(slots.fire_ticks);
                actor.set_fall_distance(slots.fall_distance);
                actor
                    .flags_mut()
                    .set(BaseFlags::NO_PHYSICS, slots.no_physics);
            }
            if let Some(mut synced) = edit.synced(at)
                && let Some(mut view) = synced.view::<ThrownTridentC>()
            {
                let _ = view.set(ThrownTridentC::ID_LOYALTY, slots.loyalty);
                let _ = view.set(ThrownTridentC::ID_FOIL, slots.foil);
                let flags = slots.arrow_flags(view.get(AbstractArrowC::ID_FLAGS));
                let _ = view.set(AbstractArrowC::ID_FLAGS, flags);
                let _ = view.set(AbstractArrowC::IN_GROUND, slots.in_ground);
                let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
                let fire = with_flag(
                    shared,
                    SHARED_FLAG_ON_FIRE as i8,
                    slots.on_fire || visual_fire,
                );
                let _ = view.set(EntityC::DATA_SHARED_FLAGS_ID, fire);
                let _ = view.set(EntityC::DATA_NO_GRAVITY, slots.no_gravity);
            }
            drain_effect_latches(edit, bodies, at);
        });
    }
    /// `ThrownTrident.getLoyaltyFromItem`, at spawn and after deserializing.
    pub(in crate::game) fn resolve_trident_loyalty(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        trident: &mut ThrownTrident,
        random: &mut EntityRandom,
    ) {
        if !self.common.is_logical_server() {
            return;
        }
        let clocks = self.common.ui.clocks.loot_values();
        let ctx = sunrise_items::enchant::EffectContext {
            this: Some("minecraft:trident"),
            this_motion: Some((trident.fall_distance, false)),
            clocks: Some(&clocks),
            ..Default::default()
        };
        let acceleration = world_stations!(self).enchantments.modify_entity_value(
            &trident.stack.all_enchantments(),
            "minecraft:trident_return_acceleration",
            &ctx,
            lp.common.lv.world.random.get_mut(),
            random,
            0.0,
        );
        // Synched data stores the nonnegative acceleration in a signed byte.
        trident.loyalty = (acceleration as i32).clamp(0, i8::MAX as i32) as u32;
    }
    /// `settle_dealt_absorbed` for the player who threw a trident: a LAN guest's own
    /// statistics are only reachable inside `as_player`, so the host is not credited.
    pub(in crate::game::server_side) fn thrower_dealt_absorbed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        guest: Option<u32>,
    ) {
        let Some(conn) = guest.filter(|c| self.server.players.actor_conn() != Some(*c)) else {
            self.settle_dealt_absorbed(lp, true);
            return;
        };
        let entered = self.as_player(lp, conn, |g, lp| g.settle_dealt_absorbed(lp, true));
        if entered.is_none() {
            self.settle_dealt_absorbed(lp, false);
        }
    }
    /// The thrower's `PLAYER_HURT_ENTITY` for a trident hit: run as the
    /// guest that threw it, and not at all once they have left.
    pub(in crate::game::server_side) fn thrower_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        guest: Option<u32>,
        victim: &sunrise_sim::advancements::EntityView,
        direct: sunrise_sim::advancements::EntityView,
        damage: f32,
    ) {
        let Some(conn) = guest.filter(|c| self.server.players.actor_conn() != Some(*c)) else {
            self.player_hit(lp, victim, "minecraft:trident", Some(direct), damage);
            return;
        };
        self.as_player(lp, conn, |g, lp| {
            g.player_hit(lp, victim, "minecraft:trident", Some(direct), damage)
        });
    }
    /// The connection of the guest whose entity id is `id`.
    pub(in crate::game::server_side) fn trident_guest_conn(&self, id: u32) -> Option<u32> {
        self.server
            .lan
            .as_ref()?
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id as u32 == id)
            .map(|g| g.conn)
    }
    /// `ThrownTrident.onHitEntity` on the guest `conn`: the hurt runs as them and
    /// `ServerPlayer.hurtServer` refuses it when the `pvp` game rule or their
    /// teams forbid it (`canHarmPlayer`); the trident bounces off either way.
    pub(in crate::game::server_side) fn trident_hits_guest(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: &ThrownTrident,
        conn: u32,
        damage: f32,
        attack: sunrise_sim::health::Attack,
    ) -> bool {
        if self.server.lan.is_none() {
            return false;
        }
        let refused = !self.guest_may_harm(lp, t.guest, conn);
        let shooter = self.player_attacker(t.guest);
        let from = [t.previous.x, t.previous.y, t.previous.z];
        let victim = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| g.entity_id as u32);
        let hurt = self.guest_hit_by(lp, conn, |g, lp| {
            g.with_attack(lp, attack.clone(), |g, lp| {
                lp.pl.combat.0.refuse_player_hit = refused;
                lp.pl.combat.0.projectile_attacker = shooter;
                let hurt = g.mob_hits_player(lp, damage, from, "minecraft:trident");
                lp.pl.combat.0.refuse_player_hit = false;
                lp.pl.combat.0.projectile_attacker = None;
                hurt
            })
        });
        let hurt = hurt.unwrap_or(false);
        if hurt && let Some(victim) = victim {
            let source = attack.player_source("minecraft:trident", attack.attacker);
            self.post_attack(
                lp,
                victim,
                "minecraft:player",
                &attack,
                source,
                Some(&t.stack),
                true,
            );
        }
        hurt
    }
    /// The players tridents fly back to or land at: this game's player and the
    /// guests in this level. A server has no player of its own, so its
    /// tridents belong to guests.
    pub(in crate::game::server_side) fn trident_catchers(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<Catcher> {
        let mut out = Vec::new();
        if let Some(eye) = self.common.eye_position(&lp.common) {
            let feet = lp
                .common
                .pl
                .player
                .as_ref()
                .map_or(Vec3::ZERO, |p| p.position);
            out.push(Catcher {
                guest: None,
                id: 0,
                feet,
                eye: Vec3::new(eye[0], eye[1], eye[2]),
                touches: true,
                creative: lp.common.pl.creative,
                uuid: self.common.level.player_uuid,
            });
        }
        if let Some(host) = self.server.lan.as_ref() {
            let records = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            for g in host
                .hub
                .guests
                .iter()
                .filter(|g| host.hub.here(lp.lv.hub_level(), g))
                .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
            {
                let [x, y, z] = g.position();
                out.push(Catcher {
                    guest: Some(g.conn),
                    id: g.entity_id,
                    feet: Vec3::new(x, y, z),
                    eye: Vec3::new(x, y + g.eye_height(), z),
                    touches: !g.body.death.dead && !g.spectator(),
                    creative: g.creative(),
                    uuid: Some(sunrise_sim::lan::playerdata::uuid_ints(g.uuid)),
                });
            }
        }
        out
    }
    /// Publishes the trident's position, motion and rotation to the store before a hook reads them.
    pub(in crate::game::server_side) fn sync_trident_pose(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        (pos, vel): (Vec3, Vec3),
        (yaw, pitch): (f32, f32),
    ) {
        let state = lp
            .common
            .lv
            .bodies
            .tridents
            .get(key)
            .map(|t| (t.fire_ticks, t.fall_distance));
        let mut edit = self.edit_server(lp);
        let _ = edit.set_position(ServerOccupant::Entity(key), pos);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(vel);
            actor.set_rotation(yaw, pitch);
            if let Some((fire_ticks, fall_distance)) = state {
                actor.set_fire_ticks(fire_ticks);
                actor.set_fall_distance(fall_distance);
            }
        }
    }
    /// Takes the trident out of the level.
    pub(in crate::game::server_side) fn discard_trident(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        _id: u32,
    ) {
        let mut edit = self.edit_server(lp);
        edit.remove(key, RemovalReason::Discarded);
        drop(edit);
        lp.common.lv.bodies.tridents.remove(key);
        crate::game::record_departure!(
            lp.common.lv.dim(),
            _id,
            "minecraft:trident",
            Some("discarded")
        );
    }
    /// Refuses a removed target, else files the trident back in its column with its pose published.
    fn store_trident_back(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        id: u32,
        t: ThrownTrident,
        pose: (Vec3, Vec3),
    ) -> bool {
        if lp.common.lv.persist.contains_removal(&Target::Trident(id))
            || lp
                .common
                .lv
                .store
                .base(key)
                .is_none_or(|base| base.is_removed())
        {
            return false;
        }
        let rotation = (t.yaw, t.pitch);
        let slots = TridentSlots::of(&t);
        lp.common.lv.bodies.tridents.insert(key, t);
        self.sync_trident_slots(lp, key, slots);
        self.sync_trident_pose(lp, key, pose, rotation);
        true
    }
    /// Notifies at the contact; returns the live trident and whether to skip the hit, or none once removed.
    pub(in crate::game::server_side) fn trident_impact(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        t: ThrownTrident,
        (pos, vel): (&mut Vec3, &mut Vec3),
        hit: Hit,
        transaction: &mut Option<TransactionFrame>,
    ) -> Option<(ThrownTrident, bool)> {
        if !self.native_hears_impacts() {
            return Some((t, false));
        }
        let id = lp.common.lv.store.base(key)?.id.get();
        let guest = t.guest;
        let motion = |t: &ThrownTrident, pose: (Vec3, Vec3)| {
            (
                pose,
                t.in_ground,
                t.dealt_damage,
                t.no_physics,
                t.owner,
                t.owner_uuid(),
                t.guest,
            )
        };
        let before = motion(&t, (*pos, *vel));
        let target = self.native_impact_target(lp, hit);
        if !self.store_trident_back(lp, key, id, t, (*pos, *vel)) {
            return None;
        }
        let frame = self.open_storage_transaction(lp);
        *transaction = Some(frame);
        let canceled = self.native_trident_impact(lp, id, guest, hit);
        let gone = lp
            .common
            .lv
            .store
            .base(key)
            .is_none_or(|base| base.is_removed());
        if !gone
            && !lp.common.lv.persist.contains_removal(&Target::Trident(id))
            && let Some(live) = lp.common.lv.bodies.tridents.remove(key)
            && let Some(pose) = stored_pose(lp, key)
        {
            let refused = canceled
                || motion(&live, pose) != before
                || target.is_none()
                || target != self.native_impact_target(lp, hit);
            (*pos, *vel) = pose;
            return Some((live, refused));
        }
        *transaction = None;
        self.close_storage_frame(lp, frame, true);
        if gone {
            lp.common.lv.bodies.tridents.remove(key);
        } else {
            self.discard_trident(lp, key, id);
        }
        None
    }

    /// `ThrownTrident.tick` after `baseTick`: one turn of the trident `key`.
    pub fn tick_trident_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let mut transaction = None;
        self.advance_trident(lp, key, &mut transaction);
        if let Some(frame) = transaction.take() {
            self.close_storage_frame(lp, frame, true);
        }
        Ok(())
    }

    fn advance_trident(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        transaction: &mut Option<TransactionFrame>,
    ) {
        let Some(base) = lp.common.lv.store.base(key) else {
            return;
        };
        let (id, mut pos, mut vel) = (base.id.get(), base.position(), base.velocity);
        let target = Target::Trident(id);
        if self.removal_pending(lp, &target) || lp.common.lv.persist.contains_removal(&target) {
            return;
        }
        let Some(mut t) = lp.common.lv.bodies.tridents.remove(key) else {
            return;
        };
        let catchers = self.trident_catchers(lp);
        t.previous = pos;
        t.previous_yaw = t.yaw;
        t.previous_pitch = t.pitch;
        t.age += 1;
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            let count = actor.tick_count_mut();
            *count = count.wrapping_add(1);
        }
        t.tick_timers();
        // ThrownTrident.tick: Loyalty needs its owner, who is in this level.
        let owner_uuid = t.owner_uuid();
        let owner = catchers
            .iter()
            .find(|c| owner_uuid.is_some() && c.uuid == owner_uuid);
        let owner_eye = owner.map(|c| c.eye);
        let owner_who = owner
            .map(|c| c.guest.map_or(Who::Player, |_| Who::Mob(c.id as u32)))
            .or_else(|| owner_uuid.and_then(|uuid| self.resolve_who_by_uuid(lp, uuid)));
        if let Some(owner) = owner {
            t.guest = owner.guest;
        }
        // `isAcceptibleReturnOwner` fails for a dead or spectating owner: it drops as an item, then goes.
        if t.loyalty > 0 && (t.dealt_damage || t.no_physics) && owner.is_some_and(|c| !c.touches) {
            if t.pickup == Pickup::Allowed {
                self.spawn_at_location(lp, pos, f64::from(0.1f32), t.stack.clone());
            }
            self.discard_trident(lp, key, id);
            return;
        }
        if t.loyalty_return(&mut pos, &mut vel, owner_eye) {
            // The pull is a position update of its own, before the trident's move.
            self.sync_trident_pose(lp, key, (pos, vel), (t.yaw, t.pitch));
            if t.returning == 0 {
                self.server_play_sound(
                    "minecraft:item.trident.return",
                    [pos.x, pos.y, pos.z],
                    10.0,
                    1.0,
                );
            }
            t.returning += 1;
        }
        // AbstractArrow clears cached water/rain before its stuck branch.
        let in_rain = {
            let rain = self.arrow_rain(lp);
            crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            }
            .arrow_scene(&rain)
            .in_rain(pos)
        };
        if t.was_touching_water || in_rain {
            t.fire_ticks = t.fire_ticks.min(0);
        }
        let stuck_tick = t.in_ground && !t.no_physics;
        // AbstractArrow.tick checks this before moving; only its flight branch reaches Projectile.tick.
        if !stuck_tick && !t.left_owner {
            let swept = t
                .bounds_at(pos)
                .expand_towards(vel)
                .inflate(Vec3::new(1.0, 1.0, 1.0));
            t.left_owner =
                owner_who.is_none_or(|o| self.outside_owner_collision_range(lp, o, swept));
        }
        if t.in_ground {
            // AbstractArrow.tick: `lastState != blockState && shouldFall()` starts falling, else tickDespawn.
            let mut falls = false;
            if !t.no_physics {
                let rain = self.arrow_rain(lp);
                let view = crate::game::server_side::ServerAtRef {
                    g: &*self,
                    lp: &*lp,
                };
                let scene = view.arrow_scene(&rain);
                let state = scene.block(BlockPos::containing(pos));
                falls = t.last_state != Some(state) && t.should_fall(pos, &scene);
            }
            if falls {
                t.start_falling(&mut vel, trident_random(lp, key));
            } else if t.tick_despawn() {
                // `discard()`: gone for everything after, so no block effects and no pickup this tick.
                self.discard_trident(lp, key, id);
                return;
            }
            t.in_ground_time += 1;
            if !t.no_physics {
                self.trident_block_effects(lp, key, &mut t, pos, pos);
            }
        } else if t.no_physics {
            t.fly_without_physics(&mut pos, &mut vel);
        } else {
            t.turn_towards_movement(vel);
            // AbstractArrow.tick: clip blocks first, then search pickable entities up to end.
            let from = pos;
            let flight = vel;
            let clip = clip_block_hit(
                &lp.common.lv.world,
                self.common.res.facts(),
                self.common.collision,
                from,
                flight,
            );
            let end = clip.map_or(from.add_vector(flight), |(at, _, _)| at);
            // ProjectileUtil.computeMargin + NearestHit broad-phase over live targets.
            let margin = sunrise_sim::projectiles::compute_margin(t.age as i32);
            let search_area = t
                .bounds_at(from)
                .expand_towards(flight)
                .inflate(Vec3::new(1.0, 1.0, 1.0));
            let mut best = sunrise_sim::projectiles::NearestHit::new();
            if !t.dealt_damage {
                let query =
                    sunrise_gameplay_common::game::creatures::projectile_targets::TargetQuery {
                        include_guests: true,
                        arrow_friendly_fire: owner_who.map(|o| (o, t.guest)),
                        ..Default::default()
                    };
                self.visit_projectile_targets(lp, query, &[], |c| {
                    if !t.left_owner
                        && let Some(o) = owner_who
                        && self.in_same_vehicle_tree(lp, o, c.who)
                    {
                        return;
                    }
                    best.consider(c, search_area, from, end, margin);
                });
            }
            let hit_entity = best.finish();
            // Preserve the captured contact through ProjectileImpactEvent.
            let refused_entity = if let Some((who, at)) = hit_entity {
                pos = at;
                self.trident_block_effects(lp, key, &mut t, from, at);
                let hit = Hit::Entity { who, at };
                let Some((live, refused)) =
                    self.trident_impact(lp, key, t, (&mut pos, &mut vel), hit, transaction)
                else {
                    return;
                };
                t = live;
                refused
            } else {
                false
            };
            if refused_entity {
                // No damage, sound or deflection: it flies on from the contact.
            } else if let Some((who, _)) = hit_entity {
                // `Breeze.deflection`: turns a trident back without dealing damage.
                let breeze = match who {
                    Who::Mob(mob) => Self::live_key(lp, mob)
                        .filter(|k| {
                            mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, *k)
                                .is_some_and(|r| {
                                    r.synced.alive() && r.mob.species() == Species::Breeze
                                })
                        })
                        .and_then(|k| lp.common.lv.store.base(k))
                        .map(|b| (b.id.get(), b.position())),
                    Who::Player => None,
                };
                if let Some((breeze_id, breeze_at)) = breeze {
                    if t.deflected_by != Some(breeze_id) {
                        self.server_play_sound(
                            "minecraft:entity.breeze.deflect",
                            [breeze_at.x, breeze_at.y, breeze_at.z],
                            1.0,
                            1.0,
                        );
                        let jitter = trident_random(lp, key).next_float();
                        let (velocity, yaw) = breeze_deflect(vel, t.yaw, jitter);
                        vel = velocity;
                        t.yaw = yaw;
                        // ProjectileDeflection.REVERSE turns the old yaw by the same angle.
                        t.previous_yaw += 170.0 + jitter * 20.0;
                        t.deflected_by = Some(breeze_id);
                    }
                } else {
                    if let Who::Mob(mob) = who {
                        self.redirect_projectile(lp, mob, owner_who, t.owner_uuid(), t.guest, None);
                    }
                    let victim = self.entity_kind_for_who(lp, who);
                    // The thrower's entity id, resolved while a guest victim acts too.
                    let attacker_id = match owner_who {
                        Some(Who::Mob(oid)) => Some(oid),
                        Some(Who::Player) => Some(
                            self.player_entity_id_by_connection(lp, t.guest)
                                .map_or(0, |id| id as u32),
                        ),
                        None => None,
                    };
                    let victim_id = match who {
                        Who::Mob(mob) => mob,
                        Who::Player => self.own_entity_id(lp) as u32,
                    };
                    let causing = attacker_id.map_or(0, |id| id as i32);
                    let mut hurt_mob = None;
                    let mut hurt_player = false;
                    let mut hurt_stand = None;
                    let mut dodged = false;
                    let aim = self.attacker_aim(lp, owner_who);
                    let mut attack =
                        attacker_id.map_or_else(Default::default, |a| self.attack_of(lp, a as i32));
                    attack.projectile = Some(id as i32);
                    attack.projectile_kind = sunrise_sim::health::DirectEntity::Arrow;
                    attack.projectile_type = Some("minecraft:trident");
                    attack.enchantment_direct = Some(sunrise_sim::health::EnchantmentActor {
                        id: id as i32,
                        kind: "minecraft:trident".into(),
                        motion: None,
                    });
                    self.set_projectile_weapon(&mut attack, Some(&t.stack));
                    // ThrownTrident.getDamage: `EnchantmentHelper.modifyDamage` on 8 (Impaling hits the aquatic tag).
                    let mut ctx = attack.enchantment_context(
                        attack.player_source("minecraft:trident", causing),
                        victim.as_deref().unwrap_or(""),
                    );
                    ctx.this = victim.as_deref();
                    let damage =
                        self.evaluate_weapon_damage(lp, &t.stack, Some(victim_id), ctx, 8.0);
                    t.dealt_damage = true;
                    let trident_source = DamageKind::Named(
                        sunrise_sim::mobs::NamedDamage::registered(
                            &self.common.health_resources.damage,
                            "minecraft:trident",
                        )
                        .expect("registered vanilla trident damage"),
                    );
                    match who {
                        Who::Player => {
                            let from_pos = [t.previous.x, t.previous.y, t.previous.z];
                            hurt_player = self.with_attack(lp, attack.clone(), |g, lp| {
                                g.mob_hits_player(lp, damage, from_pos, "minecraft:trident")
                            });
                        }
                        Who::Mob(mob) if self.is_special_target(lp, mob) => {
                            let guest = t.guest;
                            let direct = super::dragon::DirectHit::trident(
                                id,
                                pos,
                                (mob >= SPECIAL
                                    && !mod_api::__private::mods().is_empty()
                                    && mod_api::__private::enabled_listened(
                                        mod_api::HookId::LivingDeath,
                                    ))
                                .then_some(&attack),
                            );
                            let hurt =
                                |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
                                    game.hit_special_full(
                                        lp,
                                        mob,
                                        damage,
                                        owner_who,
                                        guest,
                                        trident_source,
                                        Some("minecraft:trident"),
                                        Some(direct),
                                    );
                                };
                            if self.common.is_crystal_id(&lp.common, mob) {
                                // EndCrystal.hurtServer explodes before ThrownTrident.onHitEntity deflects; the owner stays in the level walk.
                                let rotation = (t.yaw, t.pitch);
                                lp.common.lv.bodies.tridents.insert(key, t);
                                self.sync_trident_pose(lp, key, (pos, vel), rotation);
                                hurt(self, lp);
                                let live = lp.common.lv.bodies.tridents.remove(key).filter(|_| {
                                    lp.common
                                        .lv
                                        .store
                                        .base(key)
                                        .is_some_and(|base| !base.is_removed())
                                        && !self.removal_pending(lp, &target)
                                });
                                let Some(live) = live else {
                                    return;
                                };
                                t = live;
                                (pos, vel) = stored_pose(lp, key).unwrap_or((pos, vel));
                            } else {
                                hurt(self, lp);
                            }
                        }
                        Who::Mob(mob) => {
                            let mob_key = Self::live_key(lp, mob)
                                .filter(|k| lp.common.lv.bodies.mobs.contains(*k));
                            let mob_base =
                                mob_key.and_then(|k| lp.common.lv.store.base(k)).copied();
                            let mob_synced =
                                mob_key.and_then(|k| lend_mob_synced(&lp.common.lv.store, k));
                            if let (Some(mob_key), Some(mut base), Some(mut synced)) =
                                (mob_key, mob_base, mob_synced)
                            {
                                let plan = self
                                    .prepare_knockback_credit(lp, mob as i32, owner_who, &attack);
                                // The hit's causing entity, lent to its listeners beside the victim.
                                let causing = self.causer_id(lp, owner_who);
                                let decision = crate::game::entity_server::causer_decision!(lp;
                                    self, causing
                                );
                                let hit_dim = lp.common.lv.dim();
                                let mut credit =
                                    plan.lend(mob_key, &mut lp.common.lv.bodies.living);
                                let from_pos = Some([pos.x, pos.y, pos.z]);
                                crate::game::entity_server::victim_and_causer!(lp;
                                    self, mob_key, causing, decision => victim, lend
                                );
                                let hurt = victim.damage_projectile(
                                    &mut base,
                                    &mut synced,
                                    crate::game::entity_server::damage_level_at!(hit_dim; lp;
                                        self,
                                        &attack,
                                        &mut credit,
                                        lend
                                    ),
                                    damage,
                                    Damage {
                                        kind: trident_source,
                                        attacker: owner_who,
                                        from: from_pos,
                                        direct: Some("minecraft:trident"),
                                        // A burning trident primes a sulfur cube in its hurt (`SulfurCube.hurtServer`, #6475).
                                        direct_on_fire: t.fire_ticks > 0,
                                        attacker_species: None,
                                    },
                                    aim,
                                    [vel.x, vel.z],
                                );
                                self.settle_mob_row(lp, mob_key, Some(&base), Some(&synced));
                                if let Some((mob_key, hurt)) =
                                    self.complete_mob_hurt(lp, mob_key, hurt)
                                {
                                    self.finish_mob_damage_at(lp, mob_key);
                                    if hurt {
                                        hurt_mob = Some((mob, mob_key));
                                    } else if Self::live_key(lp, mob) == Some(mob_key)
                                        && lp
                                            .common
                                            .lv
                                            .bodies
                                            .mobs
                                            .get(mob_key)
                                            .is_some_and(|m| m.species() == Species::Enderman)
                                    {
                                        // Enderman.projectileReceivesSideEffectsOnHit(wasHurt) == wasHurt.
                                        dodged = true;
                                    }
                                }
                                if owner_who.is_some() {
                                    self.thrower_dealt_absorbed(lp, t.guest);
                                }
                                self.settle_mob_hurt(lp, mob);
                                let _ = self.settle_hurt_teleports(lp);
                            } else {
                                if owner_who.is_some() {
                                    self.thrower_dealt_absorbed(lp, t.guest);
                                }
                                if let Some(conn) = self.trident_guest_conn(mob) {
                                    self.trident_hits_guest(lp, &t, conn, damage, attack.clone());
                                } else {
                                    let stand_pos = Self::live_key(lp, mob)
                                        .filter(|k| lp.common.lv.bodies.armor_stands.contains(*k))
                                        .and_then(|k| lp.common.lv.store.base(k))
                                        .map(|b| b.position().components());
                                    let info = sunrise_gameplay_common::game::creatures::projectile_targets::ProjectileHitInfo {
                                        direct_id: id,
                                        owner: owner_who,
                                        guest: t.guest,
                                        damage_type: "minecraft:trident",
                                        amount: damage,
                                        velocity: vel,
                                        position: t.previous,
                                        is_arrow: true,
                                        burning_arrow: false,
                                        ignite_seconds: None,
                                    };
                                    if self.projectile_hurts_non_mob(lp, &info, mob)
                                        == sunrise_gameplay_common::game::creatures::projectile_targets::NonMobHit::Hurt
                                        && let Some(stand_at) = stand_pos
                                    {
                                        hurt_stand = Some((mob, stand_at));
                                    }
                                }
                            }
                        }
                    }
                    // `doPostAttackEffectsWithItemSourceOnBreak`: the victim's equipment, then the trident's own effects.
                    let source = sunrise_sim::health::HurtSource {
                        damage_type: "minecraft:trident",
                        causing,
                        direct: id as i32,
                        direct_type: Some("minecraft:trident"),
                        position: Some([t.previous.x, t.previous.y, t.previous.z]),
                    };
                    let hurt_living = hurt_mob
                        .map(|(hit, _)| (hit, victim.clone()))
                        .or_else(|| {
                            hurt_stand
                                .map(|(hit, _)| (hit, Some("minecraft:armor_stand".to_owned())))
                        })
                        .or_else(|| {
                            hurt_player.then(|| {
                                (
                                    self.own_entity_id(lp) as u32,
                                    Some("minecraft:player".to_owned()),
                                )
                            })
                        });
                    if let Some((hit, Some(kind))) = hurt_living {
                        self.post_attack_at(
                            lp,
                            hit,
                            &kind,
                            &attack,
                            source,
                            Some(&t.stack),
                            true,
                            hurt_stand.map(|(_, at)| at),
                        );
                    }
                    if owner_who.is_some()
                        && let Some((hit, hit_key)) = hurt_mob
                        && Self::live_key(lp, hit) == Some(hit_key)
                        && let Some(m) = lp.common.lv.bodies.mobs.get(hit_key)
                        && let Some(base) = lp.common.lv.store.base(hit_key)
                        && let Some(synced) = mob_synced_ref(&lp.common.lv.store, hit_key)
                    {
                        // LivingEntity.hurtServer: PLAYER_HURT_ENTITY.
                        let victim = self.mob_entity(lp, m, base, synced);
                        let direct = sunrise_sim::advancements::EntityView {
                            kind: "minecraft:trident".into(),
                            position: [pos.x, pos.y, pos.z],
                            ..Default::default()
                        };
                        self.thrower_hit(lp, t.guest, &victim, direct, damage);
                    }
                    // ThrownTrident.onHitEntity: REVERSE deflection (RNG draw + yaw) and sound run before PROJECTILE_LAND.
                    if !dodged {
                        let rot = 170.0 + trident_random(lp, key).next_float() * 20.0;
                        t.yaw += rot;
                        vel = Vec3::new(
                            vel.x * (-0.5 * 0.02),
                            vel.y * (-0.5 * 0.2),
                            vel.z * (-0.5 * 0.02),
                        );
                        self.server_play_sound(
                            "minecraft:item.trident.hit",
                            [pos.x, pos.y, pos.z],
                            1.0,
                            1.0,
                        );
                    }
                    self.projectile_landed_event(lp, id, owner_who, [pos.x, pos.y, pos.z]);
                }
            } else {
                // Move to contact and apply block effects before ProjectileImpactEvent or onHitBlock.
                let contact = clip.map_or(from.add_vector(flight), |(at, _, _)| at);
                pos = contact;
                self.trident_block_effects(lp, key, &mut t, from, contact);
                // Only onHitBlock backs away from the clipped point.
                let refused_block = if let Some((at, block, face)) = clip {
                    let hit = Hit::Block {
                        pos: [block.x, block.y, block.z],
                        face,
                        at,
                    };
                    let Some((live, refused)) =
                        self.trident_impact(lp, key, t, (&mut pos, &mut vel), hit, transaction)
                    else {
                        return;
                    };
                    t = live;
                    refused
                } else {
                    false
                };
                if !refused_block && let Some((at, block, _)) = clip {
                    self.trident_breaks_block(
                        lp,
                        id,
                        &t,
                        flight.length(),
                        [block.x, block.y, block.z],
                    );
                    t.stick_in_block(&mut pos, &mut vel, at, flight);
                    // AbstractArrow.onHitBlock: setCritArrow(false).
                    t.critical = false;
                    let stop = pos;
                    // Projectile.onHit on a block: PROJECTILE_LAND at block center with post-callback state.
                    self.projectile_block_landed_event(
                        lp,
                        id,
                        owner_who,
                        [block.x, block.y, block.z],
                    );
                    t.last_state = Some(lp.common.lv.world.block(block.x, block.y, block.z));
                    let sound = t.hit_ground_sound();
                    self.server_play_sound(&sound, [stop.x, stop.y, stop.z], 1.0, 1.0);
                    let holder = owner_who.and_then(|owner| match owner {
                        Who::Player => self
                            .player_entity_id_by_connection(lp, t.guest)
                            .map(|id| id as u32),
                        Who::Mob(id) => Some(id),
                    });
                    let stack = t.stack.clone();
                    let rotation = (t.yaw, t.pitch);
                    let slots = TridentSlots::of(&t);
                    lp.common.lv.bodies.tridents.insert(key, t);
                    self.sync_trident_slots(lp, key, slots);
                    self.sync_trident_pose(lp, key, (pos, vel), rotation);
                    self.hit_block_enchantment_effects(
                        lp,
                        &stack,
                        holder,
                        id,
                        "minecraft:trident",
                        at,
                        [block.x, block.y, block.z],
                    );
                    let live = lp.common.lv.bodies.tridents.remove(key).filter(|_| {
                        lp.common
                            .lv
                            .store
                            .base(key)
                            .is_some_and(|base| !base.is_removed())
                    });
                    let Some(live) = live else {
                        return;
                    };
                    t = live;
                    (pos, vel) = stored_pose(lp, key).unwrap_or((pos, vel));
                }
            }
            if !t.in_ground {
                t.finish_flight_motion(&mut vel);
            }
        }
        if !t.no_physics {
            let bounds = t.bounds_at(pos);
            self.entity_powder_snow_particles(lp, t.previous, pos, bounds, vel, false);
        }
        // The stuck branch returns before Entity.baseTick; a flight that hit a block, and a noPhysics return, reach it.
        if !stuck_tick {
            t.has_been_shot = true;
            let rain = self.arrow_rain(lp);
            t.was_touching_water = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            }
            .arrow_scene(&rain)
            .in_water(pos);
            // Entity.updateInWaterStateAndDoFluidPushing: resetFallDistance in water.
            if t.was_touching_water {
                t.fall_distance = 0.0;
            }
            if t.fire_ticks > 0 {
                t.fire_ticks -= 1;
            }
        }
        // ThrownTrident.playerTouch: its owner takes a stuck or returning trident, anyone once the owner is not here, never while shaking.
        if (t.in_ground || t.no_physics) && t.shake <= 0 {
            let owner_uuid = t.owner_uuid();
            let near = |c: &&Catcher| {
                c.touches
                    && (owner_who.is_none() || c.uuid == owner_uuid)
                    && (pos.x - c.feet.x).abs() < 1.0
                    && (pos.z - c.feet.z).abs() < 1.0
                    && pos.y > c.feet.y - 1.0
                    && pos.y < c.feet.y + 2.5
            };
            if let Some(by) = catchers.iter().find(near)
                && self.trident_taken(lp, &t, (id, pos), by)
            {
                self.discard_trident(lp, key, id);
                return;
            }
        }
        let rotation = (t.yaw, t.pitch);
        let slots = TridentSlots::of(&t);
        lp.common.lv.bodies.tridents.insert(key, t);
        self.sync_trident_slots(lp, key, slots);
        self.sync_trident_pose(lp, key, (pos, vel), rotation);
    }
    /// Apply the environment before impact callbacks can change the world.
    pub(in crate::game::server_side) fn trident_block_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        t: &mut ThrownTrident,
        from: Vec3,
        to: Vec3,
    ) {
        let extinguished = {
            let rain = self.arrow_rain(lp);
            // Block-contact hooks are already delivered by the game's inside pass.
            let (ticks, extinguished) = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            }
            .arrow_scene(&rain)
            .apply_block_effects(from, to, t.fire_ticks, |_, _, _| {});
            t.fire_ticks = ticks;
            extinguished
        };
        if extinguished {
            let random = trident_random(lp, key);
            let pitch = 1.6 + (random.next_float() - random.next_float()) * 0.4;
            self.server_play_sound(
                "minecraft:entity.generic.extinguish_fire",
                [to.x, to.y, to.z],
                0.7,
                pitch,
            );
        }
    }
    /// `ThrownTrident.tryPickup` of trident `id` at `at`; false when the item could not be given.
    pub(in crate::game::server_side) fn trident_taken(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: &ThrownTrident,
        (id, at): (u32, Vec3),
        by: &Catcher,
    ) -> bool {
        let owner_uuid = t.owner_uuid();
        let creative_pickup = t.pickup == Pickup::CreativeOnly && by.creative;
        let returning_to_owner = t.no_physics && owner_uuid.is_some() && owner_uuid == by.uuid;
        if !creative_pickup {
            if t.pickup != Pickup::Allowed && !returning_to_owner {
                return false;
            }
            let rest = match by.guest {
                None => self.add_stack_to_inventory(lp, t.stack.clone()),
                Some(conn) => {
                    let rest = self.as_player(lp, conn, |g, lp| {
                        g.add_stack_to_inventory(lp, t.stack.clone())
                    });
                    let Some(rest) = rest else {
                        return false;
                    };
                    rest
                }
            };
            if let Some(rest) = rest {
                self.spawn_item(lp, rest, [by.feet.x, by.feet.y, by.feet.z], [0.0; 3], 0);
            }
        }
        // Player.take, for a creative thrower's trident too: the clients near
        // play the pickup sound and fly the trident to its collector.
        if by.guest.is_some()
            && let Some(host) = self.server.lan.as_ref()
        {
            let at = [at.x, at.y, at.z];
            let records = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            host.hub
                .take_item(lp.lv.hub_level(), id as i32, by.id, 1, at, &records);
        }
        if by.guest.is_none() {
            let pitch = ((lp.common.lv.world.random.get_mut().next_float()
                - lp.common.lv.world.random.get_mut().next_float())
                * 0.7
                + 1.0)
                * 2.0;
            self.server_play_sound(
                "minecraft:entity.item.pickup",
                [by.feet.x, by.feet.y, by.feet.z],
                0.2,
                pitch,
            );
        }
        true
    }

    /// Breaks a chorus flower, decorated pot or speleothem struck by a thrown trident (`hit_speed` > 0.6 for speleothems, naming no breaker).
    pub fn trident_breaks_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        shot: u32,
        t: &ThrownTrident,
        hit_speed: f64,
        pos: [i32; 3],
    ) {
        use sunrise_command::args::GameMode;
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::PROJECTILES_CAN_BREAK_BLOCKS)
        {
            return;
        }
        let shooter_may_break = if t.guest.is_some() {
            lp.common.pl.mode != GameMode::Adventure
        } else {
            let at = crate::game::server_side::ServerAtRef { g: self, lp: &*lp };
            !t.owner_ref.is_some_and(|owner| {
                sunrise_sim::entities::arrows::OwnerLookup::non_player_entity(
                    &at,
                    sunrise_sim::lan::playerdata::uuid_ints(owner.uuid()),
                )
            })
        };
        if !shooter_may_break {
            return;
        }
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let entity = match &*self.common.res.facts().get(state).name {
            "minecraft:chorus_flower" => Some(shot),
            "minecraft:pointed_dripstone" | "minecraft:sulfur_spike" if hit_speed > 0.6 => None,
            "minecraft:decorated_pot" => {
                let registry = &self.common.pack.assets.registry;
                let Some(mut pot) = registry.state(state).cloned() else {
                    return;
                };
                pot.properties.insert("cracked".into(), "true".into());
                let Ok(cracked) = registry.resolve(&pot) else {
                    return;
                };
                self.with_level(lp, |b, level, ticks| {
                    b.set_block(level, ticks, at, cracked, 260)
                });
                Some(shot)
            }
            _ => return,
        };
        let _ = self.destroy_block_by(lp, pos, entity);
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::piston_push::PistonPushGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(critical: bool, no_physics: bool) -> TridentSlots {
        TridentSlots {
            loyalty: 0,
            foil: false,
            critical,
            no_physics,
            in_ground: false,
            no_gravity: false,
            on_ground: false,
            on_fire: false,
            fire_ticks: 0,
            fall_distance: 0.0,
        }
    }

    #[test]
    fn critical_sets_only_the_crit_arrow_flag() {
        assert_eq!(slots(true, false).arrow_flags(0), ARROW_FLAG_CRIT);
        assert_eq!(
            slots(true, true).arrow_flags(0),
            ARROW_FLAG_CRIT | ARROW_FLAG_NO_PHYSICS
        );
    }

    #[test]
    fn cleared_critical_drops_the_crit_flag_and_keeps_others() {
        let flags = ARROW_FLAG_CRIT | ARROW_FLAG_NO_PHYSICS | 4;
        assert_eq!(
            slots(false, true).arrow_flags(flags),
            ARROW_FLAG_NO_PHYSICS | 4
        );
    }
}
