use super::*;
#[cfg(feature = "client")]
use crate::game::client_side::replicas::{
    ClientEffectBodies, ClientEffects, ReplicaReceiveTarget, ReplicaRegistry, run_on_assign,
};
#[cfg(feature = "client")]
use mod_api::__private::entity_types as vt;
#[cfg(feature = "client")]
use sunrise_items::equipment::{BODY, MAINHAND, OFFHAND, SADDLE};
#[cfg(feature = "client")]
use sunrise_sim::mobs::mob_synced_ref;
#[cfg(feature = "client")]
use sunrise_sim::store::{
    classes_generated::{
        ClassId, CreeperC, EntityC, ExperienceOrbC, LivingEntityC, PlayerC, SlotSpec, StriderC,
        kind_spec,
    },
    entity_store::EntityStore,
    key::EntityKey,
    occupant::ClientOccupant,
    synced::receive::{ReceiveCallbacks, ReceiveError, WireSyncedEntry, apply_entity_data},
};

/// The mob body of the replica holding `wire`.
#[cfg(feature = "client")]
fn mob_in<'a>(
    replicas: &ReplicaRegistry,
    lp: &'a crate::game::ClientTurn,
    wire: i32,
) -> Option<&'a Mob> {
    lp.common
        .lv
        .bodies
        .mobs
        .get(replicas.key_by_wire_i32(wire)?)
}

/// The mob body of the replica holding `wire`, for writing.
#[cfg(feature = "client")]
fn mob_in_mut<'a>(
    replicas: &ReplicaRegistry,
    lp: &'a mut crate::game::ClientTurn,
    wire: i32,
) -> Option<&'a mut Mob> {
    lp.common
        .lv
        .bodies
        .mobs
        .get_mut(replicas.key_by_wire_i32(wire)?)
}

/// Records the slot each assigned entry landed in; the effects run once the store borrow is back.
#[cfg(feature = "client")]
#[derive(Default)]
struct AssignedSlots(Vec<Option<&'static SlotSpec>>);

#[cfg(feature = "client")]
impl ReceiveCallbacks<ReplicaReceiveTarget<'_>> for AssignedSlots {
    fn on_assign(&mut self, target: &mut ReplicaReceiveTarget<'_>, index: u8) {
        self.0.push(target.slot(index));
    }

    fn on_batch_end(&mut self, _target: &mut ReplicaReceiveTarget<'_>) {}
}

/// `SynchedEntityData.assignValues` of one wire entry into replica `key`: the slots it landed in, whose effects run next.
#[cfg(feature = "client")]
pub(in crate::game) fn assign_replica_entry(
    store: &mut EntityStore<ClientOccupant>,
    key: EntityKey,
    kind: mod_api::EntityTypeKey,
    (index, serializer, value): &(u8, i32, Value),
) -> std::result::Result<Vec<Option<&'static SlotSpec>>, ReceiveError> {
    let mut assigned = AssignedSlots::default();
    let entry = WireSyncedEntry {
        index: *index,
        serializer: *serializer,
        value: value.clone(),
    };
    let mut target = ReplicaReceiveTarget::new(store, key, kind);
    apply_entity_data(&mut target, [entry], &mut assigned)?;
    Ok(assigned.0)
}

/// The client bodies of `onSyncedDataUpdated` for the entry just assigned to one replica.
#[cfg(feature = "client")]
struct ClientEntityEffects<'g, 'a> {
    game: &'g mut crate::game::ClientGame<'a>,
    lp: &'g mut crate::game::ClientTurn,
    wire: i32,
    key: EntityKey,
    entry: &'g (u8, i32, Value),
    size_before: Option<(mod_api::Pose, [f32; 3])>,
    forwarded: bool,
}

#[cfg(feature = "client")]
macro_rules! forwarded_effects {
    ($($name:ident),* $(,)?) => {
        $(fn $name(&mut self, _at: ClientOccupant) {
            self.forward();
        })*
    };
}

#[cfg(feature = "client")]
impl ClientEntityEffects<'_, '_> {
    fn is_local(&self) -> bool {
        self.game.client.replicas.local().map(|(key, _)| key) == Some(self.key)
    }

