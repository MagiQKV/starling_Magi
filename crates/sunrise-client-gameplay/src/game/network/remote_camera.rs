//! A server's spectator camera (`ClientPacketListener.handleSetCamera`,
//! `Minecraft.cameraEntity`): `/spectate` or a spectator's click (sent as
//! `MultiPlayerGameMode.spectate`) attaches the view to another entity. The
//! view follows that entity while the player stands still and sends no moves
//! (`LocalPlayer.isControlledCamera`); the server keeps its player on the
//! camera and lets go when the player sneaks.

use crate::game::ClientGame;
use crate::game::client_side::remote_client::Remote;
use crate::game::client_side::replicas::{LivePose, replica_kind_name};
use sunrise_client::{
    camera::{AvatarBob, HurtBob},
    mobs::render,
};
use sunrise_items::{
    equipment::{MAINHAND, OFFHAND},
    items::ItemStack,
};
use sunrise_level::camera_math::{CameraEntity, FovPlayer, LivingCamera, UseItem};
use sunrise_level::effects::PlayerEffects;
use sunrise_sim::{
    entities::{ArmorStand, ItemFrame, Painting},
    mobs::{
        Mob, MobSyncedRef, Species,
        finalize::{self, Attr},
        mob_synced_ref, villager,
    },
    store::{
        base::EntityBase, classes_generated::kind_spec, entity_store::FamilyBody, family::Family,
        key::EntityKey, occupant::ClientOccupant,
    },
};
use sunrise_world::collision_context::EntityContextKind;

/// The body family a client keeps for `kind`: a remote player's is a `Mob` (store family `Other`).
fn client_body_family(kind: mod_api::EntityTypeKey) -> Option<Family> {
    if kind == mod_api::__private::entity_types::PLAYER {
        return Some(Family::Mob);
    }
    kind_spec(kind).map(|spec| spec.family)
}

/// Hurt and death timers carried by a living camera entity for `GameRenderer.bobHurt`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraHurt {
    pub hurt_time: i32,
    pub hurt_duration: i32,
    pub hurt_dir: f32,
    pub death_time: Option<i32>,
}

impl CameraHurt {
    pub(in crate::game::client_side) fn bob(self, partial: f32) -> HurtBob {
        HurtBob {
            hurt_time: self.hurt_time as f32 - partial,
            hurt_duration: self.hurt_duration,
            hurt_dir: self.hurt_dir,
            death_time: self.death_time.map(|t| t as f32 + partial),
        }
    }
}

/// Fog and sky-blocking effect inputs owned by a living camera entity (`FogRenderer`, `Camera`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::game) struct CameraFogEffects {
    pub blindness: Option<(i32, bool)>,
    pub darkness_blend: Option<(f32, f32)>,
    pub fire_resistance: bool,
    pub night_vision: Option<i32>,
}

impl CameraFogEffects {
    /// The Darkness blend at `partial`: vanilla interpolates the instance's
    /// previous and current factors; a detached camera's are equal.
    pub(in crate::game::client_side) fn darkness_at(&self, partial: f32) -> Option<f32> {
        self.darkness_blend
            .map(|(previous, current)| previous + (current - previous) * partial)
    }

    pub(in crate::game::client_side) fn from_effects(
        effects: &PlayerEffects,
        darkness_blend: (f32, f32),
    ) -> Self {
        Self {
            blindness: effects
                .get("blindness")
                .map(|effect| (effect.duration, effect.duration == -1)),
            darkness_blend: effects.get("darkness").map(|_| darkness_blend),
            fire_resistance: effects.get("fire_resistance").is_some(),
            night_vision: effects.get("night_vision").map(|effect| effect.duration),
        }
    }
}

/// A frozen camera keeps the darkness factor it was removed with: vanilla settles the
/// blend's previous frame to the current factor (`MobEffectInstance.BlendState`), so a
/// detached view does not keep interpolating between two stale endpoints.
fn settle_detached_fog(fog: &mut CameraFogEffects) {
    if let Some((_, current)) = fog.darkness_blend {
        fog.darkness_blend = Some((current, current));
    }
}

/// Snapshot of a detached watched player's HUD state retained after removal or replacement.
#[derive(Clone, Debug)]
pub(in crate::game) struct DetachedPlayerHud {
    pub main_hand_left: bool,
    pub main_hand: Option<ItemStack>,
    pub offhand: Option<ItemStack>,
    pub health: f32,
    pub max_health: f32,
    pub absorption: f32,
    pub armor: i32,
    pub air: i32,
    pub under_water: bool,
    pub frozen: bool,
    pub invulnerable: bool,
    pub regeneration: bool,
    pub poison: bool,
    pub wither: bool,
    pub hunger: bool,
}

/// Single resolved camera entity (`Minecraft.getCameraEntity`), live or detached.
#[derive(Clone, Debug)]
pub struct ResolvedCameraEntity {
    pub entity_id: u32,
    /// Stored with the subject so a detached camera keeps its original identity.
    pub uuid: Option<u128>,
    pub camera: CameraEntity,
    pub is_local_player: bool,
    pub is_player: bool,
    pub may_build: bool,
    pub is_spectator: bool,
    pub is_sleeping: bool,
    pub blocks_sky: bool,
    pub(in crate::game) fog_effects: CameraFogEffects,
    pub hurt: Option<CameraHurt>,
    pub avatar_bob: Option<AvatarBob>,
    pub fov_player: Option<FovPlayer>,
    pub has_player_passenger: bool,
    pub collision_kind: EntityContextKind,
    pub post_effect: Option<&'static str>,
    pub(in crate::game) detached_hud: Option<DetachedPlayerHud>,
}

/// The entity `Hud.getCameraPlayer` finds: local player, live remote player, detached remote player, or none.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CameraPlayer {
    Own,
    Other(EntityKey),
    Detached,
    Absent,
}

/// `Minecraft.setCameraEntity` from a ClientboundSetCameraPacket: the player's
/// own id puts the view back on the player; an id the level does not hold
/// changes nothing (`ClientboundSetCameraPacket.getEntity` is null).
pub(in crate::game::client_side) fn camera_after_packet(
    current: Option<i32>,
    player_id: i32,
    camera_id: i32,
    in_level: bool,
) -> Option<i32> {
    if camera_id == player_id {
        None
    } else if in_level {
        Some(camera_id)
    } else {
        current
    }
}

/// `LivingEntity.isSleeping` with `getBedOrientation` as its `toYRot`: a villager, player or
/// mannequin lying in a bed, whose facing `sleep_pose` keeps in `ints[1]`.
fn sleeping_view(m: &Mob) -> Option<Option<f32>> {
    if !(m.species() == Species::Villager || render::avatar(m)) || m.extra.ints[1] == 0 {
        return None;
    }
    Some(villager::bed_orientation(m).map(|d| match d {
        mod_api::Direction::South => 0.0,
        mod_api::Direction::West => 90.0,
        mod_api::Direction::North => 180.0,
        _ => 270.0,
    }))
}

