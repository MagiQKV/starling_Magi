use super::*;
use crate::game::server_side::players::{PlayerKey, PlayerRestFault};
use mod_api::{EntityId, EntityRef, LevelRef, PlayerAbilities, PlayerRef};
use sunrise_command::args::GameMode;
use sunrise_core::{
    geometry::{Aabb, Vec3},
    nbt::{JavaString, Tag},
};
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::{
    Hit,
    commands_common::Target,
    entity::Entity as _,
    held_items::attack_reach,
    pick_entity_common::{AttackRangePickResult, CrosshairDecision},
    pick_ray::{PickAccumulator, PickCandidate, pick_ray_segment},
    remote::movement::MovePacket,
    view_vector,
};
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    lan::{player_record::PlayerBody, playerdata::ints_uuid},
    store::{
        base::{
            EntityPose, SHARED_FLAG_FALL_FLYING, SHARED_FLAG_GLOWING, SHARED_FLAG_INVISIBLE,
            SHARED_FLAG_ON_FIRE, SHARED_FLAG_SHIFT_KEY_DOWN, SHARED_FLAG_SPRINTING,
            SHARED_FLAG_SWIMMING,
        },
        classes_generated::{EntityC, LivingEntityC, PlayerC, kind_spec},
        codec::RetainedBranch,
        cold::ColdBase,
        column::SlotColumn,
        entity_store::{EntityStore, PlayerSyncedBody, ServerEdit},
        family::Family,
        key::EntityKey,
        occupant::ServerOccupant,
        query::{QueryControl, QueryHit, QueryRoute},
        synced::types::{SlotComponent, SlotPose},
    },
};
use sunrise_world::stepped_interpolation::PosRot;

fn v3(a: [f64; 3]) -> Vec3 {
    Vec3::new(a[0], a[1], a[2])
}

/// Live player pose matching `Guest::pose` without needing a hub row.
fn player_live_pose(
    common: &sunrise_gameplay_common::game::CommonPlayer,
    server: &crate::game::server_side::ServerPlayer,
) -> sunrise_sim::pose::Pose {
    if let Some(m) = common.player.as_ref() {
        if let Some(held) = m.held_pose {
            return held;
        }
        if common.sleeping.is_some() {
            return sunrise_sim::pose::Pose::Sleeping;
        }
        if m.fall_flying {
            return sunrise_sim::pose::Pose::FallFlying;
        }
        return m.pose;
    }
    if common.sleeping.is_some() {
        sunrise_sim::pose::Pose::Sleeping
    } else if server.presence.sneaking && !common.abilities.flying {
        sunrise_sim::pose::Pose::Crouching
    } else {
        sunrise_sim::pose::Pose::Standing
    }
}

/// Diff snapshot of live player fields to mirror into `EntityStore::players`.
pub(in crate::game) struct PlayerStoreSync {
    position: Vec3,
    yaw: f32,
    pitch: f32,
    portal_cooldown: i32,
    shared_flags: u8,
    air: i32,
    ticks_frozen: i32,
    pose: EntityPose,
    health: f32,
    score: i32,
    custom_name_visible: bool,
    silent: bool,
    no_gravity: bool,
    custom_name: Option<Option<SlotComponent>>,
    tags: Option<Vec<JavaString>>,
    unknown_nbt: Option<Vec<(String, Tag)>>,
    retained: Option<Vec<RetainedBranch<EntityId>>>,
}

fn capture_player_store_sync(
    existing: &PlayerSyncedBody,
    common: &sunrise_gameplay_common::game::CommonPlayer,
    server: &crate::game::server_side::ServerPlayer,
) -> Option<PlayerStoreSync> {
    let entity = common.player.entity()?;
    let motion = &entity.motion;
    let position = motion.position;
    let yaw = common.yaw;
    let pitch = common.pitch;
    let portal_cooldown = common.portal_player.cooldown;
    let mut shared_flags = 0u8;
    if motion.is_on_fire() {
        shared_flags |= SHARED_FLAG_ON_FIRE;
    }
    if server.presence.sneaking {
        shared_flags |= SHARED_FLAG_SHIFT_KEY_DOWN;
    }
    if motion.sprinting {
        shared_flags |= SHARED_FLAG_SPRINTING;
    }
    if motion.swimming {
        shared_flags |= SHARED_FLAG_SWIMMING;
    }
    if common.potion_effects.get("invisibility").is_some() || common.mode == GameMode::Spectator {
        shared_flags |= SHARED_FLAG_INVISIBLE;
    }
    if common.potion_effects.get("glowing").is_some() {
        shared_flags |= SHARED_FLAG_GLOWING;
    }
    if motion.fall_flying {
        shared_flags |= SHARED_FLAG_FALL_FLYING;
    }
    let air = motion.air;
    let ticks_frozen = motion.ticks_frozen;
    let pose = EntityPose::from_id(player_live_pose(common, server).id());
    let health = motion.health.health();
    let score = common.player_score;
    let entity_base = entity.synced_base();
    let custom_name_visible = entity_base.custom_name_visible();
    let silent = entity_base.silent();
    let no_gravity = entity_base.no_gravity();

    let existing_base = existing.synced_base();
    let name_differs = existing.cold().custom_name() != entity.cold().custom_name();
    let tags_differs = existing.cold().tags() != entity.cold().tags();
    let unknown_nbt_differs = existing.cold().unknown_nbt != entity.cold().unknown_nbt;
    let retained_differs = existing.cold().retained != entity.cold().retained;
    let unchanged = existing.position() == position
        && existing.yaw().to_bits() == yaw.to_bits()
        && existing.pitch().to_bits() == pitch.to_bits()
        && existing.portal_cooldown() == portal_cooldown
        && existing_base.shared_flags == shared_flags
        && existing_base.air == air
        && existing_base.ticks_frozen == ticks_frozen
        && existing_base.pose == pose
        && existing.health().to_bits() == health.to_bits()
        && existing.score() == score
        && existing_base.custom_name_visible() == custom_name_visible
        && existing_base.silent() == silent
        && existing_base.no_gravity() == no_gravity
        && !name_differs
        && !tags_differs
        && !unknown_nbt_differs
        && !retained_differs;
    if unchanged {
        return None;
    }
    Some(PlayerStoreSync {
        position,
        yaw,
        pitch,
        portal_cooldown,
        shared_flags,
        air,
        ticks_frozen,
        pose,
        health,
        score,
        custom_name_visible,
        silent,
        no_gravity,
        custom_name: name_differs.then(|| entity.cold().custom_name().cloned().map(SlotComponent)),
        tags: tags_differs.then(|| entity.cold().tags().iter().cloned().collect()),
        unknown_nbt: unknown_nbt_differs.then(|| entity.cold().unknown_nbt.clone()),
        retained: retained_differs.then(|| entity.cold().retained.clone()),
    })
}