    /// `remote_player`, a player the level holds that is not this one, or a mannequin.
    fn is_other_player_or_mannequin(&self) -> bool {
        let mannequin = self
            .game
            .client
            .replica_store
            .view()
            .base(self.key)
            .is_some_and(|base| base.kind == vt::MANNEQUIN);
        mannequin
            || (!self.is_local()
                && self
                    .game
                    .client
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.level_players.contains_key(&self.wire)))
    }

    /// The legacy family handlers read the entry once, at the first effect that needs them or after the last.
    fn forward(&mut self) {
        if std::mem::replace(&mut self.forwarded, true) {
            return;
        }
        let single = std::slice::from_ref(self.entry);
        self.game.remote_mob_data(self.lp, self.wire, single);
        self.game.remote_object_data(self.lp, self.wire, single);
        self.game.remote_projectile_data(self.lp, self.wire, single);
    }

    /// Updates client copy bounds from `onSyncedDataUpdated`: the family bodies take the new value first.
    fn refresh_size(&mut self) {
        self.forward();
        let (index, _, value) = self.entry;
        self.game
            .native_synched_size(self.lp, self.wire as u32, self.size_before, *index, value);
        self.game.refresh_client_replica_bounds(self.lp, self.key);
    }

    fn local_pose_flags(&mut self, flags: i8) {
        // Starling: not a sprint bit from before a sprint command the server has not taken yet
        // (#1286).
        let sprinting = flags & 0x08 != 0;
        let sprint_applies = self.game.client.remote.as_mut().is_none_or(|r| {
            r.starling
                .sprint_echoes
                .applies(sprinting, std::time::Instant::now())
        });
        if let Some(pl) = self.lp.common.pl.player.as_mut() {
            if sprint_applies {
                pl.sprinting = sprinting;
            }
            pl.fall_flying = flags & -128 != 0;
        }
        let on_fire = flags & 0x01 != 0;
        if let Some(r) = self.game.client.remote.as_mut() {
            r.own_invisible = flags & 0x20 != 0;
            let was_on_fire = std::mem::replace(&mut r.own_on_fire, on_fire);
            if was_on_fire
                && !on_fire
                && let Some(pl) = self.lp.common.pl.player.as_mut()
            {
                pl.fire_ticks = pl.fire_ticks.min(0);
            }
        }
    }

    fn set_other_player_to_bed(&mut self, bed: Option<[i32; 3]>) {
        let code = bed.map_or(0, |b| self.game.common.bed_facing(&self.lp.common, b));
        let at = bed.and_then(|head| self.game.sleeping_position(self.lp, head));
        if let Some(m) = mob_in_mut(&self.game.client.replicas, self.lp, self.wire) {
            m.extra.ints[1] = code;
            if bed.is_some()
                && let Some(key) = self.game.client.replicas.key_by_wire_i32(self.wire)
            {
                let old = self.game.client.replicas.old_living(key);
                let yaw = self
                    .game
                    .client
                    .replica_store
                    .view()
                    .base(key)
                    .map(|base| base.yaw)
                    .or(old.map(|old| old.yaw));
                let mut edit = self.game.client.replica_store.edit();
                if let Some(at) = at {
                    edit.set_position(ClientOccupant(key), at);
                }
                if let Some(yaw) = yaw
                    && let Some((mut live, _)) = edit.turn_view(key)
                {
                    live.set_rotation(yaw, 0.0);
                }
                edit.commit();
                if let Some(pose) = self.game.client.replicas.live_pose_mut(key) {
                    if let Some(at) = at {
                        pose.old_pos = at;
                    }
                    pose.old_pitch = 0.0;
                }
            }
        }
    }

    fn set_local_player_to_bed(&mut self, bed: Option<[i32; 3]>) {
        if bed.is_some() && self.lp.common.pl.sleeping.is_none() {
            self.lp.common.pl.sleep_timer = 0;
        }
        self.lp.common.pl.sleeping = bed;
        let Some(head) = bed else {
            return;
        };
        let at = self.game.sleeping_position(self.lp, head);
        if let Some(pl) = self.lp.common.pl.player.as_mut() {
            if let Some(at) = at {
                pl.position = at;
            }
            pl.velocity = Vec3::ZERO;
            pl.pitch = 0.0;
        }
        if let Some(at) = at {
            self.game.common.previous_position = at;
        }
        self.lp.common.pl.pitch = 0.0;
        self.game.snap_player_model_pitch(self.lp);
        self.game.mirror_local_player_pose(self.lp);
    }

    /// Slots no `onSyncedDataUpdated` reads: the legacy mirrors their readers still hold until they read the store.
    fn mirror_entry(&mut self) {
        let (index, _, value) = self.entry;
        let (index, id) = (*index, self.wire);
        if let Some(r) = self.game.client.remote.as_mut() {
            match value {
                Value::Byte(flags) if index == EntityC::DATA_SHARED_FLAGS_ID.index() => {
                    if flags & 0x40 != 0 {
                        r.glowing.insert(id);
                    } else {
                        r.glowing.remove(&id);
                    }
                }
                Value::Bool(silent)
                    if index == EntityC::DATA_SILENT.index() && id == r.entity_id =>
                {
                    r.local_entity_silent = *silent;
                }
                _ => {}
            }
            if let Some(row) = r.general.rows.get_mut(&id) {
                match value {
                    Value::OptText(name) if index == EntityC::DATA_CUSTOM_NAME.index() => {
                        row.custom_name = name.as_ref().map(sunrise_client::entity_nbt::name_text);
                    }
                    Value::Text(name) if index == EntityC::DATA_CUSTOM_NAME.index() => {
                        row.custom_name = Some(sunrise_client::entity_nbt::name_text(name));
                    }
                    Value::Bool(visible) if index == EntityC::DATA_CUSTOM_NAME_VISIBLE.index() => {
                        row.custom_name_visible = *visible;
                    }
                    Value::Bool(no_gravity) if index == EntityC::DATA_NO_GRAVITY.index() => {
                        row.no_gravity = *no_gravity;
                    }
                    _ => {}
                }
            }
        }
        if let Value::Bool(no_gravity) = value
            && index == EntityC::DATA_NO_GRAVITY.index()
            && let Some(item) = self.lp.common.lv.bodies.items.get_mut(self.key)
        {
            item.no_gravity = *no_gravity;
        }
        if let Some(orb) = self.lp.common.lv.bodies.orbs.get_mut(self.key) {
            match value {
                Value::Int(air) if index == EntityC::DATA_AIR_SUPPLY_ID.index() => orb.air = *air,
                Value::Bool(no_gravity) if index == EntityC::DATA_NO_GRAVITY.index() => {
                    orb.no_gravity = *no_gravity;
                }
                Value::Int(amount) if index == ExperienceOrbC::DATA_VALUE.index() => {
                    orb.value = *amount;
                }
                _ => {}
            }
        }
        self.mirror_mob_entry(index, value);
        if self.is_local() {
            self.mirror_local_entry(index, value);
        }
    }

    fn mirror_mob_entry(&mut self, index: u8, value: &Value) {
        let Some(m) = mob_in_mut(&self.game.client.replicas, self.lp, self.wire) else {
            return;
        };
        let species = m.species();
        match value {
            Value::Int(dir)
                if species == sunrise_sim::mobs::Species::Creeper
                    && index == CreeperC::DATA_SWELL_DIR.index() =>
            {
                m.extra.counter = *dir;
            }
            Value::Bool(powered)
                if species == sunrise_sim::mobs::Species::Creeper
                    && index == CreeperC::DATA_IS_POWERED.index() =>
            {
                m.extra.charged = *powered;
            }
            Value::Bool(ignited)
                if species == sunrise_sim::mobs::Species::Creeper
                    && index == CreeperC::DATA_IS_IGNITED.index() =>
            {
                m.extra.flag = *ignited;
            }
            Value::Bool(cold)
                if species == sunrise_sim::mobs::Species::Strider
                    && index == StriderC::DATA_SUFFOCATING.index() =>
            {
                m.extra.flag = *cold;
            }
            _ => {}
        }
    }

    fn mirror_local_entry(&mut self, index: u8, value: &Value) {
        match value {
            Value::Int(score) if index == PlayerC::DATA_SCORE_ID.index() => {
                self.lp.common.pl.player_score = *score;
            }
            Value::Int(air) if index == EntityC::DATA_AIR_SUPPLY_ID.index() => {
                if let Some(pl) = self.lp.common.pl.player.as_mut() {
                    pl.air = *air;
                }
            }
            Value::Int(ticks) if index == EntityC::DATA_TICKS_FROZEN.index() => {
                if let Some(pl) = self.lp.common.pl.player.as_mut() {
                    pl.ticks_frozen = *ticks;
                }
            }
            Value::Int(count) if index == LivingEntityC::DATA_ARROW_COUNT_ID.index() => {
                if let Some(r) = self.game.client.remote.as_mut() {
                    r.own_arrows = *count;
                }
            }
            Value::Int(count) if index == LivingEntityC::DATA_STINGER_COUNT_ID.index() => {
                if let Some(r) = self.game.client.remote.as_mut() {
                    r.own_stingers = *count;
                }
            }
            Value::Id(v)
                if index == PlayerC::DATA_SHOULDER_PARROT_LEFT.index()
                    || index == PlayerC::DATA_SHOULDER_PARROT_RIGHT.index() =>
            {
                if let Some(r) = self.game.client.remote.as_mut() {
                    let right = index == PlayerC::DATA_SHOULDER_PARROT_RIGHT.index();
                    // fallback: Parrot.Variant.BY_ID clamps an out-of-range id (ByIdMap.OutOfBoundsStrategy.CLAMP)
                    r.own_shoulders[usize::from(right)] = (*v > 0).then(|| (*v - 1).clamp(0, 4));
                }
            }
            Value::Float(amount) if index == PlayerC::DATA_PLAYER_ABSORPTION_ID.index() => {
                if let Some(pl) = self.lp.common.pl.player.as_mut() {
                    pl.internal_set_absorption(*amount);
                }
            }
            _ => {}
        }
    }
}