/// `Camera.alignWithEntity`'s view of a replica, its position and rotation read from its one live pose.
fn replica_camera_entity(
    base: &EntityBase,
    pose: &LivePose,
    is_living: bool,
    eye_height: f32,
    living: Option<LivingCamera>,
) -> CameraEntity {
    CameraEntity {
        position: base.position().components(),
        previous: pose.old_pos.components(),
        x_rot: base.pitch,
        y_rot: pose.view_y_rot(base, is_living),
        x_rot_o: pose.old_pitch,
        y_rot_o: if is_living {
            pose.old_head_yaw
        } else {
            pose.old_yaw
        },
        eye_height,
        living,
        mount: None,
    }
}

/// `Camera.alignWithEntity`'s view of a mob or another player, looking along its head yaw.
pub(in crate::game::client_side) fn mob_camera_entity(
    m: &Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    pose: &LivePose,
    (scale, camera_distance): (f32, f64),
) -> CameraEntity {
    replica_camera_entity(
        base,
        pose,
        true,
        m.eye_height() as f32,
        Some(LivingCamera {
            scale,
            camera_distance,
            sleeping: sleeping_view(m),
            dead: (synced.health() <= 0.0).then_some(m.death_time),
        }),
    )
}

/// `Camera.alignWithEntity`'s view of an armor stand: its head's yaw, eyes from `getDimensionsMarker`.
#[cfg(test)]
pub(in crate::game::client_side) fn stand_camera_entity(
    a: &ArmorStand,
    base: &EntityBase,
    pose: &LivePose,
) -> CameraEntity {
    stand_camera_entity_with(a, base, pose, (1.0, 4.0))
}

pub(in crate::game::client_side) fn stand_camera_entity_with(
    a: &ArmorStand,
    base: &EntityBase,
    pose: &LivePose,
    (scale, camera_distance): (f32, f64),
) -> CameraEntity {
    let eye_height = if a.marker {
        0.0
    } else {
        a.probe_dimensions().2 as f32 * scale
    };
    replica_camera_entity(
        base,
        pose,
        true,
        eye_height,
        Some(LivingCamera {
            scale,
            camera_distance,
            sleeping: None,
            dead: None,
        }),
    )
}

/// `Camera.alignWithEntity`'s view of a boat: not living, with `EntityType.BOAT`'s `eyeHeight(0.5625F)`.
pub(in crate::game::client_side) fn boat_camera_entity(
    base: &EntityBase,
    pose: &LivePose,
) -> CameraEntity {
    replica_camera_entity(base, pose, false, 0.5625_f32, None)
}

/// `Camera.alignWithEntity`'s view of an item frame: a hanging entity sits at
/// the centre of its box, the block's centre pulled 0.46875 out of the wall
/// (`HangingEntity.recalculateBoundingBox` of `ItemFrame.createBoundingBox`),
/// does not move, and has `EntityType.ITEM_FRAME`'s zero eye height.
/// `ItemFrame.setDirection` turns it: `get2DDataValue() * 90` in yaw (south 0,
/// west 1, north 2, east 3), or `-90 * getAxisDirection().getStep()` in pitch
/// on the floor and ceiling.
pub(in crate::game::client_side) fn frame_camera_entity(f: &ItemFrame) -> CameraEntity {
    let step = f.step().map(f64::from);
    let at: [f64; 3] = std::array::from_fn(|i| f64::from(f.pos[i]) + 0.5 - step[i] * 0.46875);
    let (y_rot, x_rot) = match f.facing {
        0 => (0.0, 90.0),
        1 => (0.0, -90.0),
        2 => (180.0, 0.0),
        4 => (90.0, 0.0),
        5 => (270.0, 0.0),
        _ => (0.0, 0.0),
    };
    CameraEntity {
        position: at,
        previous: at,
        x_rot,
        y_rot,
        x_rot_o: x_rot,
        y_rot_o: y_rot,
        eye_height: 0.0,
        living: None,
        mount: None,
    }
}

/// `Camera.alignWithEntity`'s view of a painting: a hanging entity sits at the
/// centre of its box (`HangingEntity.recalculateBoundingBox`), faces
/// `get2DDataValue() * 90`, and keeps `EntityType.PAINTING`'s `0.425F` eyes.
pub(in crate::game::client_side) fn painting_camera_entity(p: &Painting) -> CameraEntity {
    let (lo, hi) = p.bounds();
    let at = std::array::from_fn(|i| (lo[i] + hi[i]) * 0.5);
    let y_rot = f32::from(p.facing & 3) * 90.0;
    CameraEntity {
        position: at,
        previous: at,
        x_rot: 0.0,
        y_rot,
        x_rot_o: 0.0,
        y_rot_o: y_rot,
        eye_height: 0.425,
        living: None,
        mount: None,
    }
}

/// `Camera.alignWithEntity`'s view of primed TNT, with `EntityType.TNT`'s `eyeHeight(0.15F)`.
pub(in crate::game::client_side) fn tnt_camera_entity(
    base: &EntityBase,
    pose: &LivePose,
) -> CameraEntity {
    replica_camera_entity(base, pose, false, 0.15, None)
}

/// `Camera.alignWithEntity`'s view of an `Interaction`: non-living, scalable dimensions.
pub(in crate::game::client_side) fn interaction_camera_entity(
    i: &sunrise_gameplay_common::game::interactions_common::RemoteInteraction,
) -> CameraEntity {
    CameraEntity {
        position: [i.position.x, i.position.y, i.position.z],
        previous: [i.previous.x, i.previous.y, i.previous.z],
        x_rot: i.pitch,
        y_rot: i.yaw,
        x_rot_o: i.previous_pitch,
        y_rot_o: i.previous_yaw,
        eye_height: i.eye_height(),
        living: None,
        mount: None,
    }
}

/// Applies the hanging entity's replica rotation (`setDirection`, rotation packets, or `absSnapRotationTo`).
fn turn_as_replica(camera: &mut CameraEntity, base: &EntityBase, pose: &LivePose) {
    (camera.y_rot, camera.x_rot) = (base.yaw, base.pitch);
    (camera.y_rot_o, camera.x_rot_o) = (pose.old_yaw, pose.old_pitch);
}

/// `GameRenderer.checkEntityPostEffect`: the chain a spectated creeper, spider or
/// enderman puts on the screen, or one a mod registered for its own entity type
/// (`Hooks::register_entity_spectator_shaders`).
pub(in crate::game::client_side) fn entity_post_effect(kind: &str) -> Option<&'static str> {
    sunrise_client_render::spectator_shaders::chain(kind)
}