fn server_knot_bounds(block: [i32; 3]) -> Aabb {
    let knot = sunrise_sim::mobs::leash::knot_state(block);
    let p = knot.position;
    let half = knot.width / 2.0;
    Aabb::new(
        Vec3::new(p.x - half, p.y, p.z - half),
        Vec3::new(p.x + half, p.y + knot.height, p.z + half),
    )
}

impl crate::game::ServerGame<'_> {
    // Hands, inventory & equipment.
    pub(in crate::game) fn server_wear_glider(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        points: u32,
    ) {
        let mut pieces: Vec<usize> = sunrise_gameplay_common::game::glide_wear::gliding_slots(
            self.common.res.items(),
            &lp.common.pl.armor,
            lp.common.pl.inventory[lp.common.pl.selected].as_ref(),
            lp.common.pl.offhand.as_ref(),
        )
        .collect();
        if pieces.is_empty() {
            return;
        }
        pieces.sort_unstable_by_key(|&slot| [5, 4, 3, 2, 0, 1][slot]);
        let pick = sunrise_level::random_source::entity().next_int_bound(pieces.len() as i32);
        let slot = pieces[pick.unwrap_or(0) as usize];
        let stack = match slot {
            4 => lp.common.pl.inventory[lp.common.pl.selected].clone(),
            5 => lp.common.pl.offhand.clone(),
            i => lp.common.pl.armor[i].clone(),
        };
        if let Some(stack) = stack
            && sunrise_sim::stations::is_damageable(self.common.res.items(), &stack)
        {
            let loss = self.wear(lp, &stack, points);
            let target = match slot {
                4 => &mut lp.common.pl.inventory[lp.common.pl.selected],
                5 => &mut lp.common.pl.offhand,
                i => &mut lp.common.pl.armor[i],
            };
            if let Some(piece) = target.as_mut() {
                piece.damage += loss;
            }
        }
    }

    pub(in crate::game) fn server_on_inventory_item_added(&mut self, _stack: &ItemStack) {}

    pub(in crate::game) fn server_reset_attack_strength(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        lp.pl.attack_ticks = 0;
    }

    pub(in crate::game) fn server_main_hand_attack_speed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> f64 {
        if let Some(player) = lp.common.pl.player.as_ref()
            && let Ok(speed) = player
                .attributes
                .computed_value_of("minecraft:attack_speed")
            && (!lp.pl.applied_modifiers.is_empty()
                || lp.common.pl.potion_effects.get("haste").is_some()
                || lp.common.pl.potion_effects.get("mining_fatigue").is_some())
        {
            return speed;
        }
        let base = lp
            .common
            .pl
            .player
            .as_ref()
            .and_then(|p| {
                p.attributes
                    .computed_value_of("minecraft:attack_speed")
                    .ok()
            })
            .unwrap_or(sunrise_sim::attack_strength::BASE_ATTACK_SPEED);
        let value = base
            + self
                .attack_item_info(lp)
                .map_or(0.0, |i| f64::from(i.attack_speed));
        let value = lp
            .common
            .pl
            .potion_effects
            .modifiers()
            .into_iter()
            .filter(|m| m.0 == "minecraft:attack_speed")
            .fold(value, |v, m| v * (1.0 + m.2));
        self.common.sanitize_attack_speed(value)
    }

    pub(in crate::game) fn server_known_player_movement(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec3 {
        if let Some(speed) = self
            .server_acting_body(lp)
            .and_then(|body| self.server_riding_mob_speed(lp, body))
        {
            return speed;
        }
        if self.server.players.actor_conn().is_some() {
            return lp.pl.known_movement;
        }
        lp.common.pl.player.as_ref().map_or(Vec3::ZERO, |p| {
            p.position.subtract(self.common.previous_position)
        })
    }

    /// The installed player's exact body: the acting guest's, else the console's.
    pub(in crate::game) fn server_acting_body(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<PlayerBody> {
        let guard = lp.common.pl.player.current_guard()?;
        let key = self.server.players.actor().unwrap_or(PlayerKey::CONSOLE);
        Some(PlayerBody { key, guard })
    }

    /// The installed player as a store occupant: the acting guest's, else the console's.
    pub(in crate::game) fn acting_player_occupant(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<ServerOccupant> {
        self.server_acting_body(lp).map(ServerOccupant::Player)
    }

    /// Shared actor view bound to this server game and turn.
    pub(in crate::game) fn server_actors<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> crate::game::server_side::ServerAtRef<'a, 'a> {
        crate::game::server_side::ServerAtRef { g: self, lp }
    }

    /// Live per-occupant control facts bound to this server game and turn.
    pub(in crate::game) fn server_control_facts<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> crate::game::server_side::server_facts::LiveServerControlExt<'a, 'a> {
        crate::game::server_side::server_facts::LiveServerControlExt::new(self, lp)
    }

    /// The wire id of what `body` rides, from the level's riding graph.
    pub(in crate::game) fn server_vehicle_id_of(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        body: PlayerBody,
    ) -> Option<u32> {
        let store = &lp.common.lv.store;
        let vehicle = store.riding().vehicle_of(ServerOccupant::Player(body))?;
        store.base(vehicle.entity_key()?).map(|base| base.id.get())
    }

    /// The wire id of what the installed player rides.
    pub(in crate::game) fn server_acting_vehicle_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<u32> {
        self.server_vehicle_id_of(lp, self.server_acting_body(lp)?)
    }

    /// `Entity.getKnownSpeed` of the mob at the bottom of the mob chain `body` rides, per tick.
    fn server_riding_mob_speed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        body: PlayerBody,
    ) -> Option<Vec3> {
        let lv = &lp.common.lv;
        let riding = lv.store.riding();
        let mob_of = |o: ServerOccupant| o.entity_key().filter(|key| lv.bodies.mobs.contains(*key));
        let mut key = mob_of(riding.vehicle_of(ServerOccupant::Player(body))?)?;
        while let Some(next) = riding
            .vehicle_of(ServerOccupant::Entity(key))
            .and_then(mob_of)
        {
            key = next;
        }
        let mob = lv.bodies.mobs.get(key)?;
        let moved = lv
            .store
            .base(key)?
            .position()
            .subtract(mob.server_old().pos);
        Some(moved.scale(20.0).scale(1.0 / 20.0))
    }

    pub(in crate::game) fn server_apply_equipment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if self.server.players.in_player_action() {
            return;
        }
        self.put_equipment_modifiers(lp);
    }

    // Game mode & abilities.
    pub(in crate::game) fn server_may_build(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> bool {
        if self.server.players.actor_conn().is_some() {
            lp.common.pl.abilities.may_build
        } else {
            matches!(lp.common.pl.mode, GameMode::Survival | GameMode::Creative)
        }
    }

    pub(in crate::game) fn server_instabuild(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> bool {
        if self.server.players.actor_conn().is_some() {
            lp.common.pl.abilities.instabuild
        } else {
            lp.common.pl.creative
        }
    }

    pub(in crate::game) fn server_player_info_game_mode(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<GameMode> {
        Some(lp.common.pl.mode)
    }

    pub(in crate::game) fn server_player_abilities(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<PlayerAbilities> {
        self.player_read_both(lp, player)?.abilities()
    }

    /// Server handler for `Serverbound::ChangeGameMode` (called by `lan_actions/packets_server.rs`).
    pub(in crate::game::server_side) fn server_change_game_mode(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mode: GameMode,
    ) {
        if self.set_game_mode(lp, mode) {
            self.sync_acting_player_store_body(lp);
            let name = Text::translate(&format!("gameMode.{}", mode.name()), &[]);
            self.feedback(
                lp,
                Text::translate("commands.gamemode.success.self", &[name]),
            );
        }
    }

    // Player identity & residency.
    pub(in crate::game) fn server_own_entity_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> i32 {
        lp.common.pl.player.as_ref().map_or(0, |p| p.entity_id)
    }

    /// Acting guest's UUID during a turn; legacy local body's saved UUID only when that body exists.
    pub(in crate::game) fn server_own_profile_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<u128> {
        self.server.players.actor_uuid().or_else(|| {
            lp.common
                .pl
                .player
                .as_ref()
                .and(self.common.level.player_uuid)
                .map(ints_uuid)
        })
    }

    pub(in crate::game) fn server_own_profile_name(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> String {
        self.acting_player_name(lp).to_owned()
    }

    pub(in crate::game) fn server_local_player(&self) -> Option<PlayerRef> {
        None
    }

    fn retire_console_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stamp_committed: bool,
    ) {
        let Some(guard) = lp.common.pl.player.current_guard() else {
            return;
        };
        let body = PlayerBody {
            key: PlayerKey::CONSOLE,
            guard,
        };
        if lp.common.lv.store.player_body(body).is_some()
            && self.pin_level(lp.common.lv.store.instance()).is_some()
        {
            let _ = self.edit_server(lp).unregister_player_body(body);
        }
        let Some(home) = self
            .server
            .levels
            .0
            .player_homes()
            .home(PlayerKey::CONSOLE)
            .filter(|h| h.body == body)
        else {
            return;
        };
        let id = self
            .server
            .players
            .identity(PlayerKey::CONSOLE)
            .and_then(|identity| mod_api::EntityId::from_wire(identity.entity_id));
        let installed = lp.common.lv.store.instance();
        self.server
            .levels
            .0
            .player_homes_mut()
            .remove(PlayerKey::CONSOLE);
        if let Some(id) = id {
            if home.level == installed {
                if self.pin_level(installed).is_some() {
                    self.edit_server(lp)
                        .unbind_player_directory(home.body, id, home.uuid);
                }
            } else {
                self.server
                    .levels
                    .0
                    .unbind_parked_player_directory(home.level, home.body, id, home.uuid);
            }
        }
        if stamp_committed {
            self.server.players.stamp_actor();
        }
    }

    /// Resolves `body`'s live player boxes from the slab or active turn when the guard matches.
    fn live_player_boxes<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        body: PlayerBody,
    ) -> Option<(
        &'a sunrise_gameplay_common::game::CommonPlayer,
        &'a crate::game::server_side::ServerPlayer,
    )> {
        if let Some(record) = self.server.players.get(body.key) {
            return (record.common.player.current_guard() == Some(body.guard))
                .then_some((&*record.common, &*record.server));
        }
        (self.server_acting_body(lp) == Some(body)).then_some((&lp.common.pl, &lp.pl))
    }

    /// Reads `body`'s live position, `[yaw, pitch]`, and pose id directly from the player boxes.
    pub(in crate::game) fn live_player_pose(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        body: PlayerBody,
    ) -> Option<(Vec3, [f32; 2], u8)> {
        let (common, server) = self.live_player_boxes(lp, body)?;
        let motion = common.player.as_ref()?;
        Some((
            motion.position,
            [common.yaw, common.pitch],
            player_live_pose(common, server).id() as u8,
        ))
    }

    /// Builds an initial `PlayerSyncedBody` seeded with the player's real pose, health, and cold state.
    pub(in crate::game) fn initial_player_synced_body(
        common: &sunrise_gameplay_common::game::CommonPlayer,
    ) -> PlayerSyncedBody {
        let Some(entity) = common.player.entity() else {
            return PlayerSyncedBody::new();
        };
        let mut cold = ColdBase::for_player();
        cold.load_initial_tags(entity.cold().tags().iter().cloned());
        cold.custom_name = entity.cold().custom_name.clone();
        cold.unknown_nbt = entity.cold().unknown_nbt.clone();
        cold.retained = entity.cold().retained.clone();
        PlayerSyncedBody::with_health_and_cold(entity.motion.health.health(), cold).with_pose(
            entity.motion.position,
            common.yaw,
            common.pitch,
        )
    }

    /// Captures any diff between `body`'s live player boxes and its registered row in `store`.
    pub(in crate::game) fn capture_player_sync_for(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        store: &EntityStore<ServerOccupant>,
        body: PlayerBody,
    ) -> Option<PlayerStoreSync> {
        let existing = store.player_body(body)?;
        let (common, server) = self.live_player_boxes(lp, body)?;
        capture_player_store_sync(existing, common, server)
    }

    /// Applies a captured player diff to `body`'s row in `edit`.
    pub(in crate::game) fn apply_player_store_sync(
        edit: &mut ServerEdit<'_>,
        body: PlayerBody,
        sync: PlayerStoreSync,
    ) {
        if let Some(mut live) = edit.player_live(body) {
            if live.position() != sync.position
                || live.yaw().to_bits() != sync.yaw.to_bits()
                || live.pitch().to_bits() != sync.pitch.to_bits()
            {
                live.set_pose(sync.position, sync.yaw, sync.pitch);
            }
            if live.portal_cooldown() != sync.portal_cooldown {
                live.set_portal_cooldown(sync.portal_cooldown);
            }
            if let Some(unknown_nbt) = sync.unknown_nbt {
                live.set_unknown_nbt(unknown_nbt);
            }
            if let Some(retained) = sync.retained {
                live.set_retained(retained);
            }
        }
        if let Some(mut slots) = edit.synced(ServerOccupant::Player(body))
            && let Some(mut view) = slots.view::<PlayerC>()
        {
            let _ = view.set(EntityC::DATA_SHARED_FLAGS_ID, sync.shared_flags as i8);
            let _ = view.set(EntityC::DATA_AIR_SUPPLY_ID, sync.air);
            if let Some(name) = sync.custom_name {
                let _ = view.set(EntityC::DATA_CUSTOM_NAME, name);
            }
            let _ = view.set(EntityC::DATA_CUSTOM_NAME_VISIBLE, sync.custom_name_visible);
            let _ = view.set(EntityC::DATA_SILENT, sync.silent);
            let _ = view.set(EntityC::DATA_NO_GRAVITY, sync.no_gravity);
            let _ = view.set(EntityC::DATA_POSE, SlotPose(sync.pose.id()));
            let _ = view.set(EntityC::DATA_TICKS_FROZEN, sync.ticks_frozen);
            let _ = view.set(LivingEntityC::DATA_HEALTH_ID, sync.health);
            let _ = view.set(PlayerC::DATA_SCORE_ID, sync.score);
        }
        if let Some(tags) = sync.tags
            && let Some(mut live_tags) = edit.tags(ServerOccupant::Player(body))
        {
            live_tags.reload_in_place(tags);
        }
    }

    /// Mirrors `body`'s live player pose, vitals, flags, and tags into `EntityStore::players` when changed.
    pub(in crate::game) fn sync_player_store_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        body: PlayerBody,
    ) {
        let Some(sync) = self.capture_player_sync_for(lp, &lp.common.lv.store, body) else {
            return;
        };
        if self.pin_level(lp.common.lv.store.instance()).is_none() {
            return;
        }
        let mut edit = self.edit_server(lp);
        Self::apply_player_store_sync(&mut edit, body, sync);
    }

    /// Mirrors the currently acting (or console) player into `EntityStore::players` when changed.
    pub(in crate::game) fn sync_acting_player_store_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if let Some(body) = self.server_acting_body(lp) {
            self.sync_player_store_body(lp, body);
        }
    }

    fn admit_console_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stamp_committed: bool,
    ) {
        let Some(guard) = lp.common.pl.player.current_guard() else {
            return;
        };
        let body = PlayerBody {
            key: PlayerKey::CONSOLE,
            guard,
        };
        let level = lp.common.lv.store.instance();
        if lp.common.lv.store.player_body(body).is_none() && self.pin_level(level).is_some() {
            let initial = Self::initial_player_synced_body(&lp.common.pl);
            let _ = self.edit_server(lp).register_player_body(body, initial);
        }
        self.sync_player_store_body(lp, body);
        let uuid = self.common.level.player_uuid.map_or(0, ints_uuid);
        let entity_id = self.server_own_entity_id(lp);
        let id = mod_api::EntityId::from_wire(entity_id);
        let prev_id = self
            .server
            .players
            .identity(PlayerKey::CONSOLE)
            .and_then(|identity| mod_api::EntityId::from_wire(identity.entity_id));
        let prev = self.server.levels.0.player_homes().home(PlayerKey::CONSOLE);
        if let (Some(prev), Some(prev_id)) = (prev, prev_id) {
            if prev.level == level {
                if self.pin_level(level).is_some() {
                    self.edit_server(lp)
                        .unbind_player_directory(prev.body, prev_id, prev.uuid);
                }
            } else {
                self.server
                    .levels
                    .0
                    .unbind_parked_player_directory(prev.level, prev.body, prev_id, prev.uuid);
            }
        }
        if let Some(id) = id
            && self.pin_level(level).is_some()
        {
            let _ = self.edit_server(lp).bind_player_directory(body, id, uuid);
        }
        let home = crate::game::server_side::transfer::PlayerRecordHome {
            level,
            body,
            uuid,
            conn: sunrise_sim::lan::track::lifecycle::ConnIncarnation::new(
                std::num::NonZeroU64::MAX,
            ),
        };
        self.server.levels.0.player_homes_mut().register(home);
        if stamp_committed {
            self.server.players.note_home_settled(prev, home);
        }
        let name = self.acting_player_name(lp).to_owned();
        if stamp_committed {
            self.server.players.sync_identity(
                PlayerKey::CONSOLE,
                u32::MAX,
                uuid,
                entity_id,
                false,
                &name,
            );
        } else {
            self.server
                .players
                .sync_console_lease_identity(uuid, entity_id, false, &name);
        }
    }

    pub(in crate::game) fn server_remove_local_player_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.clear_console_body(lp, true);
    }

    fn clear_console_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stamp_committed: bool,
    ) {
        self.retire_console_body(lp, stamp_committed);
        if let Some(header) = self.server.players.header_mut(PlayerKey::CONSOLE) {
            header.attachments.retire();
        }
        lp.common.pl.player.clear();
    }

    /// Runs `f` with `body` leased as the console's, retiring it on return, error and unwind.
    pub(in crate::game) fn with_console_body<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        body: Box<sunrise_sim::motion::PlayerMotion>,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> R {
        ConsoleLease::begin(self, lp, body).run(f)
    }

    /// Installs `body` as the console's for the rest of a test fixture's life, replacing any held one.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_console_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        body: Box<sunrise_sim::motion::PlayerMotion>,
    ) {
        self.retire_console_body(lp, true);
        lp.common.pl.player.clear();
        lp.common.pl.player.set_live_boxed(body);
        self.admit_console_body(lp, true);
        if self.server.players.hold_console() {
            self.server.console_lease_depth += 1;
        }
    }

    /// The console's lease at rest, panic-free: only a fixture's hold is open, and no body sits in its place outside one.
    pub(in crate::game) fn check_console_lease(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> std::result::Result<(), PlayerRestFault> {
        let held = self.server.players.console_held();
        let depth = self.server.console_lease_depth;
        if depth != u32::from(held) {
            return Err(PlayerRestFault::LeaseOpen(depth));
        }
        if lp.common.pl.player.is_some() && !held && self.server.players.actor().is_none() {
            return Err(PlayerRestFault::ConsoleBody);
        }
        Ok(())
    }

    // Aim, raycast & targeting.
    pub(in crate::game) fn server_aim(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<([f64; 3], [f64; 3])> {
        let eye = self.common.eye_position(&lp.common)?;
        Some((eye, view_vector(lp.common.pl.yaw, lp.common.pl.pitch)))
    }

    pub(in crate::game) fn server_pick_unfiltered(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<Hit> {
        if let Some(hit) = self.server.forced_hit {
            return Some(hit);
        }
        let (origin, dir) = self.server_aim(lp)?;
        self.clip_ray(
            lp,
            origin,
            dir,
            lp.common.pl.block_reach.max(lp.common.pl.entity_reach),
        )
    }

    /// Visits every authoritative server pickable entity intersecting `search_box`.
    fn server_for_each_pickable_in_bounds(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        search_box: Aabb,
        mut visit: impl FnMut(u32, Aabb, f64),
    ) {
        let store = &lp.common.lv.store;
        let except = self.server_acting_body(lp).map(ServerOccupant::Player);
        store.visit(search_box, QueryRoute::Untyped { except }, |hit| {
            match hit {
                QueryHit::Occupant(o) => {
                    if let Some(key) = o.entity_key()
                        && let Some(base) = store.base(key)
                        && let Some(spec) = kind_spec(base.kind)
                        && let Some((bounds, radius)) = self.server_pickable(lp, key, spec.family)
                    {
                        visit(base.id.get(), bounds, radius);
                    }
                }
                QueryHit::Part { part_id, .. } => {
                    if let Some(part) = store.dragon_parts().iter().find(|p| p.part_id == part_id) {
                        visit(part_id.get(), part.bounds, 0.0);
                    }
                }
            }
            QueryControl::Continue
        });
    }

    /// The box and pick radius of a stored entity a ray can strike; none for a kind vanilla's `isPickable` refuses.
    fn server_pickable(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
        family: Family,
    ) -> Option<(Aabb, f64)> {
        let lv = &lp.common.lv;
        let bodies = &lv.bodies;
        let bounds = lv.store.bounds(key)?;
        let radius = match family {
            Family::Mob => bodies
                .mobs
                .get(key)?
                .is_pickable(lv.store.base(key)?)
                .then_some(0.0)?,
            Family::ArmorStand => bodies.armor_stands.get(key)?.is_pickable().then_some(0.0)?,
            Family::General => bodies.general.get(key)?.is_pickable().then_some(0.0)?,
            Family::Projectile => {
                let p = bodies.projectiles.get(key)?;
                self.projectile_is_pickable(p)
                    .then(|| self.projectile_pick_radius(p))?
            }
            Family::Trident => self
                .trident_is_pickable(bodies.tridents.get(key)?)
                .then_some(1.0)?,
            Family::Rocket => self.rocket_is_pickable().then_some(1.0)?,
            Family::Knot => {
                return Some((server_knot_bounds(bodies.knots.get(key)?.fence), 0.0));
            }
            Family::Boat
            | Family::Cart
            | Family::Tnt
            | Family::Falling
            | Family::Painting
            | Family::ItemFrame
            | Family::Cushion
            | Family::Crystal => 0.0,
            _ => return None,
        };
        Some((bounds, radius))
    }

    /// The nearest live body of `column` the aim ray strikes within entity reach, skipping what `skip` refuses.
    fn server_pick_column<T>(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        column: &SlotColumn<T>,
        skip: impl Fn(&T) -> bool,
    ) -> Option<(EntityKey, PickCandidate)> {
        let (eye, dir) = self.server_aim(lp)?;
        let reach = lp.common.pl.entity_reach;
        let (from, to) = pick_ray_segment(eye, dir, reach);
        let mut pick = PickAccumulator::new(reach * reach);
        let store = &lp.common.lv.store;
        let mut best = None;
        for (key, body) in column.iter() {
            if skip(body) {
                continue;
            }
            let Some(base) = store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            let Some(bounds) = store.bounds(key) else {
                continue;
            };
            if pick.consider_box(lp, self, base.id.get(), from, to, bounds) {
                best = pick.hovered.map(|hit| (key, hit));
            }
        }
        best
    }

    /// Authoritative `AttackRange.getClosestHit` + block reach filter.
    fn server_attack_range_pick_result(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        range: &serde_json::Value,
    ) -> AttackRangePickResult {
        let Some((eye_arr, look_arr)) = self.server_aim(lp) else {
            return AttackRangePickResult::Miss;
        };
        let eye = v3(eye_arr);
        let look = v3(look_arr);
        let (min, max, margin) = attack_reach(range, self.own_player_is_creative(lp));
        let movement = self.server_known_player_movement(lp);
        let from = eye.add_vector(look.scale(f64::from(min)));
        let max_len = f64::from(max) + movement.dot(look).max(0.0);
        let mut to = eye.add_vector(look.scale(max_len));

        let filter_block = |hit: Hit| {
            let d2 = eye.distance_squared(v3(hit.point));
            if d2 < lp.common.pl.block_reach * lp.common.pl.block_reach {
                AttackRangePickResult::Block(hit)
            } else {
                AttackRangePickResult::Miss
            }
        };

        let block_hit = (max_len > 0.0)
            .then(|| self.clip_ray(lp, eye_arr, look_arr, max_len))
            .flatten();
        if let Some(hit) = block_hit {
            to = v3(hit.point);
            if eye.distance_squared(to) < eye.distance_squared(from) {
                return filter_block(hit);
            }
        }

        let clip = |a: Vec3, b: Vec3| {
            let length = a.distance_squared(b).sqrt();
            if length <= 0.0 {
                return None;
            }
            let d = b.subtract(a).scale(1.0 / length);
            self.clip_ray(lp, [a.x, a.y, a.z], [d.x, d.y, d.z], length)
                .map(|hit| v3(hit.point))
        };

        let half = f64::from(margin) * 0.5;
        let search_area = Aabb::new(
            Vec3::new(from.x - half, from.y - half, from.z - half),
            Vec3::new(from.x + half, from.y + half, from.z + half),
        )
        .expand_towards(to.subtract(from))
        .inflate(Vec3::new(1.0, 1.0, 1.0));
        let grow = Vec3::new(f64::from(margin), f64::from(margin), f64::from(margin));

        let mut nearest: Option<PickCandidate> = None;
        self.server_for_each_pickable_in_bounds(lp, search_area, |id, raw_bb, _radius| {
            let inside = raw_bb.contains(from);
            let hit_point = if inside {
                Some(from)
            } else if let Some(at) = raw_bb.clip(from, to) {
                Some(at)
            } else if margin > 0.0 {
                raw_bb.inflate(grow).clip(from, to).and_then(|outside| {
                    let centre = raw_bb.center();
                    let toward = clip(outside, centre).unwrap_or(centre);
                    raw_bb.clip(outside, toward)
                })
            } else {
                None
            };
            if let Some(at) = hit_point {
                let distance_sq = eye.distance_squared(at);
                if nearest.is_none_or(|best| distance_sq < best.distance_sq) {
                    nearest = Some(PickCandidate {
                        id,
                        point: [at.x, at.y, at.z],
                        distance_sq,
                        inside,
                    });
                }
            }
        });

        if let Some(hit) = nearest {
            AttackRangePickResult::Entity(hit)
        } else if let Some(hit) = block_hit {
            filter_block(hit)
        } else {
            AttackRangePickResult::Miss
        }
    }

    /// Authoritative server `compute_crosshair_decision` equivalent.
    pub(in crate::game::server_side) fn server_pick_ray_decision(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> CrosshairDecision {
        if let Some(range) = self.common.active_attack_range(&lp.common) {
            match self.server_attack_range_pick_result(lp, &range) {
                AttackRangePickResult::Entity(hit) => return CrosshairDecision::Entity(hit),
                AttackRangePickResult::Block(hit) => return CrosshairDecision::Block(hit),
                AttackRangePickResult::Miss => {}
            }
        }
        let Some((eye, dir)) = self.server_aim(lp) else {
            return CrosshairDecision::Miss;
        };
        let from = v3(eye);
        let max_distance = lp.common.pl.block_reach.max(lp.common.pl.entity_reach);
        let block_hit = self.server_pick_unfiltered(lp);
        let (entity_max_distance, search_max_distance_sq, block_distance_sq) = match block_hit {
            Some(block) => {
                let d2 = from.distance_squared(v3(block.point));
                (d2.sqrt(), d2, d2)
            }
            None => (
                max_distance,
                max_distance * max_distance,
                pick_ray_segment(eye, dir, max_distance)
                    .1
                    .distance_squared(from),
            ),
        };
        let (seg_from, seg_to) = pick_ray_segment(eye, dir, entity_max_distance);
        let search_box = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or_else(|| Aabb::new(seg_from, seg_from), |p| p.bounds())
            .expand_towards(Vec3::new(
                dir[0] * entity_max_distance,
                dir[1] * entity_max_distance,
                dir[2] * entity_max_distance,
            ))
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        let mut pick = PickAccumulator::new(search_max_distance_sq);
        self.server_for_each_pickable_in_bounds(lp, search_box, |id, raw_bb, radius| {
            let bb = if radius == 0.0 {
                raw_bb
            } else {
                raw_bb.inflate(Vec3::new(radius, radius, radius))
            };
            pick.consider_box(lp, self, id, seg_from, seg_to, bb);
        });
        if let Some(hit) = pick.hovered
            && hit.distance_sq < block_distance_sq
        {
            return if hit.distance_sq < lp.common.pl.entity_reach * lp.common.pl.entity_reach {
                CrosshairDecision::Entity(hit)
            } else {
                CrosshairDecision::Miss
            };
        }
        if let Some(block) = block_hit
            && from.distance_squared(v3(block.point))
                < lp.common.pl.block_reach * lp.common.pl.block_reach
        {
            CrosshairDecision::Block(block)
        } else {
            CrosshairDecision::Miss
        }
    }

    pub(in crate::game) fn server_pick(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<Hit> {
        if let Some(hit) = self.server.forced_hit {
            return Some(hit);
        }
        match self.server_pick_ray_decision(lp) {
            CrosshairDecision::Block(hit) => Some(hit),
            _ => None,
        }
    }

    pub(in crate::game) fn server_mob_hit(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        let CrosshairDecision::Entity(hit) = self.server_pick_ray_decision(lp) else {
            return None;
        };
        let lv = &lp.common.lv;
        let key = lv.store.by_id(EntityId::new(hit.id)?)?.entity_key()?;
        lv.bodies.mobs.contains(key).then_some(())?;
        let point = v3(hit.point);
        let feet = lv.store.base(key)?.position();
        Some((
            key,
            hit.distance_sq.sqrt(),
            [point.x - feet.x, point.y - feet.y, point.z - feet.z],
        ))
    }

    pub(in crate::game) fn server_block_distance(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<f64> {
        self.server_pick_unfiltered(lp).map(|h| {
            let eye = self.server_aim(lp).map(|(eye, _)| eye).unwrap_or_default();
            (0..3)
                .map(|a| (h.point[a] - eye[a]).powi(2))
                .sum::<f64>()
                .sqrt()
        })
    }

    pub(in crate::game) fn server_frame_hit(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<(EntityKey, f64)> {
        let (key, hit) =
            self.server_pick_column(lp, &lp.common.lv.bodies.item_frames, |_| false)?;
        Some((key, hit.distance_sq.sqrt()))
    }

    pub(in crate::game) fn server_boat_hit(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<(EntityKey, f64)> {
        let (key, hit) = self.server_pick_column(lp, &lp.common.lv.bodies.boats, |_| false)?;
        Some((key, hit.distance_sq.sqrt()))
    }

    pub(in crate::game) fn server_cart_hit(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<(EntityKey, f64)> {
        let (key, hit) = self.server_pick_column(lp, &lp.common.lv.bodies.carts, |_| false)?;
        Some((key, hit.distance_sq.sqrt()))
    }

    pub(in crate::game) fn server_armor_stand_hit(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        let (key, hit) =
            self.server_pick_column(lp, &lp.common.lv.bodies.armor_stands, |a| a.marker)?;
        Some((key, hit.distance_sq.sqrt(), hit.point))
    }

    pub(in crate::game) fn server_painting_hit(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<(EntityKey, f64)> {
        let (key, hit) = self.server_pick_column(lp, &lp.common.lv.bodies.paintings, |_| false)?;
        Some((key, hit.distance_sq.sqrt()))
    }

    pub(in crate::game) fn server_dragon_hit(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<(u32, f64)> {
        let (eye, dir) = self.server_aim(lp)?;
        let reach = lp.common.pl.entity_reach;
        let (from, to) = pick_ray_segment(eye, dir, reach);
        let mut pick = PickAccumulator::new(reach * reach);
        let mut best = None;
        for (id, b) in self.common.special_targets(&lp.common) {
            if pick.consider_box(lp, self, id, from, to, b) {
                best = Some((id, pick.hovered.unwrap().distance_sq.sqrt()));
            }
        }
        best
    }

    pub(in crate::game) fn server_uses_stored_pick(&self) -> bool {
        false
    }

    fn server_pick_vehicle_step(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: u32,
    ) -> Option<u32> {
        if self.server_pick_camera_id(lp) == Some(entity) {
            return self.server_acting_vehicle_id(lp);
        }
        self.vehicle_of_any(lp, entity).or_else(|| {
            let store = &lp.common.lv.store;
            let rider = store.by_id(EntityId::new(entity)?)?;
            let vehicle = store.riding().vehicle_of(rider)?;
            store.base(vehicle.entity_key()?).map(|base| base.id.get())
        })
    }

    fn server_pick_vehicle_root(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<u32> {
        let mut slow = id;
        let mut fast = id;
        loop {
            let Some(next) = self.server_pick_vehicle_step(lp, fast) else {
                return Some(fast);
            };
            let Some(next2) = self.server_pick_vehicle_step(lp, next) else {
                return Some(next);
            };
            fast = next2;
            slow = self.server_pick_vehicle_step(lp, slow)?;
            if slow == fast {
                return None;
            }
        }
    }

    pub(in crate::game) fn server_pick_shares_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        let actor_root = self
            .server_pick_camera_id(lp)
            .and_then(|actor| self.server_pick_vehicle_root(lp, actor))
            .or_else(|| {
                self.server_acting_vehicle_id(lp)
                    .and_then(|v| self.server_pick_vehicle_root(lp, v))
            });
        actor_root.is_some() && self.server_pick_vehicle_root(lp, id) == actor_root
    }

    pub(in crate::game) fn server_refresh_client_pick(&mut self, _partial: f32) {}
    #[allow(dead_code)]
    pub(in crate::game) fn server_release_tick_targets(&mut self) {}

    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::game) fn server_set_test_forced_hit(&mut self, hit: Option<Hit>) {
        self.server.forced_hit = hit;
    }

    // Client item-use hooks (no-ops on server).
    pub(in crate::game) fn server_reset_client_item_use(&mut self) {}
    pub(in crate::game) fn server_tick_client_item_use(&mut self) {}

    // Dual-role entity & level lookups.
    pub(in crate::game) fn server_client_display_position(
        &self,
        _entity: EntityRef,
    ) -> Option<[f64; 3]> {
        None
    }

    pub(in crate::game) fn server_entity_position(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        match self.native_entity_target(lp, entity) {
            Some(target) => self.target_position(lp, target),
            None => {
                self.native_orb_ref(lp, entity).ok()?;
                let id = entity.id().get();
                let at = |store: &sunrise_sim::store::entity_store::EntityStore<ServerOccupant>| {
                    let key =
                        sunrise_gameplay_common::game::commands_common::entity_key_of(store, id)?;
                    store.base(key).map(|base| base.position().components())
                };
                at(&lp.common.lv.store).or_else(|| {
                    self.server
                        .levels
                        .0
                        .iter_home()
                        .find_map(|(_, parked)| at(&parked.common.store))
                })
            }
        }
    }

    pub(in crate::game) fn server_client_copy_box(
        &self,
        _id: u32,
        _position: Vec3,
        vanilla: Aabb,
    ) -> Aabb {
        vanilla
    }

    pub(in crate::game) fn server_native_entity_read_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<Target> {
        self.native_entity_target(lp, entity)
    }

    pub(in crate::game) fn server_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        dimension: &str,
    ) -> Option<LevelRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        let levels = &self.server.levels.0;
        let dim = std::iter::once(lp.common.lv.dim())
            .chain(levels.iter_home().map(|(d, _)| d))
            .filter(|d| !levels.is_shell(*d))
            .find(|d| d.id() == dimension)?;
        Some(self.level_ref(epoch, dim.key()))
    }

    pub(in crate::game) fn server_native_current_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<LevelRef> {
        Some(self.level_ref(
            self.common.native_lifecycle.epoch()?,
            lp.common.lv.dim().key(),
        ))
    }

    // Remote motion client helpers (no-ops on server).
    pub(in crate::game) fn server_move_remote_interaction(
        &mut self,
        _id: i32,
        _position: [f64; 3],
        _has_path: bool,
        _rotation: Option<(f32, f32)>,
        _packet: MovePacket,
        _snap_old: Option<PosRot>,
    ) -> bool {
        false
    }
    pub(in crate::game) fn server_move_remote_hook(
        &mut self,
        _id: u32,
        _position: [f64; 3],
        _on_ground: bool,
    ) -> bool {
        false
    }
    pub(in crate::game) fn server_has_remote_text_display(&self, _id: i32) -> bool {
        false
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;

/// The console's body lease, held above both operands like `ActorScope`; the body is retired on every exit.
pub(in crate::game) struct ConsoleLease<'s, 'g> {
    game: &'s mut crate::game::ServerGame<'g>,
    lp: &'s mut crate::game::server_side::ServerTurn,
}

impl<'s, 'g> ConsoleLease<'s, 'g> {
    /// Installs `body` as the console's and keeps the console header's identity in step.
    pub(in crate::game) fn begin(
        game: &'s mut crate::game::ServerGame<'g>,
        lp: &'s mut crate::game::server_side::ServerTurn,
        body: Box<sunrise_sim::motion::PlayerMotion>,
    ) -> Self {
        assert!(
            game.server.players.actor_conn().is_none(),
            "a console body is leased outside a player action"
        );
        assert!(
            lp.common.pl.player.is_none(),
            "the console already holds a body"
        );
        lp.common.pl.player.set_live_boxed(body);
        game.admit_console_body(lp, false);
        game.server.console_lease_depth += 1;
        Self { game, lp }
    }

    pub(in crate::game) fn run<R>(
        &mut self,
        f: impl FnOnce(&mut crate::game::ServerGame<'g>, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> R {
        f(&mut *self.game, &mut *self.lp)
    }
}

impl Drop for ConsoleLease<'_, '_> {
    /// Every exit retires the body; an unwinding one, or a depth that does not balance, skips the console's crash save.
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.game.server.players.console_faulted = true;
        }
        self.game.clear_console_body(self.lp, false);
        let server = &mut self.game.server;
        match server.console_lease_depth.checked_sub(1) {
            Some(depth) => server.console_lease_depth = depth,
            None => server.players.console_faulted = true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn console_lease_keeps_committed_revisions_on_normal_exit_and_unwind() {
        let mut resources = None;
        let mut fixture = crate::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            let before = (
                game.server.players.actor_revision(),
                game.server.players.connection_revision(),
            );
            let mut normal_body = sunrise_sim::motion::PlayerMotion::new(
                game.common.motion,
                Vec3::new(0.5, 64.0, 0.5),
            );
            normal_body.entity_id = 77;
            let reached = ConsoleLease::begin(game, lp, Box::new(normal_body)).run(|game, lp| {
                assert!(lp.common.pl.player.is_some());
                assert_eq!(
                    game.server
                        .players
                        .header(PlayerKey::CONSOLE)
                        .map(|header| header.identity.entity_id),
                    Some(77)
                );
                assert_eq!(
                    (
                        game.server.players.actor_revision(),
                        game.server.players.connection_revision(),
                    ),
                    before
                );
                true
            });
            assert!(reached);
            assert!(lp.common.pl.player.is_none());
            assert!(!game.server.players.console_faulted);
            assert_eq!(game.check_console_lease(lp), Ok(()));
            assert_eq!(
                (
                    game.server.players.actor_revision(),
                    game.server.players.connection_revision(),
                ),
                before
            );

            let mut panic_body = sunrise_sim::motion::PlayerMotion::new(
                game.common.motion,
                Vec3::new(0.5, 64.0, 0.5),
            );
            panic_body.entity_id = 88;
            let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ConsoleLease::begin(game, lp, Box::new(panic_body)).run(|_game, _lp| {
                    panic!("console lease unwind");
                });
            }));
            assert!(unwound.is_err());
            assert!(lp.common.pl.player.is_none());
            assert!(game.server.players.console_faulted);
            assert_eq!(game.check_console_lease(lp), Ok(()));
            assert_eq!(
                (
                    game.server.players.actor_revision(),
                    game.server.players.connection_revision(),
                ),
                before
            );
        });
    }
}