#[cfg(feature = "client")]
impl ClientEffectBodies<ClientOccupant> for ClientEntityEffects<'_, '_> {
    fn refresh_dimensions(&mut self, _at: ClientOccupant) {
        self.refresh_size();
    }

    fn sniffer_sync_state_and_dimensions(&mut self, _at: ClientOccupant) {
        self.refresh_size();
    }

    fn armor_stand_sync_client_flags(&mut self, _at: ClientOccupant) {
        self.refresh_size();
    }

    fn phantom_update_size_info(&mut self, _at: ClientOccupant) {
        self.refresh_size();
    }

    fn cube_mob_sync_size(&mut self, _at: ClientOccupant) {
        self.refresh_size();
    }

    fn living_set_pos_to_bed(&mut self, _at: ClientOccupant) {
        if let Value::OptPos(bed) = self.entry.2 {
            if self.is_local() {
                self.set_local_player_to_bed(bed);
            } else if self.is_other_player_or_mannequin() {
                self.set_other_player_to_bed(bed);
            }
        }
        self.forward();
    }

    fn living_sync_use_item(&mut self, _at: ClientOccupant) {
        self.forward();
    }

    fn local_player_sync_use_item(&mut self, _at: ClientOccupant) {
        let Value::Byte(flags) = self.entry.2 else {
            return;
        };
        let selected = self.lp.common.pl.selected;
        let using = self.lp.common.pl.using;
        let (game, lp) = (&mut *self.game, &mut *self.lp);
        lp.common.pl.using = synced_local_use(using, flags, selected, |slot| {
            game.common.stack_in(&lp.common, slot).is_some()
        });
        if using.is_none()
            && let Some((slot, _)) = lp.common.pl.using
            && let Some(stack) = game.common.stack_in(&lp.common, slot).cloned()
        {
            lp.common.pl.use_duration = game.use_duration(lp, &stack);
            lp.common.pl.use_start =
                sunrise_gameplay_common::game::item_use_common::UseStart::of(stack);
            game.side_reset_client_item_use(lp);
        }
    }

    fn local_player_elytra_sound(&mut self, _at: ClientOccupant) {
        if let Value::Byte(flags) = self.entry.2 {
            self.local_pose_flags(flags);
        }
    }

    fn display_latch_start_tick(&mut self, _at: ClientOccupant) {
        self.game
            .client
            .replicas
            .ensure_presentation_mut(self.key)
            .latches
            .update_start_tick = true;
    }

    fn display_latch_interpolation_duration(&mut self, _at: ClientOccupant) {
        self.game
            .client
            .replicas
            .ensure_presentation_mut(self.key)
            .latches
            .update_interpolation_duration = true;
    }

    fn display_latch_render_state(&mut self, _at: ClientOccupant) {
        self.game
            .client
            .replicas
            .ensure_presentation_mut(self.key)
            .latches
            .update_render_state = true;
    }

    fn ender_dragon_sync_phase(&mut self, _at: ClientOccupant) {
        self.game.remote_dragon_sync_phase(self.lp, self.key);
    }

    fn enderman_play_stare_sound(&mut self, _at: ClientOccupant) {
        self.forward();
        let store = &self.game.client.replica_store;
        let at = match (
            self.lp.common.lv.bodies.mobs.get_mut(self.key),
            store.base(self.key).copied(),
            mob_synced_ref(store, self.key),
        ) {
            (Some(m), Some(base), Some(synced)) => {
                crate::game::client_side::remote_mob_data::stare_on_creepy(m, &base, synced)
            }
            _ => None,
        };
        if let Some(at) = at {
            let sound = "minecraft:entity.enderman.stare";
            self.game
                .play_audio_unshared(self.lp, sound, Some(at), 2.5, 1.0);
        }
    }

    fn display_update_culling(&mut self, _at: ClientOccupant) {
        self.forward();
        self.game.refresh_client_replica_bounds(self.lp, self.key);
    }

    fn hanging_set_direction(&mut self, _at: ClientOccupant) {
        self.forward();
        self.game.refresh_client_replica_bounds(self.lp, self.key);
    }

    fn hanging_recalculate_bounding_box(&mut self, _at: ClientOccupant) {
        self.forward();
        self.game.refresh_client_replica_bounds(self.lp, self.key);
    }