#[cfg(feature = "client")]
impl ClientGame<'_> {
    /// The mob body of the replica under wire `wire`, with its store key.
    fn mob_body<'a>(
        &self,
        lp: &'a crate::game::ClientTurn,
        wire: i32,
    ) -> Option<(EntityKey, &'a Mob)> {
        let key = self.client.replicas.key_by_wire_i32(wire)?;
        lp.common.lv.bodies.mobs.get(key).map(|m| (key, m))
    }

    /// `ClientPacketListener.handleSetCamera`.
    pub fn remote_set_camera(&mut self, lp: &mut crate::game::ClientTurn, camera_id: i32) {
        let in_level = self.client.remote.is_some()
            && self.client.replicas.key_by_wire_i32(camera_id).is_some();
        let player = self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == camera_id);
        if let Some(r) = self.client.remote.as_mut() {
            let next = camera_after_packet(r.camera, r.entity_id, camera_id, in_level);
            if in_level || player {
                r.camera = next;
                r.detached_camera = None;
            }
        }
        // Minecraft.setCameraEntity recomputes the spectated entity post effect in either perspective.
        if in_level || player {
            self.check_entity_post_effect(lp, true);
        }
    }

    /// `GameRenderer.clearSpectatedEntityPostEffect`.
    pub(in crate::game::client_side) fn clear_spectated_entity_post_effect(&mut self) {
        self.client.spectated_post_effect = None;
        self.client.spectated_post_effect_active = false;
    }

    /// `GameRenderer.toggleSpectatorPostEffect` (`key.toggleSpectatorShaderEffects` / F4).
    pub fn toggle_spectator_post_effect(&mut self) {
        self.client.spectated_post_effect_active = !self.client.spectated_post_effect_active;
    }

    /// `GameRenderer.checkEntityPostEffect` for the camera entity, or for none
    /// (`first_person` false: the third-person view clears it).
    pub(in crate::game::client_side) fn check_entity_post_effect(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        first_person: bool,
    ) {
        self.client.spectated_post_effect = self
            .camera_subject(lp)
            .filter(|_| first_person)
            .and_then(|c| c.post_effect);
        self.client.spectated_post_effect_active = self.client.spectated_post_effect.is_some();
    }

    /// The entity a server attached the view to, when it is not the player (live or detached).
    pub fn remote_camera_id(&self) -> Option<u32> {
        self.client.remote.as_ref()?.camera.map(|id| id as u32)
    }

    /// The live entity id currently acting as the remote camera (`None` once removed or replaced).
    pub fn live_remote_camera_id(&self) -> Option<u32> {
        self.client
            .remote
            .as_ref()
            .filter(|r| r.detached_camera.is_none())
            .and_then(|r| r.camera)
            .map(|id| id as u32)
    }

    #[inline(always)]
    pub(in crate::game) fn client_live_remote_camera_id(&self) -> Option<u32> {
        self.live_remote_camera_id()
    }

    #[inline(always)]
    pub(in crate::game) fn client_outline_camera_kind(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> sunrise_world::collision_context::EntityContextKind {
        self.camera_subject(lp).map_or(
            sunrise_world::collision_context::EntityContextKind::Player,
            |c| c.collision_kind,
        )
    }

    /// Snapshot of a detached watched player's HUD state, if the detached camera was a player.
    pub(in crate::game::client_side) fn detached_camera_hud(&self) -> Option<&DetachedPlayerHud> {
        self.client
            .remote
            .as_ref()?
            .detached_camera
            .as_deref()?
            .detached_hud
            .as_ref()
    }

    /// Snapshot and detach the live camera entity before it is removed or replaced in the level.
    pub(in crate::game::client_side) fn detach_camera_if_matching(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        matches: impl FnOnce(i32) -> bool,
    ) {
        let Some(cam_id) = self
            .client
            .remote
            .as_ref()
            .filter(|r| r.detached_camera.is_none())
            .and_then(|r| r.camera)
            .filter(|&id| matches(id))
        else {
            return;
        };
        let Some(mut detached) = self.camera_subject(lp) else {
            return;
        };
        if detached.entity_id != cam_id as u32 {
            return;
        }
        // Entity.setRemoved detaches ride links while keeping old/current pose history intact.
        detached.has_player_passenger = false;
        detached.camera.mount = None;
        settle_detached_fog(&mut detached.fog_effects);
        if detached.is_player {
            detached.detached_hud = self.snapshot_remote_player_hud(lp, detached.entity_id);
        }
        if let Some(r) = self.client.remote.as_mut() {
            r.detached_camera = Some(Box::new(detached));
        }
    }

    fn snapshot_remote_player_hud(
        &self,
        lp: &crate::game::ClientTurn,
        uid: u32,
    ) -> Option<DetachedPlayerHud> {
        let mob_id = uid as i32;
        let (key, m) = self.mob_body(lp, mob_id)?;
        let synced = mob_synced_ref(&self.client.replica_store, key)?;
        let max_health = self
            .common
            .motion
            .attributes()
            .id("minecraft:max_health")
            .and_then(|attr| self.remote_attribute(mob_id, attr))
            .map_or(m.attrs.max_health, |v| v as f32);
        let armor = self
            .common
            .motion
            .attributes()
            .id("minecraft:armor")
            .and_then(|attr| self.remote_attribute(mob_id, attr))
            .map_or(finalize::value(m, Attr::Armor) as i32, |v| v.floor() as i32);
        let fx = &m.extra.client_effects;
        Some(DetachedPlayerHud {
            main_hand_left: synced.main_hand_left(),
            main_hand: m.extra.main_hand_stack().cloned(),
            offhand: m.extra.slot_stack(OFFHAND).cloned(),
            health: synced.health(),
            max_health,
            absorption: m.absorption,
            armor,
            air: synced.air(),
            under_water: m.fluids.eye_in_water,
            frozen: synced.is_fully_frozen(),
            invulnerable: m.invulnerable > 0,
            regeneration: fx.get("regeneration").is_some(),
            poison: fx.get("poison").is_some(),
            wither: fx.get("wither").is_some(),
            hunger: fx.get("hunger").is_some(),
        })
    }

    /// `LocalPlayer.isControlledCamera`: the view is the player's own.
    pub fn controls_camera(&self) -> bool {
        self.remote_camera_id().is_none()
    }
    /// Camera entity's UUID and feet position (`Minecraft.getCameraEntity`), borrowing
    /// any detached snapshot instead of cloning it.
    pub(in crate::game::client_side) fn camera_identity_and_position(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<(Option<u128>, [f64; 3])> {
        if let Some(r) = self.client.remote.as_ref()
            && let Some(id) = r.camera
        {
            if let Some(detached) = r
                .detached_camera
                .as_deref()
                .filter(|d| d.entity_id == id as u32)
            {
                return Some((detached.uuid, detached.camera.position));
            }
            return self
                .live_entity_camera_subject(lp, r, id)
                .map(|c| (c.uuid, c.camera.position));
        }
        let p = lp.common.pl.player.as_ref()?;
        Some((
            self.own_profile_uuid(lp),
            [p.position.x, p.position.y, p.position.z],
        ))
    }

    /// `Minecraft.getCameraEntity`: local player, live tracked entity, or detached snapshot.
    pub fn camera_subject(&self, lp: &crate::game::ClientTurn) -> Option<ResolvedCameraEntity> {
        if let Some(r) = self.client.remote.as_ref()
            && let Some(id) = r.camera
        {
            if let Some(detached) = r
                .detached_camera
                .as_deref()
                .filter(|d| d.entity_id == id as u32)
            {
                return Some(detached.clone());
            }
            return self.live_entity_camera_subject(lp, r, id);
        }
        self.local_player_camera_subject(lp)
    }

    /// `camera.entity().isSpectator()`: for lava and powdered-snow fog (`setupFog`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn camera_entity_is_spectator(&self, lp: &crate::game::ClientTurn) -> bool {
        self.camera_subject(lp)
            .map_or_else(|| self.own_player_is_spectator(lp), |c| c.is_spectator)
    }

    /// `Camera.getCameraEntityPartialTicks`: `1.0` when frozen unless player or player-ridden.
    pub fn camera_partial_tick(&self, lp: &crate::game::ClientTurn) -> f64 {
        let entity_frozen = !self.common.clock.runs_normally()
            && self
                .camera_subject(lp)
                .is_some_and(|c| !c.is_player && !c.has_player_passenger);
        self.common.clock.camera_fraction_for(entity_frozen)
    }

    /// `GameRenderer.shouldRenderBlockOutline`: player camera entity, HUD shown, and build or target gate.
    #[cfg(any(test, feature = "test-support"))]
    pub fn should_render_block_outline(&self, lp: &mut crate::game::ClientTurn) -> bool {
        let hit = (!self.entity_targeted(lp)).then(|| self.pick(lp)).flatten();
        self.should_render_block_outline_for_hit(lp, hit.as_ref())
    }

    /// Block hit eligible for outline rendering before mod highlight cancellation.
    pub(in crate::game::client_side) fn block_outline_hit(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<super::Hit> {
        let hit = (!self.entity_targeted(lp))
            .then(|| self.pick(lp))
            .flatten()?;
        self.should_render_block_outline_for_hit(lp, Some(&hit))
            .then_some(hit)
    }

    /// `GameRenderer.shouldRenderBlockOutline` evaluated against an optional targeted block hit.
    pub fn should_render_block_outline_for_hit(
        &self,
        lp: &crate::game::ClientTurn,
        hit: Option<&super::Hit>,
    ) -> bool {
        let Some(cam) = self.camera_subject(lp).filter(|c| c.is_player) else {
            return false;
        };
        if !sunrise_client_gameplay::hud_gates::block_outline_drawn(
            self.client.chat_ui.hide_gui,
            false,
            true,
            self.shows_panorama(lp),
        ) {
            return false;
        }
        if cam.may_build {
            return true;
        }
        let Some(hit) = hit else {
            return true;
        };
        if self.common.spectator(&lp.common) {
            return self.block_interactable_for_spectator(lp, hit);
        }
        let main_hand = if cam.is_local_player {
            self.common.held(&lp.common)
        } else if let Some(hud) = cam.detached_hud.as_ref() {
            hud.main_hand.as_ref()
        } else {
            self.mob_body(lp, cam.entity_id as i32)
                .and_then(|(_, m)| m.extra.slot_stack(sunrise_items::equipment::MAINHAND))
        };
        main_hand.is_some_and(|stack| {
            self.stack_adventure_predicate(lp, stack, "minecraft:can_break", hit.pos)
                || self.stack_adventure_predicate(lp, stack, "minecraft:can_place_on", hit.pos)
        })
    }

    /// `mainCamera().position()` once aligned, or the camera entity's position before first align.
    /// This is the placement before a mod's `camera_position` overrides, which are render-only:
    /// streaming and the level-entry readiness never follow them.
    pub(in crate::game::client_side) fn visual_camera_position(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<[f64; 3]> {
        if self.client.view.initialized {
            Some(self.client.view.placed_position)
        } else if self.client.remote.is_some() {
            self.camera_eye_position(lp)
        } else {
            self.camera_entity_position(lp)
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    #[inline(always)]
    pub fn test_visual_camera_position(&self, lp: &crate::game::ClientTurn) -> Option<[f64; 3]> {
        self.visual_camera_position(lp)
    }

    /// Camera entity feet position (`cameraEntity.position()`).
    pub(in crate::game::client_side) fn camera_entity_position(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<[f64; 3]> {
        self.camera_subject(lp).map(|c| c.camera.position)
    }

    /// Camera entity eye position (`cameraEntity.getEyePosition()`).
    pub(in crate::game::client_side) fn camera_eye_position(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<[f64; 3]> {
        self.camera_subject(lp).map(|c| {
            let [x, y, z] = c.camera.position;
            [x, y + f64::from(c.camera.eye_height), z]
        })
    }

    /// `AbstractBedBlock.getBedOrientation` as its `toYRot`; `None` for any non-bed block.
    fn bed_orientation_yaw(&self, lp: &crate::game::ClientTurn, head: [i32; 3]) -> Option<f32> {
        let state = lp.common.lv.world.block(head[0], head[1], head[2]);
        let entry = self.common.pack.assets.registry.state(state)?;
        if !entry.name.ends_with("_bed") || !entry.properties.contains_key("part") {
            return None;
        }
        match entry.properties.get("facing").map(String::as_str) {
            Some("south") => Some(0.0),
            Some("west") => Some(90.0),
            Some("north") => Some(180.0),
            Some("east") => Some(270.0),
            _ => None,
        }
    }

    /// `LivingEntity.isSleeping` + `getBedOrientation` for any live mob or remote player.
    fn mob_sleeping_view(
        &self,
        lp: &crate::game::ClientTurn,
        m: &Mob,
        synced: MobSyncedRef<'_>,
    ) -> Option<Option<f32>> {
        if let Some(head) = synced.sleeping_pos() {
            return Some(self.bed_orientation_yaw(lp, head));
        }
        sleeping_view(m)
    }

    /// `AbstractClientPlayer.getFieldOfViewModifier` inputs for a spectated remote player.
    fn remote_fov_player(
        &self,
        lp: &crate::game::ClientTurn,
        m: &Mob,
        synced: MobSyncedRef<'_>,
        wire: i32,
    ) -> FovPlayer {
        let movement_speed = self
            .common
            .motion
            .attributes()
            .id("minecraft:movement_speed")
            .and_then(|attr| self.remote_attribute(wire, attr))
            .unwrap_or(if m.attrs.speed > 0.0 {
                m.attrs.speed
            } else {
                0.1
            });
        let using = (m.extra.using_item > 0).then(|| {
            let slot = if synced.using_off_hand() {
                OFFHAND
            } else {
                MAINHAND
            };
            let item = match m.extra.slot_stack(slot) {
                Some(s) if &*s.item == "minecraft:bow" => UseItem::Bow,
                Some(s) if self.stack_scopes(lp, s) => UseItem::Spyglass,
                _ => UseItem::Other,
            };
            (item, (m.extra.using_item - 1).max(0))
        });
        FovPlayer {
            flying: false,
            walking_speed: 0.1,
            movement_speed,
            using,
        }
    }

    fn local_player_camera_subject(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<ResolvedCameraEntity> {
        let p = lp.common.pl.player.as_ref()?;
        let scale = p
            .attributes
            .computed_value_of("minecraft:scale")
            .unwrap_or(1.0) as f32;
        let distance = p
            .attributes
            .computed_value_of("minecraft:camera_distance")
            .unwrap_or(4.0);
        let sleeping = lp
            .common
            .pl
            .sleeping
            .map(|head| self.bed_orientation_yaw(lp, head));
        let local = self.client.replicas.local().map(|(key, _)| key);
        let mount = local.and_then(|key| self.living_vehicle_values(lp, key));
        let ride_turn = local
            .and_then(|key| {
                self.client
                    .replica_store
                    .view()
                    .riding()
                    .vehicle_of(ClientOccupant(key))
                    .map(ClientOccupant::key)
            })
            .and_then(|vehicle| {
                let bodies = &lp.common.lv.bodies;
                bodies
                    .boats
                    .get(vehicle)
                    .map(|b| b.delta_rotation)
                    .or_else(|| bodies.carts.get(vehicle).map(|c| c.passenger_yaw_delta))
            })
            .unwrap_or(0.0);
        let dead = self.death_time(lp);
        let fog_effects = CameraFogEffects::from_effects(
            &lp.common.pl.potion_effects,
            self.client.darkness_blend,
        );
        let camera = CameraEntity {
            position: [p.position.x, p.position.y, p.position.z],
            previous: [
                self.common.previous_position.x,
                self.common.previous_position.y,
                self.common.previous_position.z,
            ],
            x_rot: lp.common.pl.pitch,
            y_rot: lp.common.pl.yaw,
            x_rot_o: lp.common.pl.pitch,
            y_rot_o: lp.common.pl.yaw - ride_turn,
            eye_height: p.dimensions.eye_height,
            living: Some(LivingCamera {
                scale,
                camera_distance: distance,
                sleeping,
                dead,
            }),
            mount,
        };
        Some(ResolvedCameraEntity {
            entity_id: self.own_entity_id(lp) as u32,
            uuid: self.own_profile_uuid(lp),
            camera,
            is_local_player: true,
            is_player: true,
            may_build: self.may_build(lp),
            is_spectator: self.own_player_is_spectator(lp),
            is_sleeping: lp.common.pl.sleeping.is_some(),
            blocks_sky: fog_effects.blindness.is_some() || fog_effects.darkness_blend.is_some(),
            fog_effects,
            hurt: Some(CameraHurt {
                hurt_time: p.health.hurt_animation_time,
                hurt_duration: p.health.hurt.hurt_duration,
                hurt_dir: p.health.hurt_dir,
                death_time: dead,
            }),
            avatar_bob: Some(self.client.avatar),
            fov_player: self.fov_player(lp),
            has_player_passenger: false,
            collision_kind: EntityContextKind::Player,
            post_effect: None,
            detached_hud: None,
        })
    }

    /// `Camera.alignWithEntity`: living vehicle's scale and camera distance without allocating closures.
    fn living_vehicle_values(
        &self,
        lp: &crate::game::ClientTurn,
        rider: EntityKey,
    ) -> Option<(f32, f64)> {
        let vehicle = self
            .client
            .replica_store
            .view()
            .riding()
            .vehicle_of(ClientOccupant(rider))?
            .key();
        let wire = self.client.replicas.wire_of_key(vehicle)?.wire();
        if self
            .client
            .replicas
            .local()
            .is_some_and(|(local, _)| local == vehicle)
        {
            let p = lp.common.pl.player.as_ref()?;
            let scale = p
                .attributes
                .computed_value_of("minecraft:scale")
                .unwrap_or(1.0) as f32;
            let distance = p
                .attributes
                .computed_value_of("minecraft:camera_distance")
                .unwrap_or(4.0);
            return Some((scale, distance));
        }
        let family = self
            .client
            .replica_store
            .view()
            .base(vehicle)
            .and_then(|base| client_body_family(base.kind))?;
        match family {
            Family::Dragon | Family::ArmorStand => Some(self.remote_entity_living_values(wire)),
            Family::Mob => lp
                .common
                .lv
                .bodies
                .mobs
                .get(vehicle)
                .map(|m| self.living_camera_values(m, wire)),
            _ => None,
        }
    }

    /// `Entity.countPlayerPassengers() > 0` without a fixed depth cutoff.
    pub(in crate::game::client_side) fn entity_has_player_passenger(
        &self,
        lp: &crate::game::ClientTurn,
        remote: &Remote,
        target: u32,
    ) -> bool {
        let Some(vehicle) = self.client.replicas.key_by_wire_i32(target as i32) else {
            return false;
        };
        let riding = self.client.replica_store.view().riding();
        let vehicle = ClientOccupant(vehicle);
        if !riding.has_passengers(vehicle) {
            return false;
        }
        if lp.common.pl.player.is_some()
            && self.client.replicas.local().is_some_and(|(local, _)| {
                riding.has_indirect_passenger(vehicle, ClientOccupant(local))
            })
        {
            return true;
        }
        remote.level_players.keys().any(|&pid| {
            self.client
                .replicas
                .key_by_wire_i32(pid)
                .is_some_and(|player| {
                    riding.has_indirect_passenger(vehicle, ClientOccupant(player))
                })
        })
    }

    /// `TickRateManager.isEntityFrozen` + `ClientLevel.tickPassenger`: ticks while frozen when
    /// this entity is a player, carries a player passenger, or rides inside a player-bearing tree.
    pub(in crate::game::client_side) fn entity_ticks_while_frozen(
        &self,
        lp: &crate::game::ClientTurn,
        remote: &Remote,
        id: u32,
    ) -> bool {
        if remote.level_players.contains_key(&(id as i32))
            || (lp.common.pl.player.is_some() && id == remote.entity_id as u32)
        {
            return true;
        }
        if self.entity_has_player_passenger(lp, remote, id) {
            return true;
        }
        let Some(key) = self.client.replicas.key_by_wire_i32(id as i32) else {
            return false;
        };
        let root = self
            .client
            .replica_store
            .view()
            .riding()
            .root_of(ClientOccupant(key))
            .key();
        if root == key {
            return false;
        }
        let Some(root_id) = self
            .client
            .replicas
            .wire_of_key(root)
            .map(|wire| wire.get())
        else {
            return false;
        };
        remote.level_players.contains_key(&(root_id as i32))
            || (lp.common.pl.player.is_some() && root_id == remote.entity_id as u32)
            || self.entity_has_player_passenger(lp, remote, root_id)
    }

    /// Resolve a live client entity's pose and camera inputs; never substitutes the detached camera.
    pub(in crate::game::client_side) fn live_entity_camera_subject(
        &self,
        lp: &crate::game::ClientTurn,
        remote: &Remote,
        id: i32,
    ) -> Option<ResolvedCameraEntity> {
        let uid = id as u32;
        let uuid = remote.level_entity_uuids.get(&id).copied().or_else(|| {
            self.client
                .replicas
                .key_by_wire_i32(id)
                .and_then(|key| self.client.replica_store.base(key))
                .map(|base| base.uuid_u128())
                .filter(|uuid| *uuid != 0)
        });
        let key = self.client.replicas.key_by_wire_i32(id)?;
        let view = self.client.replica_store.view();
        let base = view.base(key)?;
        let pose = self.client.replicas.live_pose(key)?;
        let kind_id = replica_kind_name(base.kind)?;
        let bodies = &lp.common.lv.bodies;
        let family = match client_body_family(base.kind) {
            Some(family) => family,
            None if bodies.mobs.contains(key) => Family::Mob,
            None if remote.general.rows.contains_key(&id) => Family::General,
            None => return None,
        };
        let mount = self.living_vehicle_values(lp, key);
        let has_player_passenger = self.entity_has_player_passenger(lp, remote, uid);
        let non_living_subject = |camera, collision_kind, kind: &str| ResolvedCameraEntity {
            entity_id: uid,
            uuid,
            camera,
            is_local_player: false,
            is_player: false,
            may_build: false,
            is_spectator: false,
            is_sleeping: false,
            blocks_sky: false,
            fog_effects: CameraFogEffects::default(),
            hurt: None,
            avatar_bob: None,
            fov_player: None,
            has_player_passenger,
            collision_kind,
            post_effect: entity_post_effect(kind),
            detached_hud: None,
        };
        if let Some(i) = self.client.interactions.get(&id) {
            let mut camera = interaction_camera_entity(i);
            camera.mount = mount;
            return Some(non_living_subject(
                camera,
                EntityContextKind::Other,
                "minecraft:interaction",
            ));
        }
        if let Some(d) = self.display_view(key) {
            let mut camera = replica_camera_entity(base, pose, false, 0.0, None);
            camera.mount = mount;
            return Some(non_living_subject(
                camera,
                EntityContextKind::Other,
                d.kind(),
            ));
        }
        match family {
            Family::Dragon => {
                let d = bodies.dragons.get(key)?;
                let (scale, camera_distance) = self.remote_entity_living_values(id);
                let dead = view
                    .body(key)
                    .is_some_and(FamilyBody::is_dead_or_dying)
                    .then_some(d.death_time);
                let fog_effects = CameraFogEffects::default();
                let mut camera = replica_camera_entity(
                    base,
                    pose,
                    true,
                    self.common.type_eye_height("minecraft:ender_dragon") as f32 * scale,
                    Some(LivingCamera {
                        scale,
                        camera_distance,
                        sleeping: None,
                        dead,
                    }),
                );
                camera.mount = mount;
                Some(ResolvedCameraEntity {
                    entity_id: uid,
                    uuid,
                    camera,
                    is_local_player: false,
                    is_player: false,
                    may_build: false,
                    is_spectator: false,
                    is_sleeping: false,
                    blocks_sky: false,
                    fog_effects,
                    hurt: Some(CameraHurt {
                        hurt_time: d.hurt_time,
                        hurt_duration: 10,
                        hurt_dir: 0.0,
                        death_time: dead,
                    }),
                    avatar_bob: None,
                    fov_player: None,
                    has_player_passenger,
                    collision_kind: EntityContextKind::Living,
                    post_effect: entity_post_effect("minecraft:ender_dragon"),
                    detached_hud: None,
                })
            }
            Family::Mob => {
                let m = bodies.mobs.get(key)?;
                let synced = mob_synced_ref(&self.client.replica_store, key)?;
                let is_player = &*m.kind.id == "minecraft:player";
                let mut camera =
                    mob_camera_entity(m, base, synced, pose, self.living_camera_values(m, id));
                if let Some(living) = &mut camera.living {
                    living.sleeping = self.mob_sleeping_view(lp, m, synced);
                }
                camera.mount = mount;
                let is_sleeping = camera.living.is_some_and(|l| l.sleeping.is_some());
                let dead = camera.living.and_then(|l| l.dead);
                let fog_effects =
                    CameraFogEffects::from_effects(&m.extra.client_effects, m.extra.darkness_blend);
                let is_spectator = is_player
                    && remote
                        .remote_player_info_game_mode(id)
                        .map_or(m.extra.spectator, |mode| {
                            mode == sunrise_level::profile_lookup::SPECTATOR
                        });
                Some(ResolvedCameraEntity {
                    entity_id: uid,
                    uuid,
                    camera,
                    is_local_player: false,
                    is_player,
                    may_build: is_player,
                    is_spectator,
                    is_sleeping,
                    blocks_sky: fog_effects.blindness.is_some()
                        || fog_effects.darkness_blend.is_some(),
                    fog_effects,
                    hurt: Some(CameraHurt {
                        hurt_time: m.hurt_time,
                        hurt_duration: 10,
                        hurt_dir: m.extra.hurt_dir,
                        death_time: dead,
                    }),
                    avatar_bob: is_player.then_some(m.extra.avatar),
                    fov_player: is_player.then(|| self.remote_fov_player(lp, m, synced, id)),
                    has_player_passenger,
                    collision_kind: if is_player {
                        EntityContextKind::Player
                    } else {
                        EntityContextKind::Living
                    },
                    post_effect: entity_post_effect(&m.kind.id),
                    detached_hud: None,
                })
            }
            Family::ArmorStand => {
                let a = bodies.armor_stands.get(key)?;
                let mut camera =
                    stand_camera_entity_with(a, base, pose, self.remote_entity_living_values(id));
                camera.mount = mount;
                let fog_effects =
                    CameraFogEffects::from_effects(&a.client_effects, a.darkness_blend);
                Some(ResolvedCameraEntity {
                    entity_id: uid,
                    uuid,
                    camera,
                    is_local_player: false,
                    is_player: false,
                    may_build: false,
                    is_spectator: false,
                    is_sleeping: false,
                    blocks_sky: fog_effects.blindness.is_some()
                        || fog_effects.darkness_blend.is_some(),
                    fog_effects,
                    hurt: Some(CameraHurt::default()),
                    avatar_bob: None,
                    fov_player: None,
                    has_player_passenger,
                    collision_kind: EntityContextKind::Living,
                    post_effect: entity_post_effect(kind_id),
                    detached_hud: None,
                })
            }
            Family::ItemFrame => {
                let mut camera = frame_camera_entity(bodies.item_frames.get(key)?);
                camera.mount = mount;
                turn_as_replica(&mut camera, base, pose);
                Some(non_living_subject(
                    camera,
                    EntityContextKind::Other,
                    kind_id,
                ))
            }
            Family::Painting => {
                let mut camera = painting_camera_entity(bodies.paintings.get(key)?);
                camera.mount = mount;
                turn_as_replica(&mut camera, base, pose);
                Some(non_living_subject(
                    camera,
                    EntityContextKind::Other,
                    kind_id,
                ))
            }
            Family::Boat => {
                let mut camera = boat_camera_entity(base, pose);
                camera.mount = mount;
                Some(non_living_subject(
                    camera,
                    EntityContextKind::Other,
                    kind_id,
                ))
            }
            Family::Tnt => {
                let mut camera = tnt_camera_entity(base, pose);
                camera.mount = mount;
                Some(non_living_subject(
                    camera,
                    EntityContextKind::Other,
                    kind_id,
                ))
            }
            family => {
                let mut camera = replica_camera_entity(
                    base,
                    pose,
                    false,
                    self.common.type_eye_height(kind_id) as f32,
                    None,
                );
                camera.mount = mount;
                let collision_kind = if matches!(family, Family::Item) {
                    EntityContextKind::Item
                } else {
                    EntityContextKind::Other
                };
                Some(non_living_subject(camera, collision_kind, kind_id))
            }
        }
    }
    /// `Hud.getCameraPlayer`: whose hotbar, bars and vehicle the HUD shows.
    pub fn camera_player(&mut self, lp: &mut crate::game::ClientTurn) -> CameraPlayer {
        let Some(id) = self.remote_camera_id() else {
            return CameraPlayer::Own;
        };
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| id == r.entity_id as u32)
        {
            return CameraPlayer::Own;
        }
        if let Some(detached) = self
            .client
            .remote
            .as_ref()
            .and_then(|r| r.detached_camera.as_deref())
        {
            return if detached.is_player {
                CameraPlayer::Detached
            } else {
                CameraPlayer::Absent
            };
        }
        match self.mob_body(lp, id as i32) {
            Some((key, m)) if &*m.kind.id == "minecraft:player" => CameraPlayer::Other(key),
            _ => CameraPlayer::Absent,
        }
    }

    /// The view of the entity a server attached the camera to, live or detached.
    pub fn spectated_camera_snapshot(&self, lp: &crate::game::ClientTurn) -> Option<CameraEntity> {
        self.camera_subject(lp)
            .filter(|c| !c.is_local_player)
            .map(|c| c.camera)
    }

    fn remote_entity_living_values(&self, id: i32) -> (f32, f64) {
        let catalog = self.common.motion.attributes();
        let value = |name: &str, default: f64| {
            catalog
                .id(name)
                .and_then(|attribute| self.remote_attribute(id, attribute))
                .unwrap_or(default)
        };
        (
            value("minecraft:scale", 1.0) as f32,
            value("minecraft:camera_distance", 4.0),
        )
    }

    /// Returns synced or type-default scale and camera distance through LivingEntity.sanitizeScale.
    pub(in crate::game::client_side) fn living_camera_values(
        &self,
        m: &Mob,
        wire: i32,
    ) -> (f32, f64) {
        let catalog = self.common.motion.attributes();
        let value = |name: &str, default: f64| {
            catalog
                .id(name)
                .and_then(|attribute| self.remote_attribute(wire, attribute))
                .or_else(|| m.kind.attributes.get(name).copied())
                .unwrap_or(default)
        };
        let raw_scale = value("minecraft:scale", 1.0) as f32;
        let scale = match m.species() {
            Species::HappyGhast => raw_scale.min(1.0),
            Species::Shulker => raw_scale.min(3.0),
            _ => raw_scale,
        };
        (scale, value("minecraft:camera_distance", 4.0))
    }

    /// The entity under a spectator's crosshair (`Minecraft.hitResult` as an `EntityHitResult`).
    pub fn spectator_click_target(&self, lp: &mut crate::game::ClientTurn) -> Option<i32> {
        self.crosshair_entity_hit(lp).map(|hit| hit.id)
    }

    /// `LevelRenderer`: the camera entity is not drawn from its own eyes, but a sleeping one is.
    pub fn hides_as_camera(&self, lp: &crate::game::ClientTurn, id: u32) -> bool {
        self.client.camera_type.is_first_person()
            && self.live_remote_camera_id() == Some(id)
            && !self.mob_body(lp, id as i32).is_some_and(|(key, m)| {
                mob_synced_ref(&self.client.replica_store, key)
                    .is_some_and(|synced| self.mob_sleeping_view(lp, m, synced).is_some())
            })
    }
}

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

#[cfg(feature = "client")]
#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "tests/remote_camera_tests.rs"]
pub(in crate::game) mod camera_tests;

#[cfg(feature = "client")]
#[cfg(test)]
mod tests {
    use super::{
        CameraFogEffects, camera_after_packet, entity_post_effect, settle_detached_fog,
        stand_camera_entity,
    };
    use crate::game::client_side::replicas::LivePose;
    use mod_api::EntityId;
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::{
        entities::ArmorStand,
        lan::track::settings::kind_by_name,
        store::base::{DEFAULT_MAX_AIR, EntityBase, u128_to_uuid},
    };

    /// A camera on an armor stand sits at its eyes (1.7775, small 0.9875, marker none) and looks along its head yaw.
    #[test]
    fn an_armor_stand_holds_the_camera_at_its_eyes() {
        let at = Vec3::new(10.5, 64.0, -3.5);
        let kind = kind_by_name("minecraft:armor_stand").unwrap();
        let mut base = EntityBase::new(
            EntityId::new(7).unwrap(),
            kind,
            u128_to_uuid(7),
            at,
            DEFAULT_MAX_AIR,
        );
        base.yaw = 20.0;
        base.pitch = -20.0;
        let mut pose = LivePose::new(at, 10.0, -5.0);
        pose.head_yaw = 135.0;
        pose.old_head_yaw = 90.0;
        let mut stand = ArmorStand::new(at, 90.0);
        let view = stand_camera_entity(&stand, &base, &pose);
        assert_eq!(view.position, [10.5, 64.0, -3.5]);
        assert_eq!(view.eye_height, 1.7775f32);
        assert_eq!((view.y_rot_o, view.y_rot), (90.0, 135.0));
        assert_eq!((view.x_rot_o, view.x_rot), (-5.0, -20.0));
        stand.small = true;
        assert_eq!(
            stand_camera_entity(&stand, &base, &pose).eye_height,
            0.9875f32
        );
        stand.marker = true;
        assert_eq!(stand_camera_entity(&stand, &base, &pose).eye_height, 0.0);
    }

    /// Only a creeper, spider or enderman has a spectator chain.
    #[test]
    #[ignore = "daily"]
    fn spectated_entities_pick_their_chain() {
        sunrise_gameplay_common::game::in_own_process(
            "game::client_side::remote_camera::tests::spectated_entities_pick_their_chain",
            check_vanilla_spectator_chains,
        );
    }

    fn check_vanilla_spectator_chains() {
        assert_eq!(
            entity_post_effect("minecraft:creeper"),
            Some("minecraft:creeper")
        );
        assert_eq!(
            entity_post_effect("minecraft:spider"),
            Some("minecraft:spider")
        );
        assert_eq!(
            entity_post_effect("minecraft:enderman"),
            Some("minecraft:invert")
        );
        assert_eq!(
            entity_post_effect("minecraft:cave_spider"),
            Some("minecraft:spider")
        );
        assert_eq!(entity_post_effect("minecraft:cow"), None);
    }

    /// A detached camera's darkness blend stops interpolating: the snapshot of a
    /// removed subject settles both endpoints to the factor it had.
    #[test]
    fn a_detached_cameras_darkness_blend_settles_to_its_current_factor() {
        let mut fog = CameraFogEffects {
            darkness_blend: Some((0.25, 0.75)),
            ..Default::default()
        };
        settle_detached_fog(&mut fog);
        assert_eq!(fog.darkness_blend, Some((0.75, 0.75)));

        // Without the effect nothing is added.
        let mut plain = CameraFogEffects::default();
        settle_detached_fog(&mut plain);
        assert_eq!(plain.darkness_blend, None);
    }

    /// The camera goes to a known entity, back to the player on its own id,
    /// and stays where it is for an entity the level does not hold.
    #[test]
    fn set_camera_follows_vanilla() {
        assert_eq!(camera_after_packet(None, 5, 9, true), Some(9));
        assert_eq!(camera_after_packet(Some(9), 5, 5, false), None);
        assert_eq!(camera_after_packet(Some(9), 5, 12, false), Some(9));
        assert_eq!(camera_after_packet(None, 5, 12, false), None);
    }
}

#[cfg(test)]
mod fog_blend_tests {
    use super::CameraFogEffects;
    use crate::game::client_side::native_client_session::tests::logged_client;
    use crate::game::native_entity_refs::tests::with_client_game;

    /// `MobEffectInstance.BlendState`: a watched entity removed with Darkness in
    /// flight keeps vanilla 26.3's settled factor at every partial tick, not an
    /// interpolation between two stale endpoints.
    #[test]
    #[ignore = "daily"]
    fn a_removed_cameras_darkness_factor_stays_where_vanilla_left_it() {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                add_entity(game, lp, 31, "minecraft:cow");
                game.remote_set_camera(lp, 31);
                let key = game.client.replicas.key_by_wire_i32(31).unwrap();
                let mob = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                mob.extra
                    .client_effects
                    .list
                    .push(sunrise_level::effects::EffectInstance::new(
                        "darkness", 200, 0,
                    ));
                mob.extra.darkness_blend = (0.25, 0.75);
                let before = CameraFogEffects::from_effects(
                    &mob.extra.client_effects,
                    mob.extra.darkness_blend,
                );
                assert_eq!(before.darkness_at(0.0), Some(0.25));
                assert_eq!(before.darkness_at(0.5), Some(0.5));
                game.handle_packet(
                    lp,
                    sunrise_protocol::packets::play::Clientbound::RemoveEntities(
                        sunrise_protocol::packets::play::RemoveEntities { ids: vec![31] },
                    ),
                )
                .unwrap();
                let detached = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .detached_camera
                    .as_ref()
                    .expect("the removed camera is retained");
                let fog = detached.fog_effects;
                for partial in [0.0, 0.25, 0.5, 1.0] {
                    assert_eq!(fog.darkness_at(partial), Some(0.75), "partial {partial}");
                }
                // The live snapshot before removal shows the interpolation the
                // detached one no longer follows.
                assert_eq!(before.darkness_at(1.0), Some(0.75));
                let own = game.client.remote.as_ref().unwrap().entity_id;
                game.remote_set_camera(lp, own);
                let remote = game.client.remote.as_ref().unwrap();
                assert!(remote.detached_camera.is_none());
            });
        });
    }

    /// `GameRenderer.nightVisionScale` through the shader pack's local read: the
    /// exact 26.3 flicker value at 200 ticks and a 0.25 partial tick, and `-1`
    /// (infinite) is not `-2` (still flickering).
    #[test]
    #[ignore = "daily"]
    fn the_shader_packs_night_vision_value_matches_vanilla_flicker() {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                lp.common
                    .pl
                    .potion_effects
                    .list
                    .push(sunrise_level::effects::EffectInstance::new(
                        "night_vision",
                        200,
                        0,
                    ));
                let value = game.night_vision_intensity(lp, 0.25);
                // 0.7 + sin((200 - 0.25) * PI * 0.2) * 0.3 in f32.
                assert_eq!(value.to_bits(), f32::from_bits(1_059_532_405).to_bits());
                lp.common.pl.potion_effects.list[0].duration = -1;
                assert_eq!(game.night_vision_intensity(lp, 0.25), 1.0);
                lp.common.pl.potion_effects.list[0].duration = -2;
                let negative = game.night_vision_intensity(lp, 0.25);
                assert_ne!(negative, 1.0, "-2 is not infinite");
                assert_eq!(negative.to_bits(), f32::from_bits(1_053_733_188).to_bits());
            });
        });
    }

    fn add_entity(
        game: &mut crate::game::ClientGame<'_>,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        kind: &str,
    ) {
        use sunrise_protocol::packets::play::{self, Clientbound as C};
        let kind = game
            .client
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id(kind)
            .unwrap();
        game.handle_packet(
            lp,
            C::AddEntity(play::AddEntity {
                id,
                uuid: id as u128,
                kind,
                position: [10.0, 64.0, 12.0],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }),
        )
        .unwrap();
    }
}