    fn shulker_rebuild_bounding_box(&mut self, _at: ClientOccupant) {
        self.forward();
        self.game.refresh_client_replica_bounds(self.lp, self.key);
    }

    forwarded_effects!(
        mannequin_update_skin,
        display_set_pos_rot_interp_length,
        armadillo_reset_state_ticks,
        camel_sync_dash_cooldown,
        nautilus_sync_dash_cooldown,
        frog_pose_animations,
        steering_on_synced,
        item_frame_on_item_changed,
        guardian_reset_attack_target,
        breeze_pose_animations,
        sulfur_cube_sync_fuse,
        warden_pose_animations,
        fishing_hook_sync_hooked_entity,
        fishing_hook_sync_biting,
        arrow_sync_in_ground_shake,
        command_cart_sync_last_output,
        command_cart_sync_command,
    );
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `C::DamageEvent`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game) fn apply_damage_event_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::DamageEvent,
    ) {
        // ClientPacketListener.handleDamageEvent: the walk jolt and the hurt flash; the hurt player hears its own sound at 1.0 (#4149).
        let me = self.client.remote.as_ref().map(|r| r.entity_id);
        let own = me == Some(p.id);
        if own {
            let cause = self.client.remote.as_ref().and_then(|r| {
                r.registries
                    .name("minecraft:damage_type", p.source_type)
                    .map(str::to_owned)
            });
            let by = p
                .cause
                .and_then(|id| mob_in(&self.client.replicas, lp, id))
                .map(|m| m.kind.id.to_string());
            self.common
                .events
                .note_hit(cause.unwrap_or_else(|| "unknown".into()), by);
            if let Some(pl) = lp.common.pl.player.as_mut() {
                pl.health.animate_hurt();
                let sound = self.remote_hurt_sound(p.source_type);
                let pitch = player_voice_pitch();
                self.play_client_player_sound(lp, sound, 1.0, pitch);
            }
        } else if let Some(m) = mob_in_mut(&self.client.replicas, lp, p.id) {
            m.limb_speed = 1.5;
            m.hurt_time = 10;
            m.invulnerable = 20;
        } else {
            self.remote_dragon_hurt(lp, p.id);
        }
    }
    /// `C::EntityEvent`: walk the target kind's `ClassTraits.event_chain`, subclass to superclass.
    pub(in crate::game::client_side) fn apply_entity_event_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::EntityEvent,
    ) -> Result<()> {
        let is_local = self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == p.id);
        let (key, kind) = if is_local {
            (None, vt::PLAYER)
        } else {
            let Some(key) = self.client.replicas.key_by_wire_i32(p.id) else {
                return Ok(());
            };
            let Some(base) = self.client.replica_store.view().base(key) else {
                return Ok(());
            };
            (Some(key), base.kind)
        };
        let thrown = key.filter(|&k| {
            lp.common.lv.bodies.projectiles.get(k).is_some_and(|pr| {
                matches!(pr.kind, sunrise_sim::projectiles::ProjectileKind::Thrown(_))
            })
        });
        // A mod thrown type's part overrides `handleEntityEvent`, as its Java class would.
        if let Some(key) = thrown
            && self.ask_handle_entity_event(lp, key, p.event as u8)
        {
            return Ok(());
        }
        let event_chain: &'static [ClassId] = if let Some(spec) = kind_spec(kind) {
            spec.traits.event_chain
        } else if key.is_some_and(|k| lp.common.lv.bodies.mobs.contains(k)) {
            &[ClassId::Entity, ClassId::LivingEntity, ClassId::Mob]
        } else if thrown.is_some() {
            &[ClassId::Entity, ClassId::Snowball]
        } else {
            &[ClassId::Entity]
        };
        for &class in event_chain.iter().rev() {
            if self.dispatch_class_entity_event(lp, &p, kind, is_local, class) {
                break;
            }
        }
        Ok(())
    }

    fn dispatch_class_entity_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: &play::EntityEvent,
        kind: mod_api::EntityTypeKey,
        is_local: bool,
        class: ClassId,
    ) -> bool {
        match class {
            ClassId::FireworkRocketEntity => match p.event {
                super::super::fireworks::FIREWORK_EXPLODE_EVENT => {
                    self.remote_firework_explosion(lp, p.id);
                    true
                }
                _ => false,
            },
            ClassId::EvokerFangs => match p.event {
                4 => {
                    self.remote_fangs_event(lp, p.id as u32, p.event);
                    true
                }
                _ => false,
            },
            ClassId::AbstractBoat => match p.event {
                sunrise_gameplay_common::game::boats_common::BUBBLE_DOWN_EVENT
                | sunrise_gameplay_common::game::boats_common::BUBBLE_UP_EVENT => {
                    self.remote_boat_event(lp, p.id, p.event);
                    true
                }
                _ => false,
            },
            ClassId::MinecartTNT => match p.event {
                sunrise_gameplay_common::game::minecarts::TNT_PRIME_EVENT => {
                    self.remote_tnt_cart_event(lp, p.id, p.event);
                    self.remote_cart_primed(lp, p.id as u32);
                    true
                }
                _ => false,
            },
            ClassId::ArmorStand => match p.event {
                32 => {
                    self.remote_armor_stand_event(lp, p.id, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Armadillo => match p.event {
                64 => {
                    self.remote_armadillo_peek(lp, p.id);
                    self.mob_sync_event(lp, p.id, p.event);
                    true
                }
                _ => false,
            },
            ClassId::FishingHook => match p.event {
                31 => {
                    self.remote_hook_pull(lp, p.id as u32);
                    true
                }
                _ => false,
            },
            ClassId::Arrow => match p.event {
                0 => {
                    self.remote_arrow_puff(lp, p.id as u32);
                    true
                }
                _ => false,
            },
            ClassId::Snowball | ClassId::ThrownEgg => match p.event {
                3 => {
                    self.remote_projectile_crumbs(lp, p.id);
                    true
                }
                _ => false,
            },
            ClassId::Player => match p.event {
                sunrise_gameplay_common::game::item_use_common::USE_ITEM_COMPLETE_EVENT => {
                    if is_local {
                        self.remote_complete_using(lp);
                    }
                    true
                }
                22..=23 => {
                    if is_local && let Some(r) = self.client.remote.as_mut() {
                        r.reduced_debug_info = p.event == 22;
                        self.client.debug_entries.0.invalidate();
                    }
                    true
                }
                24..=28 => {
                    if is_local {
                        self.common.ui.registries.permission = (p.event - 24) as u8;
                        self.remote_world_options_permission(lp, p.event >= 26);
                    }
                    true
                }
                _ => false,
            },
            ClassId::Ravager => match p.event {
                4 | 39 => {
                    self.mob_sync_event(lp, p.id, p.event);
                    true
                }
                69 => {
                    self.remote_ravager_roar(lp, p.id);
                    true
                }
                _ => false,
            },
            ClassId::Warden => match p.event {
                4 | 61 | 62 => {
                    self.mob_sync_event(lp, p.id, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Hoglin | ClassId::Zoglin => match p.event {
                4 => {
                    self.mob_sync_event(lp, p.id, p.event);
                    true
                }
                _ => false,
            },
            ClassId::IronGolem => match p.event {
                4 | 11 | 34 => {
                    self.mob_sync_event(lp, p.id, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Creaking => match p.event {
                4 | 66 => {
                    self.mob_sync_event(lp, p.id, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Goat => match p.event {
                58 | 59 => {
                    self.mob_sync_event(lp, p.id, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Wolf => match p.event {
                8 | 56 => {
                    self.mob_sync_event(lp, p.id, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Sheep => match p.event {
                10 => {
                    self.mob_sync_event(lp, p.id, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Rabbit => match p.event {
                1 => {
                    self.remote_rabbit_hop(lp, p.id);
                    true
                }
                _ => false,
            },
            ClassId::Squid => match p.event {
                19 => {
                    if let Some(m) = mob_in_mut(&self.client.replicas, lp, p.id) {
                        sunrise_sim::mobs::aquatic::squid_cycle_event(m);
                    }
                    true
                }
                _ => false,
            },
            ClassId::Fox => match p.event {
                45 => {
                    self.fox_eat_particles(lp, p.id as u32);
                    true
                }
                _ => false,
            },
            ClassId::Witch => match p.event {
                15 => {
                    self.witch_magic_particles(lp, p.id as u32);
                    true
                }
                _ => false,
            },
            ClassId::ZombieVillager => match p.event {
                16 => {
                    self.zombie_villager_cure_sound(lp, p.id as u32);
                    true
                }
                _ => false,
            },
            ClassId::Villager => match p.event {
                12 | 13 | 14 | 42 => {
                    self.entity_event_particles(lp, p.id as u32, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Allay => match p.event {
                18 => {
                    self.entity_event_particles(lp, p.id as u32, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Dolphin => match p.event {
                38 => {
                    self.entity_event_particles(lp, p.id as u32, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Ocelot => match p.event {
                40 | 41 => {
                    self.entity_event_particles(lp, p.id as u32, p.event);
                    true
                }
                _ => false,
            },
            ClassId::TamableAnimal | ClassId::AbstractHorse => match p.event {
                6 | 7 => {
                    self.entity_event_particles(lp, p.id as u32, p.event);
                    true
                }
                _ => false,
            },
            ClassId::Animal => match p.event {
                18 => {
                    self.entity_event_particles(lp, p.id as u32, p.event);
                    true
                }
                63 if kind == vt::SNIFFER => {
                    self.start_sniffer_digging_sound(lp, p.id as u32);
                    true
                }
                _ => false,
            },
            ClassId::Mob => match p.event {
                20 => {
                    self.poof_particles(lp, p.id as u32);
                    true
                }
                21 if matches!(kind, vt::GUARDIAN | vt::ELDER_GUARDIAN) => {
                    self.start_guardian_sound(lp, p.id as u32);
                    true
                }
                _ => false,
            },
            ClassId::LivingEntity => match p.event {
                2 => {
                    self.remote_kinetic_hit(lp, p.id);
                    true
                }
                3 => {
                    if let Some(key) = self.client.replicas.key_by_wire_i32(p.id)
                        && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
                    {
                        // LivingEntity.handleEntityEvent(3): setHealth(0) on the client's own data.
                        let mut edit = self.client.replica_store.edit();
                        if let Some(mut synced) = edit.synced(ClientOccupant(key))
                            && let Some(mut living) = synced.view::<LivingEntityC>()
                        {
                            let _ = living.set(LivingEntityC::DATA_HEALTH_ID, 0.0);
                        }
                        edit.commit();
                        if m.species() == sunrise_sim::mobs::Species::Wolf {
                            sunrise_sim::mobs::tame::die(m);
                        }
                    }
                    if is_local && lp.common.pl.player.is_some() {
                        let sound = "minecraft:entity.player.death";
                        let pitch = player_voice_pitch();
                        self.play_client_player_sound(lp, sound, 1.0, pitch);
                    }
                    true
                }
                46 => {
                    self.entity_teleport_particles(lp, p.id);
                    true
                }
                47..=52 | 65 | 68 => {
                    if let Some(slot) = sunrise_sim::mobs::item_break::equipment_break_slot(p.event)
                    {
                        self.remote_equipment_break(lp, p.id, slot);
                    }
                    true
                }
                54 => {
                    self.remote_honey_particles(lp, p.id, is_local, p.event);
                    true
                }
                55 => {
                    if let Some(m) = mob_in_mut(&self.client.replicas, lp, p.id) {
                        m.extra.swap_hands();
                    }
                    true
                }
                60 => {
                    if let Some(m) = mob_in(&self.client.replicas, lp, p.id)
                        && let Some(base) = self
                            .client
                            .replicas
                            .key_by_wire_i32(p.id)
                            .and_then(|key| self.client.replica_store.view().base(key).copied())
                    {
                        let (at, w, h) =
                            (base.position(), f64::from(m.width()), f64::from(m.height()));
                        self.death_poof([at.x, at.y, at.z], w, h);
                    }
                    true
                }
                sunrise_gameplay_common::game::combat_common::DROWN_EVENT => {
                    self.remote_drown(lp, p.id);
                    true
                }
                _ => false,
            },
            ClassId::Entity => match p.event {
                sunrise_gameplay_common::game::totem_common::TOTEM_EVENT => {
                    self.remote_totem(lp, p.id);
                    true
                }
                53 => {
                    self.remote_honey_particles(lp, p.id, is_local, p.event);
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn mob_sync_event(&mut self, lp: &mut crate::game::ClientTurn, id: i32, event: i8) {
        let base = self
            .client
            .replicas
            .key_by_wire_i32(id)
            .and_then(|key| self.client.replica_store.view().base(key).copied());
        if let (Some(base), Some(m)) = (base, mob_in_mut(&self.client.replicas, lp, id)) {
            sunrise_sim::mobs::sync::entity_event(m, &base, event as u8);
        }
    }

    fn remote_rabbit_hop(&mut self, lp: &mut crate::game::ClientTurn, id: i32) {
        let key = self.client.replicas.key_by_wire_i32(id);
        let hop = mob_in_mut(&self.client.replicas, lp, id).and_then(|m| {
            let sample = key
                .and_then(|key| self.client.replica_store.view().base(key).copied())
                .map(|base| {
                    (
                        base.position(),
                        base.velocity,
                        f64::from(m.width()),
                        m.ground.supporting_block.map(|p| [p.x, p.y, p.z]),
                    )
                });
            sunrise_sim::mobs::rabbit::hop_event(m);
            sample
        });
        if let Some((position, movement, width, support)) = hop {
            self.sprint_particle(lp, position, movement, support, width, |game, lp| {
                mob_in_mut(&game.client.replicas, lp, id)
                    .map(|m| (m.random.next_double(), m.random.next_double()))
            });
        }
    }

    fn remote_projectile_crumbs(&mut self, lp: &mut crate::game::ClientTurn, id: i32) {
        let crumbs = self
            .client
            .replicas
            .key_by_wire_i32(id)
            .and_then(|key| {
                let pr = lp.common.lv.bodies.projectiles.get(key)?;
                let at = self.client.replica_store.view().base(key)?.position();
                Some((pr, at))
            })
            .and_then(|(pr, at)| {
                let item = match pr.kind {
                    sunrise_sim::projectiles::ProjectileKind::Snowball => "minecraft:snowball",
                    sunrise_sim::projectiles::ProjectileKind::Egg => "minecraft:egg",
                    sunrise_sim::projectiles::ProjectileKind::Thrown(t) => t.item,
                    _ => return None,
                };
                Some(([at.x, at.y, at.z], item))
            });
        if let Some((at, item)) = crumbs {
            self.item_burst(lp, at, item);
        }
    }

    fn remote_honey_particles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        is_local: bool,
        event: i8,
    ) {
        let at = if is_local {
            lp.common
                .pl
                .player
                .as_ref()
                .map(|q| [q.position.x, q.position.y, q.position.z])
        } else {
            self.client
                .replicas
                .key_by_wire_i32(id)
                .and_then(|key| self.client.replica_store.view().base(key).copied())
                .map(|base| {
                    let at = base.position();
                    [at.x, at.y, at.z]
                })
        };
        if let Some(at) = at {
            self.honey_entity_particles(lp, at, event);
        }
    }
    /// `C::RemoveMobEffect` (`LivingEntity.removeEffectNoUpdate`): this player or another living entity.
    pub(in crate::game) fn apply_remove_mob_effect_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::RemoveMobEffect,
    ) {
        let Some(id) = self.remote_effect_id(p.effect) else {
            return;
        };
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == p.id)
        {
            lp.common.pl.potion_effects.list.retain(|e| e.id != id);
        } else if let Some(m) = mob_in_mut(&self.client.replicas, lp, p.id) {
            m.extra.client_effects.list.retain(|e| e.id != id);
        } else if let Some(a) = self
            .client
            .replicas
            .key_by_wire_i32(p.id)
            .and_then(|key| lp.common.lv.bodies.armor_stands.get_mut(key))
        {
            a.client_effects.list.retain(|e| e.id != id);
        }
    }
    /// Assigns one wire entry (`SynchedEntityData.assignValues`) then runs its `onSyncedDataUpdated` effects.
    fn assign_entity_data_entry(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        (wire, key, kind): (i32, EntityKey, mod_api::EntityTypeKey),
        entry: &(u8, i32, Value),
    ) -> Result<()> {
        let value = &entry.2;
        let size_before = self.synched_size_key(lp, wire as u32);
        let assigned = assign_replica_entry(&mut self.client.replica_store, key, kind, entry)
            .map_err(|error| {
                raw_ingress::PacketError(match error {
                    ReceiveError::UnknownSlot(_) => "Entity data accessor index out of range.",
                    ReceiveError::SerializerMismatch { .. } | ReceiveError::ValueMismatch(_) => {
                        "Invalid entity data item type for field."
                    }
                })
            })?;
        let mut host = ClientEntityEffects {
            game: self,
            lp,
            wire,
            key,
            entry,
            size_before,
            forwarded: false,
        };
        for slot in assigned.iter().flatten() {
            run_on_assign(&mut ClientEffects(&mut host), ClientOccupant(key), slot);
        }
        host.forward();
        host.mirror_entry();
        if let Some(slot) = assigned.first().copied().flatten()
            && slot.declaring == ClassId::ItemEntity
            && let Value::Item(stack) = value
        {
            self.remote_item_data(lp, wire, stack);
        }
        Ok(())
    }
    /// `ClientPacketListener.handleSetEntityData`: ignore absent entities, assign each entry in wire order.
    pub fn apply_set_entity_data_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::SetEntityData,
    ) -> Result<()> {
        if !self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.logged_in && r.reconfiguring.is_none())
        {
            return Err(raw_ingress::PacketError(
                "Cannot apply entity data without a client level.",
            )
            .into());
        }
        let Some(key) = self.client.replicas.key_by_wire_i32(p.id) else {
            return Ok(());
        };
        let Some(kind) = self
            .client
            .replica_store
            .view()
            .base(key)
            .map(|base| base.kind)
        else {
            return Ok(());
        };
        for entry in &p.values {
            self.assign_entity_data_entry(lp, (p.id, key, kind), entry)?;
        }
        Ok(())
    }
    /// `C::SetEquipment`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game) fn apply_set_equipment_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::SetEquipment,
    ) {
        // ClientPacketListener.handleSetEquipment: what a mob or another player holds and wears.
        self.remote_object_equipment(lp, p.id, &p.slots);
        let items: Vec<(u8, Option<Arc<str>>, Option<ItemStack>)> = p
            .slots
            .iter()
            .map(|(slot, stack)| {
                (
                    *slot,
                    stack.as_ref().map(|s| self.item_name(s.item)),
                    self.to_stack(stack),
                )
            })
            .collect();
        // CrossbowItem.isCharged: the main hand's `charged_projectiles` (AvatarRenderer.getArmPose).
        let charged = p.slots.iter().find(|(slot, _)| *slot == 0).map(|(_, s)| {
            s.as_ref().is_some_and(|s| {
                matches!(
                    s.component(sunrise_protocol::item::component::CHARGED_PROJECTILES),
                    Some(sunrise_protocol::item::Component::Stacks(list))
                        if !list.is_empty()
                )
            })
        });
        let worn = if let Some(m) = mob_in_mut(&self.client.replicas, lp, p.id) {
            if let Some(charged) = charged
                && m.kind.id == "minecraft:player"
            {
                m.extra.charged = charged;
            }
            for (slot, item, stack) in items {
                let stack = stack.or_else(|| item.map(|item| ItemStack::new(&item, 1)));
                m.set_equipment_stack(slot as usize, stack);
            }
            let gear = m.equipment_stacks();
            let holds = |name: &str| {
                [MAINHAND, OFFHAND]
                    .iter()
                    .any(|&slot| gear.get(slot).is_some_and(|stack| &*stack.item == name))
            };
            Some((
                holds("minecraft:carrot_on_a_stick"),
                holds("minecraft:warped_fungus_on_a_stick"),
                gear.get(BODY).is_some(),
                gear.get(SADDLE).is_some(),
            ))
        } else {
            None
        };
        if let Some((carrot, fungus, body_armor, saddled)) = worn
            && let Some(fact) = self
                .client
                .replicas
                .key_by_wire_i32(p.id)
                .and_then(|key| self.client.endpoint_facts.get_mut(key))
        {
            fact.holding_carrot_on_a_stick = carrot;
            fact.holding_warped_fungus_on_a_stick = fungus;
            fact.wearing_body_armor = body_armor;
            fact.saddled = saddled;
        }
    }
    /// `C::UpdateAttributes`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game::client_side) fn apply_update_attributes_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::UpdateAttributes,
    ) -> Result<()> {
        // The player's own instances: maximum health, reach, speed; then the received health again, which the old maximum clamped.
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == p.id)
        {
            let nameplate = self.remote_nameplate_values(&p.values);
            self.apply_own_attributes(lp, p.values);
            if let Some(m) = self.client.player_model.as_mut() {
                if let Some(value) = nameplate.name_tag {
                    m.set_name_tag_distance(value);
                }
                if let Some(value) = nameplate.below_name {
                    m.set_below_name_distance(value);
                }
            }
            self.apply_remote_health(lp);
            return Ok(());
        }
        self.remote_mob_attributes(lp, p.id, &p.values);
        Ok(())
    }
}

use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;

use sunrise_gameplay_common::game::block_props::BlockPropsGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

#[cfg(all(test, feature = "client"))]
mod inherited_data_tests {
    use super::*;
    use crate::game::client_side::{remote_mob_data, remote_objects::apply_stand_data};
    use sunrise_core::nbt::Tag;
    use sunrise_protocol::{entity_data::serializer as s, registry::Builtin};
    use sunrise_sim::{entities::ArmorStand, entity_nbt};

    fn inherited_values(air: i32) -> [(u8, i32, Value); 5] {
        [
            (0, s::BYTE, Value::Byte(0x61)), // On fire, invisible and glowing.
            (1, s::INT, Value::Int(air)),
            (
                2,
                s::OPTIONAL_COMPONENT,
                Value::OptText(Some(Tag::String("Replica".into()))),
            ),
            (3, s::BOOLEAN, Value::Bool(true)),
            (5, s::BOOLEAN, Value::Bool(true)),
        ]
    }

    #[test]
    fn stand_metadata_saves_inherited_values_but_not_render_flags() {
        let mut stand = ArmorStand::new(Vec3::ZERO, 0.0);
        for (index, _, value) in inherited_values(150) {
            apply_stand_data(&mut stand, index, &value);
        }
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(15).unwrap(),
            vt::ARMOR_STAND,
            [0; 4],
            Vec3::ZERO,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        let saved = entity_nbt::armor_stand_to_nbt(&stand, &base, None, &Default::default());
        assert_eq!(saved.get("NoGravity"), Some(&Tag::Byte(1)));
        assert_eq!(saved.get("Air"), Some(&Tag::Short(150)));
        assert_eq!(
            entity_nbt::name_text(saved.get("CustomName").unwrap()).plain(),
            "Replica"
        );
        assert_eq!(saved.get("CustomNameVisible"), Some(&Tag::Byte(1)));
        assert_eq!(saved.get("Invisible"), Some(&Tag::Byte(1)));
        assert_eq!(saved.get("Fire"), Some(&Tag::Short(0)));
        assert!(saved.get("Glowing").is_none());
        assert!(stand.is_on_fire_with_synced(0, true));
        assert!(!stand.is_on_fire_with_synced(0, false));
    }

    #[test]
    fn mob_metadata_saves_inherited_values_but_not_render_flags() {
        let zombie = remote_mob_data::tests::fixture_mob("minecraft:zombie");
        let mut replica = remote_mob_data::tests::Replica::new(zombie);
        let mut values = Vec::from(inherited_values(120));
        values.extend([
            (4, s::BOOLEAN, Value::Bool(true)),
            (7, s::INT, Value::Int(25)),
        ]);
        let _ = replica.receive(&values, &Builtin::default(), 99);
        let (mob, base) = (&replica.mob, replica.base());
        let saved = entity_nbt::mob_to_nbt(
            mob,
            &base,
            replica.synced(),
            None,
            None,
            |_| None,
            &Default::default(),
        );
        assert_eq!(saved.get("Air"), Some(&Tag::Short(120)));
        assert_eq!(
            entity_nbt::name_text(saved.get("CustomName").unwrap()).plain(),
            "Replica"
        );
        assert_eq!(saved.get("CustomNameVisible"), Some(&Tag::Byte(1)));
        assert_eq!(saved.get("Silent"), Some(&Tag::Byte(1)));
        assert_eq!(saved.get("NoGravity"), Some(&Tag::Byte(1)));
        assert_eq!(saved.get("TicksFrozen"), Some(&Tag::Int(25)));
        assert_eq!(saved.get("Fire"), Some(&Tag::Short(0)));
        assert!(saved.get("Glowing").is_none());
        assert!(mob.is_on_fire_with_synced(&base, true));
        assert!(!mob.is_on_fire_with_synced(&base, false));
    }
}

#[cfg(test)]
mod thrown_entity_event_tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use mod_api::{Flow, Hooks};
    use std::sync::{Arc, Mutex};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;
    use sunrise_protocol::packets::play::{self, Clientbound as C};

    type Heard = Arc<Mutex<Vec<(u8, [f64; 3], bool)>>>;
    type Crumbs = Arc<Mutex<Vec<[f64; 3]>>>;

    /// A `handleEntityEvent` override scattering twelve crumbs on 3; `takes` false only listens.
    struct Splatter {
        heard: Heard,
        takes: bool,
    }
    #[mod_api::sunrise_part]
    impl mod_api::EntityPart for Splatter {
        fn handle_entity_event(&self, event: &mut mod_api::HandleEntityEventEvent<'_>) -> Flow {
            let at = event.subject.with_view(|view| view.position()).unwrap();
            let snowball = event.stack.is_some();
            self.heard.lock().unwrap().push((event.id, at, snowball));
            if !self.takes || event.id != 3 {
                return Flow::Continue;
            }
            let stack = event.stack.unwrap();
            let options = event.subject.host().item_particle_options(stack).unwrap();
            for _ in 0..12 {
                let v = std::array::from_fn(|_| (f64::from(event.random.next_float()) - 0.5) * 0.2);
                assert!(event.subject.host().add_particle(&options, at, v));
            }
            Flow::Cancel
        }
    }

    struct Register(Heard, Crumbs);
    #[mod_api::__subscriptions]
    impl Hooks for Register {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            // The fixture's entity-type registry lists a mod's general types, not its content files.
            for path in ["bolt", "dart", "pin"] {
                r.declare_general_entity(
                    path,
                    mod_api::GeneralEntityCategory::Misc,
                    0.25,
                    0.25,
                    None,
                    mod_api::GeneralSavePolicy::NoSave,
                    false,
                    false,
                    false,
                    None,
                    4,
                    10,
                    1,
                    &[],
                )
                .unwrap();
            }
            for (kind, takes) in [("ruby:bolt", true), ("ruby:dart", false)] {
                let heard = self.0.clone();
                r.entity_part(kind, Splatter { heard, takes });
            }
        }
        fn client_particle_add(&self, event: &mut mod_api::ClientParticleAddEvent<'_>) -> Flow {
            self.1.lock().unwrap().push(*event.velocity);
            Flow::Continue
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_mod_thrown_types_part_replaces_the_event_3_crumbs_only_when_it_takes_the_event() {
        if run_fresh_cases(
            concat!(
                module_path!(),
                "::a_mod_thrown_types_part_replaces_the_event_3_crumbs_only_when_it_takes_the_event"
            )
            .split_once("::")
            .unwrap()
            .1,
            "SUNRISE_THROWN_ENTITY_EVENT_CHILD",
            &["event"],
        ) {
            return;
        }
        const TYPES: [&str; 3] = ["ruby:bolt", "ruby:dart", "ruby:pin"];
        mod_platform::__private::test_platform::install();
        let heard = Heard::default();
        let crumbs = Crumbs::default();
        let mods = vec![mod_api::ModEntry::new(
            "ruby",
            Box::new(Register(heard.clone(), crumbs.clone())),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            assert!(sunrise_sim::projectiles::register_thrown_types(
                TYPES.map(|id| (id.into(), "minecraft:snowball".into(), 0.0))
            ));
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    sunrise_sim::projectiles::bind_thrown_type_keys(
                        mod_api::__private::resolved_entity_type_key,
                    )
                    .unwrap();
                    let _server =
                        crate::game::client_side::native_client_session::tests::logged_client(
                            game, lp,
                        );
                    lp.common
                        .pl
                        .player
                        .set_live(sunrise_sim::motion::PlayerMotion::new(
                            game.common.motion,
                            Vec3::new(1.0, 1.0, 1.0),
                        ));
                    game.sync_render_hooks();
                    for (id, kind) in [(31, "ruby:bolt"), (32, "ruby:dart"), (33, "ruby:pin")] {
                        let packet = play::AddEntity {
                            id,
                            uuid: id as u128,
                            kind: 0,
                            position: [2.5, 1.0, 2.5],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        };
                        game.add_entity_of_kind(lp, packet, kind);
                    }
                    let mut send = |id, event| {
                        crumbs.lock().unwrap().clear();
                        game.handle_packet(lp, C::EntityEvent(play::EntityEvent { id, event }))
                            .unwrap();
                        std::mem::take(&mut *crumbs.lock().unwrap())
                    };

                    let scattered = send(31, 3);
                    assert_eq!(scattered.len(), 12, "the part's crumbs replace the game's");
                    assert!(scattered.iter().all(|v| *v != [0.0; 3]));
                    assert_eq!(send(32, 3), [[0.0; 3]; 8], "a declined event 3");
                    assert_eq!(send(33, 3), [[0.0; 3]; 8], "a type with no part");
                    assert!(send(31, -56).is_empty());
                });
            });
        });
        let at = [2.5, 1.0, 2.5];
        assert_eq!(
            *heard.lock().unwrap(),
            [(3, at, true), (3, at, true), (200, at, true)]
        );
    }
}
