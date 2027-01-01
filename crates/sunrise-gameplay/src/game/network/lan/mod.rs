//! Hosting the open world on the local network ("Open to LAN"): starts the
//! server threads and the play-state hub, feeds it the world's entities each
//! tick and turns what the guests do into gameplay. A world that is not open
//! costs one `Option` check per tick.
pub(in crate::game) mod event_timings;
#[cfg(test)]
use sunrise_gameplay::lan::level_event_targets;
pub(in crate::game) mod raw_inbox;
pub(in crate::game) mod residency;
pub(in crate::game) mod viewed_areas;

use super::shield::OFFHAND_SLOT;
use crate::game::server_side::players::{Players, ServerPlayers, ServerPlayersRef};
use crate::game::server_side::{
    admission::{LevelChoice, SavedDim, SavedLevelField, SavedUse},
    lan_configuration_tasks::{TicketSettlement, spawn_level_key},
    levels::{LevelId, NotEntered},
};
use event_timings::{EventTimings, UseDetail, describe_burst, event_kind, note_event};
use sunrise_level::fast_hash::FxHashMap;
use sunrise_sim::store::level_lifetime::LevelInstance;

/// A level's arrivals parked in inaccessible sections, each with its wire id.
type ParkedArrivals = Vec<(sunrise_sim::store::key::EntityKey, u32)>;
use std::{collections::VecDeque, sync::Arc, time::Instant};
use sunrise_core::game_mode::GameMode;
use sunrise_game_data::{Result, text::Text};
pub use sunrise_gameplay_common::game::lan_common::{LanSettings, sync};
use sunrise_gameplay_common::game::{
    api_values::TryIntoApi,
    cauldron_prediction::publish_registrations,
    commands_common::CommandsCommonGameExt2 as _,
    native_hooks::block_entity_on_load::BlockEntityOnLoadGameExt1 as _,
    native_living_body::{active_effect, mob_effect},
    payload_transport::PayloadTransportGameExt1 as _,
    resident_state::{LanAnim, LevelBodies, LivingCold},
    tables::{GameItems as _, WorldTablesExt as _},
};
use sunrise_level::{
    effects::{
        EffectInstance, ModifiedEffectParticles, ShownEffect, effect_particle,
        visible_effect_particles,
    },
    world::World,
};
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::{
    lan::{
        self, NetConfig, PlayerBodies as _, PlayerKey, PlayerProgress as _, PlayerRecords as _,
        chunks::ChunkEncoder,
        configuration_tasks::{Configured, PreparedSpawn},
        data::{BIOME_REGISTRY, SyncData},
        entity::TrackPhase,
        hub::{HostEvent, Hub, HubConfig, TickCtx},
        playerdata,
        track::ConnIncarnation,
    },
    mobs::{Mob, Species},
    store::occupant::ServerOccupant,
};
use sunrise_world::block_collision::BlockCollisionRegistry;

fn collect_vehicle_tree_nodes(
    store: &sunrise_sim::store::entity_store::EntityStore<ServerOccupant>,
    root: sunrise_sim::store::key::EntityKey,
) -> smallvec::SmallVec<[sunrise_sim::save::ownership::Uuid; 4]> {
    let mut nodes = smallvec::SmallVec::new();
    if let Some(base) = store.base(root) {
        nodes.push(base.uuid);
    }
    for passenger in store
        .riding()
        .all_passengers_preorder(ServerOccupant::Entity(root))
    {
        if let Some(key) = passenger.entity_key()
            && let Some(base) = store.base(key)
        {
            nodes.push(base.uuid);
        }
    }
    nodes
}

static NEXT_LAN_ANIM_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_lan_anim_epoch() -> u64 {
    NEXT_LAN_ANIM_EPOCH
        .try_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |cur| cur.checked_add(1),
        )
        .expect("lan anim epoch overflow")
}

pub struct LanHost {
    pub hub: Hub,
    /// Acknowledged joins whose runtime destination closed before placement.
    pub(in crate::game) spawn_joins: Vec<(u32, Configured)>,
    /// The mods heard that everyone still here leaves with the server.
    pub players_told_left: bool,
    pub settings: LanSettings,
    /// Blocks broken this tick (their sound is a level event for the guests).
    pub broken: Vec<[f64; 3]>,
    /// Monotonic epoch invalidating cached `LivingCold.previous` animation snapshots on host reset or empty-guest gaps.
    pub(in crate::game) anim_epoch: u64,
    /// Tracks whether `EntityPoseChange` listeners were active on the prior LAN pass.
    pub(in crate::game) pose_listeners_active: bool,
    /// An integrated server's owner (game/world/integrated.rs).
    pub owner: Option<Owner>,
    /// The players' locator bars, one waypoint manager per level (game/network/lan_waypoints.rs).
    pub waypoints:
        sunrise_level::fast_hash::FxHashMap<mod_api::DimensionKey, lan::waypoints::Waypoints>, // LOOKUP
    /// The guests who are dead, whose respawn replaces their waypoint.
    pub waypoint_dead: sunrise_level::fast_hash::FxHashSet<u128>, // LOOKUP
    pub(in crate::game) waypoint_scratch: super::lan_waypoints::WaypointScratch,
    /// Guests' commands waiting for the hub to be back in `self.lan`, where
    /// a command can reach every player (game/network/lan_actions/commands.rs).
    pub commands: Vec<sunrise_gameplay_common::game::lan_actions::GuestCommand>,
    /// Mods' quiet commands waiting to run a few a tick (game/network/lan_quiet.rs).
    pub(in crate::game) quiet: std::collections::VecDeque<super::lan_quiet::QuietBatch>,
    /// Far terrain sampled for Sunrise clients (game/network/lan_far.rs); None when
    /// `sunrise-lod-distance` is 0.
    pub far: Option<sunrise_sim::lod_net::Service>,
    /// Native mods' commands and the level each needs, once asked (game/modding/native_server.rs).
    /// The generation of the session's mod commands the hub was given.
    pub(in crate::game) native_commands_sent: Option<u64>,
    /// The players a native mod leaves out of the sleep count when they
    /// aren't in bed (`native_sleep_ignored`).
    pub sleep_ignored: sunrise_level::fast_hash::FxHashSet<u128>, // LOOKUP
    /// The level lifetimes whose live entities were all admitted to their tracker once, each with its arrivals parked in inaccessible sections; later arrivals come from their store's `Joined` notices.
    pub(in crate::game) tracked_levels: FxHashMap<LevelInstance, ParkedArrivals>, // LOOKUP
    /// The level whose `ChunkMap.tick` entity entry was attempted this tick (sent, idle or blocked mid-edit), taken by its `tick_lan`, which then never sends changes.
    pub(in crate::game) chunk_map_entry: Option<sunrise_sim::lan::hub::levels::HubLevelId>,
    /// The live K9 pass's movement-speed lookup scratch, reused across ticks.
    pub(in crate::game) speeds: super::lan_attributes::SpeedByType,
    /// An add point's admitted rows, reused across add points.
    pub(in crate::game::server_side) join_rows: Vec<sunrise_sim::lan::entity::RowKey>,
    /// `lan_add_joined_since`'s collected keys, reused across add points.
    pub(in crate::game::server_side) join_keys: Vec<sunrise_sim::store::key::EntityKey>,
    /// An add point's guest and rider buffers, reused across add points.
    pub(in crate::game::server_side) live_scratch: super::lan_entities::LiveScratch,
    /// Store-entity packets collected under a `host` borrow for `lan_broadcast_tracked` after it ends, reused across flushes.
    pub(in crate::game::server_side) tracked_out:
        Vec<(sunrise_sim::store::key::EntityKey, play::Clientbound)>,
}

impl crate::game::ServerGame<'_> {
    /// The commands' `minecraft:dialog` ids as the clients get them in the
    /// configuration phase (`sync`, the world's packs' dialogs among them):
    /// `/dialog show` parses an id against these and sends its index.
    pub(in crate::game::server_side) fn sync_dialog_ids(&mut self, sync: &SyncData) {
        let Some(names) = sync.dynamic.registries.get("minecraft:dialog") else {
            return;
        };
        let ids = names.iter().map(|(name, _)| name.clone()).collect();
        self.common
            .ui
            .registries
            .by_registry
            .entry("minecraft:dialog".to_owned())
            .or_default()
            .ids = ids;
    }
}

impl crate::game::ServerGame<'_> {
    #[inline(always)]
    #[allow(dead_code)]
    pub(in crate::game) fn lan_guest_acting(
        &self,
        _lp: &crate::game::server_side::ServerTurn,
    ) -> bool {
        self.server.players.actor_conn().is_some()
    }

    /// `PlayerList.remove`: `player.awardStat(Stats.LEAVE_GAME)` before the
    /// player is saved, heard by native mods first. Once per guest, however
    /// often they are saved.
    pub fn award_leave_game(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        player: u128,
        name: &str,
    ) {
        let Some(play) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| self.server.players.by_conn_mut(host, conn))
        else {
            return;
        };
        if std::mem::replace(&mut play.server.left_game, true) {
            return;
        }
        let award = if mod_api::__private::listened(mod_api::HookId::PlayerStatAward) {
            self.edited_stat_award(
                lp,
                player,
                name,
                "minecraft:custom",
                "minecraft:leave_game",
                1,
            )
        } else {
            play.common.stats.custom("leave_game", 1);
            return;
        };
        if let Some((ty, key, n)) = award
            && let Some(play) = self
                .server
                .lan
                .as_ref()
                .and_then(|host| self.server.players.by_conn_mut(host, conn))
        {
            play.common
                .stats
                .add(ty.strip_prefix("minecraft:").unwrap_or(&ty), &key, n);
        }
    }

    /// `PlayerList.removeAll`: every player who joined leaves with the world.
    pub fn award_leave_game_to_all(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let players: Vec<(u32, u128, String)> = host
            .hub
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
            .map(|g| (g.conn, g.uuid, g.name.clone()))
            .collect();
        for (conn, player, name) in players {
            self.award_leave_game(lp, conn, player, &name);
        }
    }
}

/// The player who owns an integrated server's world: a guest whose state is
/// the world's own player (`players/data/<singleplayer_uuid>.dat`), as in
/// single player.
pub struct Owner {
    pub uuid: u128,
    /// The world's player as loaded, until the owner is placed.
    pub saved: Option<Box<sunrise_sim::save::Level>>,
}

/// A stable UUID for an entity that has none.
pub(in crate::game::server_side) fn entity_uuid(id: u32) -> u128 {
    0x4856_5a4e_0000_0000_0000_0000_0000_0000u128 | u128::from(id)
}

/// A mob's effects as its swirls are computed from.
fn mob_effects(m: &Mob) -> impl Iterator<Item = ShownEffect> + '_ {
    (m.extra.effects.iter()).map(|e| ShownEffect {
        effect: e.id,
        amplifier: e.amplifier,
        visible: !m.extra.hidden_effects.contains(&e.id),
        ambient: m.extra.ambient_effects.contains(&e.id),
    })
}

fn apply_modified_effect_particles(
    view: &mut sunrise_sim::store::synced::write::ViewMut<
        '_,
        ServerOccupant,
        sunrise_sim::store::classes_generated::LivingEntityC,
    >,
    modified: Option<&ModifiedEffectParticles>,
) {
    use sunrise_protocol::entity_data::{Particle, Value};
    use sunrise_sim::store::classes_generated::LivingEntityC;
    use sunrise_sim::store::synced::identity::IdentityAssign;
    use sunrise_sim::store::synced::types::{Identified, SlotParticle, SlotParticles};
    let mut next: smallvec::SmallVec<[Particle; 4]> = smallvec::SmallVec::new();
    let mut ambient = false;
    if let Some(modified) = modified {
        for (index, _, value) in &modified.meta {
            match (*index, value) {
                (10, Value::Particles(list)) => {
                    next.extend(list.iter().map(std::borrow::Cow::into_owned));
                }
                (11, Value::Bool(flag)) => ambient = *flag,
                _ => {}
            }
        }
    }
    let _ = view.set(LivingEntityC::DATA_EFFECT_AMBIENCE_ID, ambient);
    let cur = &view
        .get_identified(LivingEntityC::DATA_EFFECT_PARTICLES)
        .value()
        .0;
    if cur.len() == next.len() && cur.iter().zip(&next).all(|(a, b)| a.value().0 == *b) {
        return;
    }
    let assign = if next.is_empty() {
        IdentityAssign::CanonicalDefault
    } else {
        IdentityAssign::Distinct(SlotParticles(
            next.into_iter()
                .map(|p| Identified::fresh(SlotParticle(p)))
                .collect(),
        ))
    };
    let _ = view.assign(LivingEntityC::DATA_EFFECT_PARTICLES, assign);
}

/// With the game mode forced, the guests online take the default mode
/// (setting a mode does nothing when it is already theirs). A world open to
/// LAN is an integrated server, which leaves out the players who have game
/// master permission; a dedicated server does not.
pub(in crate::game::server_side) fn enforce_guest_game_mode(
    host: &mut LanHost,
    world: &World,
    collision: &BlockCollisionRegistry<'_>,
    players: &mut impl sunrise_sim::lan::PlayerBodies,
) {
    if !host.hub.config.force_game_mode {
        return;
    }
    let mode = host.hub.config.default_game_mode;
    let spares_operators = host.hub.config.integrated;
    let stale: Vec<u32> = host
        .hub
        .guests
        .iter()
        .filter(|g| {
            players.mode_view(g.player).is_some_and(|record| {
                record.game_mode() != mode && !(spares_operators && record.permission >= 2)
            })
        })
        .map(|g| g.conn)
        .collect();
    for conn in stale {
        host.hub
            .set_game_mode(conn, mode, world, Some(collision), players);
    }
}

impl crate::game::ServerGame<'_> {
    /// The level's default point, independently of the acting player's bed or spawnpoint.
    pub(in crate::game) fn world_spawn_position(&self) -> [f64; 3] {
        self.common
            .level
            .world_spawn
            .map_or([0.5, 80.0, 0.5], |[x, y, z]| {
                [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]
            })
    }

    /// MinecraftServer.findRespawnDimension: the world spawn's level.
    pub(in crate::game) fn world_spawn_level(&self) -> super::Dim {
        super::Dim::of_world_spawn(&self.common.level)
    }

    /// MinecraftServer.setRespawnData: every placed player hears a changed world spawn.
    pub(in crate::game) fn lan_broadcast_world_spawn(&self) {
        if let Some(host) = &self.server.lan {
            for guest in host.hub.guests.iter().filter(|guest| guest.placed) {
                guest.send(&host.hub.default_spawn(
                    self.world_spawn_position(),
                    self.common.level.world_spawn_angle,
                    self.world_spawn_level().id(),
                ));
            }
        }
    }

    /// `sunrise-ctl lan status`.
    pub(in crate::game) fn lan_status(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> serde_json::Value {
        use serde_json::json;
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        match &self.server.lan {
            Some(h) if self.open_to_others() => json!({
                "open": true,
                // The owner's profile name.
                "host": self.options.player_name(),
                "port": h.settings.port,
                // The server's own world: its finished chunks and how many it
                // has generated or loaded so far.
                "world": {
                    "chunks": lp.common.lv.world.chunks.len(),
                    "generated": lp.lv.streaming.generated_total,
                },
                "guests": h.hub.guests.iter().map(|g| {
                    let body = players.body_view(g.player).expect("a listed guest has a record");
                    let mode = players.mode_view(g.player).expect("a listed guest has a record");
                    json!({
                    "name": g.name,
                    "position": body.body.position(),
                    "placed": g.placed,
                    "loaded": g.loaded,
                    "game_mode": mode.game_mode(),
                    // ItemCooldowns: the ticks the shield an axe disabled stays down.
                    "shield_cooldown": self.server.players.get(g.player).map_or(0, |p| p.server.shield_cooldown),
                    // The item the server has this guest using: its slot and ticks.
                    "using": self.server.players.get(g.player).and_then(|p| p.using())
                        .map(|(slot, ticks)| json!({ "slot": slot, "ticks": ticks })),
                    "sneaking": body.presence.sneaking,
                    // The server's Elytra glide (shared flag 7).
                    "fall_flying": body.body.fall_flying(),
                    "sleeping": mode.sleeping,
                    "health": body.body.health(),
                    // The server's body: its air supply and golden hearts.
                    "air": body.body.motion().map(|m| m.air),
                    "absorption": body.body.motion().map(|m| m.health.absorption()),
                    // FoodData: food level, saturation and exhaustion.
                    "food": [
                        f64::from(body.body.food()),
                        f64::from(body.body.saturation()),
                        body.body.motion().map_or(0.0, |m| f64::from(m.health.food.exhaustion)),
                    ],
                    "chunks": g.sent_chunks.len(),
                    "tracked": g.tracker.len(),
                    })
                }).collect::<Vec<_>>(),
            }),
            _ => json!({ "open": false }),
        }
    }

    #[allow(dead_code)]
    pub(in crate::game) fn lan_open(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        settings: LanSettings,
    ) -> Result<()> {
        if self.serving() {
            self.publish(lp, settings).map(drop).map_err(Into::into)
        } else {
            Err("no world of this game to open".into())
        }
    }
    pub(in crate::game::server_side) fn start_lan_hub(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        settings: LanSettings,
        net: NetConfig,
        config: HubConfig,
    ) -> Result<()> {
        let tags = match self.server.world_tables.0.as_ref() {
            Some(tables) => Arc::clone(tables.tag_generation()),
            None => return Err("world tables not loaded".into()),
        };
        let loot_generation = self.items().loot_generation_arc();
        let mut sync = sync::sync_data(
            &self.common.options.resources,
            &self.common.res.core.item_data,
            self.items(),
            &self.pack_files(),
            &loot_generation,
            &crate::game::loot_facts::generation_sources(&tags, self.items()),
        )?;
        let features = self.enabled_feature_ids().to_vec();
        if sync.features.iter().any(|f| !features.contains(f))
            || features.iter().any(|f| !sync.features.contains(f))
        {
            // The registries are already frozen. Publish this world's flags
            // rather than the flags of the resource preload.
            let mut world_sync = SyncData::load_over(
                &self.common.options.resources,
                &self.pack_files(),
                None,
                &sync,
                self.common.res.item_defaults(),
                sync::server_sources(
                    &self.common.options.resources,
                    &self.common.res.core.item_data,
                    self.items(),
                    &self.pack_files(),
                )?
                .as_ref(),
                Arc::clone(&loot_generation),
                &crate::game::loot_facts::generation_sources(&tags, self.items()),
            )?;
            world_sync.features = features;
            sync = Arc::new(world_sync);
        }
        self.sync_dialog_ids(&sync);
        // The table the world plays with (`world_biomes!`): a world with
        // biome data packs sends their ids past the built-in list, as the
        // encoder's `SectionCoder` expects.
        let biome_names: Vec<String> = world_biomes!(self)
            .list
            .iter()
            .map(|b| b.name.clone())
            .collect();
        let registry: Vec<String> = sync
            .dynamic
            .registries
            .get(BIOME_REGISTRY)
            .map(|v| v.iter().map(|(n, _)| n.clone()).collect())
            .unwrap_or_default();
        let mut encoder = ChunkEncoder::with_signs(
            self.common.res.facts().states.iter().map(|s| {
                (
                    s.name.clone(),
                    s.fluid_level > 0 || s.waterlogged,
                    s.sign_form(),
                )
            }),
            &sync.builtin,
            &biome_names,
            &registry,
            self.common.res.shared_items(),
        );
        encoder.tables = Some(
            lp.lv
                .save
                .0
                .tables
                .get_or_init(|| {
                    Arc::new(sunrise_sim::save::SaveTables::new(&self.common.pack.assets))
                })
                .clone(),
        );
        self.lan_update_tag_sources(&mut encoder);
        let far = (net.lod_distance > 0)
            .then(|| sunrise_sim::lod_net::Service::new(net.lod_distance, biome_names.clone()));
        let lan = super::lan_configuration_tasks::start(sync.clone(), net)?;
        #[cfg(feature = "net-trace")]
        lan.shared.set_capture_tick(self.level_data.game_time);
        let mut hub = Hub::new(lan, sync, encoder, config, self.common.loop_context.clone());
        hub.allow_commands = self.allow_commands();
        hub.dispatch_move_effects = true;
        self.bind_payload_epoch(&mut hub);
        self.common.passages.record_on(&mut hub);
        hub.rule_registry = self.common.level.rule_registry.clone();
        hub.sync_attachments = !mod_api::__private::mods().is_empty();
        hub.flat_world = lp.common.lv.world_flat;
        hub.debug_world = self.server.world_debug;
        // Every row publishes with its clock snapshot ready before the hub is installed; a refusal aborts the start.
        let turn_row = Self::hub_register_level(
            &mut hub,
            &self.common,
            lp.common.lv.dim(),
            lp.common.lv.clock(),
            lp.common.lv.instance_id(),
        )?;
        hub.mark_store_backed(turn_row);
        let mut home_rows = Vec::new();
        for (dim, record) in self.server.levels.0.iter_home() {
            let row = Self::hub_register_level(
                &mut hub,
                &self.common,
                dim,
                record.common.clock(),
                record.common.instance_id(),
            )?;
            hub.mark_store_backed(row);
            home_rows.push((dim, row));
        }
        lp.lv.set_hub_level(Some(turn_row));
        for (dim, row) in home_rows {
            if let Some(record) = self.server.levels.0.home_mut(dim) {
                record.server.set_hub_level(Some(row));
            }
        }
        let port = hub.lan.port;
        lp.common.lv.world.open_block_log();
        lp.common.lv.world.connection_group_log = Some(Default::default());
        lp.common.lv.world.light_log = Some(Default::default());
        self.server.lan = Some(LanHost {
            players_told_left: false,
            hub,
            spawn_joins: Vec::new(),
            settings: LanSettings { port, ..settings },
            broken: Vec::new(),
            anim_epoch: next_lan_anim_epoch(),
            pose_listeners_active: false,
            owner: None,
            waypoints: Default::default(),
            waypoint_dead: Default::default(),
            waypoint_scratch: Default::default(),
            commands: Vec::new(),
            quiet: std::collections::VecDeque::new(),
            far,
            native_commands_sent: None,
            sleep_ignored: Default::default(),
            tracked_levels: Default::default(),
            chunk_map_entry: None,
            speeds: Default::default(),
            join_rows: Vec::new(),
            join_keys: Vec::new(),
            tracked_out: Vec::new(),
            live_scratch: Default::default(),
        });
        self.refresh_attachment_codec_context(lp);
        self.start_audio_capture();
        Ok(())
    }

    /// `ServerConnectionListener.stop`: stop accepting new connections and
    /// refuse incoming logins before player and world shutdown saves run,
    /// while keeping connected guest entries alive for `save_leaving_guests`
    /// and `lan_disconnect`.
    pub(in crate::game) fn stop_network_transport(&mut self) {
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.lan.stop();
            for receipt in host.hub.lan.poll() {
                if let lan::NetEvent::Joined(joined, _) = receipt.into_parts().0 {
                    joined
                        .sender
                        .disconnect(sunrise_protocol::text::translatable(
                            "multiplayer.disconnect.server_shutdown",
                            &[],
                        ));
                }
            }
        }
    }

    pub(crate) fn remove_viewer_from_all_levels(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        viewer: ConnIncarnation,
        retire_entity: Option<u32>,
    ) {
        if let Some(rest) = lp.common.lv.store.level_at_rest() {
            if let Some(id) = retire_entity {
                lp.common.lv.store.tracking_with_rest(&rest).retire(id);
            }
            lp.common
                .lv
                .store
                .remove_viewer_from_tracker_at_rest(viewer, &rest);
        }
        for (_, record) in self.server.levels.0.iter_home_mut() {
            if let Some(rest) = record.common.store.level_at_rest() {
                if let Some(id) = retire_entity {
                    record.common.store.tracking_with_rest(&rest).retire(id);
                }
                record
                    .common
                    .store
                    .remove_viewer_from_tracker_at_rest(viewer, &rest);
            }
        }
    }

    pub(crate) fn remove_viewer_from_levels_except_kept_views(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        viewer: ConnIncarnation,
        left_dim: &str,
    ) {
        let host = self.server.lan.as_ref();
        let keep = |dim: &str| {
            dim != left_dim
                && host
                    .and_then(|host| host.hub.guest(conn))
                    .is_some_and(|g| g.viewed.view(dim).is_some())
        };
        if !keep(lp.common.lv.dim().id())
            && let Some(rest) = lp.common.lv.store.level_at_rest()
        {
            lp.common
                .lv
                .store
                .remove_viewer_from_tracker_at_rest(viewer, &rest);
        }
        for (dim, record) in self.server.levels.0.iter_home_mut() {
            if !keep(dim.id())
                && let Some(rest) = record.common.store.level_at_rest()
            {
                record
                    .common
                    .store
                    .remove_viewer_from_tracker_at_rest(viewer, &rest);
            }
        }
    }

    /// A guest the hub reports gone: logout, save, and the end of its session; `None` when the hub is lost.
    fn depart_guest(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut guest: Box<sunrise_sim::lan::guest::Guest>,
    ) -> Option<()> {
        if !guest.participates_online() {
            let mut host = self.server.lan.take()?;
            self.cleanup_fake_player(&mut host, &guest);
            self.server.lan = Some(host);
            if self.announce_guest_left(&guest) {
                self.native_player_logged_out(lp, guest.uuid, &guest.name);
            }
            return Some(());
        }
        let tell_logout = self.announce_guest_left(&guest);
        // `ServerPlayer.disconnect` ejects passengers and wakes a sleeping player,
        // then `PlayerList.remove` posts logout at entry (player still listed in
        // join order so listener edits are saved), then
        // `ServerLevel.removePlayerImmediately` -> `Player.remove` closes the menu.
        if guest.placed {
            let resolved = super::Dim::try_from_id(&guest.dimension)
                .and_then(|dim| LevelId::loaded(lp, self, dim).map(|id| (dim, id)));
            let mut slot = Some(guest);
            let removed = match resolved {
                Some((_theirs, id)) => self.run_in_level(
                    lp,
                    id,
                    |g, lp| -> Option<Box<sunrise_sim::lan::guest::Guest>> {
                        let guest = slot.take().expect("the guest departs once");
                        let (conn, uuid, name, carrier) = (
                            guest.conn,
                            guest.uuid,
                            guest.name.clone(),
                            guest.entity_id as u32,
                        );
                        let asleep =
                            ServerPlayersRef::new(&g.server.players, &lp.common.pl, &lp.pl)
                                .mode_view(guest.player)
                                .is_some_and(|mode| mode.is_sleeping());
                        let (relisted, ()) = g
                            .with_relisted_departing_guest(lp, guest, |g, lp| {
                                // A player logging out carries no mob a mod seated on it.
                                g.eject_player_riders(lp, Some(carrier));
                                // ServerPlayer.disconnect: stopSleepInBed(true, false).
                                if asleep && let Some(gi) = g.guest_index(conn) {
                                    g.wake_guest(lp, gi, true, false);
                                }
                                if tell_logout {
                                    g.native_player_logged_out(lp, uuid, &name);
                                }
                                g.guest_disconnected(lp, conn);
                            })
                            .ok()?;
                        g.remove_viewer_from_all_levels(lp, relisted.incarnation(), Some(carrier));
                        crate::game::record_departure!(
                            _theirs,
                            carrier,
                            "minecraft:player",
                            Some("unloaded_with_player")
                        );
                        Some(relisted)
                    },
                ),
                None => Err(NotEntered::Stale),
            };
            let guest_back = match removed {
                Ok(guest) => guest?,
                Err(error) => {
                    let mut guest = slot.take().expect("the scope never ran");
                    self.remove_viewer_from_all_levels(
                        lp,
                        guest.incarnation(),
                        Some(guest.entity_id as u32),
                    );
                    log::error!(
                        "Could not remove player {} in {}: {error}",
                        guest.name,
                        guest.dimension
                    );
                    if tell_logout {
                        guest = self.native_departing_guest_logout(lp, guest);
                    }
                    let held = guest.menu.as_ref().map(|menu| menu.window);
                    if let Some(menu) = guest.menu.as_mut()
                        && let Some(closed) = menu.native_removed(
                            guest.uuid,
                            guest.menu_generation,
                            &mut guest.native_menu,
                            false,
                        )
                    {
                        self.deliver_menu_removed(lp, closed);
                    }
                    // The Open a listener heard gets its matching Close before the
                    // tracked menu is forgotten below.
                    if let Some(window) = held {
                        let generation = guest.menu_generation;
                        guest =
                            self.native_departing_guest_menu_closed(lp, guest, window, generation);
                    }
                    guest
                }
            };
            guest = guest_back;
        } else if tell_logout {
            guest = self.native_departing_guest_logout(lp, guest);
        }
        self.lan_crafting_left(lp, &mut guest);
        if guest.joined() {
            self.award_leave_game(lp, guest.conn, guest.uuid, &guest.name);
        }
        // PlayerList.remove: the vehicle it alone rides goes too.
        self.take_parent_vehicle(lp, &mut guest);
        self.save_guest(lp, &mut guest);
        self.server.lan.as_ref()?;
        self.clear_guest_book_connection(guest.conn);
        // PlayerList.remove after the logout: what it tracked stops (removePairing).
        for e in guest.tracker.take_events() {
            self.tell_tracking(lp, guest.uuid, &guest.name, &e);
        }
        self.server
            .lan
            .as_ref()?
            .hub
            .lan
            .shared
            .finish_leave(guest.conn);
        Some(())
    }

    /// The transport close, separate from player callbacks and saves so that
    /// server shutdown can still disconnect after one of those unwinds.
    pub fn lan_disconnect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        announce: bool,
    ) {
        let Some(mut host) = self.server.lan.take() else {
            self.server.players.close_session();
            return;
        };
        let had_guests = !host.hub.guests.is_empty();
        host.hub.disconnect_all();
        let pending: Vec<_> = self
            .server
            .pending_joins
            .drain()
            .map(|(_, join)| join)
            .collect();
        for join in pending {
            join.ticket.settle(self, lp, TicketSettlement::Disconnected);
        }
        self.server.players.close_session();
        if had_guests {
            // Give the network threads a moment to flush the disconnect packets.
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        lp.common.lv.world.close_block_log();
        lp.common.lv.world.connection_group_log = None;
        lp.common.lv.world.light_log = None;
        self.stop_audio_capture();
        self.server.bound_sounds.clear();
        lp.lv.lan_events.clear();
        self.server.lan_songs.clear();
        lp.lv.lan_queues.critical_hits.clear();
        self.server.lan_cushion_breaks.clear();
        lp.lv.streaming.extra.clear();
        if announce {
            self.server_system_message(
                lp,
                Text::translate("menu.multiplayerOptions.publish.stopped", &[]),
            );
        }
    }

    /// `PlayerList.removeAll`: every guest leaves in turn, the vehicle it
    /// alone rides with it (`PlayerList.remove`), and is saved.
    pub fn save_leaving_guests(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> bool {
        let Some(host) = self.server.lan.as_ref() else {
            return false;
        };
        // Remove the open menu and window 0 in the guest's own level before
        // saving, so held stacks and inputs return to their inventory or drop
        // there if full. An interrupted guest's file is not written.
        let open: Vec<(u32, super::Dim)> = host
            .hub
            .guests
            .iter()
            .filter(|g| {
                g.placed
                    && g.participates_in_player_simulation()
                    && !self.server.crash_save.excludes(g.conn)
            })
            .filter_map(|g| Some((g.conn, super::Dim::try_from_id(&g.dimension)?)))
            .collect();
        let mut holds = Vec::new();
        for (conn, dim) in open {
            let Some(id) = LevelId::loaded(lp, self, dim) else {
                continue;
            };
            if let Ok(hold) =
                self.run_in_level(lp, id, |g, lp| g.guest_close_menus_for_save(lp, conn))
            {
                holds.push(hold);
            }
        }
        let Some(host) = self.server.lan.as_ref() else {
            return false;
        };
        let count = host.hub.guests.len();
        let owner = host.owner.as_ref().map(|owner| owner.uuid);
        let mut owner_saved = false;
        for i in 0..count {
            let Some(host) = self.server.lan.as_mut() else {
                break;
            };
            if !host.hub.guests[i].participates_in_player_simulation() {
                continue;
            }
            let mut g = host.hub.guests.take_for_save(i, &mut self.server.players);
            self.take_parent_vehicle(lp, &mut g);
            if self.save_guest(lp, &mut g) && owner == Some(g.uuid) {
                owner_saved = true;
            }
            let Some(host) = self.server.lan.as_mut() else {
                break;
            };
            host.hub.guests.insert(i, g, &mut self.server.players);
        }
        // These players are leaving: a menu a closing listener asked for never opens.
        for hold in holds {
            self.discard_menu_opens(lp, hold);
        }
        owner_saved
    }
    /// Save a guest when they leave or the world closes (after
    /// `take_parent_vehicle`, `PlayerList.save`): an integrated server's owner
    /// into the level (`/data`) and both its files (`playerdata::save_owner`),
    /// anyone else into their own file.
    pub fn save_guest(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        guest: &mut sunrise_sim::lan::guest::Guest,
    ) -> bool {
        if !guest.participates_in_player_simulation() {
            return false;
        }
        // A proxy released this record to another server, which now owns saving it.
        let saved =
            if guest.joined() && !guest.released && !self.server.crash_save.excludes(guest.conn) {
                let _ = self.finish_player_autosaves(lp, true);
                let encode_context = self.attachment_codec_context(lp);
                let root = match self.server.session.0.root() {
                    Ok(root) => root.clone(),
                    Err(error) => {
                        log::warn!("Sunrise: {} is not saved: {error}", guest.name);
                        return false;
                    }
                };
                let is_owner = self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| host.owner.as_ref())
                    .is_some_and(|o| o.uuid == guest.uuid);
                if is_owner {
                    self.sync_owner_persistent_fields_for(lp, Some(guest.player));
                }
                let records = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
                let (player, body, progress, mode) = records
                    .all_view(guest.player)
                    .expect("a saved guest has a record");
                if is_owner {
                    playerdata::store_with_context(
                        guest,
                        player,
                        body,
                        progress,
                        mode,
                        &mut self.common.level,
                        None,
                        encode_context.as_ref(),
                    );
                    self.common.level.player_uuid = Some(playerdata::uuid_ints(guest.uuid));
                    match playerdata::write_owner(
                        &root,
                        &mut self.common.level,
                        self.common.res.items(),
                    ) {
                        Ok(()) => true,
                        Err(error) => {
                            log::warn!("Sunrise: the owner's playerdata is not saved: {error}");
                            false
                        }
                    }
                } else {
                    playerdata::save_checked_with_context(
                        &root,
                        guest,
                        player,
                        body,
                        progress,
                        mode,
                        self.common.res.items(),
                        encode_context.as_ref(),
                    )
                }
            } else {
                false
            };
        if saved && let Some(directory) = self.with_world_dir(playerdata::directory) {
            self.native_player_save_to_file(lp, guest.uuid, &guest.name, &directory);
        }
        if let Some(host) = self.server.lan.as_ref() {
            self.save_guest_records(host, guest);
        }
        saved
    }

    /// Wire id of what player `key` rides in level `dim`, read from that level's riding graph.
    fn player_vehicle_id_in_dim(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        dim: &str,
        key: PlayerKey,
    ) -> Option<u32> {
        let store = if lp.common.lv.dim().id() == dim {
            &lp.common.lv.store
        } else {
            &self.server.levels.0.home_of(dim)?.common.store
        };
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let body = players.current_player_body(key)?;
        let vehicle = store.riding().vehicle_of(ServerOccupant::Player(body))?;
        store.base(vehicle.entity_key()?).map(|base| base.id.get())
    }
    /// The vehicles the other players in level `dim` ride, all but the
    /// guest `but` (`Entity.hasExactlyOnePlayerPassenger`); `host` adds the
    /// host's own player, in the level in place.
    pub(in crate::game::server_side) fn ridden_by_others(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        guests: &[sunrise_sim::lan::guest::Guest],
        dim: &str,
        but: Option<u128>,
        host: bool,
    ) -> Vec<u32> {
        let store = if lp.common.lv.dim().id() == dim {
            Some(&lp.common.lv.store)
        } else {
            self.server
                .levels
                .0
                .home_of(dim)
                .map(|level| &level.common.store)
        };
        let Some(store) = store else {
            return Vec::new();
        };
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let mut others: Vec<u32> = guests
            .iter()
            .filter(|g| g.placed && g.dimension == dim && Some(g.uuid) != but)
            .filter_map(|g| {
                let body = players.current_player_body(g.player)?;
                let vehicle = store.riding().vehicle_of(ServerOccupant::Player(body))?;
                store.base(vehicle.entity_key()?).map(|base| base.id.get())
            })
            .collect();
        if host && super::Dim::try_from_id(dim) == Some(lp.common.lv.dim()) {
            let host_vehicle = if self.server.players.actor().is_none() {
                self.server_acting_vehicle_id(lp)
            } else {
                self.server_player_vehicle_id(lp, PlayerKey::CONSOLE)
            };
            others.extend(host_vehicle);
        }
        others
    }
    /// Runs `f` in the loaded level `dim` names; `None`, logged, when it cannot be entered.
    fn in_dimension<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: &str,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> Option<R>,
    ) -> Option<R> {
        let entered =
            match super::Dim::try_from_id(dim).and_then(|dim| LevelId::loaded(lp, self, dim)) {
                Some(id) => self.run_in_level(lp, id, f),
                None => Err(NotEntered::Stale),
            };
        entered.unwrap_or_else(|error| {
            log::error!("could not enter {dim}: {error}");
            None
        })
    }
    /// `ServerPlayer.saveParentVehicle` of a player riding `vehicle` in level
    /// `dim`, put in place for it if need be; with `remove`, the vehicle tree
    /// leaves the world with the player (`PlayerList.remove`).
    pub(in crate::game::server_side) fn parent_vehicle_in(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: &str,
        vehicle: Option<u32>,
        others: &[u32],
        remove: bool,
    ) -> Option<(sunrise_core::nbt::Tag, [i32; 4])> {
        let vehicle = vehicle?;
        self.in_dimension(lp, dim, |g, lp| {
            g.snapshot_parent_vehicle(lp, vehicle, others, remove)
        })
    }
    /// `ServerPlayer.saveParentVehicle` of a guest that stays: the `RootVehicle` of its sole-player tree, read in the guest's level with the tree left in the world.
    pub(in crate::game) fn guest_root_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: PlayerKey,
        dim: &str,
    ) -> Option<sunrise_core::nbt::Tag> {
        let body = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
            .current_player_body(key)?;
        self.player_vehicle_id_in_dim(lp, dim, key)?;
        self.in_dimension(lp, dim, |g, lp| g.ride_root_vehicle(lp, body))
            .map(|(tag, _)| tag)
    }
    /// `PlayerList.remove` in the vehicle's level: the sole-player tree's `RootVehicle`, its persisted owner moved to player `uuid`'s file after the dismount settled it, then the tree leaves the world.
    fn capture_logout_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        guest_key: PlayerKey,
        uuid: u128,
        player_body: sunrise_sim::lan::player_record::PlayerBody,
    ) -> Option<(sunrise_core::nbt::Tag, [i32; 4])> {
        let me = ServerOccupant::Player(player_body);
        let root_occ = lp.common.lv.store.riding().root_of(me);
        if root_occ == me
            || lp
                .common
                .lv
                .store
                .riding()
                .count_player_passengers(root_occ, |o| o.player().is_some())
                != 1
        {
            let _ = self.stop_player_riding(lp, guest_key, true);
            return None;
        }
        let root_key = root_occ.entity_key()?;
        let (root_id, root_uuid, chunk) = {
            let base = lp.common.lv.store.base(root_key)?;
            let at = base.position();
            (
                base.id.get(),
                base.uuid,
                ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4),
            )
        };
        let nodes = collect_vehicle_tree_nodes(&lp.common.lv.store, root_key);
        let (tag, attach) = self.ride_root_vehicle(lp, player_body)?;
        let _ = self.stop_player_riding(lp, guest_key, true);
        if tag.get("Entity").is_some()
            && let Some(ownership) = self
                .server
                .session
                .0
                .root()
                .ok()
                .and_then(|root| root.ownership().cloned())
        {
            crate::game::server_side::entity_io::move_vehicle_owner(
                &ownership,
                lp.common.lv.dim().id(),
                root_uuid,
                nodes,
                sunrise_sim::save::ownership::SaveFile::Player(playerdata::uuid_ints(uuid)),
                crate::game::server_side::entity_io::ChunkSource {
                    save: &lp.lv.save.0,
                    chunk,
                },
            );
        }
        self.remove_vehicle_tree(lp, root_id);
        Some((tag, attach))
    }

    /// `PlayerList.remove` of a leaving guest: its sole-player vehicle tree becomes the file's `RootVehicle` and leaves the world.
    pub(in crate::game::server_side) fn take_parent_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        guest: &mut sunrise_sim::lan::guest::Guest,
    ) {
        // An interrupted player's file is not written, so the vehicle stays in the world.
        if self.server.crash_save.excludes(guest.conn) || !guest.placed {
            return;
        }
        let Some(player_body) = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
            .current_player_body(guest.player)
        else {
            return;
        };
        if self
            .player_vehicle_id_in_dim(lp, &guest.dimension, guest.player)
            .is_none()
        {
            return;
        }
        let (key, uuid) = (guest.player, guest.uuid);
        let Some((tag, attach)) = self.in_dimension(lp, &guest.dimension, |g, lp| {
            g.capture_logout_vehicle(lp, key, uuid, player_body)
        }) else {
            return;
        };
        let mut records =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let (_, body, progress, _) = records
            .all(guest.player)
            .expect("a leaving guest has a record");
        let saved = progress
            .data
            .persistent
            .get_or_insert_with(|| sunrise_core::nbt::Tag::Compound(Default::default()));
        if let sunrise_core::nbt::Tag::Compound(p) = saved {
            p.insert("RootVehicle".into(), tag);
        }
        body.carry.saved_vehicle = Some(attach);
    }

    /// The guest's file no longer names a vehicle to ride: its `RootVehicle` and pending attach go.
    fn forget_guest_saved_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) {
        let mut records =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let (_, body, progress, _) = records.all(key).expect("a waiting guest has a record");
        if let Some(sunrise_core::nbt::Tag::Compound(p)) = &mut progress.data.persistent {
            p.remove(&"RootVehicle".into());
        }
        body.carry.saved_vehicle = None;
    }
    /// `ServerPlayer.loadAndSpawnParentVehicle`: a guest whose file names the
    /// vehicle it rode rides it again, once the vehicle is in the world.
    pub(in crate::game::server_side) fn restore_guest_vehicles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let waiting: Vec<(usize, [i32; 4])> = host
            .hub
            .guests
            .iter()
            .enumerate()
            .filter_map(|(i, g)| {
                let body = players
                    .body_view(g.player)
                    .expect("a listed guest has a record");
                Some((i, body.carry.saved_vehicle?))
            })
            .filter(|(i, _)| {
                let g = &host.hub.guests[*i];
                let body = players
                    .body_view(g.player)
                    .expect("a listed guest has a record");
                let position = body.body.position();
                let chunk = (
                    (position[0].floor() as i32).div_euclid(16),
                    (position[2].floor() as i32).div_euclid(16),
                );
                g.placed
                    && self.server_player_vehicle_id(lp, g.player).is_none()
                    && g.dimension == lp.common.lv.dim().id()
                    && g.sent_chunks.contains(&chunk)
            })
            .collect();
        for (i, uuid) in waiting {
            let Some(host) = self.server.lan.as_ref() else {
                return;
            };
            let key = host.hub.guests[i].player;
            let guest_uuid = host.hub.guests[i].uuid;
            let raw = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
                .progress_view(key)
                .expect("a waiting guest has a record")
                .data
                .persistent
                .clone();
            if self.saved_vehicle_stale(playerdata::uuid_ints(guest_uuid), raw.as_ref()) {
                self.forget_guest_saved_vehicle(lp, key);
                continue;
            }
            let Some(id) = self.restore_saved_vehicle(lp, uuid, raw.as_ref()) else {
                self.settle_saved_vehicle_owner(lp, raw.as_ref());
                continue;
            };
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            host.hub.guests.update(i, |g| {
                // Pair the stationary restored entities before their passenger packet.
                g.moved = true;
            });
            self.forget_guest_saved_vehicle(lp, key);
            let rider = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
                .current_player_body(key);
            if let (Some(rider), Some(vehicle)) = (rider, mod_api::EntityId::new(id)) {
                let _ = self.start_riding_actor(
                    lp,
                    crate::game::server_side::actors::ActorRef::Player(rider),
                    crate::game::server_side::actors::ActorRef::Entity(vehicle),
                    true,
                    crate::game::server_side::ride_transitions::RideCause::Load,
                );
            }
            self.settle_saved_vehicle_owner(lp, raw.as_ref());
        }
    }
    /// The file name of a player's advancements and statistics: an
    /// integrated server's owner keeps single player's.
    pub(in crate::game::server_side) fn records_uuid(
        &self,
        host: &LanHost,
        uuid: u128,
    ) -> Option<[i32; 4]> {
        if host.owner.as_ref().is_some_and(|o| o.uuid == uuid) {
            self.common.level.player_uuid
        } else {
            Some(playerdata::uuid_ints(uuid))
        }
    }
    /// `PlayerList.saveAll`: statistics belong to each connected player's
    /// live record, independently of the dirty entries sent to their client.
    pub fn save_connected_guest_statistics(&self, host: &LanHost) {
        let Ok(root) = self.server.session.0.root() else {
            return;
        };
        for guest in &host.hub.guests {
            if !guest.joined() || guest.released || self.server.crash_save.excludes(guest.conn) {
                continue;
            }
            let Some(uuid) = self.records_uuid(host, guest.uuid) else {
                continue;
            };
            if let Some(play) = self.server.players.get(guest.player)
                && let Err(error) = advancement_records::write_player_json(
                    root,
                    advancement_records::RecordDir::Stats,
                    uuid,
                    &play.common.stats.to_json(),
                )
            {
                log::warn!("Sunrise: {error}");
            }
        }
    }

    /// The advancements and statistics files of a held arrival, before it is placed
    /// (`player-confirm`): each through a new file, synced and renamed into place
    /// (`save::write_durable`), so the reply's `ok` means both are on the disk whole.
    pub(in crate::game::server_side) fn write_arrival_records(
        &self,
        host: &LanHost,
        guest: &sunrise_sim::lan::guest::Guest,
    ) -> std::result::Result<(), String> {
        if self.common.adv.tree.list.is_empty() {
            return Ok(());
        }
        let Some(uuid) = self.records_uuid(host, guest.uuid) else {
            return Ok(());
        };
        let root = self.server.session.0.root().map_err(|e| e.to_string())?;
        let Some(play) = self.server.players.get(guest.player) else {
            return Err(format!("{} has no player record", guest.name));
        };
        advancement_records::write_player_json(
            root,
            advancement_records::RecordDir::Advancements,
            uuid,
            &play
                .common
                .adv_progress
                .to_ordered_json(&self.common.adv.tree, sunrise_world::DATA_VERSION),
        )?;
        advancement_records::write_player_json(
            root,
            advancement_records::RecordDir::Stats,
            uuid,
            &play.common.stats.to_json(),
        )?;
        Ok(())
    }
    /// `PlayerAdvancements.load` and `ServerStatsCounter.parseLocal` of a
    /// network player who joined; every statistic goes out on the first
    /// request (`PlayerList.placeNewPlayer`'s `markAllDirty`).
    pub(in crate::game::server_side) fn load_guest_records(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some((uuid, name)) = host
            .hub
            .guest(conn)
            .and_then(|g| Some((self.records_uuid(host, g.uuid)?, g.name.clone())))
        else {
            return;
        };
        let tree = self.advancement_tree();
        let root = self.server.session.0.root().ok().cloned();
        let saved = root.as_ref().and_then(|root| {
            advancement_records::read_player_json(
                root,
                advancement_records::RecordDir::Advancements,
                uuid,
            )
        });
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        if let Some(json) = saved {
            let mut progress = sunrise_sim::advancements::Progress::from_json(&json);
            // PlayerAdvancements.applyFrom: advancements this server lacks are dropped.
            progress
                .criteria
                .retain(|id, _| tree.by_id.contains_key(id));
            let key = Players::key_of(host, conn).expect("a joined guest has a record key");
            let mut records =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            let parts = records
                .progress_parts(key)
                .expect("a joined guest has a record");
            *parts.advancements = progress;
            parts.data.disk_loaded = true;
        }
        // PlayerList.getPlayerStats: locateStatsFile moves an old name-based file first.
        let located = root
            .as_ref()
            .and_then(|root| advancement_records::read_located_stats(root, uuid, &name));
        let mut stats =
            sunrise_gameplay_common::stats::Stats::from_json(&located.unwrap_or_default());
        stats.mark_all_dirty();
        if let Some(play) = self.server.players.by_conn_mut(host, conn) {
            play.common.stats = stats;
        }
    }
    /// The integrated server's owner into the world's player, for `Level::write`.
    /// Returns the owner's uuid and name when they were stored.
    pub fn store_owner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<(u128, String)> {
        let uuid = self
            .server
            .lan
            .as_ref()
            .and_then(|h| h.owner.as_ref())?
            .uuid;
        let (conn, riding, dim, others) = self.server.lan.as_ref().and_then(|h| {
            let g = h.hub.online_players().find(|g| {
                g.uuid == uuid && !g.released && !self.server.crash_save.excludes(g.conn)
            })?;
            let others = self.ridden_by_others(lp, &h.hub.guests, &g.dimension, Some(uuid), true);
            let riding = self.player_vehicle_id_in_dim(lp, &g.dimension, g.player);
            Some((g.conn, riding, g.dimension.clone(), others))
        })?;
        // The vehicle the owner rides (`ServerPlayer.saveParentVehicle`).
        let vehicle = self
            .parent_vehicle_in(lp, &dim, riding, &others, false)
            .map(|(tag, _)| tag);
        let encode_context = self.attachment_codec_context(lp);
        let host = self.server.lan.take()?;
        let mut stored = None;
        if let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn) {
            let key = host.hub.guests[i].player;
            let records =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            let (player, body, progress, mode) =
                records.all_view(key).expect("a stored guest has a record");
            playerdata::store_with_context(
                &host.hub.guests[i],
                player,
                body,
                progress,
                mode,
                &mut self.common.level,
                vehicle,
                encode_context.as_ref(),
            );
            let g = &host.hub.guests[i];
            self.save_guest_records(&host, g);
            stored = Some(g.name.clone());
        }
        self.server.lan = Some(host);
        stored.map(|name| (uuid, name))
    }

    /// The world's default game mode (`defaultgamemode`).
    pub(in crate::game) fn set_default_game_mode(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mode: i32,
    ) {
        self.common.level.game_mode = mode;
        self.common.level.creative = mode == 1;
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.config.default_game_mode = mode;
            // `setWorldGameType` and `DefaultGameModeCommands.setMode`: a
            // world that forces its mode puts the guests online in it.
            enforce_guest_game_mode(
                host,
                &lp.common.lv.world,
                self.common.collision,
                &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
            );
        }
    }

    /// Apply the default mode to connected players when forcing it is enabled.
    pub(in crate::game::server_side) fn set_force_game_mode(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        force: bool,
    ) {
        if let Some(host) = self.server.lan.as_mut() {
            host.settings.force_game_mode = force;
            host.hub.config.force_game_mode = force;
            enforce_guest_game_mode(
                host,
                &lp.common.lv.world,
                self.common.collision,
                &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
            );
        }
    }

    /// Update the live view distance used for player chunk tracking.
    pub(in crate::game) fn set_view_distance(&mut self, distance: i32) -> bool {
        if !self.is_logical_server() {
            return false;
        }
        let Some(host) = self.server.lan.as_mut() else {
            return false;
        };
        host.hub.set_view_distance(distance);
        self.server.settings.render_distance =
            sunrise_sim::lan::hub::effective_view_distance(distance);
        true
    }

    /// Update the live spawn-protection radius.
    pub fn set_spawn_protection(&mut self, radius: i32) {
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.spawn_protection = radius;
        }
    }

    /// Update the live simulation distance sent to player clients.
    pub(in crate::game) fn set_simulation_distance(&mut self, distance: i32) -> bool {
        if !self.is_logical_server() {
            return false;
        }
        let Some(host) = self.server.lan.as_mut() else {
            return false;
        };
        host.hub.set_simulation_distance(distance);
        self.server.settings.simulation_distance = distance;
        true
    }

    /// Update the live entity tracking range percentage.
    pub(in crate::game::server_side) fn set_entity_broadcast_range_percentage(
        &mut self,
        percentage: i32,
    ) {
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.entity_range_percent = percentage;
        }
    }

    /// Update the live movement check's flight policy.
    pub(in crate::game::server_side) fn set_allow_flight(&mut self, allow: bool) {
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.config.allow_flight = allow;
        }
    }

    /// Update whether status responses include online player names.
    pub(in crate::game::server_side) fn set_hide_online_players(&mut self, hide: bool) {
        if let Some(host) = self.server.lan.as_ref() {
            host.hub.lan.shared.set_hide_online_players(hide);
        }
    }

    /// Update whether the server answers connection status requests.
    pub(in crate::game::server_side) fn set_status_replies(&mut self, enable: bool) {
        if let Some(host) = self.server.lan.as_ref() {
            host.hub.lan.shared.set_enable_status(enable);
        }
    }

    /// New command access and game mode forcing settings of the open world.
    pub(in crate::game) fn lan_apply_settings(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        guest_commands: bool,
        force: bool,
    ) {
        if let Some(host) = self.server.lan.as_mut() {
            host.settings.guest_commands = guest_commands;
            host.hub.config.guest_commands = guest_commands;
        }
        self.set_force_game_mode(lp, force);
        self.resend_commands_filtered(lp);
    }

    /// `LivingEntity.updateSynchronizedMobEffectParticles` while a native mod
    /// listens to `effect_particle_modification`: the mobs and players whose
    /// effects changed since the mods were last asked (vanilla's
    /// `effectsDirty`) are asked again, and what they leave is kept and sent
    /// until the next change. An entity whose effects are gone has none
    /// (`removeEffectParticles`).
    pub(in crate::game::server_side) fn lan_effect_particles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let mut updates = Vec::new();
        for (key, m) in lp.common.lv.bodies.mobs.iter() {
            let Some(base) = lp
                .common
                .lv
                .store
                .base(key)
                .filter(|base| !base.is_removed())
            else {
                continue;
            };
            if let Some(update) = self.modified_effect_particles(
                lp,
                &host.hub,
                base.id.get(),
                m.extra.modified_effect_particles.as_ref(),
                || mob_effects(m),
                |i| mob_effect(m, &m.extra.effects[i]),
            ) {
                updates.push((key, update));
            }
        }
        let guest_count = host.hub.guests.len();
        if !updates.is_empty() {
            let mut edit = self.edit_server(lp);
            for (key, update) in &updates {
                if let Some(mut synced) = edit.synced(ServerOccupant::Entity(*key))
                    && let Some(mut view) =
                        synced.view::<sunrise_sim::store::classes_generated::LivingEntityC>()
                {
                    apply_modified_effect_particles(&mut view, update.as_ref());
                }
            }
            drop(edit);
            for (key, update) in updates {
                if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    m.extra.modified_effect_particles = update;
                }
            }
        }
        for i in 0..guest_count {
            let Some(host) = self.server.lan.as_ref() else {
                return;
            };
            let (hub, g) = (&host.hub, &host.hub.guests[i]);
            if !hub.here(lp.lv.hub_level(), g) {
                continue;
            }
            let key = g.player;
            let update = {
                let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
                let Some(progress) = players.progress_view(key) else {
                    continue;
                };
                self.modified_effect_particles(
                    lp,
                    hub,
                    g.entity_id as u32,
                    progress.data.modified_effect_particles.as_ref(),
                    || progress.effects.list.iter().map(EffectInstance::shown),
                    |i| active_effect(&progress.effects.list[i]),
                )
            };
            if let Some(update) = update {
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl)
                    .progress_parts(key)
                    .expect("a listed guest has a record")
                    .data
                    .modified_effect_particles = update;
            }
        }
    }

    /// What the living entity `entity`, with `effects` (`active` names the
    /// nth for the mods) and `kept` from the last time, keeps now: None while
    /// its effects are unchanged, else the mods' answers for them
    /// (`effect_particle_modification`, once per effect), or none when it has
    /// no effects.
    pub(in crate::game::server_side) fn modified_effect_particles<
        I: Iterator<Item = ShownEffect>,
    >(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        hub: &Hub,
        entity: u32,
        kept: Option<&ModifiedEffectParticles>,
        effects: impl Fn() -> I,
        active: impl Fn(usize) -> mod_api::ActiveEffect,
    ) -> Option<Option<ModifiedEffectParticles>> {
        if effects().next().is_none() {
            return kept.is_some().then_some(None);
        }
        if kept.is_some_and(|k| k.computed_for(effects())) {
            return None;
        }
        // Before the world has an epoch no handle can name the entity.
        let living = (self.common.native_lifecycle.epoch())
            .zip(mod_api::EntityId::new(entity))
            .map(|(epoch, id)| {
                mod_api::LivingRef::new(mod_api::EntityRef::new(
                    epoch,
                    id,
                    mod_api::Incarnation::ENTITY,
                ))
            });
        let (particles, ambient) =
            visible_effect_particles(effects().enumerate().filter_map(|(i, e)| {
                let original = effect_particle(e.effect, e.ambient);
                let mut particle = original.clone();
                let mut visible = e.visible;
                // An effect with no particle has no registry entry to name it by.
                if let (Some(living), Some(original)) = (living, &original) {
                    self.native_effect_particle_modification(
                        lp,
                        living,
                        &active(i),
                        original,
                        &mut particle,
                        &mut visible,
                    );
                }
                visible.then(|| (e.ambient, particle.or(original)))
            }));
        let meta = hub.particle_meta(&particles, ambient);
        Some(Some(ModifiedEffectParticles::new(effects(), meta)))
    }

    /// Apply gameplay events produced while the hub handles guest packets.
    ///
    /// Both the pre-block packet phase and the normal LAN tick receive the
    /// same event stream. Keep their side effects in one place so joins,
    /// departures, chat, and queued guest commands cannot drift apart. None when a native hook's
    /// command closed the hub.
    pub fn lan_process_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        host: LanHost,
        events: impl IntoIterator<Item = HostEvent>,
        spawn: [f64; 3],
    ) -> Option<LanHost> {
        let mut events: VecDeque<HostEvent> = events.into_iter().collect();
        // The poll detached every leaver's row: each record is pending retirement before the first event runs.
        let leavers: Vec<sunrise_sim::lan::PlayerKey> = events
            .iter()
            .filter_map(|event| match event {
                HostEvent::Left(guest) => Some(guest.player),
                _ => None,
            })
            .collect();
        for key in &leavers {
            self.server.players.depart(*key);
        }
        let processed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.process_host_events(lp, host, &mut events, spawn)
        }));
        // A leaver the batch did not reach has no row, so its file is saved here before its record goes.
        let saved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.save_unreached_leavers(lp, &mut events)
        }));
        for key in leavers {
            self.retire_departing_player(lp, key);
        }
        match processed {
            Ok(host) => {
                if let Err(payload) = saved {
                    std::panic::resume_unwind(payload);
                }
                host
            }
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Saves and releases every leaver still queued after a batch that stopped early, each one even when another's save faults.
    fn save_unreached_leavers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        events: &mut VecDeque<HostEvent>,
    ) {
        let mut fault = None;
        while let Some(event) = events.pop_front() {
            let HostEvent::Left(mut guest) = event else {
                continue;
            };
            let saved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if self.server.players.get(guest.player).is_some() {
                    self.take_parent_vehicle(lp, &mut guest);
                    self.save_guest(lp, &mut guest);
                }
                self.clear_guest_book_connection(guest.conn);
                if let Some(host) = self.server.lan.as_ref() {
                    host.hub.lan.shared.finish_leave(guest.conn);
                }
            }));
            if let Err(payload) = saved {
                fault.get_or_insert(payload);
            }
        }
        if let Some(payload) = fault {
            std::panic::resume_unwind(payload);
        }
    }

    fn process_host_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        host: LanHost,
        events: &mut VecDeque<HostEvent>,
        spawn: [f64; 3],
    ) -> Option<LanHost> {
        // A slow tick's line says which event took it, and whose (`spans::note`): each event's
        // time is noted when the next one starts (an event's arm may `continue`), the last's
        // after the loop.
        let timed = sunrise_level::spans::recording_here();
        let mut previous = None;
        // The arms below borrow the hub through `self.lan` (their helpers take no host:
        // the fork's borrow shape), so the host is put back for the match and taken out
        // again on the way through.
        self.server.lan = Some(host);
        let mut timings = EventTimings::new(sunrise_level::spans::NOTE_MS);
        #[derive(Clone, Copy)]
        enum EventCategory {
            Movement,
            Gameplay,
            Session,
        }
        #[derive(Default)]
        struct EventCategorySpans {
            movement: sunrise_level::spans::SpanTotal,
            gameplay: sunrise_level::spans::SpanTotal,
            session: sunrise_level::spans::SpanTotal,
        }
        impl EventCategorySpans {
            fn add(
                &mut self,
                category: Option<EventCategory>,
                elapsed: Option<std::time::Duration>,
            ) {
                if let (Some(category), Some(elapsed)) = (category, elapsed) {
                    match category {
                        EventCategory::Movement => self.movement.add_wall(elapsed),
                        EventCategory::Gameplay => self.gameplay.add_wall(elapsed),
                        EventCategory::Session => self.session.add_wall(elapsed),
                    }
                }
            }
        }
        impl Drop for EventCategorySpans {
            fn drop(&mut self) {
                std::mem::take(&mut self.movement).record("lan_events_move");
                std::mem::take(&mut self.gameplay).record("lan_events_gameplay");
                std::mem::take(&mut self.session).record("lan_events_session");
            }
        }
        let mut category_spans = EventCategorySpans::default();
        let mut prev_category: Option<EventCategory> = None;
        while let Some(event) = events.pop_front() {
            self.flush_turn_effects(lp);
            if timed && let Some(host) = self.server.lan.as_ref() {
                let elapsed = note_event(host, previous.take(), &mut timings);
                category_spans.add(prev_category.take(), elapsed);
            }
            if timed {
                let detail = self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| self.event_detail(lp, host, &event));
                prev_category = Some(match &event {
                    HostEvent::AcceptedMove(..) | HostEvent::PlayerMove(_) => {
                        EventCategory::Movement
                    }
                    HostEvent::Packet(..) | HostEvent::RawPayload(_) => EventCategory::Gameplay,
                    _ => EventCategory::Session,
                });
                previous = Some((Instant::now(), event_kind(&event), detail));
            }
            match event {
                HostEvent::InputCredits(credits) => drop(credits),
                HostEvent::RawPayload(delivery) => {
                    self.run_payload(lp, delivery.endpoint, delivery.incoming);
                }
                HostEvent::PlayerPong { conn, id } => {
                    let Some(guest) = self.server.lan.as_ref()?.hub.guest(conn).filter(|g| {
                        g.joined() && g.participates_online() && g.play_connection_open()
                    }) else {
                        continue;
                    };
                    let Some(epoch) = self.common.native_lifecycle.epoch() else {
                        continue;
                    };
                    let Some(record) = self.server.players.record_token(guest.player) else {
                        continue;
                    };
                    let player = mod_api::__private::game::player_ref(epoch, record, guest.uuid);
                    let name = guest.name.clone();
                    self.native_player_pong(
                        lp,
                        crate::game::native_hooks::fire::PlayerPongCall {
                            player,
                            name: &name,
                            id,
                        },
                    );
                }
                event @ (HostEvent::Warn(_) | HostEvent::Error(_)) => {
                    self.lan_log_event(event);
                }
                HostEvent::ChatSubmitted {
                    message,
                    bound,
                    name,
                } => {
                    let host = self.server.lan.as_ref()?;
                    let Some((id, conn)) = host
                        .hub
                        .guests
                        .iter()
                        .find(|g| g.placed && g.participates_online() && g.uuid == message.sender)
                        .map(|g| (g.entity_id, g.conn))
                    else {
                        continue;
                    };
                    let mut message = *message;
                    let sender = message.sender;
                    let raw = message.content.clone();
                    // `PlayerChatMessage.decoratedContent`: the text as a literal.
                    let original = Text::untrusted(raw.clone());
                    let mut text = original.clone();
                    let mut cancel = false;
                    let mut replies = Vec::new();
                    let mut engine_replies = Vec::new();
                    if mod_api::__private::listened(mod_api::HookId::ServerChat)
                        && let Ok(mut api_text) = text.try_into_api()
                    {
                        self.native_server_chat(
                            lp,
                            mod_api::__private::ServerChatCall {
                                player_id: id,
                                player: sender,
                                username: &name,
                                raw_text: &raw,
                                message: &mut api_text,
                                replies: &mut replies,
                                cancel: &mut cancel,
                            },
                        );
                        // Validate all fields before applying any event writes.
                        let converted: std::result::Result<_, mod_api::text::TextFormError> =
                            (|| {
                                Ok((
                                    sunrise_sim::api_text::to_serialized_engine(&api_text)?,
                                    replies
                                        .iter()
                                        .map(sunrise_sim::api_text::to_serialized_engine)
                                        .collect::<std::result::Result<Vec<_>, _>>()?,
                                ))
                            })();
                        match converted {
                            Ok((message, answers)) => {
                                text = message;
                                engine_replies = answers;
                            }
                            Err(_) => {
                                cancel = false;
                            }
                        }
                    }
                    // The mods' replies reach the sender alone, as a
                    // command's do, before the message (if any) goes out.
                    if !engine_replies.is_empty() {
                        let host = self.server.lan.as_ref()?;
                        for line in engine_replies {
                            host.hub.send_to(
                                conn,
                                &C::SystemChat(play::SystemChat {
                                    content: sunrise_sim::lan::data::component_nbt(
                                        &line.component(),
                                    ),
                                    overlay: false,
                                }),
                            );
                        }
                    }
                    // Canceled: stop before `detectRateSpam`.
                    if cancel {
                        continue;
                    }
                    if text != original {
                        // `withUnsignedContent`: clients show the mod's text,
                        // the signature still covers what was typed.
                        message.unsigned_content =
                            Some(sunrise_sim::lan::data::component_nbt(&text.component()));
                    }
                    let shown_name = sunrise_game_data::scoreboard::comp_text(
                        &sunrise_game_data::scoreboard::tag_to_json(&bound.name),
                    );
                    let line = Text::translate("chat.type.text", &[shown_name, text.clone()]);
                    self.lan_broadcast_chat(
                        lp,
                        (sender, &name),
                        &text.plain(),
                        line,
                        &bound,
                        super::lan_chat::ChatDelivery::Player(&message),
                    );
                    self.lan_player_chatted(sender, &raw);
                }
                HostEvent::ChatSessionStarted(update) => {
                    let host = self.server.lan.as_mut()?;
                    host.hub.broadcast(&C::PlayerInfoUpdate(*update));
                }
                HostEvent::Joined(conn, configured) => {
                    let host = self.server.lan.as_mut()?;
                    let Some(guest) = host.hub.guest(conn).filter(|g| g.play_connection_open())
                    else {
                        continue;
                    };
                    if let Some(reason) = host.hub.lan.shared.configuration_refusal(
                        conn,
                        guest.address(),
                        guest.uuid,
                        &guest.name,
                    ) {
                        host.hub.kick(conn, reason);
                        continue;
                    }
                    let incarnation = configured.as_ref().and_then(|lease| lease.session().conn());
                    let prepared = if let Some(ref lease) = configured {
                        if lease.session().closed() {
                            continue;
                        }
                        match self.acknowledged_spawn(lp, lease) {
                            Some(Ok(spawn)) => spawn,
                            Some(Err(error)) => {
                                log::warn!(
                                    "Could not prepare spawn after acknowledgement: {error}"
                                );
                                self.server.lan.as_mut()?.hub.kick(
                                    conn,
                                    sunrise_protocol::text::translatable(
                                        "multiplayer.disconnect.invalid_player_data",
                                        &[],
                                    ),
                                );
                                continue;
                            }
                            None => {
                                self.server
                                    .lan
                                    .as_mut()?
                                    .spawn_joins
                                    .push((conn, configured.unwrap()));
                                continue;
                            }
                        }
                    } else {
                        None
                    };
                    // The mods may refuse the login before the player is placed.
                    if let Some((uuid, name)) = self
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .map(|g| (g.uuid, g.name.clone()))
                    {
                        let mut cancel = false;
                        let mut reason = None;
                        self.native_player_login(lp, uuid, &name, &mut cancel, &mut reason);
                        if cancel {
                            let reason = match reason {
                                Some(text) => {
                                    sunrise_sim::lan::data::component_nbt(&text.component())
                                }
                                None => sunrise_protocol::text::translatable(
                                    "multiplayer.disconnect.generic",
                                    &[],
                                ),
                            };
                            let host = self.server.lan.as_mut()?;
                            host.hub.kick(conn, reason);
                            continue;
                        }
                    }
                    let host = self.server.lan.as_mut()?;
                    // PlayerList.placeNewPlayer: the name the user cache knew,
                    // before it learns this one, for a renamed player's join line.
                    let mut renamed = None;
                    if self.common.options.execution_role.is_dedicated_server()
                        && let Some((uuid, name)) =
                            host.hub.guest(conn).map(|g| (g.uuid, g.name.clone()))
                        && let Some(old) = self
                            .server
                            .user_cache
                            .as_mut()
                            .and_then(|c| c.get_by_id(uuid))
                    {
                        if !old.name.eq_ignore_ascii_case(&name) {
                            renamed = Some(old.name.clone());
                        }
                        host.hub.former_names.insert(uuid, old.name);
                    }
                    self.lan_guest_joined_with(lp, conn, incarnation, spawn, prepared);
                    let host = self.server.lan.as_ref()?;
                    let guest = host.hub.guest(conn);
                    publish_registrations(&super::cauldron_interactions::snapshot(), guest);
                    // PlayerList.placeNewPlayer remembers the joined identity on either server.
                    if let (Some(cache), Some(g)) =
                        (self.server.user_cache.as_mut(), guest.filter(|g| g.placed))
                    {
                        cache.add(sunrise_server_files::user_lists::NameAndId {
                            id: g.uuid,
                            name: g.name.clone(),
                        });
                    }
                    if self.common.is_dedicated_server()
                        && let Some(g) = guest
                    {
                        super::dedicated::events::record(
                            "join",
                            &g.name,
                            g.uuid,
                            serde_json::json!({ "address": g.ip_address() }),
                        );
                        let [x, y, z] =
                            ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
                                .body_view(g.player)
                                .expect("a joined guest has a record")
                                .body
                                .position();
                        super::dedicated::log(
                            "INFO",
                            &format!(
                                "{}[/{}] logged in with entity id {} at ({}, {}, {})",
                                g.name,
                                g.address(),
                                g.entity_id,
                                sunrise_core::java_number::double_to_string(x),
                                sunrise_core::java_number::double_to_string(y),
                                sunrise_core::java_number::double_to_string(z)
                            ),
                        );
                        // A held player is not announced: it is not in the world yet.
                        if g.held {
                            super::dedicated::log(
                                "INFO",
                                &sunrise_sim::lan::arrivals::held_line(&g.name),
                            );
                        } else if let Some(old) = renamed {
                            let line = Text::translate(
                                "multiplayer.player.joined.renamed",
                                &[Text::literal(g.name.clone()), Text::literal(old)],
                            );
                            super::dedicated::log(
                                "INFO",
                                &format!("System chat: {}", line.plain()),
                            );
                        } else {
                            super::dedicated::log(
                                "INFO",
                                &format!("System chat: {} joined the game", g.name),
                            );
                        }
                    }
                    if let Some((uuid, name)) = self
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .filter(|g| g.placed)
                        .map(|g| (g.uuid, g.name.clone()))
                    {
                        self.announce_login(lp, uuid, &name);
                    }
                }
                HostEvent::Left(guest) => {
                    let key = guest.player;
                    let left = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        self.depart_guest(lp, guest)
                    }));
                    self.retire_departing_player(lp, key);
                    match left {
                        Ok(Some(())) => {}
                        Ok(None) => return None,
                        Err(payload) => std::panic::resume_unwind(payload),
                    }
                }
                HostEvent::CloseInvalidContainer {
                    conn,
                    window,
                    generation,
                } => {
                    self.close_guest_window(lp, conn, window, generation, true);
                }
                HostEvent::Flight { conn, flying } => {
                    self.lan_flight_toggled(lp, conn, flying);
                }
                HostEvent::Sneak { conn, sneaking } => {
                    if !mod_api::__private::listened(mod_api::HookId::PlayerToggleSneak) {
                        continue;
                    }
                    if let Some(g) = self
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                    {
                        let (uuid, name) = (g.uuid, g.name.clone());
                        self.as_player(lp, conn, |game, lp| {
                            game.native_player_toggle_sneak(lp, uuid, &name, sneaking);
                        });
                    }
                }
                HostEvent::Kicked {
                    conn,
                    player,
                    name,
                    reason,
                } => {
                    if !mod_api::__private::listened(mod_api::HookId::PlayerKicked) {
                        continue;
                    }
                    // The same poll can have removed the guest (their `Left`): the mods hear the
                    // kick anyway, without the guest's state swapped in.
                    if self
                        .server
                        .lan
                        .as_ref()
                        .is_some_and(|host| host.hub.guest(conn).is_some())
                    {
                        self.as_player(lp, conn, |game, lp| {
                            game.native_player_kicked(lp, player, &name, &reason);
                        });
                    } else {
                        self.native_player_kicked(lp, player, &name, &reason);
                    }
                }
                HostEvent::PlayerMove(conn) => self.lan_player_move(lp, conn),
                HostEvent::Input { conn, flags } => {
                    if !mod_api::__private::listened(mod_api::HookId::PlayerInput) {
                        continue;
                    }
                    if let Some(g) = self
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                    {
                        let (uuid, name) = (g.uuid, g.name.clone());
                        self.as_player(lp, conn, |game, lp| {
                            game.native_player_input(lp, uuid, &name, flags);
                        });
                    }
                }
                HostEvent::ClientInformation(conn, old, new) => {
                    if let Some(g) = self
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                    {
                        let (uuid, entity_id, name) = (g.uuid, g.entity_id, g.name.clone());
                        // The packet's raw ids become the enums once, here.
                        let old = client_info(&old);
                        let new = client_info(&new);
                        self.native_client_information_updated(
                            lp, uuid, entity_id, &name, &old, &new,
                        );
                    }
                }
                HostEvent::PlayerLoaded(conn) => {
                    if let Some(g) = self
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                    {
                        let (uuid, name) = (g.uuid, g.name.clone());
                        self.native_player_client_loaded_world(lp, uuid, &name);
                    }
                }
                HostEvent::RecipeBookSettings {
                    conn,
                    book,
                    open,
                    filtering,
                } => {
                    if let Some(g) = self
                        .server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                    {
                        let (uuid, name) = (g.uuid, g.name.clone());
                        self.notify_vanilla_book_settings(lp, uuid, &name, book, open, filtering);
                    }
                }
                HostEvent::Packet(conn, packet) => {
                    self.lan_guest_packet(lp, conn, *packet);
                    if self
                        .server
                        .lan
                        .as_ref()
                        .is_some_and(|host| !host.commands.is_empty())
                    {
                        self.run_guest_commands(lp);
                    }
                }
                HostEvent::AcceptedMove(conn, movement) => {
                    self.guest_accepted_move(lp, conn, movement);
                }
            }
        }
        self.flush_turn_effects(lp);
        if timed && let Some(host) = self.server.lan.as_ref() {
            let elapsed = note_event(host, previous, &mut timings);
            category_spans.add(prev_category.take(), elapsed);
            for burst in timings.bursts() {
                sunrise_level::spans::note(burst.ms, || describe_burst(host, &burst));
            }
        }
        #[cfg(test)]
        if DROP_LAN_IN_TICK.with(|drop_once| drop_once.replace(false)) {
            let _ = self.server.lan.take();
        }
        self.server.lan.take()
    }

    /// `MinecraftServer.processQueuedPackets` once per server tick before any level: poll, each connection's packets in its own level, then handshakes and configuration; joins land in the turn's level.
    pub fn tick_lan_ingress(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let _rng = crate::rng_count::guard_consumer(crate::rng_count::Consumer::LanPackets);
        let Some(mut host) = self.server.lan.take() else {
            return;
        };
        let configuration_requests = host.hub.lan.configuration_requests().collect::<Vec<_>>();
        let handoffs = host.hub.lan.take_handoffs();
        let login_profiles = host.hub.lan.login_profile_requests().collect::<Vec<_>>();
        let spawn = self.world_spawn_position();
        let back = {
            let mut solids = std::mem::take(&mut host.hub.move_solids);
            sunrise_level::spans::time("lan_move_solids", || {
                self.fill_move_solids(lp, &mut solids, !host.hub.guests.is_empty());
            });
            host.hub.move_solids = solids;
            let events = {
                let clock_rate = self.network_clock_rate();
                let mut ctx = TickCtx {
                    level: lp.lv.hub_level(),
                    sea_level: lp
                        .common
                        .lv
                        .end
                        .locator()
                        .map_or(63, |terrain| terrain.sea_level()),
                    world: &mut lp.common.lv.world,
                    next_entity: &mut self.server.next_entity,
                    game_time: self.common.level_data.game_time,
                    spawn,
                    spawn_angle: self.common.level.world_spawn_angle,
                    spawn_dimension: sunrise_gameplay_common::game::Dim::of_world_spawn(
                        &self.common.level,
                    )
                    .id(),
                    difficulty: i32::from(self.common.ui.difficulty),
                    difficulty_locked: self.common.level.difficulty_locked,
                    clock_rate,
                    tick_rate: self.common.clock.rate(),
                    tick_frozen: self.common.clock.frozen(),
                    tick_steps: self.common.clock.step_state(),
                    collision: Some(self.common.collision),
                    border: &lp.common.lv.border,
                    streaming: Some(&lp.lv.streaming),
                    ticking: Some(lp.lv.chunk_ticking.tickets.levels()),
                };
                host.hub.movement_checks = (
                    self.common
                        .ui
                        .rules
                        .bool_at(sunrise_game_data::gamerules::vanilla::PLAYER_MOVEMENT_CHECK),
                    self.common
                        .ui
                        .rules
                        .bool_at(sunrise_game_data::gamerules::vanilla::ELYTRA_MOVEMENT_CHECK),
                );
                Self::sync_hub_mod_flags(&mut host.hub);
                let mut events = sunrise_level::spans::time("lan_poll", || {
                    host.hub.poll(&mut ctx, &mut self.server.players)
                });
                events.extend(
                    host.spawn_joins
                        .drain(..)
                        .map(|(conn, lease)| HostEvent::Joined(conn, Some(lease))),
                );
                host.hub.begin_ingress();
                let riding = lp.common.lv.store.riding();
                events.extend(sunrise_level::spans::time("lan_drain", || {
                    host.hub
                        .drain_packets(&mut ctx, &mut self.server.players, riding)
                }));
                events
            };
            self.drain_raw_turns(lp, host, events, spawn)
        };
        let Some(mut host) = back else {
            return;
        };
        if !host.quiet.is_empty() {
            self.server.lan = Some(host);
            sunrise_level::spans::time("lan_quiet_commands", || self.run_quiet_commands(lp));
            host = self
                .server
                .lan
                .take()
                .expect("the hub is back after the quiet commands");
        }
        if !host.hub.native_advancement_grants.is_empty() {
            self.server.lan = Some(host);
            sunrise_level::spans::time("lan_advancement_grants", || {
                self.run_native_advancement_grants(lp)
            });
            host = self
                .server
                .lan
                .take()
                .expect("the hub is back after the advancement grants");
        }
        if !host.hub.native_menu_events.is_empty() {
            self.server.lan = Some(host);
            sunrise_level::spans::time("lan_menu_events", || self.run_native_menu_events(lp));
            host = self
                .server
                .lan
                .take()
                .expect("the hub is back after the menu events");
        }
        if host.hub.packets_paused() {
            log::error!("this tick's packet pass stopped before every connection was handled");
        }
        self.server.lan = Some(host);
        self.tick_lan_player_handshakes(lp, handoffs);
        for request in login_profiles {
            self.answer_login_profile(lp, request);
        }
        sunrise_level::spans::time("lan_configuration_tasks", || {
            self.tick_lan_configuration_tasks(lp, configuration_requests)
        });
    }

    /// `player_login_profile` for one admitted login: the mods' list when the packet can carry
    /// it, else the login's own, sent back to its connection.
    pub fn answer_login_profile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        request: lan::login_profile::LoginProfileRequest,
    ) {
        use sunrise_core::profile::AccountProperty;
        let lan::login_profile::LoginProfileRequest {
            uuid,
            name,
            properties,
            reply,
        } = request;
        let mut edited: Vec<_> = properties
            .iter()
            .map(|property| mod_api::AccountProfileProperty {
                name: property.name.clone(),
                value: property.value.clone(),
                signature: property.signature.clone(),
            })
            .collect();
        self.native_player_login_profile(lp, uuid, &name, &mut edited);
        let edited: Vec<_> = edited
            .into_iter()
            .map(|property| AccountProperty {
                name: property.name,
                value: property.value,
                signature: property.signature,
            })
            .collect();
        let chosen = if lan::login_profile::properties_fit(&edited) {
            edited
        } else {
            log::warn!(
                "player_login_profile: the properties for {name} don't fit the login packet; \
                 keeping the login's own"
            );
            properties
        };
        // A connection that closed meanwhile no longer waits.
        let _ = reply.send(chosen);
    }

    pub(in crate::game::server_side) fn tick_lan_player_handshakes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        handoffs: Vec<lan::Handoff>,
    ) {
        for mut handoff in handoffs {
            let peer_ip = handoff.peer_ip.map(|ip| ip.to_string());
            let mut cancel = false;
            let mut reason = None;
            self.native_player_handshake(
                lp,
                &mut handoff.intention.host,
                handoff.intention.port,
                handoff.intention.protocol,
                peer_ip.as_deref(),
                &mut cancel,
                &mut reason,
            );
            let refusal = cancel.then(|| {
                // The reason is checked once more where it becomes the packet's JSON.
                let reason = reason.and_then(|text| {
                    let json = sunrise_sim::api_text::to_serialized_engine(&text)
                        .map_err(|error| error.to_string())
                        .and_then(|text| {
                            lan::conn::login_disconnect_json(&text.component_view())
                                .ok_or_else(|| "too long for a login disconnect".to_owned())
                        });
                    json.inspect_err(|error| {
                        log::warn!("player_handshake disconnect reason refused: {error}");
                    })
                    .ok()
                });
                reason.unwrap_or_else(|| {
                    lan::conn::component_json(&sunrise_protocol::text::translatable(
                        "multiplayer.disconnect.generic",
                        &[],
                    ))
                })
            });
            handoff.answer(refusal);
        }
    }

    /// `ServerChunkCache.tick`'s broadcast, where ServerLevel.tick runs it:
    /// after the scheduled and random ticks, before the block events, so the
    /// players get the blocks as they are then. What the tick writes from
    /// there on goes out with the next tick's.
    pub fn lan_broadcast_changes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<usize> {
        if let Some(host) = self.server.lan.as_mut() {
            let level = lp.lv.hub_level();
            host.hub.broadcast_changes(level, &mut lp.common.lv.world);
        }
        let sent = lp.common.lv.world.block_log.as_ref().map(Vec::len);
        lp.lv.lan_queues.blocks_sent = sent;
        sent
    }

    /// `ChunkMap.tick`: update views, prune retired K9 aux state, then the entity pass before the entities tick.
    pub(crate) fn tick_chunk_map(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let Some(host) = self.server.lan.as_mut() else {
            lp.common.lv.store.drain_tracker_stream().for_each(drop);
            lp.common
                .lv
                .store
                .notices_mut()
                .drain_released()
                .for_each(drop);
            return;
        };
        let level = lp.lv.hub_level();
        host.chunk_map_entry = Some(level);
        let ticking = lp.lv.chunk_ticking.tickets.levels();
        host.hub.update_views(
            level,
            &lp.common.lv.world,
            Some(&lp.lv.streaming),
            Some(&ticking),
            &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
        );
        if lp.common.lv.store.level_at_rest().is_none() {
            log::error!(
                "the scheduled entity pass of {} found its store mid-edit: its changes wait for the next pass",
                lp.common.lv.dim().id()
            );
            return;
        }
        self.lan_chunk_map_entities(lp);
    }

    /// `ChunkMap.tick`'s entity pass, its packets in the viewers' outboxes before `Step::Entities`; `tick_lan` then skips it.
    fn lan_chunk_map_entities(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.lan_deliver_arrivals(lp);
        if self.lan_prepare_track_pass(lp) {
            self.lan_track_entities(lp, TrackPhase::Scheduled);
        }
        self.lan_finish_track_pass(lp);
    }

    /// Readies the level's K9 pass while guests or tracked rows exist (true): transient attributes, riders, the vehicle players' own passengers, the integrated range scale and the mods' effect particles; otherwise drains the idle stream.
    fn lan_prepare_track_pass(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> bool {
        let Some(host) = self.server.lan.as_mut() else {
            return false;
        };
        if host.hub.guests.is_empty() && lp.common.lv.store.tracker().is_empty() {
            lp.common.lv.store.drain_tracker_stream().for_each(drop);
            return false;
        }
        self.sync_level_mob_transient_attributes(lp);
        let console_rider = self.console_rider_body(lp);
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.console_rider = console_rider;
        }
        self.tell_vehicle_players_wire(lp);
        let Some(host) = self.server.lan.as_mut() else {
            return false;
        };
        // IntegratedServer.getScaledTrackingDistance scales an integrated host's range; a dedicated one keeps its percentage.
        if host.hub.config.integrated {
            let scale = self.server.serving.as_ref().map_or(
                self.server.settings.entity_distance,
                super::integrated::Serving::entity_distance,
            );
            host.hub.entity_range_percent = sunrise_core::jmath::round_f64(scale * 100.0) as i32;
        }
        if mod_api::__private::listened(mod_api::HookId::EffectParticleModification) {
            self.lan_effect_particles(lp);
        }
        true
    }

    /// An entity that left the level since the last pass (a snowball that hit) is dropped by the tracker: its event goes out first, as `Level.broadcastEntityEvent` precedes the discard.
    fn lan_flush_gone_entity_events(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let level = lp.lv.hub_level();
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let (gone, later) = partition_lan_entity_events(
            std::mem::take(&mut lp.lv.lan_queues.entity_events),
            lp.common
                .lv
                .store
                .iter_live_bases()
                .map(|(_, base)| base.id.get() as i32),
        );
        lp.lv.lan_queues.entity_events = later;
        for (id, event) in gone {
            host.hub.entity_event(level, id, event);
        }
    }

    /// After a K9 pass: the mods told of its starts and stops of tracking at each one's packet (#4522), then what it still kept sent.
    fn lan_finish_track_pass(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.run_native_tracking(lp);
        let level = lp.lv.hub_level();
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.finish_tracking_pass(
                level,
                &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
            );
        }
    }

    /// `ChunkMap.tick`'s K9 entity pass with `phase` over the live world (the hub refreshes the guests' live metadata in it); a store mid-edit leaves its sync requests, dirt and cart steps for the next pass.
    fn lan_track_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        phase: TrackPhase,
    ) {
        let level = lp.lv.hub_level();
        let Some(rest) = lp.common.lv.store.level_at_rest() else {
            log::error!(
                "the entity pass of {} found its store mid-edit: its changes wait for the next pass",
                lp.common.lv.dim().id()
            );
            return;
        };
        let Some(inputs) = self.lan_live_inputs(lp) else {
            return;
        };
        let frame_maps = phase
            .sends_changes()
            .then(|| self.lan_frame_map_inputs(lp))
            .flatten();
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let (order, stream, io) = lp.common.lv.store.split_for_k9_pass(&rest);
        let mut live = super::lan_entities::LiveWorld::new(io, &mut lp.common.lv.bodies, inputs);
        if let Some(frame_maps) = frame_maps {
            live = live.with_frame_maps(super::maps_server::FrameMaps::new(
                &mut self.common.transactions.frames,
                &mut self.common.maps,
                frame_maps,
            ));
        }
        host.hub.track_store_level(
            level,
            lan::hub::StorePass {
                order,
                stream,
                rest: &rest,
                world: &mut live,
            },
            phase,
            &lp.common.lv.world.chunks,
            Some(&*self.common.entity_attachments),
            &mut players,
        );
        let speeds = live.finish();
        self.lan_keep_speeds(speeds);
    }

    /// Delivers the turn level's tracker stream (rows and pairings its add points admitted) after the tick's events of entities already gone, admitting first every live entity when its tracker starts and parked ones whose section became accessible; false when its store is mid-edit and they wait.
    pub(in crate::game::server_side) fn lan_deliver_arrivals(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        if self.server.lan.is_none() {
            return false;
        }
        // A removal admission sends must follow its entity's hit event (`broadcastEntityEvent` precedes the discard).
        self.lan_flush_gone_entity_events(lp);
        let Some(rest) = lp.common.lv.store.level_at_rest() else {
            log::error!(
                "the arrivals in {} wait: its store is mid-edit",
                lp.common.lv.dim().id()
            );
            return false;
        };
        let Some(host) = self.server.lan.as_mut() else {
            return false;
        };
        let instance = lp.common.lv.store.instance();
        let initial = !host.tracked_levels.contains_key(&instance);
        let parked = host.tracked_levels.entry(instance).or_default();
        host.hub
            .take_inaccessible_entities(lp.lv.hub_level(), parked);
        let mut keys = Vec::new();
        super::lan_entities::lan_admission_keys(lp, initial, parked, &mut keys);
        if keys.is_empty() && lp.common.lv.store.tracker_stream().is_empty() {
            return true;
        }
        let console_rider = self.console_rider_body(lp);
        let Some(inputs) = self.lan_live_inputs(lp) else {
            return false;
        };
        let level = lp.lv.hub_level();
        let Some(host) = self.server.lan.as_mut() else {
            return false;
        };
        host.hub.console_rider = console_rider;
        let (order, stream, io) = lp.common.lv.store.split_for_k9_pass(&rest);
        let mut live = super::lan_entities::LiveWorld::new(io, &mut lp.common.lv.bodies, inputs);
        host.hub.note_joined_in_store(
            level,
            lan::hub::StorePass {
                order,
                stream,
                rest: &rest,
                world: &mut live,
            },
            &keys,
            Some(&*self.common.entity_attachments),
            &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
        );
        self.lan_finish_live(live);
        true
    }

    /// The end of the level's tick: the pairings of entities admitted at their add points since the last delivery (a falling block's drop, a spawner's mob, the host's snowball) are delivered without another tracking tick.
    pub(in crate::game::server_side) fn lan_note_joined(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if self.server.lan.is_none() {
            return;
        }
        self.lan_flush_tracking(lp);
        self.flush_attachment_sync(lp);
    }

    /// Deliver start/stop callbacks before sounds and attachment snapshots.
    /// A callback can spawn another entity, whose pairing is part of the same
    /// operation, as a nested ChunkMap.addEntity would be in vanilla.
    pub(in crate::game::server_side) fn lan_flush_tracking(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        loop {
            self.lan_deliver_arrivals(lp);
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            host.hub.collect_tracking();
            if host.hub.native_tracking.is_empty() {
                return;
            }
            self.run_native_tracking(lp);
        }
    }

    /// Run the level's hub pass while holding post-broadcast block changes for the next tick.
    pub(crate) fn tick_level_hub(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if let Some(sent) = lp.lv.lan_queues.blocks_sent.take()
            && let Some(log) = lp.common.lv.world.block_log.as_mut()
        {
            lp.common.lv.world.block_log_held = log.split_off(sent.min(log.len()));
        }
        self.tick_lan(lp, false);
        let held = std::mem::take(&mut lp.common.lv.world.block_log_held);
        if let Some(log) = lp.common.lv.world.block_log.as_mut() {
            log.extend(held);
        }
    }

    pub fn tick_lan(&mut self, lp: &mut crate::game::server_side::ServerTurn, paused: bool) {
        if self.server.lan.is_none() {
            // No one else to tell: the host's `broadcastToAdmins` lines go.
            self.server.admin_feedback.clear();
            return;
        }
        self.register_native_commands(lp);
        // The host's own commands' (and command blocks') players moving
        // to another level, and their broadcastToAdmins lines.
        if !self.server.level_teleports.is_empty() {
            self.run_level_teleports(lp);
        }
        if !self.server.admin_feedback.is_empty() {
            self.send_admin_feedback();
        }
        // An animal whose rider left the game (or the level) stops taking
        // its input.
        let acting_vehicle = self.server_acting_vehicle_id(lp);
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let store = &lp.common.lv.store;
        let graph = store.riding();
        for (key, m) in lp.common.lv.bodies.mobs.iter_mut() {
            let Some(id) = store.base(key).map(|base| base.id.get()) else {
                continue;
            };
            let vehicle = ServerOccupant::Entity(key);
            if m.rider.is_some()
                && acting_vehicle != Some(id)
                && !host.hub.guests.iter().any(|g| {
                    players.current_player_body(g.player).is_some_and(|body| {
                        graph.vehicle_of(ServerOccupant::Player(body)) == Some(vehicle)
                    })
                })
            {
                m.rider = None;
            }
        }
        // A guest whose file names the vehicle it rode rides it again.
        self.restore_guest_vehicles(lp);
        // Keep chunk and entity publication in the level pass. A real server
        // then runs each connection's player body after all levels; a standalone
        // level tick (e.g. a fixture) has no outer server pass.
        let defer_connections = self.server.level_pass.running.is_some();
        if !paused {
            sunrise_level::spans::time("lan_guests", || {
                crate::rng_count::in_consumer(crate::rng_count::Consumer::LanGuests, || {
                    self.tick_level_guests(lp)
                })
            });
            if !defer_connections {
                crate::rng_count::in_consumer(
                    crate::rng_count::Consumer::LanGuestConnections,
                    || self.tick_guest_connections(lp, false),
                )
                .expect("the current-level connection pass does not switch levels");
            }
            // Ridden vehicles enter their portals on the level path.
            let Some(host) = self.server.lan.as_ref() else {
                return;
            };
            let ridden: Vec<u32> = host
                .hub
                .guests
                .iter()
                .filter_map(|g| self.server_player_vehicle_id(lp, g.player))
                .collect();
            self.find_ridden_vehicle_portals(lp, &ridden);
        }
        // LevelChunk.registerAllBlockEntitiesAfterLevelLoad publishes saved data before
        // the first send, not on the first entity tick (which may be frozen or later).
        if self.common.is_logical_server() {
            self.fire_pending_block_entity_loads(lp);
        }
        // A guest's mount fired its `started_riding` with that guest alone in
        // place (the hub held by its action): now every player on the vehicle
        // hears it (`Entity.startRiding`).
        for vehicle in std::mem::take(&mut self.server.started_riding) {
            self.trigger_started_riding(lp, vehicle);
        }
        {
            let level = lp.lv.hub_level();
            // The step command reaches clients before its tick's events, as ServerTickRateManager.updateStepTicks does.
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            host.hub.sync_ticking(
                self.common.clock.rate(),
                self.common.clock.frozen(),
                self.common.clock.step_state(),
            );
            // `runBlockEvents`' broadcast follows `lan_broadcast_changes` and precedes what the events change, so guests replay pistons on pre-move blocks.
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            for (pos, b0, b1, state) in std::mem::take(&mut lp.lv.lan_queues.block_events) {
                host.hub.block_event(level, pos, b0, b1, state, &players);
            }
            // `tick_chunk_map` attempted the level's scheduled entity entry (even one blocked mid-edit) unless a standalone call bypassed it.
            let chunk_map = host.chunk_map_entry.take().filter(|&at| at == level);
            let phase = match chunk_map {
                Some(_) => TrackPhase::AlreadySent,
                None if paused => TrackPhase::VisibilityOnly,
                None => TrackPhase::Scheduled,
            };
            // Captured sounds first, so the removals admission sends wait for the sounds that still need them.
            self.lan_prepare_captured_sounds(lp);
            if chunk_map.is_none() {
                self.lan_deliver_arrivals(lp);
                self.lan_prepare_track_pass(lp);
            }
            self.lan_flush_gone_entity_events(lp);
            let spawn = self.world_spawn_position();
            let mut solids = self
                .server
                .lan
                .as_mut()
                .map(|host| std::mem::take(&mut host.hub.move_solids))
                .unwrap_or_default();
            let guests = self
                .server
                .lan
                .as_ref()
                .is_some_and(|host| !host.hub.guests.is_empty());
            self.fill_move_solids(lp, &mut solids, guests);
            let rest = lp.common.lv.store.level_at_rest();
            let inputs = match rest {
                Some(_) => self.lan_live_inputs(lp),
                None => {
                    log::error!(
                        "the hub pass of {} found its store mid-edit: its entity changes wait for the next pass",
                        lp.common.lv.dim().id()
                    );
                    None
                }
            };
            let frame_maps = (phase.sends_changes() && inputs.is_some())
                .then(|| self.lan_frame_map_inputs(lp))
                .flatten();
            let clock_rate = self.network_clock_rate();
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            host.hub.move_solids = solids;
            let mut ctx = TickCtx {
                level,
                sea_level: lp
                    .common
                    .lv
                    .end
                    .locator()
                    .map_or(63, |terrain| terrain.sea_level()),
                world: &mut lp.common.lv.world,
                next_entity: &mut self.server.next_entity,
                game_time: self.common.level_data.game_time,
                spawn,
                spawn_angle: self.common.level.world_spawn_angle,
                spawn_dimension: sunrise_gameplay_common::game::Dim::of_world_spawn(
                    &self.common.level,
                )
                .id(),
                difficulty: i32::from(self.common.ui.difficulty),
                difficulty_locked: self.common.level.difficulty_locked,
                clock_rate,
                tick_rate: self.common.clock.rate(),
                tick_frozen: self.common.clock.frozen(),
                tick_steps: self.common.clock.step_state(),
                collision: Some(self.common.collision),
                border: &lp.common.lv.border,
                streaming: Some(&lp.lv.streaming),
                ticking: Some(lp.lv.chunk_ticking.tickets.levels()),
            };
            host.hub.movement_checks = (
                self.common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::PLAYER_MOVEMENT_CHECK),
                self.common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::ELYTRA_MOVEMENT_CHECK),
            );
            host.hub.set_immediate_respawn(
                self.common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::IMMEDIATE_RESPAWN),
            );
            host.hub.set_limited_crafting(
                self.common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::LIMITED_CRAFTING),
            );
            // The network and every player's packets were handled once, before any level (`tick_lan_ingress`).
            Self::sync_hub_mod_flags(&mut host.hub);
            let last = self.server.level_pass.last && !defer_connections;
            let attachments = Some(&*self.common.entity_attachments);
            let mut players =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            // Even paused worlds completed their ordered input segments at entry, before world sync/physics or scheduled work.
            let span = sunrise_level::spans::guard("lan_tick_level");
            let mut live = None;
            let store = match (rest.as_ref(), inputs) {
                (Some(rest), Some(inputs)) => {
                    let (order, stream, io) = lp.common.lv.store.split_for_k9_pass(rest);
                    let mut world =
                        super::lan_entities::LiveWorld::new(io, &mut lp.common.lv.bodies, inputs);
                    if let Some(frame_maps) = frame_maps {
                        world = world.with_frame_maps(super::maps_server::FrameMaps::new(
                            &mut self.common.transactions.frames,
                            &mut self.common.maps,
                            frame_maps,
                        ));
                    }
                    let world = live.insert(world);
                    Some(lan::hub::StorePass {
                        order,
                        stream,
                        rest,
                        world,
                    })
                }
                _ => None,
            };
            let events = if defer_connections {
                host.hub.tick_level_before_connections_in_store(
                    &mut ctx,
                    store,
                    phase,
                    attachments,
                    &mut players,
                )
            } else {
                host.hub
                    .tick_level_in_store(&mut ctx, store, phase, attachments, &mut players)
            };
            drop(span);
            if let Some(live) = live {
                let speeds = live.finish();
                self.lan_keep_speeds(speeds);
            }
            if chunk_map.is_none() {
                self.lan_finish_track_pass(lp);
            }
            if last && let Some(host) = self.server.lan.as_mut() {
                sunrise_level::spans::time("lan_end_tick", || host.hub.end_tick());
            }
            self.wake_woken_guests(lp);
            let Some(host) = self.server.lan.take() else {
                return;
            };
            let processed = sunrise_level::spans::time("lan_process_events", || {
                crate::rng_count::in_consumer(crate::rng_count::Consumer::LanEvents, || {
                    self.lan_process_events(lp, host, events, spawn)
                })
            });
            let Some(back) = processed else {
                return;
            };
            self.server.lan = Some(back);
        }
        if self
            .server
            .lan
            .as_ref()
            .is_some_and(|host| !host.quiet.is_empty())
        {
            self.run_quiet_commands(lp);
        }
        if self
            .server
            .lan
            .as_ref()
            .is_some_and(|host| !host.hub.native_advancement_grants.is_empty())
        {
            self.run_native_advancement_grants(lp);
        }
        if self
            .server
            .lan
            .as_ref()
            .is_some_and(|host| !host.hub.native_menu_events.is_empty())
        {
            self.run_native_menu_events(lp);
        }
        self.run_chunk_watches(lp);
        self.flush_passages();
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.collect_tracking();
        }
        if self
            .server
            .lan
            .as_ref()
            .is_some_and(|host| !host.hub.native_tracking.is_empty())
        {
            self.run_native_tracking(lp);
        }
        sunrise_level::spans::time("lan_post_sync", || {
            self.flush_guest_connection_effects(lp);
            self.lan_stuck(lp, paused);
            self.tick_server_travel(lp);
            self.lan_swings(lp);
            self.lan_update_streaming(lp);
            self.lan_guest_poses(lp);
            self.lan_update_waypoints(lp);
            self.lan_sync_scoreboard();
        });
        self.flush_attachment_sync(lp);
        self.flush_far_terrain();
        self.flush_native_sounds(lp);
    }

    /// Whether a guest turn queued a wind burst, smash push, sweep or hook pull not yet flushed.
    pub(in crate::game::server_side) fn has_pending_guest_effects(&self) -> bool {
        !self.server.wind_bursts.is_empty()
            || !self.server.smash_pushes.is_empty()
            || !self.server.sweeps.is_empty()
            || !self.server.hook_pulls.is_empty()
    }

    /// The previous guest turn's queued effects, flushed in its level before the next turn runs, in arrival order.
    fn flush_turn_effects(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self.server.lan.is_some()
            && self.server.players.actor_conn().is_none()
            && self.has_pending_guest_effects()
        {
            self.flush_guest_connection_effects(lp);
        }
    }

    /// Flush actions made by guest turns while their level is still in place.
    pub(in crate::game) fn flush_guest_connection_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.flush_lan_explosions(lp);
        let _ = self.flush_wind_bursts(lp);
        self.flush_sweeps(lp);
        self.flush_hook_pulls(lp);
        self.flush_lan_particles(lp);
        self.lan_flush_effects(lp);
        self.lan_living_flags();
    }

    pub fn lan_guest_joined(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        spawn: [f64; 3],
        prepared: Option<PreparedSpawn>,
    ) {
        self.lan_guest_joined_with(lp, conn, None, spawn, prepared);
    }

    /// Places the joined guest; `incarnation` names the prepared join whose ticket this placement settles.
    pub(in crate::game::server_side) fn lan_guest_joined_with(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        incarnation: Option<ConnIncarnation>,
        spawn: [f64; 3],
        prepared: Option<PreparedSpawn>,
    ) {
        let Some(uuid) = self.command_guest(conn).map(|guest| guest.uuid) else {
            return;
        };
        let root = match self.server.session.0.root() {
            Ok(root) => root.clone(),
            Err(error) => {
                log::error!("Connection {conn} is not placed: {error}");
                return;
            }
        };
        let loaded = self.loaded_level_order(lp);
        let spawn_level = self.world_spawn_level();
        let spawn_level = if loaded.contains(&spawn_level) {
            spawn_level
        } else {
            super::Dim::Overworld
        };
        // `PrepareSpawnTask.Ready.spawn` waits for saved entities before the player loads.
        // Streaming commits terrain and the corresponding entity records together.
        let mut hold = None;
        if let Some(prepared) = prepared {
            let continuation = incarnation.and_then(|conn| self.server.pending_joins.remove(&conn));
            let key = match &continuation {
                Some(held) => spawn_level_key(held.level),
                None => super::Dim::try_from_id(prepared.level.id)
                    .and_then(|dim| LevelId::loaded(lp, self, dim))
                    .map(|id| id.key),
            };
            // A held lease keeps the chunk; its `Placed` hand-off is the only regular contributor.
            let leased = continuation.is_some();
            let spawned = match key {
                Some(key) => self.in_level_key(lp, key, |g, lp| {
                    if !leased {
                        lp.lv.chunk_ticking.tickets.add_spawn(
                            prepared.chunk(),
                            sunrise_sim::ticket_levels::SpawnTicketKind::Player,
                        );
                    }
                    g.spawn_loaded_entities(lp);
                    lp.common.lv.world.entities_pending.clear();
                }),
                None => Err(NotEntered::Stale),
            };
            if let Err(e) = spawned {
                if let Some(held) = continuation {
                    held.ticket.settle(self, lp, TicketSettlement::Disconnected);
                }
                log::error!("could not enter {}: {e}", prepared.level.id);
                return;
            }
            hold = continuation;
        }
        let placed =
            self.place_joined_guest(lp, conn, uuid, &root, &loaded, spawn_level, spawn, prepared);
        // The hold becomes the row's regular timeout only once the body is installed and placed.
        if let Some(held) = hold {
            let settlement = if placed {
                TicketSettlement::Placed
            } else {
                TicketSettlement::Disconnected
            };
            held.ticket.settle(self, lp, settlement);
        }
    }

    /// Installs the joined guest's body, applies its player data and places it in its level; whether it is placed.
    fn place_joined_guest(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        uuid: u128,
        root: &sunrise_sim::save::root::RootHandle,
        loaded: &[super::Dim],
        spawn_level: super::Dim,
        spawn: [f64; 3],
        prepared: Option<PreparedSpawn>,
    ) -> bool {
        let motion = self.common.motion;
        if self
            .install_guest_body(conn, |g, _, body| {
                let at = prepared.map_or(body.body.view().position(), |spawn| spawn.position);
                let position = sunrise_core::geometry::Vec3::new(at[0], at[1], at[2]);
                let entity_id = g.entity_id;
                body.body.take();
                body.body.install(|_| {
                    let mut made = sunrise_sim::motion::PlayerMotion::new(motion, position);
                    made.entity_id = entity_id;
                    Box::new(made)
                });
            })
            .is_none()
        {
            return false;
        }
        self.initialize_server_player(lp, uuid, conn);
        let Some(host) = self.server.lan.as_mut() else {
            return false;
        };
        let default_mode = host.hub.config.default_game_mode;
        let force = host.hub.config.force_game_mode;
        let in_place = lp.common.lv.dim().id().to_owned();
        let Some(key) = Players::key_of(host, conn) else {
            return false;
        };
        let owner = host.owner.as_ref();
        let mut records =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let (player, mut body, mut progress, mut mode) =
            records.all(key).expect("a joining guest has a record");
        let Some(admission) = host.hub.update_guest(conn, |g| {
            if let Some(ownership) = root.ownership() {
                let mut world = ownership.lock().map_err(|_| {
                    sunrise_sim::save::root::RootReadError::Undecided {
                        record: format!("player {:032x}", g.uuid),
                        error: "the ownership log is poisoned".into(),
                    }
                })?;
                playerdata::settle_player_for_reconnect(&mut world, g.uuid).map_err(|error| {
                    sunrise_sim::save::root::RootReadError::Undecided {
                        record: format!("player {:032x}", g.uuid),
                        error: error.to_string(),
                    }
                })?;
            }
            // PlayerList.loadPlayerData: the owner gets the world's player file,
            // everyone else their own.
            let read = match owner.filter(|o| o.uuid == g.uuid) {
                Some(o) => playerdata::load_owner_checked(
                    root,
                    g,
                    player,
                    &mut body,
                    &mut progress,
                    mode.reborrow(),
                    o.saved.as_deref(),
                ),
                None => playerdata::load_checked(
                    root,
                    g,
                    player,
                    &mut body,
                    &mut progress,
                    mode.reborrow(),
                ),
            };
            let known = match read {
                Ok(known) => known,
                // An undecided or closed save is no absent file: the body is not initialized from defaults.
                Err(
                    error @ (sunrise_sim::save::root::RootReadError::Undecided { .. }
                    | sunrise_sim::save::root::RootReadError::Closed(_)),
                ) => return Err(error),
                Err(error) => {
                    log::warn!("Sunrise: {}'s player data is not read: {error}", g.name);
                    false
                }
            };
            // `PrepareSpawnTask.start`: a saved level the world no longer has is the world
            // spawn's (the Overworld when that one is gone too); the saved position and
            // rotation stay.
            if !loaded.iter().any(|dim| dim.id() == g.dimension) {
                g.dimension = spawn_level.id().to_owned();
            }
            // PlayerEvent.LoadFromFile: the player's data is read and applied,
            // the player not yet placed.
            g.apply_loaded_motion(&mut body, progress.as_ref(), mode.view(), true);
            let yaw = *body.yaw;
            if let Some(motion) = body.body.motion_mut()
                && progress.data.persistent.is_some()
            {
                // Entity.load initializes body yaw from the saved view rotation.
                motion.body_yaw = yaw;
            }
            let cooldown = progress
                .data
                .persistent
                .as_ref()
                .and_then(|tag| sunrise_sim::save::number(tag.get("PortalCooldown")))
                .unwrap_or(0) as i32;
            Ok((known, g.name.clone(), cooldown))
        }) else {
            return false;
        };
        let (known, name, cooldown) = match admission {
            Ok(admitted) => admitted,
            Err(error) => {
                log::error!("Connection {conn} is not admitted: {error}");
                host.hub.kick(
                    conn,
                    sunrise_protocol::text::translatable(
                        "multiplayer.disconnect.invalid_player_data",
                        &[],
                    ),
                );
                return false;
            }
        };
        if let Some(play) = self.server.players.by_conn_mut(host, conn) {
            play.common.portal_player.cooldown = cooldown;
            let legacy_spawn = play.common.spawn.map(|s| [s.x - 0.5, s.y, s.z - 0.5]);
            play.server.respawn = crate::game::respawn_anchor::RespawnState::loaded(
                play.server.respawn.saved.take(),
                legacy_spawn,
            );
        }
        if let Ok(directory) = root.with_dir(playerdata::directory) {
            self.native_player_load_from_file(lp, uuid, &name, &directory);
        }
        let Some(host) = self.server.lan.as_mut() else {
            return false;
        };
        let Some(key) = Players::key_of(host, conn) else {
            return false;
        };
        let mut records =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let (_, mut body, _, mut mode) = records.all(key).expect("a joining guest has a record");
        if host
            .hub
            .update_guest(conn, |g| {
                // Ready.spawn loads the player data again, but snaps to the prepared place.
                if let Some(prepared) = prepared {
                    g.dimension = prepared.level.id.to_owned();
                    g.place(&mut body, prepared.position);
                    [*body.yaw, *body.pitch] = prepared.rotation;
                    body.presence.head_yaw = *body.yaw;
                } else if !known {
                    g.dimension = spawn_level.id().to_owned();
                    playerdata::face_world_spawn(
                        g,
                        &mut body,
                        false,
                        self.common.level.world_spawn_angle,
                    );
                }
                if !known || force {
                    let chosen = GameMode::from_id(default_mode).unwrap_or(GameMode::Survival);
                    mode.set_mode(chosen);
                    // ServerPlayerGameMode.setGameModeForPlayer: the abilities of the mode chosen.
                    mode.abilities.update_for_mode(chosen.id());
                }
                let spectator = mode.view().spectator();
                let (yaw, pitch) = (*body.yaw, *body.pitch);
                if let Some(motion) = body.body.motion_mut() {
                    if let Some(prepared) = prepared {
                        let [x, y, z] = prepared.position;
                        motion.position = sunrise_core::geometry::Vec3::new(x, y, z);
                    }
                    motion.yaw = yaw;
                    motion.pitch = pitch;
                    motion.spectator = spectator;
                    motion.local_spectator = spectator;
                    motion.may_fly = mode.abilities.may_fly;
                    motion.flying = mode.abilities.flying;
                    motion.flying_speed = mode.abilities.flying_speed;
                    motion.invulnerable = mode.abilities.invulnerable || g.handover.is_some();
                }
            })
            .is_none()
        {
            return false;
        }
        // A server places each player in their own level (`PlayerList.placeNewPlayer`).
        enum Place {
            Here,
            In(LevelId),
        }
        let caller = lp.common.lv.dim();
        let place = 'decide: {
            let Some(host) = self.server.lan.as_mut() else {
                break 'decide None;
            };
            let Some((saved_level, elsewhere)) = host.hub.update_guest(conn, |g| {
                let saved_level = g.dimension.clone();
                let elsewhere = super::Dim::try_from_id(&saved_level) != Some(caller);
                if !elsewhere {
                    g.dimension = in_place;
                }
                (saved_level, elsewhere)
            }) else {
                break 'decide None;
            };
            self.load_guest_records(lp, conn);
            // Collect the recipient's recipe types and filter their command tree.
            self.prepare_recipe_join(lp, conn);
            if !elsewhere {
                break 'decide Some(Place::Here);
            }
            // A level that will not open, its generator gone with a mod, is one the
            // world no longer has: left in it, the player would fail the next tick.
            // It goes to the world spawn's, as one missing from the world does.
            let admitted = match SavedDim::decode(SavedLevelField::decoded(&saved_level)) {
                Some(saved) => self
                    .admit_level(lp, LevelChoice::saved(saved, SavedUse::JoinConfig))
                    .map_err(|e| e.to_string()),
                None => Err("the world has no such level".to_owned()),
            };
            match admitted {
                Ok(id) => Some(Place::In(id)),
                Err(e) => {
                    log::error!("could not open {saved_level}: {e}");
                    let fallback = if super::Dim::try_from_id(&saved_level) == Some(spawn_level) {
                        super::Dim::Overworld
                    } else {
                        spawn_level
                    };
                    let moved = self.server.lan.as_mut().and_then(|host| {
                        host.hub
                            .update_guest(conn, |g| g.dimension = fallback.id().to_owned())
                    });
                    if moved.is_none() {
                        break 'decide None;
                    }
                    if fallback == caller {
                        break 'decide Some(Place::Here);
                    }
                    let choice = if fallback == super::Dim::Overworld {
                        Some(LevelChoice::join_fallback())
                    } else {
                        SavedDim::decode(SavedLevelField::decoded(fallback.id()))
                            .map(|saved| LevelChoice::saved(saved, SavedUse::JoinConfig))
                    };
                    choice
                        .and_then(|choice| self.admit_level(lp, choice).ok())
                        .map(Place::In)
                }
            }
        };
        let body = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
            macro_rules! join_ctx {
                () => {{
                    let clock_rate = game.network_clock_rate();
                    TickCtx {
                        level: lp.lv.hub_level(),
                        sea_level: lp
                            .common
                            .lv
                            .end
                            .locator()
                            .map_or(63, |terrain| terrain.sea_level()),
                        world: &mut lp.common.lv.world,
                        next_entity: &mut game.server.next_entity,
                        game_time: game.common.level_data.game_time,
                        spawn,
                        spawn_angle: game.common.level.world_spawn_angle,
                        spawn_dimension: sunrise_gameplay_common::game::Dim::of_world_spawn(
                            &game.common.level,
                        )
                        .id(),
                        difficulty: i32::from(game.common.ui.difficulty),
                        difficulty_locked: game.common.level.difficulty_locked,
                        clock_rate,
                        tick_rate: game.common.clock.rate(),
                        tick_frozen: game.common.clock.frozen(),
                        tick_steps: game.common.clock.step_state(),
                        collision: Some(game.common.collision),
                        border: &lp.common.lv.border,
                        streaming: Some(&lp.lv.streaming),
                        ticking: Some(lp.lv.chunk_ticking.tickets.levels()),
                    }
                }};
            }
            let joining = {
                let ctx = join_ctx!();
                let mut players =
                    ServerPlayers::new(&mut game.server.players, &mut lp.common.pl, &mut lp.pl);
                game.server
                    .lan
                    .as_mut()
                    .and_then(|host| host.hub.begin_player_join(conn, &ctx, &mut players))
                    .is_some()
            };
            if joining {
                game.send_player_command_tree(lp, conn);
                let ctx = join_ctx!();
                let mut players =
                    ServerPlayers::new(&mut game.server.players, &mut lp.common.pl, &mut lp.pl);
                if let Some(host) = game.server.lan.as_mut()
                    && let Some(i) = host.hub.guests.connection_index(conn)
                {
                    host.hub.finish_player_join(i, &ctx, &mut players);
                }
            }
            game.bind_player_attachments(lp, conn, false);
            game.lan_register_player_waypoint(lp, conn);
            game.lan_update_waypoints(lp);
        };
        match place {
            Some(Place::Here) => body(self, lp),
            Some(Place::In(id)) => {
                let _ = self.run_in_level(lp, id, |g, lp| body(g, lp));
            }
            None => {}
        }
        // The owner's snapshot stays until the placement holds, so a retried join loads it again.
        let placed = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .is_some_and(|g| g.placed);
        if placed
            && let Some(owner) = self
                .server
                .lan
                .as_mut()
                .and_then(|host| host.owner.as_mut())
            && owner.uuid == uuid
        {
            owner.saved = None;
        }
        placed
    }

    /// Level events the game queued, for the guests (`process_level_events`).
    pub fn lan_record_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        events: &[sunrise_world::level::LevelEvent],
    ) {
        if !self.server.audio_capture_active {
            return;
        }
        for e in events {
            match e {
                sunrise_world::level::LevelEvent::LevelEvent {
                    id,
                    pos,
                    data,
                    source,
                } => {
                    lp.lv.lan_events.push(super::QueuedLevelEvent {
                        kind: *id,
                        pos: [pos.x, pos.y, pos.z],
                        data: *data,
                        source: *source,
                    });
                }
                // `ServerLevel.runBlockEvents` broadcasts a handled block
                // event (`ClientboundBlockEventPacket`): the guest re-runs
                // the block's `triggerEvent` — a piston's `moveBlocks` is
                // what animates the move there. `state` is the block the
                // event named, read before it ran (the packet's `block`).
                sunrise_world::level::LevelEvent::BlockEntityEvent { pos, state, a, b } => {
                    lp.lv
                        .lan_queues
                        .block_events
                        .push(([pos.x, pos.y, pos.z], *a, *b, state.0));
                }
                _ => {}
            }
        }
    }

    /// `Level.blockEvent` for the guests (`ClientboundBlockEventPacket`).
    pub(in crate::game) fn lan_block_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        b0: i32,
        b1: i32,
    ) {
        if self.server.audio_capture_active {
            let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]).0;
            lp.lv.lan_queues.block_events.push((pos, b0, b1, state));
        }
    }
    /// `Level.broadcastEntityEvent` for the guests: a tracked store entity's event enters its tracker stream at emission, a player's (or any without LAN) is queued.
    pub(in crate::game) fn lan_entity_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: i32,
        event: i8,
        at: [f64; 3],
    ) {
        if self.route_tracked_entity_event(lp, id, event) {
            return;
        }
        self.lan_queue_entity_event(lp, id, event, at);
    }
    /// Queues `Level.broadcastEntityEvent` for the batch flush, outside the tracker stream and any journal.
    pub(in crate::game::server_side) fn lan_queue_entity_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: i32,
        event: i8,
        _at: [f64; 3],
    ) {
        if self.server.audio_capture_active {
            lp.lv.lan_queues.entity_events.push((id, event));
        }
    }
    /// Deliver one committed entity event immediately to tracking guests and the entity itself,
    /// without touching unrelated entries in `server.lan_queues.entity_events`.
    pub(in crate::game::server_side) fn deliver_entity_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: i32,
        event: i8,
        _at: [f64; 3],
    ) {
        if self.route_tracked_entity_event(lp, id, event) {
            return;
        }
        if let Some(host) = self.server.lan.as_ref() {
            host.hub.entity_event(lp.lv.hub_level(), id, event);
        } else if self.server.audio_capture_active {
            lp.lv.lan_queues.entity_events.push((id, event));
        }
    }
    /// `ServerPlayer.onEquippedItemBroken` for the acting player (the guest whose turn it
    /// is, else the host): the broken statistic, then `level.broadcastEntityEvent` of the
    /// slot's break event, which each client answers with `breakItem` (the sound and the
    /// crumbs, `remote_equipment_break`).
    pub fn player_equipment_broke(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: sunrise_core::equipment_slot::EquipmentSlot,
        stack: &sunrise_items::items::ItemStack,
    ) {
        use sunrise_core::equipment_slot::EquipmentSlot;
        self.award_stat(lp, "broken", &stack.item, 1);
        let event = match slot {
            EquipmentSlot::MainHand => 47,
            EquipmentSlot::OffHand => 48,
            EquipmentSlot::Head => 49,
            EquipmentSlot::Chest => 50,
            EquipmentSlot::Legs => 51,
            EquipmentSlot::Feet => 52,
            EquipmentSlot::Body => 65,
            EquipmentSlot::Saddle => 68,
        };
        if lp.common.pl.player.is_none() {
            return;
        }
        if self.server.players.actor_conn().is_some() {
            lp.pl.out.equipment_breaks.push(event);
        }
    }
    /// `ServerPlayer.crit` (or `magicCrit` when `magic`): queues an animation
    /// for the attacker's client and observers once the hub is back in place.
    pub(in crate::game::server_side) fn critical_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        attacker: Option<u32>,
        id: i32,
        _feet: [f64; 3],
        _width: f64,
        _height: f64,
        magic: bool,
    ) {
        if self.server.audio_capture_active {
            lp.lv.lan_queues.critical_hits.push((attacker, id, magic));
        }
    }

    /// Send the tick's level events, sounds and mob animations.
    pub fn lan_flush_effects(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let hub_level = lp.lv.hub_level();
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let critical_hits = std::mem::take(&mut lp.lv.lan_queues.critical_hits);
        let kinetic_hits = std::mem::take(&mut self.server.lan_kinetic_hits);
        for (state, at) in std::mem::take(&mut self.server.lan_cushion_breaks) {
            if let Some(id) = host
                .hub
                .registry_id("minecraft:particle_type", "minecraft:block")
            {
                host.hub.broadcast_near(
                    hub_level,
                    at,
                    32.0,
                    &C::LevelParticles(play::LevelParticles {
                        particle: sunrise_protocol::entity_data::Particle {
                            id,
                            data: Some(sunrise_protocol::entity_data::ParticleData::State(
                                state.0 as i32,
                            )),
                        },
                        override_limiter: false,
                        always_show: false,
                        pos: at,
                        dist: [0.25, 0.0625, 0.25],
                        max_speed: [0.05; 3],
                        count: 10,
                        randomization: 0,
                    }),
                    None,
                    &players,
                );
            }
        }
        for super::QueuedLevelEvent {
            kind,
            pos,
            data,
            source,
        } in std::mem::take(&mut lp.lv.lan_events)
        {
            if kind == 2001 {
                host.broken
                    .push([f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])]);
            }
            let except = source.and_then(|player| {
                host.hub
                    .guests
                    .iter()
                    .find(|guest| guest.uuid == player.0)
                    .map(|guest| guest.conn)
            });
            host.hub
                .level_event(hub_level, kind, pos, data, except, &players);
        }
        // Level events 1010 and 1011: the guests' parrots dance or stop.
        for (pos, song) in std::mem::take(&mut self.server.lan_songs) {
            match song {
                Some(name) => {
                    let id = host.hub.registry_id("minecraft:jukebox_song", &name);
                    host.hub
                        .level_event(hub_level, 1010, pos, id.unwrap_or(0), None, &players);
                }
                None => host
                    .hub
                    .level_event(hub_level, 1011, pos, 0, None, &players),
            }
        }
        for (pos, b0, b1, state) in std::mem::take(&mut lp.lv.lan_queues.block_events) {
            host.hub
                .block_event(hub_level, pos, b0, b1, state, &players);
        }
        for (id, event) in std::mem::take(&mut lp.lv.lan_queues.entity_events) {
            host.hub.entity_event(hub_level, id, event);
        }
        for (level, kind, pos, data) in std::mem::take(&mut self.server.lan_global_events) {
            host.hub
                .global_level_event(level, kind, pos, data, &players);
        }
        self.lan_broadcast_effects(lp);
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        if host.hub.guests.is_empty() {
            host.anim_epoch = next_lan_anim_epoch();
            return;
        }
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let epoch = host.anim_epoch;
        {
            let lv = &mut *lp.common.lv;
            let store = &lv.store;
            let LevelBodies {
                mobs,
                living,
                dragons,
                ..
            } = &mut lv.bodies;
            for (key, m) in mobs.iter() {
                let Some(base) = store.base(key) else {
                    if let Some(cold) = living.get_mut(key) {
                        cold.previous = None;
                    }
                    continue;
                };
                let Some(synced) = sunrise_sim::mobs::mob_synced_ref(store, key) else {
                    if let Some(cold) = living.get_mut(key) {
                        cold.previous = None;
                    }
                    continue;
                };
                let id = base.id.get();
                let dead = !synced.alive();
                let old = living
                    .get(key)
                    .and_then(|cold| cold.previous)
                    .filter(|anim| anim.epoch == epoch);
                let at = [base.position().x, base.position().y, base.position().z];
                if m.species() != Species::Villager
                    && m.hurt_time > old.map_or(0, |o| o.hurt)
                    && !dead
                    && let Some((source, _)) = m.last_damage
                {
                    use sunrise_sim::mobs::Who;
                    let kind = sunrise_gameplay_common::game::creatures::source_damage_type(source);
                    let cause = source.attacker.and_then(|who| match who {
                        Who::Player => living
                            .get(key)
                            .and_then(|cold| cold.selected)
                            .and_then(|inc| host.hub.guests.by_incarnation(inc))
                            .map(|g| g.entity_id),
                        Who::Mob(id) => Some(id as i32),
                    });
                    let direct = cause.filter(|_| super::combat::melee(source.kind));
                    host.hub
                        .damage_event(hub_level, id as i32, kind, cause, direct, at, &players);
                }
                if dead && !old.is_some_and(|o| o.dead) {
                    host.tracked_out.push((
                        key,
                        C::EntityEvent(play::EntityEvent {
                            id: id as i32,
                            event: 3,
                        }),
                    ));
                }
                let swing = m.ai.swinging.then_some(m.ai.swing_time);
                if let Some(time) = swing
                    && !dead
                    && old.and_then(|o| o.swing).is_none_or(|before| time < before)
                {
                    host.hub.swing(
                        hub_level,
                        id as i32,
                        i32::from(m.swing_is_off_hand(synced)),
                        at,
                        None,
                        &players,
                    );
                }
                let anim = LanAnim {
                    epoch,
                    hurt: m.hurt_time,
                    dead,
                    swing,
                };
                if let Some(cold) = living.get_mut(key) {
                    cold.previous = Some(anim);
                } else {
                    living.insert(
                        key,
                        LivingCold {
                            previous: Some(anim),
                            ..Default::default()
                        },
                    );
                }
            }
            if let Some((key, d)) = dragons.iter().next() {
                if let Some(base) = store.base(key) {
                    let id = base.id.get();
                    let dead = !d.alive();
                    let old = living
                        .get(key)
                        .and_then(|cold| cold.previous)
                        .filter(|anim| anim.epoch == epoch);
                    let at = [base.position().x, base.position().y, base.position().z];
                    if d.hurt_time > old.map_or(0, |o| o.hurt) && !dead {
                        let (kind, cause, direct) =
                            d.last_source.unwrap_or(("minecraft:generic", None, None));
                        host.hub
                            .damage_event(hub_level, id as i32, kind, cause, direct, at, &players);
                    }
                    let anim = LanAnim {
                        epoch,
                        hurt: d.hurt_time,
                        dead,
                        swing: None,
                    };
                    if let Some(cold) = living.get_mut(key) {
                        cold.previous = Some(anim);
                    } else {
                        living.insert(
                            key,
                            LivingCold {
                                previous: Some(anim),
                                ..Default::default()
                            },
                        );
                    }
                } else if let Some(cold) = living.get_mut(key) {
                    cold.previous = None;
                }
            }
        }
        // Level.broadcastEntityEvent(player, 2) of a spear's stab.
        for attacker in kinetic_hits {
            if let Some(g) = attacker.and_then(|conn| host.hub.guest(conn)) {
                host.hub.entity_event(hub_level, g.entity_id, 2);
            }
        }
        for (attacker, target, magic) in critical_hits {
            let Some(attacker) =
                attacker.and_then(|conn| host.hub.guest(conn).map(|g| g.entity_id))
            else {
                continue;
            };
            host.hub.critical_hit(hub_level, attacker, target, magic);
        }
        self.lan_drain_tracked_out(lp);
    }

    /// Sends what a flush collected in `LanHost::tracked_out` through `lan_broadcast_tracked`, in collection order, keeping the buffer warm.
    pub(in crate::game::server_side) fn lan_drain_tracked_out(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let mut out = std::mem::take(&mut host.tracked_out);
        for (key, packet) in out.drain(..) {
            self.lan_broadcast_tracked(lp, key, packet);
        }
        if let Some(host) = self.server.lan.as_mut() {
            host.tracked_out = out;
        }
    }

    /// Keep the chunks around every guest loaded.
    pub fn lan_update_streaming(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        // DistanceManager.PlayerTicketTracker: every chunk within the server's view distance
        // (Chebyshev) of a player holds a PLAYER_LOADING ticket at the entity-ticking level (31),
        // whatever the player asked for; levels rise by one a chunk, so FULL (33) reaches two
        // chunks past it. An extra area finishes its chunks out to its radius + 1. That covers what
        // the player tracks (`ChunkTrackingView`, within its view distance + 1) and those chunks'
        // lit neighbours. The viewed areas (#3716) are squares of their own.
        let radius =
            sunrise_sim::lan::hub::effective_view_distance(host.hub.config.view_distance) + 1;
        let rule = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SPECTATORS_GENERATE_CHUNKS);
        // The held players are sent the level, so their chunks are kept as the placed ones'.
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        lp.lv.streaming.extra = host
            .hub
            .loading_chunks(
                lp.lv.hub_level(),
                |g| {
                    let spectator = players
                        .mode_view(g.player)
                        .is_some_and(|mode| mode.spectator());
                    sunrise_gameplay_common::game_modes::loads_chunks(rule, spectator)
                },
                &players,
            )
            .map(|chunk| (chunk, radius))
            .chain(
                self.arrival_chunks(lp.common.lv.dim())
                    .into_iter()
                    // An arrival keeps only its landing spot lit enough to resolve (the 3x3
                    // `resolve_arrivals` checks), where it then ticks without a player.
                    .map(|chunk| (chunk, 1)),
            )
            .chain(self.portal_ticket_areas(lp))
            .chain(self.viewed_extra(lp))
            .collect();
    }

    /// The bed at `head` as a sleeping model lies in it (`ints[1]`,
    /// `villager::sleep_pose`): its `facing`.
    /// `Entity.setPose` for the server's players: the mods hear each placed
    /// guest's change of pose. Nothing is kept while no mod listens.
    pub(in crate::game::server_side) fn lan_guest_poses(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let listened = mod_api::__private::listened(mod_api::HookId::EntityPoseChange);
        {
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            if !listened && !host.pose_listeners_active {
                return;
            }
            host.pose_listeners_active = listened;
        }
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let acting = self.server.players.actor();
        let mut changed = Vec::new();
        for g in host.hub.guests.iter() {
            let to = (listened && g.placed).then(|| {
                let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
                let body = players
                    .body_view(g.player)
                    .expect("a placed guest has a record");
                let mode = players
                    .mode_view(g.player)
                    .expect("a placed guest has a record");
                g.pose(body, mode)
            });
            let heard = if acting == Some(g.player) {
                Some(&mut lp.pl.pose_heard)
            } else {
                self.server
                    .players
                    .get_mut(g.player)
                    .map(|record| &mut record.server.pose_heard)
            };
            let Some(heard) = heard else {
                continue;
            };
            let Some(to) = to else {
                *heard = Default::default();
                continue;
            };
            let from = std::mem::replace(heard, to);
            if from != to {
                changed.push((g.uuid, g.name.clone(), from, to));
            }
        }
        for (uuid, name, from, to) in changed {
            self.native_entity_pose_change(lp, uuid, &name, from.name(), to.name());
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// After a player's chat was broadcast: the dedicated server's event
    /// log, and `detectRateSpam`.
    pub(in crate::game::server_side) fn lan_player_chatted(&mut self, sender: u128, text: &str) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(g) = host.hub.online_players().find(|g| g.uuid == sender) else {
            return;
        };
        if self.common.is_dedicated_server() {
            super::dedicated::events::record(
                "chat",
                &g.name,
                sender,
                serde_json::json!({ "message": text }),
            );
        }
        let conn = g.conn;
        self.detect_rate_spam(conn, false);
    }

    /// `MinecraftServer.logChatMessage`: public chat is logged, not captured as command feedback.
    pub(super) fn record_public_chat(&mut self, line: Text, secure: bool) {
        let mark = if secure { "" } else { "[Not Secure] " };
        if self.common.is_dedicated_server() {
            super::dedicated::log_public_chat(&format!("{mark}{}", line.plain()));
        } else {
            log::info!("{mark}{}", line.plain());
        }
    }
    /// Warnings and errors from the hub's validation and connection paths.
    pub(in crate::game::server_side) fn lan_log_event(&mut self, event: HostEvent) {
        let dedicated = self.common.is_dedicated_server();
        match event {
            HostEvent::Warn(line) if dedicated => super::dedicated::log("WARN", &line),
            HostEvent::Warn(line) => log::warn!("{line}"),
            HostEvent::Error(line) if dedicated => super::dedicated::log("ERROR", &line),
            HostEvent::Error(line) => log::error!("{line}"),
            _ => {}
        }
    }
}

/// `LivingEntity.DATA_LIVING_ENTITY_FLAGS` for an item in use: 1, and 2 when
/// it is the off hand's, and 4 for a Riptide spin (`isAutoSpinAttack`). A stop
/// is 0 here; vanilla leaves bit 1 set, so its stop of an off-hand use is 2.
/// Both mean "not using" (bit 0 is clear), and nothing reads bit 1 without
/// bit 0.
pub(in crate::game) fn living_flags(using: Option<(usize, u32)>, spinning: bool) -> i8 {
    using.map_or(0, |(slot, _)| if slot == OFFHAND_SLOT { 3 } else { 1 })
        | if spinning { 4 } else { 0 }
}

/// Tracker updates go between the two groups. Partition preserves the
/// enqueue order within each group.
pub(in crate::game::server_side) fn partition_lan_entity_events(
    events: Vec<(i32, i8)>,
    mut live_ids: impl Iterator<Item = i32>,
) -> (Vec<(i32, i8)>, Vec<(i32, i8)>) {
    match events.as_slice() {
        [] => (Vec::new(), Vec::new()),
        [(id, _)] if live_ids.any(|live| live == *id) => (Vec::new(), events),
        [_] => (events, Vec::new()),
        _ => {
            let present: sunrise_core::fast_hash::FxHashSet<_> = live_ids.collect(); // LOOKUP
            events
                .into_iter()
                .partition(|(id, _)| !present.contains(id))
        }
    }
}

#[cfg(test)]
#[test]
fn entity_event_partition_keeps_delivery_order() {
    let live = [1, 3, 5];
    let events = [(2, 17), (1, 18), (2, 19), (5, 20), (4, 21)];
    for batch in [events.as_slice(), &events[..1], &events[1..2], &[]] {
        let expected = batch
            .iter()
            .copied()
            .partition(|(id, _)| !live.contains(id));
        assert_eq!(
            partition_lan_entity_events(batch.to_vec(), live.into_iter()),
            expected
        );
    }
}

#[cfg(test)]
use level_event_targets::level_event_except;

/// A client's settings as the mod API names them.
pub(in crate::game) fn client_info(
    i: &sunrise_protocol::packets::configuration::ClientInformation,
) -> mod_api::ClientInfo {
    mod_api::ClientInfo {
        language: i.language.clone(),
        view_distance: i.view_distance,
        chat_visibility: match i.chat_visibility.rem_euclid(3) {
            0 => mod_api::ChatVisibility::Full,
            1 => mod_api::ChatVisibility::System,
            _ => mod_api::ChatVisibility::Hidden,
        },
        chat_colors: i.chat_colors,
        model_customisation: i.model_customisation,
        main_hand: main_hand(i.main_hand),
        text_filtering: i.text_filtering,
        allows_listing: i.allows_listing,
        particle_status: match i.particle_status.rem_euclid(3) {
            0 => mod_api::ParticleStatus::All,
            1 => mod_api::ParticleStatus::Decreased,
            _ => mod_api::ParticleStatus::Minimal,
        },
    }
}

/// `HumanoidArm.BY_ID`: 1 is the right arm, and every other id the left (0, and the id an
/// unknown one reads as).
pub(in crate::game::server_side) fn main_hand(id: i32) -> mod_api::MainHand {
    if id == 1 {
        mod_api::MainHand::Right
    } else {
        mod_api::MainHand::Left
    }
}

impl crate::game::ServerGame<'_> {
    /// For a slow tick's note (#8669): the item a `UseItemOn` or `UseItem` uses and the block
    /// it aims at. None for other events.
    pub(in crate::game::server_side) fn event_detail(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        host: &LanHost,
        event: &HostEvent,
    ) -> Option<UseDetail> {
        let HostEvent::Packet(conn, packet) = event else {
            return None;
        };
        let (hand, block) = match &**packet {
            play::Serverbound::UseItemOn(p) => (p.hand, Some((p.pos, p.face))),
            play::Serverbound::UseItem(p) => (p.hand, None),
            _ => return None,
        };
        let guest = host.hub.guest(*conn)?;
        let player = self.guest_record(lp, guest.player);
        let held = if hand == 1 {
            player.items.offhand.as_ref()
        } else {
            player
                .items
                .inventory
                .get(player.selected)
                .and_then(Option::as_ref)
        };
        Some(UseDetail {
            item: held.map(|s| Arc::clone(&s.item)),
            block: block.map(|(pos, face)| (self.block_name(lp, pos), pos, face)),
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
impl crate::game::ServerGame<'_> {
    /// Install a fixture hub and register the turn's and every resting level's hub row.
    pub fn install_test_hub(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut hub: Hub,
    ) {
        let turn_id = Self::hub_register_fixture_level(
            &mut hub,
            &self.common.ui.clocks,
            lp.common.lv.dim(),
            lp.common.lv.clock(),
        );
        hub.mark_store_backed(turn_id);
        lp.lv.set_hub_level(Some(turn_id));
        for (dim, record) in self.server.levels.0.iter_home_mut() {
            let id = Self::hub_register_fixture_level(
                &mut hub,
                &self.common.ui.clocks,
                dim,
                record.common.clock(),
            );
            hub.mark_store_backed(id);
            record.server.set_hub_level(Some(id));
        }
        if let Some(old) = self.server.lan.as_mut() {
            old.hub
                .guests
                .remove_where(&mut self.server.players, |_| false);
        }
        self.server.lan = Some(LanHost::for_test(hub));
    }
}

#[cfg(any(test, feature = "test-support"))]
impl LanHost {
    /// Install an already configured fixture hub without touching the process-wide sync cache.
    pub fn for_test(mut hub: Hub) -> Self {
        hub.dispatch_move_effects = true;
        Self {
            settings: LanSettings {
                port: hub.lan.port,
                guest_commands: false,
                force_game_mode: false,
            },
            hub,
            players_told_left: false,
            spawn_joins: Vec::new(),
            broken: Default::default(),
            anim_epoch: next_lan_anim_epoch(),
            pose_listeners_active: false,
            owner: None,
            waypoints: Default::default(),
            waypoint_dead: Default::default(),
            waypoint_scratch: Default::default(),
            commands: Default::default(),
            quiet: Default::default(),
            far: None,
            native_commands_sent: None,
            sleep_ignored: Default::default(),
            tracked_levels: Default::default(),
            chunk_map_entry: None,
            speeds: Default::default(),
            join_rows: Vec::new(),
            join_keys: Vec::new(),
            tracked_out: Vec::new(),
            live_scratch: Default::default(),
        }
    }
}

#[cfg(test)]
thread_local! {
    static DROP_LAN_IN_TICK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod admission_tests;

#[cfg(test)]
#[path = "join_admission_tests.rs"]
mod join_admission_tests;

#[cfg(test)]
#[path = "tracked_broadcast_tests.rs"]
mod tracked_broadcast_tests;

#[cfg(any(test, feature = "parity-fixtures"))]
pub(in crate::game) mod tests {
    #[cfg(test)]
    use super::{EventTimings, Hub, OFFHAND_SLOT, living_flags};
    #[test]
    #[ignore = "daily"]
    fn player_handshake_dispatch_before_login() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        use mod_api::{Flow, Hooks, ModEntry, PlayerHandshakeEvent, ServerHost, Text};
        use serde_json::{Value, json};
        use std::{
            net::{Shutdown, TcpStream},
            sync::{Arc, Mutex, mpsc},
            thread,
            time::{Duration, Instant},
        };
        use sunrise_core::nbt::Tag;
        use sunrise_protocol::{
            PROTOCOL_VERSION,
            connection::Connection,
            crypto::offline_uuid,
            packets::{Empty, handshake, login, status},
        };
        use sunrise_sim::lan::{Lan, NetConfig, chunks::ChunkEncoder, data::SyncData};

        const WAIT: Duration = Duration::from_secs(5);
        const ORIGINAL: &str = "entry.test\0suffix";
        const REWRITTEN: &str = "route.test\0kept";
        if run_fresh_cases(
            "game::server_side::lan::tests::player_handshake_dispatch_before_login",
            "SUNRISE_PLAYER_HANDSHAKE_CHILD",
            &["login"],
        ) {
            return;
        }

        #[derive(Debug, PartialEq, Eq)]
        struct Seen {
            host: String,
            port: u16,
            protocol: i32,
            peer_ip: Option<String>,
            thread: thread::ThreadId,
        }
        struct Listener {
            rewrite: bool,
            seen: Arc<Mutex<Vec<Seen>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Listener {
            fn player_handshake(
                &self,
                _: &mut dyn ServerHost,
                event: &mut PlayerHandshakeEvent<'_>,
            ) -> Flow {
                self.seen.lock().unwrap().push(Seen {
                    host: event.requested_host.clone(),
                    port: event.requested_port,
                    protocol: event.protocol_version,
                    peer_ip: event.peer_ip.map(str::to_owned),
                    thread: thread::current().id(),
                });
                if self.rewrite {
                    // The handshake's own values are this listener's copy: the next one
                    // still reads what the connection sent.
                    event.requested_port = 1;
                    event.protocol_version = 0;
                    event.peer_ip = Some("10.0.0.1");
                    match event.requested_host.as_str() {
                        "closed.test" => {
                            event.cancelled = true;
                            *event.reason = Some(Text::literal("Fixture refused"));
                        }
                        "default.test" => event.cancelled = true,
                        "item.test" => {
                            event.cancelled = true;
                            let mut style = mod_api::text::TextStyle::default();
                            style.hover = Some(mod_api::text::TextHover::Item {
                                id: "minecraft:stone".into(),
                                count: 1,
                                components: Some(Tag::compound([(
                                    "minecraft:custom_model_data",
                                    Tag::compound([(
                                        "floats",
                                        Tag::List(vec![Tag::Float(0.5f32.to_bits())]),
                                    )]),
                                )])),
                            });
                            *event.reason = Some(Text::literal("Fixture item").with_style(style));
                        }
                        "long.test" => {
                            event.cancelled = true;
                            // Valid Text, longer than the login disconnect's 262144-unit string.
                            *event.reason = Some(Text::literal("a".repeat(262_145)));
                        }
                        "deep.test" => {
                            event.cancelled = true;
                            let mut text = Text::literal("too deep to serialize");
                            for _ in 0..mod_api::text::MAX_TEXT_DEPTH {
                                text = Text::literal("").append(text);
                            }
                            *event.reason = Some(text);
                        }
                        _ if event.requested_host.starts_with("local") => {
                            *event.requested_host = format!("{REWRITTEN}{}", "a".repeat(255));
                        }
                        _ => *event.requested_host = REWRITTEN.into(),
                    }
                }
                Flow::Continue
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = [("handshake_rewrite", true), ("handshake_observe", false)]
            .into_iter()
            .map(|(id, rewrite)| {
                ModEntry::new(
                    id,
                    Box::new(Listener {
                        rewrite,
                        seen: seen.clone(),
                    }),
                )
            })
            .collect::<Vec<_>>()
            .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let (gate, gate_calls) = mpsc::channel();
                    let net = NetConfig {
                        compression_threshold: -1,
                        gate: Some(Arc::new(move |_, addr, uuid, name| {
                            let _ = gate.send((addr, uuid, name.to_owned()));
                            None
                        })),
                        ..NetConfig::loopback(0, "Handshake fixture".into(), 8)
                    };
                    let mut sync = SyncData::empty();
                    sync.add_vanilla_dimension_types();
                    let sync = Arc::new(sync);
                    let lan = Lan::start_with_spawn_preparation(sync.clone(), net).unwrap();
                    let port = lan.port;
                    let shared = lan.shared.clone();
                    let config = super::HubConfig {
                        default_game_mode: 0,
                        guest_commands: false,
                        force_game_mode: false,
                        hardcore: false,
                        view_distance: 10,
                        simulation_distance: 10,
                        allow_flight: false,
                        seed: 0,
                        max_players: 8,
                        integrated: true,
                        levels: Default::default(),
                        level_seeds: Default::default(),
                    };
                    let encoder = ChunkEncoder::new(
                        [] as [(Arc<str>, bool); 0],
                        &sync.builtin,
                        &[],
                        &[],
                        Default::default(),
                    );
                    let hub = Hub::new(lan, sync, encoder, config, game.loop_context.clone());
                    game.install_test_hub(lp, hub);
                    let tcp = || {
                        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
                        let connection =
                            Connection::from_stream(stream.try_clone().unwrap()).unwrap();
                        connection.reader.set_read_timeout(Some(WAIT)).unwrap();
                        (connection, stream)
                    };
                    let intention = |c: &mut Connection, host: &str, port, protocol, intent| {
                        c.send(
                            &handshake::Serverbound::Intention(handshake::Intention {
                                host: host.into(),
                                port,
                                protocol,
                                intent,
                            })
                            .encode(),
                        )
                        .unwrap();
                    };
                    let hello = |c: &mut Connection, name: &str| {
                        c.send(
                            &login::Serverbound::Hello(login::ServerHello {
                                name: name.into(),
                                uuid: 1, // Offline admission derives the UUID from the name instead.
                            })
                            .encode(),
                        )
                        .unwrap();
                    };
                    let login_packet = |c: &mut Connection| {
                        let (id, data) = c.recv().unwrap();
                        login::Clientbound::decode(id, &data).unwrap()
                    };
                    let assert_login = |c: &mut Connection, name: &str, addr| {
                        let login::Clientbound::LoginFinished(done) = login_packet(c) else {
                            panic!("expected LoginFinished for {name}");
                        };
                        assert_eq!(done.profile.name, name);
                        assert_eq!(done.profile.uuid, offline_uuid(name));
                        assert_eq!(
                            gate_calls.try_recv().unwrap(),
                            (addr, offline_uuid(name), name.into())
                        );
                    };
                    let assert_closed = |c: &mut Connection| {
                        assert!(c.recv().unwrap_err().is_end_of_stream());
                    };
                    let observed = |host: &str, port, peer_ip: Option<&str>| Seen {
                        host: host.into(),
                        port,
                        protocol: PROTOCOL_VERSION,
                        peer_ip: peer_ip.map(str::to_owned),
                        thread: thread::current().id(),
                    };
                    let pump = |game: &mut crate::game::ServerGame<'_>,
                                lp: &mut crate::game::server_side::ServerTurn,
                                count| {
                        let deadline = Instant::now() + WAIT;
                        while seen.lock().unwrap().len() < count {
                            assert!(Instant::now() < deadline, "handshake was not dispatched");
                            game.tick_lan_ingress(lp);
                            thread::yield_now();
                        }
                        std::mem::take(&mut *seen.lock().unwrap())
                    };
                    let tcp_ip = Some("127.0.0.1");
                    let (mut c, stream) = tcp();
                    intention(&mut c, ORIGINAL, 25565, PROTOCOL_VERSION, handshake::LOGIN);
                    hello(&mut c, "FirstPeer");
                    assert_eq!(
                        pump(game, lp, 2),
                        [
                            observed(ORIGINAL, 25565, tcp_ip),
                            observed(REWRITTEN, 25565, tcp_ip)
                        ]
                    );
                    assert_login(&mut c, "FirstPeer", stream.local_addr().unwrap());
                    drop((c, stream));

                    let generic = json!({"translate": "multiplayer.disconnect.generic"});
                    for (host, expected) in [
                        ("closed.test", json!("Fixture refused")),
                        ("default.test", generic.clone()),
                        ("deep.test", generic.clone()),
                        ("long.test", generic.clone()),
                        ("item.test", Value::Null),
                    ] {
                        let (mut c, _stream) = tcp();
                        intention(&mut c, host, 25565, PROTOCOL_VERSION, handshake::LOGIN);
                        assert_eq!(pump(game, lp, 1), [observed(host, 25565, tcp_ip)]);
                        let login::Clientbound::Disconnect(refusal) = login_packet(&mut c) else {
                            panic!("expected login disconnect");
                        };
                        let reason: Value = serde_json::from_str(&refusal.reason_json).unwrap();
                        if expected.is_null() {
                            assert_eq!(reason["text"], "Fixture item");
                            let hover = &reason["hover_event"];
                            assert_eq!(
                                (&hover["action"], &hover["id"]),
                                (&json!("show_item"), &json!("minecraft:stone"))
                            );
                            assert_eq!(
                                hover["components"]["minecraft:custom_model_data"]["floats"],
                                json!([0.5])
                            );
                        } else {
                            assert_eq!(reason, expected);
                        }
                        assert_closed(&mut c);
                    }

                    let mut c = Connection::local(
                        game.server
                            .lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .lan
                            .connect_local()
                            .unwrap(),
                    );
                    c.reader.set_read_timeout(Some(WAIT)).unwrap();
                    intention(&mut c, "local.test", 0, PROTOCOL_VERSION, handshake::LOGIN);
                    let long_host = format!("{REWRITTEN}{}", "a".repeat(255));
                    assert_eq!(
                        pump(game, lp, 2),
                        [
                            observed("local.test", 0, None),
                            observed(&long_host, 0, None)
                        ]
                    );
                    hello(&mut c, "LocalPeer");
                    assert_login(&mut c, "LocalPeer", sunrise_sim::lan::conn::MEMORY_ADDRESS);
                    drop(c);

                    // A peer that leaves a whole Hello behind once its handshake was taken reaches
                    // no admission.
                    let mut c = Connection::local(
                        game.server
                            .lan
                            .as_ref()
                            .unwrap()
                            .hub
                            .lan
                            .connect_local()
                            .unwrap(),
                    );
                    intention(&mut c, "local.left", 0, PROTOCOL_VERSION, handshake::LOGIN);
                    let deadline = Instant::now() + WAIT;
                    let handoffs = loop {
                        let handoffs = game.server.lan.as_ref().unwrap().hub.lan.take_handoffs();
                        if !handoffs.is_empty() {
                            break handoffs;
                        }
                        assert!(Instant::now() < deadline, "memory handshake was not queued");
                        thread::yield_now();
                    };
                    hello(&mut c, "LeftPeer");
                    drop(c);
                    game.tick_lan_player_handshakes(lp, handoffs);
                    assert_eq!(seen.lock().unwrap().len(), 2);
                    seen.lock().unwrap().clear();
                    assert_eq!(
                        gate_calls.recv_timeout(Duration::from_millis(500)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    );

                    let (mut c, _stream) = tcp();
                    intention(&mut c, ORIGINAL, 25565, PROTOCOL_VERSION, handshake::STATUS);
                    c.send(&status::Serverbound::StatusRequest(Empty).encode())
                        .unwrap();
                    let (id, bytes) = c.recv().unwrap();
                    assert!(matches!(
                        status::Clientbound::decode(id, &bytes).unwrap(),
                        status::Clientbound::StatusResponse(_)
                    ));
                    c.send(&status::Serverbound::PingRequest(status::Ping { time: 4242 }).encode())
                        .unwrap();
                    let (id, bytes) = c.recv().unwrap();
                    assert_eq!(
                        status::Clientbound::decode(id, &bytes).unwrap(),
                        status::Clientbound::PongResponse(status::Ping { time: 4242 })
                    );
                    assert_closed(&mut c);

                    let (mut c, _stream) = tcp();
                    intention(
                        &mut c,
                        &"a".repeat(256),
                        25565,
                        PROTOCOL_VERSION,
                        handshake::LOGIN,
                    );
                    assert_closed(&mut c);

                    for (protocol, intent, key) in [
                        (
                            PROTOCOL_VERSION - 1,
                            handshake::LOGIN,
                            "multiplayer.disconnect.incompatible",
                        ),
                        (
                            PROTOCOL_VERSION,
                            handshake::TRANSFER,
                            "multiplayer.disconnect.transfers_disabled",
                        ),
                    ] {
                        let (mut c, _stream) = tcp();
                        intention(&mut c, ORIGINAL, 25565, protocol, intent);
                        let login::Clientbound::Disconnect(reason) = login_packet(&mut c) else {
                            panic!("expected vanilla refusal");
                        };
                        assert!(reason.reason_json.contains(key));
                        assert_closed(&mut c);
                    }
                    game.tick_lan_ingress(lp);
                    assert!(seen.lock().unwrap().is_empty());
                    assert_eq!(gate_calls.try_recv(), Err(mpsc::TryRecvError::Empty));

                    shared.set_accepts_transfers(true);
                    let (mut c, stream) = tcp();
                    intention(
                        &mut c,
                        ORIGINAL,
                        25565,
                        PROTOCOL_VERSION,
                        handshake::TRANSFER,
                    );
                    hello(&mut c, "TransferPeer");
                    assert_eq!(
                        pump(game, lp, 2),
                        [
                            observed(ORIGINAL, 25565, tcp_ip),
                            observed(REWRITTEN, 25565, tcp_ip)
                        ]
                    );
                    assert_login(&mut c, "TransferPeer", stream.local_addr().unwrap());
                    drop((c, stream));

                    let (mut c, stream) = tcp();
                    intention(&mut c, ORIGINAL, 25565, PROTOCOL_VERSION, handshake::LOGIN);
                    hello(&mut c, "Abandoned");
                    // Signal EOF to the server without giving up our ability to observe its reply.
                    stream.shutdown(Shutdown::Write).unwrap();
                    assert_eq!(
                        pump(game, lp, 2),
                        [
                            observed(ORIGINAL, 25565, tcp_ip),
                            observed(REWRITTEN, 25565, tcp_ip)
                        ]
                    );
                    assert_closed(&mut c);
                    assert_eq!(gate_calls.try_recv(), Err(mpsc::TryRecvError::Empty));

                    assert!(mod_api::__private::set_mod_enabled(
                        "handshake_rewrite",
                        false
                    ));
                    assert!(mod_api::__private::set_mod_enabled(
                        "handshake_observe",
                        false
                    ));
                    let (mut c, stream) = tcp();
                    intention(
                        &mut c,
                        "closed.test",
                        25565,
                        PROTOCOL_VERSION,
                        handshake::LOGIN,
                    );
                    hello(&mut c, "NoListenerPeer");
                    // No tick is needed; the worker uses the captured table's current enabled set.
                    assert_login(&mut c, "NoListenerPeer", stream.local_addr().unwrap());
                    assert!(seen.lock().unwrap().is_empty());
                    drop((c, stream));

                    // A server draining for a stop still listens and refuses an accepted login.
                    for id in ["handshake_rewrite", "handshake_observe"] {
                        assert!(mod_api::__private::set_mod_enabled(id, true));
                    }
                    shared.refuse_logins();
                    let (mut c, _stream) = tcp();
                    intention(&mut c, ORIGINAL, 25565, PROTOCOL_VERSION, handshake::LOGIN);
                    hello(&mut c, "DrainPeer");
                    assert_eq!(
                        pump(game, lp, 2),
                        [
                            observed(ORIGINAL, 25565, tcp_ip),
                            observed(REWRITTEN, 25565, tcp_ip)
                        ]
                    );
                    let login::Clientbound::Disconnect(refusal) = login_packet(&mut c) else {
                        panic!("expected the shutdown refusal");
                    };
                    assert_eq!(
                        serde_json::from_str::<Value>(&refusal.reason_json).unwrap(),
                        json!({"translate": "multiplayer.disconnect.server_shutdown"})
                    );
                    assert_closed(&mut c);
                    assert_eq!(gate_calls.try_recv(), Err(mpsc::TryRecvError::Empty));
                });
            });
        });
    }

    #[test]
    fn a_burst_of_short_events_still_has_a_slow_tick_note() {
        use sunrise_level::spans;
        // Thread-local recording avoids changing instrumentation on other test threads.
        spans::record_here(true);
        spans::take_notes();
        let mut timings = EventTimings::new(spans::NOTE_MS);
        for _ in 0..200 {
            spans::note(5.0, || "UseItemOn of fixture player".into());
            timings.add("UseItemOn", "fixture player", None::<()>, 5.0);
        }
        assert!(
            spans::take_notes().is_empty(),
            "every individual event is below NOTE_MS"
        );
        for burst in timings.bursts() {
            spans::note(burst.ms, || format!("{} x {}", burst.count, burst.kind));
        }
        let notes = spans::take_notes();
        spans::record_here(false);
        assert_eq!(notes, vec![(1000.0, "200 x UseItemOn".into())]);
    }
    #[cfg(any(test, feature = "parity-fixtures"))]
    use sunrise_sim::mobs::Mob;

    #[cfg(any(test, feature = "parity-fixtures"))]
    fn put_body(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: mod_api::EntityTypeKey,
        at: sunrise_core::geometry::Vec3,
        bounds: sunrise_core::geometry::Aabb,
    ) -> sunrise_sim::store::key::EntityKey {
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id).expect("a non-zero id"),
            kind,
            sunrise_sim::store::base::u128_to_uuid(u128::from(id)),
            at,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        let mut edit = game.edit_server_tx(lp);
        let key = edit
            .spawn(
                base,
                sunrise_sim::store::cold::ColdBase::new(),
                bounds,
                true,
            )
            .expect("the fixture id is free");
        edit.commit().expect("the fixture spawn commits");
        key
    }

    #[cfg(any(test, feature = "parity-fixtures"))]
    pub(in crate::game) fn put_mob_key(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: mod_api::EntityTypeKey,
        at: sunrise_core::geometry::Vec3,
        mob: Mob,
    ) -> sunrise_sim::store::key::EntityKey {
        let key = put_body(game, lp, id, kind, at, mob.bounds_at(at));
        lp.common.lv.bodies.mobs.insert(key, mob);
        key
    }

    #[cfg(test)]
    pub(in crate::game) fn put_mob(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: mod_api::EntityTypeKey,
        at: sunrise_core::geometry::Vec3,
        mob: Mob,
    ) {
        put_mob_key(game, lp, id, kind, at, mob);
    }

    #[cfg(test)]
    pub(in crate::game) fn first_mob(lp: &mut crate::game::server_side::ServerTurn) -> &mut Mob {
        lp.common
            .lv
            .bodies
            .mobs
            .iter_mut()
            .next()
            .expect("the fixture mob")
            .1
    }

    #[cfg(test)]
    pub(in crate::game) fn first_mob_key(
        lp: &crate::game::server_side::ServerTurn,
    ) -> sunrise_sim::store::key::EntityKey {
        lp.common
            .lv
            .bodies
            .mobs
            .iter()
            .next()
            .expect("the fixture mob")
            .0
    }

    #[cfg(test)]
    pub(in crate::game) fn put_boat(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        at: sunrise_core::geometry::Vec3,
    ) {
        let boat = sunrise_gameplay_common::game::boats_common::Boat::new("oak".into(), at, 0.0);
        let key = put_body(
            game,
            lp,
            id,
            mod_api::__private::entity_types::OAK_BOAT,
            at,
            boat.bounds_at(at),
        );
        lp.common.lv.bodies.boats.insert(key, boat);
    }

    fn sync_test_items(
        root: &std::path::Path,
    ) -> std::sync::Arc<sunrise_world::item_defaults::ItemData> {
        use sunrise_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};
        let inputs = std::sync::Arc::new(LoadInputs::new(Default::default(), Default::default()));
        let context = LoadContext::new(DataLoadOrigin::ServerDataLoad, inputs, std::iter::empty());
        std::sync::Arc::new(sunrise_world::item_defaults::ItemData::load(root, context).unwrap())
    }

    struct NoSources;

    impl sunrise_world::rows::RegistryRows for NoSources {
        fn row(
            &self,
            _: sunrise_world::rows::RowRegistry,
            _: &sunrise_core::identifier::Identifier,
        ) -> Option<u32> {
            None
        }
        fn has_tag(
            &self,
            _: sunrise_world::rows::RowRegistry,
            _: &sunrise_core::identifier::Identifier,
            _: u32,
        ) -> bool {
            false
        }
    }

    impl sunrise_world::loot::bind::GenerationSources for NoSources {
        fn rows(&self) -> &dyn sunrise_world::rows::RegistryRows {
            self
        }
        fn has_entry(
            &self,
            _: sunrise_world::loot::kinds::RegistryKind,
            _: &sunrise_core::identifier::Identifier,
        ) -> bool {
            false
        }
        fn has_tag(
            &self,
            _: sunrise_world::loot::kinds::RegistryKind,
            _: &sunrise_core::identifier::Identifier,
        ) -> bool {
            false
        }
        fn has_row_tag(
            &self,
            _: sunrise_world::rows::RowRegistry,
            _: &sunrise_core::identifier::Identifier,
        ) -> bool {
            false
        }
        fn has_param_set(&self, _: &sunrise_core::identifier::Identifier) -> bool {
            false
        }
        fn registered(&self) -> Option<&dyn sunrise_world::loot::bind::LootRegistry> {
            None
        }
    }

    #[test]
    #[ignore = "daily"]
    #[cfg(any())]
    fn guest_climbable_glide() {
        use std::sync::{Arc, atomic::AtomicI32, mpsc};
        use sunrise_gameplay_common::game::{Options, Progress, Settings, load_resources};
        use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest};
        use sunrise_sim::motion::MotionWorld;

        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let res = loaded.resources;
        let mut game = crate::game::ServerGame::new(
            &res,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        let render = sunrise_client::assets::RenderAssets::load(
            &sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            &game.pack.assets,
        )
        .unwrap();
        game.world =
            sunrise_client::assets::test_scene_world(&game.pack.assets, &render, 2).unwrap();

        let sync = Arc::new(sunrise_sim::lan::data::SyncData::empty());
        let net = NetConfig {
            listen: false,
            ..NetConfig::loopback(0, String::new(), 2)
        };
        let lan = sunrise_sim::lan::Lan::start_with(sync.clone(), net).unwrap();
        let encoder = sunrise_sim::lan::chunks::ChunkEncoder::new(
            [] as [(Arc<str>, bool); 0],
            &sunrise_protocol::registry::Builtin::default(),
            &[],
            &[],
            Default::default(),
        );
        let config = sunrise_sim::lan::hub::HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            allow_flight: false,
            seed: 0,
            max_players: 20,
            integrated: true,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        let mut hub =
            sunrise_sim::lan::hub::Hub::new(lan, sync, encoder, config, game.loop_context.clone());
        let (tx, _rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: 1,
                uuid: 1,
                name: "Test".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            1,
            [0.5, 4.0, 0.5],
            8,
        );
        guest.placed = true;
        guest.dimension = "minecraft:overworld".into();
        hub.guests.push(guest);
        game.server.lan = Some(LanHost::for_test(hub));
        for (block, expected) in [
            ("minecraft:ladder", false),
            ("minecraft:scaffolding", false),
            ("minecraft:vine", true),
        ] {
            let state = game.pack.assets.registry.default_state(block).unwrap();
            game.world.set(0, 4, 0, state).unwrap();
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.fall_flying = true);
            game.as_player(1, |game, lp| {
                let player = game.player.as_mut().unwrap();
                let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                let side = game_side!(lp; game);
                MotionWorld {
                    side: &side,
                    entities: &[],
                    player,
                    scene: &mut game.world,
                    assets: &game.pack.assets,
                    collision_binding: game.collision,
                    resources: game.motion,
                    game_time: game.level_data.game_time,
                    health_rules: game.level_data.health_rules,
                    health: &game.health_resources,
                    tag_items: Some(world_items!(game)),
                    damage_tags: &damage_tags,
                    loop_context: &game.loop_context,
                    damage_hooks: &game.damage_hooks,
                    block_registries: Some(&game.pack.block_registries),
                }
                .server_travel()
                .unwrap();
            })
            .unwrap();
            assert_eq!(
                game.server.lan.as_ref().unwrap().hub.guests[0].fall_flying,
                expected,
                "{block}"
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn datapack_damage_world_open_reuses_the_no_pack_preload() {
        run_datapack_damage_world_open_reuses_the_no_pack_preload();
    }

    pub(in crate::game::server_side) fn run_datapack_damage_world_open_reuses_the_no_pack_preload()
    {
        use super::{
            SyncData,
            sync::{SyncCache, cached_sync_data, initialize_world_sync_data},
        };
        use std::{path::Path, sync::Arc};
        use sunrise_world::loot::PackOverlay;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        let item_data = sync_test_items(&root);
        let items =
            sunrise_items::items::Items::catalog(&root, &PackOverlay::NONE, item_data.defaults())
                .unwrap();
        let preloaded = Arc::new(
            SyncData::load(
                &root,
                &PackOverlay::NONE,
                item_data.defaults(),
                &super::sync::server_sources(&root, &item_data, &items, &PackOverlay::NONE)
                    .unwrap(),
                items.loot_generation_arc(),
                &NoSources,
            )
            .unwrap(),
        );
        let mut cache = SyncCache {
            data: Some(super::sync::Synced {
                root: root.join("no-such-resources"),
                with_packs: false,
                generation: item_data.defaults().generation(),
                result: Ok(preloaded.clone()),
            }),
            ..Default::default()
        };
        let damage =
            sunrise_world::damage_source::Catalog::load(&root, &PackOverlay::NONE).unwrap();
        // A missing root makes an accidental second disk read fail, rather
        // than merely comparing equal snapshots loaded twice.
        let absent = root.join("no-such-resources");
        initialize_world_sync_data(
            &mut cache,
            &absent,
            &PackOverlay::NONE,
            &damage,
            &item_data,
            &items,
            &items.loot_generation_arc(),
            &NoSources,
        )
        .unwrap();
        let generation = items.loot_generation_arc();
        let opened = cached_sync_data(
            &mut cache,
            &absent,
            &PackOverlay::NONE,
            &item_data,
            &items,
            &generation,
            &NoSources,
        )
        .unwrap();
        assert!(Arc::ptr_eq(&preloaded, &opened));
        assert!(Arc::ptr_eq(
            &opened,
            &cached_sync_data(
                &mut cache,
                &absent,
                &PackOverlay::NONE,
                &item_data,
                &items,
                &generation,
                &NoSources,
            )
            .unwrap()
        ));
    }

    #[test]
    #[ignore = "daily"]
    fn datapack_damage_world_open_replaces_preload_atomically() {
        run_datapack_damage_world_open_replaces_preload_atomically();
    }

    pub(in crate::game::server_side) fn run_datapack_damage_world_open_replaces_preload_atomically()
    {
        use super::{
            SyncData,
            sync::{SyncCache, cached_sync_data, initialize_world_sync_data},
        };
        use std::{
            path::Path,
            sync::{Arc, Barrier, Mutex},
        };
        use sunrise_world::loot::PackOverlay;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        let item_data = sync_test_items(&root);
        let items = Arc::new(
            sunrise_items::items::Items::catalog(&root, &PackOverlay::NONE, item_data.defaults())
                .unwrap(),
        );
        let preloaded = Arc::new(
            SyncData::load(
                &root,
                &PackOverlay::NONE,
                item_data.defaults(),
                &super::sync::server_sources(&root, &item_data, &items, &PackOverlay::NONE)
                    .unwrap(),
                items.loot_generation_arc(),
                &NoSources,
            )
            .unwrap(),
        );
        let cache = Arc::new(Mutex::new(SyncCache {
            data: Some(super::sync::Synced {
                root: root.clone(),
                with_packs: false,
                generation: item_data.defaults().generation(),
                result: Ok(preloaded.clone()),
            }),
            ..Default::default()
        }));
        let barrier = Arc::new(Barrier::new(2));
        let worker = {
            let cache = cache.clone();
            let barrier = barrier.clone();
            let root = root.clone();
            let item_data = item_data.clone();
            let items = items.clone();
            std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..32 {
                    cached_sync_data(
                        &mut cache.lock().unwrap(),
                        &root,
                        &PackOverlay::NONE,
                        &item_data,
                        &items,
                        &items.loot_generation_arc(),
                        &NoSources,
                    )
                    .unwrap();
                }
            })
        };
        let files = vec![(
            "damage_type/demo:world_heat".into(),
            vec![br#"{"message_id":"world_heat","scaling":"never","exhaustion":0.25}"#.to_vec()],
        )];
        barrier.wait();
        let overlay = PackOverlay::new(&files);
        let damage = sunrise_world::damage_source::Catalog::load(&root, &overlay).unwrap();
        initialize_world_sync_data(
            &mut cache.lock().unwrap(),
            &root,
            &overlay,
            &damage,
            &item_data,
            &items,
            &items.loot_generation_arc(),
            &NoSources,
        )
        .unwrap();
        let opened = cached_sync_data(
            &mut cache.lock().unwrap(),
            &root,
            &overlay,
            &item_data,
            &items,
            &items.loot_generation_arc(),
            &NoSources,
        )
        .unwrap();
        worker.join().unwrap();
        assert!(!Arc::ptr_eq(&preloaded, &opened));
        let id = opened
            .id("minecraft:damage_type", "demo:world_heat")
            .unwrap();
        let later = cached_sync_data(
            &mut cache.lock().unwrap(),
            &root,
            &PackOverlay::NONE,
            &item_data,
            &items,
            &items.loot_generation_arc(),
            &NoSources,
        )
        .unwrap();
        assert!(
            Arc::ptr_eq(&opened, &later),
            "a late helper or disabled pack cannot replace a frozen world"
        );
        let packet = later.registry_packets(true, &sunrise_level::chunk::LevelShapes::VANILLA);
        let packet = packet
            .iter()
            .find(|p| p.registry == "minecraft:damage_type")
            .unwrap();
        assert_eq!(packet.entries[id as usize].id, "demo:world_heat");
        assert!(packet.entries[id as usize].data.is_some());
    }

    #[test]
    #[ignore = "daily"]
    fn datapack_damage_unrelated_packs_do_not_load_sync_data_at_open() {
        run_datapack_damage_unrelated_packs_do_not_load_sync_data_at_open();
    }

    pub(in crate::game::server_side) fn run_datapack_damage_unrelated_packs_do_not_load_sync_data_at_open()
     {
        use super::{
            SyncData,
            sync::{SyncCache, initialize_world_sync_data},
        };
        use std::{path::Path, sync::Arc};
        use sunrise_world::{damage_source::Catalog, loot::PackOverlay};
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        let item_data = sync_test_items(&root);
        let items =
            sunrise_items::items::Items::catalog(&root, &PackOverlay::NONE, item_data.defaults())
                .unwrap();
        let damage = Catalog::load(&root, &PackOverlay::NONE).unwrap();
        let preloaded = Arc::new(
            SyncData::load(
                &root,
                &PackOverlay::NONE,
                item_data.defaults(),
                &super::sync::server_sources(&root, &item_data, &items, &PackOverlay::NONE)
                    .unwrap(),
                items.loot_generation_arc(),
                &NoSources,
            )
            .unwrap(),
        );
        // A recipe-only pack and a damage-tag-only pack must retain main's
        // lazy wire-data path. An absent root proves no full load happens.
        for key in ["recipe/demo:test", "tags/minecraft:damage_type/is_fire"] {
            let files = vec![(key.into(), vec![br#"{"values":[]}"#.to_vec()])];
            let mut cache = SyncCache {
                data: Some(super::sync::Synced {
                    root: root.clone(),
                    with_packs: false,
                    generation: item_data.defaults().generation(),
                    result: Ok(preloaded.clone()),
                }),
                ..Default::default()
            };
            initialize_world_sync_data(
                &mut cache,
                &root.join("absent"),
                &PackOverlay::new(&files),
                &damage,
                &item_data,
                &items,
                &items.loot_generation_arc(),
                &NoSources,
            )
            .unwrap();
            assert!(cache.data.is_none(), "{key} must not eagerly load SyncData");
            assert!(cache.damage.is_some());
        }
        let mut empty = SyncCache::default();
        initialize_world_sync_data(
            &mut empty,
            &root.join("absent"),
            &PackOverlay::NONE,
            &damage,
            &item_data,
            &items,
            &items.loot_generation_arc(),
            &NoSources,
        )
        .unwrap();
        assert!(
            empty.data.is_none(),
            "no-pack worlds need no synchronous fallback load either"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn datapack_damage_lazy_wire_snapshot_survives_reload_before_first_hub() {
        run_datapack_damage_lazy_wire_snapshot_survives_reload_before_first_hub();
    }

    pub(in crate::game::server_side) fn run_datapack_damage_lazy_wire_snapshot_survives_reload_before_first_hub()
     {
        use super::sync::{
            SyncCache, cached_sync_data, initialize_world_sync_data, prepare_sync_reload,
        };
        use std::path::{Path, PathBuf};
        use sunrise_world::{damage_source::Catalog, loot::PackOverlay};
        let root = std::env::var_os("SUNRISE_TEST_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/sunrise-client")
                    .join(sunrise_core::VANILLA_VERSION)
            });
        let item_data = sync_test_items(&root);
        let items =
            sunrise_items::items::Items::catalog(&root, &PackOverlay::NONE, item_data.defaults())
                .unwrap();
        let damage = Catalog::load(&root, &PackOverlay::NONE).unwrap();
        let initial = vec![(
            "dialog/demo:before".into(),
            vec![br#"{"type":"minecraft:notice","title":"Before"}"#.to_vec()],
        )];
        let initial = PackOverlay::new(&initial);
        let (packed, admitted) = sunrise_sim::lan::data::SyncData::stage_registry_definitions(
            &root,
            item_data.defaults(),
            &initial,
            &Default::default(),
            &Default::default(),
            |_| true,
        );
        admitted.unwrap();
        let mut cache = SyncCache {
            packed_registries: Some(std::sync::Arc::new(packed)),
            ..SyncCache::default()
        };
        let generation = items.loot_generation_arc();
        initialize_world_sync_data(
            &mut cache,
            &root,
            &initial,
            &damage,
            &item_data,
            &items,
            &generation,
            &NoSources,
        )
        .unwrap();
        assert!(cache.data.is_none());
        // A late vanilla helper cannot install its overlay over this world.
        cached_sync_data(
            &mut cache,
            &root,
            &PackOverlay::NONE,
            &item_data,
            &items,
            &generation,
            &NoSources,
        )
        .unwrap();
        assert!(cache.data.is_none());
        let changed = vec![
            (
                "damage_type/demo:too_late".into(),
                vec![br#"{"message_id":"too_late","scaling":"never","exhaustion":0.5}"#.to_vec()],
            ),
            (
                "damage_type/minecraft:fall".into(),
                vec![br#"{"message_id":"changed","scaling":"never","exhaustion":0.9}"#.to_vec()],
            ),
            (
                "dialog/demo:after".into(),
                vec![br#"{"type":"minecraft:notice","title":"After"}"#.to_vec()],
            ),
            (
                "tags/demo:damage_type/reloaded".into(),
                vec![
                    br#"{"values":["minecraft:fall",{"id":"demo:too_late","required":false}]}"#
                        .to_vec(),
                ],
            ),
        ];
        let overlay = PackOverlay::new(&changed);
        assert!(prepare_sync_reload(&mut cache, &overlay).is_none());
        let health = damage.reload_tags(&root, &overlay).unwrap();
        let wire = cached_sync_data(
            &mut cache,
            &root,
            &overlay,
            &item_data,
            &items,
            &generation,
            &NoSources,
        )
        .unwrap();
        assert!(wire.id("minecraft:damage_type", "demo:too_late").is_none());
        assert!(health.id("demo:too_late").is_none());
        assert!(wire.id("minecraft:dialog", "demo:before").is_some());
        assert!(wire.id("minecraft:dialog", "demo:after").is_none());
        let fall = wire.id("minecraft:damage_type", "minecraft:fall").unwrap();
        let packets = wire.registry_packets(false, &sunrise_level::chunk::LevelShapes::VANILLA);
        let packet = packets
            .iter()
            .find(|p| p.registry == "minecraft:damage_type")
            .unwrap();
        let definition = health
            .definition(health.id("minecraft:fall").unwrap())
            .unwrap();
        assert_eq!(
            packet.entries[fall as usize].data.as_ref(),
            Some(&definition.to_nbt())
        );
        let tags = wire
            .tags
            .registries
            .iter()
            .find(|r| r.registry == "minecraft:damage_type")
            .unwrap();
        assert_eq!(
            tags.tags
                .iter()
                .find(|t| t.name == "demo:reloaded")
                .unwrap()
                .ids,
            vec![fall]
        );
        assert_eq!(
            health.tag_members("demo:reloaded").collect::<Vec<_>>(),
            vec!["minecraft:fall"]
        );
        // The next world's initial load can register the previously-late type.
        let next = Catalog::load(&root, &overlay).unwrap();
        let mut next_cache = SyncCache::default();
        initialize_world_sync_data(
            &mut next_cache,
            &root,
            &overlay,
            &next,
            &item_data,
            &items,
            &generation,
            &NoSources,
        )
        .unwrap();
        assert!(
            cached_sync_data(
                &mut next_cache,
                &root,
                &overlay,
                &item_data,
                &items,
                &generation,
                &NoSources,
            )
            .unwrap()
            .id("minecraft:damage_type", "demo:too_late")
            .is_some()
        );
    }

    #[test]
    #[ignore = "daily"]
    fn datapack_damage_lazy_wire_load_caches_after_all_packs_are_removed() {
        run_datapack_damage_lazy_wire_load_caches_after_all_packs_are_removed();
    }

    pub(in crate::game::server_side) fn run_datapack_damage_lazy_wire_load_caches_after_all_packs_are_removed()
     {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            "game::server_side::lan::tests::datapack_damage_lazy_wire_load_caches_after_all_packs_are_removed",
            "SUNRISE_LAZY_DAMAGE_CUSTOM_COMPONENTS",
            &["custom"],
        ) {
            return;
        }
        // Component registration is process-global. Exercise the identity path
        // deterministically, without depending on another test's registration.
        sunrise_protocol::item::custom::install(1000, vec!["lazy_damage:test".into()]).unwrap();
        use super::sync::{
            SyncCache, cached_sync_data, initialize_world_sync_data, prepare_sync_reload,
        };
        use std::{path::Path, sync::Arc};
        use sunrise_world::{damage_source::Catalog, loot::PackOverlay};

        fn copy_tree(source: &Path, destination: &Path) {
            std::fs::create_dir_all(destination).unwrap();
            for entry in std::fs::read_dir(source).unwrap() {
                let entry = entry.unwrap();
                let target = destination.join(entry.file_name());
                if entry.path().is_dir() {
                    copy_tree(&entry.path(), &target);
                } else {
                    std::fs::copy(entry.path(), target).unwrap();
                }
            }
        }

        let prepared = std::env::var_os("SUNRISE_TEST_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/sunrise-client")
                    .join(sunrise_core::VANILLA_VERSION)
            });
        let root = std::env::temp_dir().join(format!(
            "sunrise-lazy-wire-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // Keep the cache's resource-root identity stable while making a reload fail.
        // Copy data and the identity inputs, not prepared assets. Custom components
        // make wire loading hash facts.json even when this world's packs are empty.
        copy_tree(&prepared.join("data"), &root.join("data"));
        std::fs::copy(prepared.join("facts.json"), root.join("facts.json")).unwrap();
        let report = sunrise_protocol::registry::Builtin::find(&prepared)
            .expect("prepared test resources require registries.json");
        std::fs::copy(report, root.join("registries.json")).unwrap();
        let item_data = sync_test_items(&prepared);
        let items = sunrise_items::items::Items::catalog(
            &prepared,
            &PackOverlay::NONE,
            item_data.defaults(),
        )
        .unwrap();
        let damage = Catalog::load(&prepared, &PackOverlay::NONE).unwrap();
        let generation = items.loot_generation_arc();
        let files = vec![(
            "recipe/demo:unrelated".into(),
            vec![br#"{"type":"minecraft:crafting_special_mapcloning"}"#.to_vec()],
        )];
        let mut cache = SyncCache::default();
        initialize_world_sync_data(
            &mut cache,
            &root,
            &PackOverlay::new(&files),
            &damage,
            &item_data,
            &items,
            &generation,
            &NoSources,
        )
        .unwrap();
        assert!(cache.data.is_none());
        assert!(prepare_sync_reload(&mut cache, &PackOverlay::NONE).is_none());
        let opened = cached_sync_data(
            &mut cache,
            &root,
            &PackOverlay::NONE,
            &item_data,
            &items,
            &generation,
            &NoSources,
        )
        .unwrap();
        assert!(opened.content_identity.is_some());
        // Remove the private fixture's files so any accidental reload at the same root fails.
        std::fs::remove_dir_all(&root).unwrap();
        assert!(sunrise_protocol::registry::Builtin::find(&root).is_none());
        let reused = cached_sync_data(
            &mut cache,
            &root,
            &PackOverlay::NONE,
            &item_data,
            &items,
            &generation,
            &NoSources,
        )
        .unwrap();
        assert!(Arc::ptr_eq(&opened, &reused));
    }

    /// Off-hand item use sets both bit 0 (`isUsingItem`) and bit 1 (`getUsedItemHand`) for flag 3.
    #[test]
    fn an_off_hand_use_flags_both_the_use_and_the_hand() {
        assert_eq!(living_flags(None, false), 0);
        assert_eq!(living_flags(Some((0, 12)), false), 1);
        assert_eq!(living_flags(Some((OFFHAND_SLOT, 12)), false), 3);
    }

    /// `LivingEntity.startAutoSpinAttack` sets flag 4 independently of item-use bits.
    #[test]
    fn a_riptide_spin_flags_bit_four() {
        assert_eq!(living_flags(None, true), 4);
        assert_eq!(living_flags(Some((0, 12)), true), 5);
        assert_eq!(living_flags(Some((OFFHAND_SLOT, 12)), true), 7);
    }

    /// Composter fill (1500) reaches the acting player too, while block break (2001) excludes them.
    #[test]
    fn the_composter_fill_reaches_the_player_who_filled_it() {
        let actor = Some(4);
        assert_eq!(super::level_event_except(1500, actor, false), None);
        assert_eq!(super::level_event_except(2001, actor, false), actor);
        assert_eq!(super::level_event_except(2001, actor, true), None);
    }

    /// `server_chat` replies reach only the sender as system chat, and canceled messages reach nobody.
    #[test]
    #[ignore = "daily"]
    fn server_chat_replies_reach_the_sender_alone() {
        use super::super::native_entity_refs::tests::with_game;
        use mod_api::{Flow, Hooks, ServerChatEvent, ServerHost};
        use std::sync::{Arc, atomic::AtomicI32, mpsc};
        use sunrise_game_data::text::Text;
        use sunrise_protocol::packets::{configuration::ClientInformation, play};
        use sunrise_sim::lan::hub::{HostEvent, HubConfig, chat::ChatMessage};
        use sunrise_sim::lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest};

        struct Replier;
        #[mod_api::__subscriptions]
        impl Hooks for Replier {
            fn server_chat(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut ServerChatEvent<'_>,
            ) -> Flow {
                event
                    .replies
                    .push(mod_api::Text::literal(format!("heard {}", event.raw_text)));
                if event.raw_text == "secret" {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
        }
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("replier", Box::new(Replier))].into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let settings = super::LanSettings {
                        port: 0,
                        guest_commands: false,
                        force_game_mode: false,
                    };
                    let net = NetConfig {
                        listen: false,
                        announce: false,
                        lod_distance: 0,
                        ..NetConfig::lan(0, String::new(), 3)
                    };
                    let config = HubConfig {
                        default_game_mode: 0,
                        guest_commands: false,
                        force_game_mode: false,
                        hardcore: false,
                        view_distance: 2,
                        simulation_distance: 2,
                        allow_flight: true,
                        seed: 0,
                        max_players: 3,
                        integrated: true,
                        levels: game.server.level_shapes.clone(),
                        level_seeds: game.server.levels.0.runtime.seeds(),
                    };
                    game.lan_host(lp, settings, net, config).unwrap();
                    let mut join = |conn: u32| {
                        let (tx, rx) = mpsc::channel();
                        let key = sunrise_sim::lan::PlayerSlab::allocate(
                            &mut game.server.players,
                            sunrise_sim::lan::ActorIdentity {
                                conn,
                                uuid: conn as u128,
                                entity_id: conn as i32,
                                fake: false,
                                name: format!("guest{conn}").into(),
                            },
                        )
                        .unwrap();
                        let mut guest = Guest::new(
                            key,
                            Joined {
                                conn,
                                uuid: conn as u128,
                                name: format!("guest{conn}"),
                                properties: Vec::new(),
                                info: ClientInformation::new(8),
                                brand: String::new(),
                                sender: PlayerSender::new(tx, Arc::default()),
                                latency: Arc::new(AtomicI32::new(0)),
                                address: "127.0.0.1:1".parse().unwrap(),
                                expected: false,
                            },
                            conn as i32,
                            [0.5, 64.0, 0.5],
                            2,
                        );
                        sunrise_sim::lan::PlayerBodies::body_parts(&mut game.server.players, key)
                            .expect("a fresh record")
                            .seed([0.5, 64.0, 0.5]);
                        guest.placed = true;
                        let server = &mut game.server;
                        server
                            .lan
                            .as_mut()
                            .unwrap()
                            .hub
                            .guests
                            .push(guest, &mut server.players);
                        rx
                    };
                    let (sender, other) = (join(12), join(13));

                    // The chat packets each guest got, in order.
                    let received = |rx: &mpsc::Receiver<Out>| {
                        let mut seen = Vec::new();
                        while let Ok(out) = rx.try_recv() {
                            let bodies = match out {
                                Out::Packet(body) => vec![body],
                                Out::Packets(bodies) => bodies,
                                Out::Disconnect(_) => continue,
                            };
                            for body in bodies {
                                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                                let id = reader.varint().unwrap();
                                match play::Clientbound::decode(id, reader.rest()) {
                                    Ok(play::Clientbound::SystemChat(chat)) => seen.push(format!(
                                        "system {}",
                                        sunrise_game_data::component::name_text(&chat.content)
                                            .plain()
                                    )),
                                    Ok(play::Clientbound::PlayerChat(_)) => {
                                        seen.push("player".to_owned())
                                    }
                                    _ => {}
                                }
                            }
                        }
                        seen
                    };
                    received(&sender);
                    received(&other);
                    let say = |game: &mut crate::game::ServerGame<'_>,
                               lp: &mut crate::game::server_side::ServerTurn,
                               content: &str| {
                        let message = ChatMessage {
                            sender: 12,
                            index: 0,
                            signature: None,
                            content: content.to_owned(),
                            timestamp: 0,
                            salt: 0,
                            last_seen: Vec::new(),
                            unsigned_content: None,
                        };
                        let bound = play::ChatTypeBound {
                            chat_type: 0,
                            name: sunrise_sim::lan::data::component_nbt(
                                &Text::literal("guest12").component(),
                            ),
                            target: None,
                        };
                        let event = HostEvent::ChatSubmitted {
                            message: Box::new(message),
                            bound: Box::new(bound),
                            name: "guest12".into(),
                        };
                        let host = game.server.lan.take().unwrap();
                        game.server.lan =
                            game.lan_process_events(lp, host, [event], [0.5, 64.0, 0.5]);
                    };

                    say(game, lp, "secret");
                    assert_eq!(received(&sender), ["system heard secret"]);
                    assert!(received(&other).is_empty());

                    say(game, lp, "hello");
                    assert_eq!(received(&sender), ["system heard hello", "player"]);
                    assert_eq!(received(&other), ["player"]);
                });
            });
        });
    }

    /// A guest who left takes its menu owners and its record with it (`HostEvent::Left`), and another guest's stay.
    #[test]
    #[ignore = "daily"]
    fn a_guest_who_left_has_no_menu_owners() {
        use sunrise_sim::lan::hub::HostEvent;
        use sunrise_sim::menu::{Kind, Menu};
        use {
            crate::game::server_side::decision_engine_server::ServerDecisionTarget,
            sunrise_gameplay_common::game::transactions::decision::Admission,
        };
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                for conn in [12, 13] {
                    *game.guest_menus_mut(lp, conn).unwrap().crafting.inventory =
                        Some(Box::new(Menu::new(Kind::Inventory)));
                }
                let host = game.server.lan.as_mut().unwrap();
                // The hub takes a guest out of its list before it reports the leave.
                let guest = host.hub.guests.remove(0, &mut game.server.players);
                assert_eq!(guest.conn, 12);
                let key = guest.player;
                let event = HostEvent::Left(Box::new(guest));
                let host = game.server.lan.take().unwrap();
                game.server.lan = game.lan_process_events(lp, host, [event], [0.5, 64.0, 0.5]);
                assert!(game.guest_menus(lp, 12).is_none());
                assert_eq!(
                    game.server.players.home(key),
                    crate::game::server_side::players::Home::Gone
                );
                assert!(game.guest_menus(lp, 13).is_some());
                assert!(matches!(
                    ServerDecisionTarget::admit(game, lp, 12),
                    Err(Admission::MissingHolder)
                ));
                assert!(ServerDecisionTarget::admit(game, lp, 13).is_ok());
            });
        });
    }

    /// A fault on one leave of a polled batch leaves no record of the batch pending, and the unreached one saved with the boat it rides alone.
    #[test]
    #[ignore = "daily"]
    fn a_fault_on_one_leave_strands_neither_departing_record() {
        use crate::game::server_side::players::{
            Home,
            failpoint::{self, At},
        };
        use sunrise_sim::lan::hub::HostEvent;
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                let boat = 700;
                super::tests::put_boat(game, lp, boat, sunrise_core::geometry::Vec3::ZERO);
                game.as_player(lp, 13, |game, lp| game.start_riding(lp, boat))
                    .expect("guest 13 takes a turn");
                let host = game.server.lan.as_mut().unwrap();
                for conn in [12, 13] {
                    host.hub.update_guest(conn, |g| g.placed = true).unwrap();
                }
                // The hub takes both guests out of its list before it reports the leaves.
                let first = host.hub.guests.remove(0, &mut game.server.players);
                let second = host.hub.guests.remove(0, &mut game.server.players);
                assert_eq!((first.conn, second.conn), (12, 13));
                let keys = [first.player, second.player];
                let unreached = second.uuid;
                let root = game
                    .server
                    .session
                    .0
                    .root()
                    .expect("the fixture has a world root")
                    .clone();
                assert!(
                    !root
                        .with_dir(|dir| sunrise_sim::lan::playerdata::exists(dir, unreached))
                        .unwrap()
                );
                let events = [
                    HostEvent::Left(Box::new(first)),
                    HostEvent::Left(Box::new(second)),
                ];
                let host = game.server.lan.take().unwrap();
                failpoint::arm(At::Leave, "leave fault");
                let fault = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.lan_process_events(lp, host, events, [0.5, 64.0, 0.5])
                }))
                .err()
                .expect("the leave fault propagates");
                assert_eq!(
                    crate::game::dedicated::panic_message(fault.as_ref()),
                    "leave fault"
                );
                assert!(!failpoint::armed());
                for key in keys {
                    assert_eq!(game.server.players.home(key), Home::Gone);
                }
                assert_eq!(game.server.players.live_count(), 0);
                assert!(game.server.lan.as_ref().unwrap().hub.departing.is_none());
                assert!(
                    root.with_dir(|dir| sunrise_sim::lan::playerdata::exists(dir, unreached))
                        .unwrap(),
                    "the unreached leaver's data is saved"
                );
                let rel = sunrise_sim::save::root::RelPath::new(&format!(
                    "players/data/{}.dat",
                    sunrise_protocol::crypto::uuid_string(unreached)
                ))
                .expect("a player file path is plain");
                let saved = root
                    .read_dat(&rel)
                    .expect("the root is open")
                    .expect("the unreached leaver's file reads");
                assert!(
                    saved
                        .get("RootVehicle")
                        .and_then(|v| v.get("Entity"))
                        .is_some(),
                    "the unreached leaver's file names the boat it rode alone"
                );
                assert!(
                    lp.common
                        .lv
                        .store
                        .by_id(mod_api::EntityId::new(boat).expect("a non-zero id"))
                        .is_none(),
                    "the boat left the world with its only rider"
                );
            });
        });
    }

    /// A host that is already gone still ends the player session when the server closes.
    #[test]
    #[ignore = "daily"]
    fn losing_the_host_still_closes_the_player_session() {
        use crate::game::server_side::players::Home;
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                let keys: Vec<_> = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .map(|g| g.player)
                    .collect();
                drop(game.server.lan.take());
                for key in &keys {
                    assert_ne!(game.server.players.home(*key), Home::Gone);
                }
                game.lan_disconnect(lp, false);
                for key in keys {
                    assert_eq!(game.server.players.home(key), Home::Gone);
                }
                assert_eq!(game.server.players.live_count(), 0);
            });
        });
    }

    /// Running an ordinary world tick and shared guest queries with no LAN hub never panics.
    #[test]
    #[ignore = "daily"]
    fn ordinary_world_tick_without_lan_hub_does_not_panic() {
        use crate::game::native_entity_refs::tests::with_game;
        with_game(|game| {
            game.with_turn(|game, lp| {
                assert!(game.server.lan.is_none());
                assert!(lp.lv.hub_level.is_none());
                game.rebuild_chunk_tickets(lp, false);
                let mut boxes = Vec::new();
                game.lan_block_trigger_boxes_into(lp, &mut boxes);
                assert!(boxes.is_empty());
                assert!(game.lan_guest_feet(lp).is_empty());
                game.tick_world(lp, true).unwrap();
            });
        });
    }
}

#[cfg(any(test, feature = "parity-fixtures"))]
pub(in crate::game) mod sources_tests {
    #[cfg(test)]
    use super::sync::overlay_key;
    #[cfg(test)]
    use sunrise_world::loot::PackOverlay;

    /// A pack set is told apart by its bytes, so a preload read without
    /// packs is not adopted by a world that has them.
    #[test]
    fn the_server_sources_key_follows_the_packs_bytes() {
        let files = vec![("recipe/a:b".to_owned(), vec![b"{}".to_vec()])];
        let changed = vec![("recipe/a:b".to_owned(), vec![b"{ }".to_vec()])];
        let key = |files: &[(String, Vec<Vec<u8>>)]| {
            overlay_key(&PackOverlay {
                conditions: &sunrise_world::conditions::LoadConditions::vanilla(),
                files,
                ..PackOverlay::default()
            })
        };
        assert_eq!(key(&files), key(&files.clone()));
        assert_ne!(key(&files), key(&changed));
        assert_ne!(key(&files), key(&[]));
    }
    include!("sulfur_cube_meta_tests.rs");
}

#[cfg(any(test, feature = "test-support"))]
pub mod world_spawn_sync_tests {
    use super::*;
    use std::sync::{Arc, atomic::AtomicI32, mpsc};
    use sunrise_sim::lan::{Joined, Out, PlayerSender, guest::Guest};

    pub fn host(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> mpsc::Receiver<Out> {
        host_for(game, lp)
    }

    /// An integrated LAN host with one placed guest (uuid 1) in the Nether.
    pub fn host_for(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> mpsc::Receiver<Out> {
        game.lan_host(
            lp,
            LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                listen: false,
                announce: false,
                ..NetConfig::loopback(0, String::new(), 2)
            },
            HubConfig {
                default_game_mode: 0,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                allow_flight: false,
                seed: 0,
                max_players: 20,
                integrated: true,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        game.server.next_entity = game.server.next_entity.max(1);
        let (tx, rx) = mpsc::channel();
        let key = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: 1,
                uuid: 1,
                entity_id: 1,
                fake: false,
                name: "SpawnTest".into(),
            },
        )
        .unwrap();
        let mut guest = Guest::new(
            key,
            Joined {
                conn: 1,
                uuid: 1,
                name: "SpawnTest".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(2),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            1,
            [0.5, 80.0, 0.5],
            2,
        );
        sunrise_sim::lan::PlayerBodies::body_parts(&mut game.server.players, key)
            .expect("a fresh record")
            .seed([0.5, 80.0, 0.5]);
        guest.placed = true;
        guest.dimension = "minecraft:the_nether".into();
        let server = &mut game.server;
        server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .push(guest, &mut server.players);
        rx
    }
}

pub(in crate::game) mod advancement_records;

#[cfg(test)]
include!("advancement_save_tests.rs");

#[cfg(test)]
pub(in crate::game) mod merchant_packet_tests {
    //! Vanilla notifyTrade changes the live offer while its frozen owner retains
    //! the last outbound offer packet. No sockets, server loop or world generation.

    use mod_api::HostTransaction;
    use sunrise_gameplay_common::game::{
        chat_common::ChatCommonGameExt1 as _, tables::GameItems as _,
    };

    pub(in crate::game) struct ReplaceOnTradeVoice {
        buyer: mod_api::PlayerRef,
        pub(in crate::game) abort: bool,
    }

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ReplaceOnTradeVoice {
        fn play_level_sound_at_position(
            &self,
            host: mod_api::HostSide<'_>,
            event: &mut mod_api::PlayLevelSoundAtPositionEvent,
        ) -> mod_api::Flow {
            if event.sound.to_string() == "minecraft:entity.villager.no" {
                let mod_api::HostSide::Server(host) = host else {
                    panic!("the trade voice is a server level sound");
                };
                let open = |host: &mut dyn mod_api::ServerHost| {
                    self.buyer
                        .open_chest_menu(
                            host,
                            1,
                            mod_api::Text::literal("Replacement"),
                            Vec::new(),
                            mod_api::MenuReplace::InPlace,
                        )
                        .unwrap();
                };
                if self.abort {
                    let aborted = host.transaction(|host, _| {
                        open(host);
                        Err::<(), _>(())
                    });
                    assert_eq!(aborted, Err(mod_api::TransactionError::Aborted(())));
                } else {
                    open(host);
                }
            }
            mod_api::Flow::Continue
        }
    }

    #[test]
    #[ignore = "daily"]
    fn merchant_take_keeps_packet_snapshot_until_price_refresh() {
        use crate::game::native_entity_refs::tests::{
            bind_local_player, run_fresh_cases, with_game,
        };
        use std::sync::{Arc, atomic::AtomicI32, mpsc};
        use sunrise_core::{
            geometry::Vec3,
            random::{LegacyRandom, RandomSource},
        };
        use sunrise_protocol::packets::play::{self, Clientbound};
        use sunrise_sim::{
            merchant::TradeFeedback,
            mobs::{Damage, Mob},
        };

        const CHILD: &str = "SUNRISE_MERCHANT_HURT_PACKETS_CHILD";
        if run_fresh_cases(
            "game::server_side::lan::merchant_packet_tests::merchant_take_keeps_packet_snapshot_until_price_refresh",
            CHILD,
            &[
                "nonbuyer-first",
                "buyer-first",
                "sound-replaces-menu",
                "sound-replaces-suspended-menu",
                "sound-replaces-suspended-menu-abort",
            ],
        ) {
            return;
        }
        let case = std::env::var(CHILD).unwrap();
        let buyer_first = case == "buyer-first";
        use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest};

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                game.set_allow_commands(true);

                let mut sync = sunrise_sim::lan::data::SyncData::empty();
                for (registry, names) in [
                    (
                        "minecraft:menu",
                        vec![
                            "minecraft:merchant".to_owned(),
                            "minecraft:generic_9x1".to_owned(),
                        ],
                    ),
                    (
                        "minecraft:entity_type",
                        vec!["minecraft:villager".to_owned()],
                    ),
                    (
                        "minecraft:damage_type",
                        vec!["minecraft:player_attack".to_owned()],
                    ),
                    (
                        "minecraft:item",
                        vec![
                            "minecraft:air".to_owned(),
                            "minecraft:emerald".to_owned(),
                            "minecraft:glass".to_owned(),
                            "minecraft:rabbit_foot".to_owned(),
                            "minecraft:glowstone".to_owned(),
                        ],
                    ),
                ] {
                    sync.builtin.registries.insert(
                        registry.to_owned(),
                        sunrise_protocol::registry::Ids::from_names(names),
                    );
                }
                sync.add_vanilla_dimension_types();
                let sync = Arc::new(sync);
                let net = NetConfig {
                    listen: false,
                    announce: false,
                    ..NetConfig::loopback(0, String::new(), 2)
                };
                let lan = sunrise_sim::lan::Lan::start_with(sync.clone(), net).unwrap();
                let encoder = sunrise_sim::lan::chunks::ChunkEncoder::new(
                    [] as [(Arc<str>, bool); 0],
                    &sunrise_protocol::registry::Builtin::default(),
                    &[],
                    &[],
                    Default::default(),
                );
                let config = sunrise_sim::lan::hub::HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
                    force_game_mode: false,
hardcore: false,
view_distance: 10,
simulation_distance: 10,
allow_flight: false,
seed: 0,
max_players: 20,
integrated: true,
levels: Default::default(),
level_seeds: Default::default(),
}
;
let mut hub = sunrise_sim::lan::hub::Hub::new(lan,
sync,
encoder,
config,
game.loop_context.clone(),
);
let ow_level = hub.register_level(sunrise_core::level_key::LevelKey::OVERWORLD);
hub.mark_store_backed(ow_level);
lp.lv.set_hub_level(Some(ow_level));
let (tx,
rx) = mpsc::channel();
let key = sunrise_sim::lan::PlayerSlab::allocate(&mut game.server.players,
sunrise_sim::lan::ActorIdentity {
conn: 1,
uuid: 2,
entity_id: 1,
fake: false,
name: "Test".into(),
}
,
).unwrap();
let mut guest = Guest::new(key,
Joined {
conn: 1,
uuid: 2,
name: "Test".into(),
properties: Vec::new(),
info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
brand: String::new(),
sender: PlayerSender::new(tx,
Arc::default()),
latency: Arc::new(AtomicI32::new(0)),
address: "127.0.0.1:1".parse().unwrap(),
expected: false,
}
,
1,
[0.5,
4.0,
0.5],
8,
);
sunrise_sim::lan::PlayerBodies::body_parts(&mut game.server.players,
key).expect("a fresh record").seed([0.5,
4.0,
0.5]);
guest.placed = true;
guest.dimension = "minecraft:overworld".into();
guest.sent_chunks.insert((0,
0));
if !lp.common.lv.world.chunks.contains_key(&(0,
0)) {
lp.common.lv.world.chunks.insert((0,
0),
Arc::new(sunrise_level::chunk::Chunk::empty(0,
0)));
}
game.server.players.get_mut(key).expect("the allocated record").common.inventory[0] = Some(sunrise_items::items::ItemStack::new("minecraft:emerald",
8));
hub.guests.push(guest,
&mut game.server.players);
game.server.lan = Some(super::LanHost {
hub,
spawn_joins: Vec::new(),
players_told_left: false,
settings: super::LanSettings {
port: 0,
guest_commands: false,
force_game_mode: false,
}
,
broken: Default::default(),
anim_epoch: super::next_lan_anim_epoch(),
pose_listeners_active: false,
owner: None,
waypoints: Default::default(),
waypoint_dead: Default::default(),
waypoint_scratch: Default::default(),
commands: Default::default(),
quiet: Default::default(),
far: None,
native_commands_sent: None,
sleep_ignored: Default::default(),
tracked_levels: Default::default(),
chunk_map_entry: None,
speeds: Default::default(),
join_rows: Vec::new(),
join_keys: Vec::new(),
tracked_out: Vec::new(),
live_scratch: Default::default(),
}
);

                use sunrise_gameplay_common::game::trading_common::MerchantState;
                use sunrise_items::items::ItemStack;
                use sunrise_sim::merchant::{ItemCost, MerchantOffer, Session};
                let offer = MerchantOffer {
                    base_cost_a: ItemCost {
                        stack: ItemStack::new("minecraft:emerald", 4),
                    },
                    cost_b: None,
                    result: ItemStack::new("minecraft:glass", 3),
                    uses: 0,
                    max_uses: 100,
                    reward_exp: false,
                    special_price_diff: 0,
                    demand: 0,
                    price_multiplier: 0.0,
                    xp: 1,
                };
                let mut session = Session::new(vec![offer], true);
                session.xp = 20;
                session.level = 2;
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:villager")
                    .unwrap()
                    .clone();
                let mut mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
                mob.extra.trade = Some(Box::new(sunrise_sim::merchant::Trader {
                    xp: 20,
                    offers: session.offers.clone(),
                    ..Default::default()
                }));
                super::tests::put_mob(
                    game,
                    lp,
                    77,
                    mod_api::__private::entity_types::VILLAGER,
                    sunrise_core::geometry::Vec3::new(0.5, 4.0, 2.5),
                    mob,
                );
                game.lan_open_merchant(lp,
                    1,
                    MerchantState {
                        session: Box::new(session),
                        scroll: 0,
                        dragging: false,
                        focused: None,
                        mob: Some(77),
                        name: Some(sunrise_game_data::text::Text::literal("Packet timing")),
                    },
                );
                fn packets(
                    rx: &std::sync::mpsc::Receiver<sunrise_sim::lan::Out>,
                ) -> (
                    Vec<sunrise_protocol::packets::play::MerchantOffers>,
                    Vec<sunrise_protocol::packets::play::ContainerSetContent>,
                ) {
                    let mut offers = Vec::new();
                    let mut contents = Vec::new();
                    for out in rx.try_iter() {
                        let sunrise_sim::lan::Out::Packet(body) = out else {
                            continue;
                        };
                        let mut reader = sunrise_protocol::buf::Reader::new(&body);
                        let id = reader.varint().unwrap();
                        match Clientbound::decode(id, reader.rest()).unwrap() {
                            sunrise_protocol::packets::play::Clientbound::MerchantOffers(packet) => {
                                offers.push(packet)
                            }
                            sunrise_protocol::packets::play::Clientbound::ContainerSetContent(
                                packet,
                            ) => contents.push(packet),
                            _ => {}
                        }
                    }
                    (offers, contents)
                }
                let initial = packets(&rx).0;
                assert_eq!(initial.len(), 1);
                assert_eq!(initial[0].offers[0].uses, 0);
                game.lan_select_trade(lp, 1, 0);
                assert!(
                    packets(&rx).0.is_empty(),
                    "selecting does not resend offers"
                );
                let window = initial[0].container;
                // Real ContainerClick on the merchant result slot, through the same
                // native path as the parity harness. Vanilla notifyTrade increments
                // uses/XP but sends no offers until the later reputation AI phase.
                let click = sunrise_protocol::packets::play::ContainerClick {
                    container: window,
                    state: 0,
                    slot: 2,
                    button: 0,
                    input: 0,
                    changed: Vec::new(),
                    carried: None,
                };
                assert!(game.lan_merchant_click(lp, 1, &click));
                let state = &game.guest_menus(lp, 1).unwrap()
                    .merchant
                    .as_ref()
                    .unwrap()
                    .merchant
                    .session;
                assert_eq!(state.offers[0].uses, 1);
                assert_eq!(state.xp, 21);
                let (offers, contents) = packets(&rx);
                assert!(
                    offers.is_empty(),
                    "a take leaves the last offer packet untouched"
                );
                let content = contents.last().expect("take sends real inventory contents");
                assert_eq!(content.items[0].as_ref().unwrap().count, 4);
                assert_eq!(content.items[2].as_ref().unwrap().count, 3);
                assert_eq!(content.carried.as_ref().unwrap().count, 3);
                let second = sunrise_protocol::packets::play::ContainerClick {
                    state: content.state,
                    ..click
                };
                assert!(game.lan_merchant_click(lp, 1, &second));
                let (offers, contents) = packets(&rx);
                assert!(offers.is_empty(), "the second take also keeps the snapshot");
                let content = contents.last().expect("second take sends contents");
                assert!(content.items[0].is_none());
                assert!(content.items[2].is_none());
                assert_eq!(content.carried.as_ref().unwrap().count, 6);
                let state = &game.guest_menus(lp, 1).unwrap()
                    .merchant
                    .as_ref()
                    .unwrap()
                    .merchant
                    .session;
                assert_eq!(state.offers[0].uses, 2);
                assert_eq!(state.xp, 22);
                // An actual price refresh sends the snapshot even if only uses/XP
                // changed, and even a repeated refresh must reach the client.
                game.lan_merchant_reputation(lp, 0, None, TradeFeedback::Current);
                assert!(
                    packets(&rx).0.is_empty(),
                    "unrelated merchants do not refresh this menu"
                );
                game.lan_merchant_reputation(lp, 77, None, TradeFeedback::Current);
                let refreshed = packets(&rx).0;
                assert_eq!(refreshed.len(), 1);
                assert_eq!(refreshed[0].offers[0].uses, 2);
                assert_eq!(refreshed[0].xp, 22);
                game.lan_merchant_reputation(lp, 77, None, TradeFeedback::Current);
                assert_eq!(
                    packets(&rx).0.len(),
                    1,
                    "price refresh sends even an unchanged offer"
                );
                game.lan_guest_packet(lp,
                    1,
                    play::Serverbound::ContainerClose(play::ContainerClose { container: window }),
                );
                assert!(
                    game.guest_menus(lp, 1).unwrap()
                        .merchant
                        .is_none()
                );
                assert!(packets(&rx).0.is_empty(), "closing does not resend offers");

                // Crossing the real level-two boundary runs updateSpecialPrices while
                // taking the result, so the new level's offers must reach the guest.
                let mut session = Session::new(
                    super::tests::first_mob(lp)
                        .extra
                        .trade
                        .as_ref()
                        .unwrap()
                        .offers
                        .clone(),
                    true,
                );
                session.offers[0].uses = 0;
                session.xp = 69;
                session.level = 2;
                session.profession = "minecraft:cleric".into();
                let sequences = Session::sequences_needed(
                    &game.stations().trades,
                    &session.profession,
                    session.level,
                );
                assert!(!sequences.is_empty(), "prepared cleric trade sets exist");
                for id in sequences {
                    let random = sunrise_sim::merchant::sequence_random(0, &id);
                    session.sequences.insert(id, random);
                }
                let buyer = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                let record = game.server.players.get_mut(buyer).unwrap();
                record.common.inventory[0] = Some(ItemStack::new("minecraft:emerald", 8));
                record.common.carried = None;
                game.lan_open_merchant(lp,
                    1,
                    MerchantState {
                        session: Box::new(session),
                        scroll: 0,
                        dragging: false,
                        focused: None,
                        mob: Some(77),
                        name: Some(sunrise_game_data::text::Text::literal(
                            "Level-up packet timing",
                        )),
                    },
                );
                let opened = packets(&rx).0;
                assert_eq!(opened.len(), 1);
                game.lan_select_trade(lp, 1, 0);
                assert!(packets(&rx).0.is_empty());
                let click = sunrise_protocol::packets::play::ContainerClick {
                    container: opened[0].container,
                    state: 0,
                    ..second
                };
                assert!(game.lan_merchant_click(lp, 1, &click));
                let (offers, contents) = packets(&rx);
                assert_eq!(offers.len(), 1, "level-up price refresh sends new offers");
                assert_eq!(offers[0].level, 3);
                assert_eq!(offers[0].xp, 70);
                assert_eq!(offers[0].offers[0].uses, 1);
                assert!(offers[0].offers.len() > opened[0].offers.len());
                let content = contents.last().expect("level-up take sends contents");
                assert_eq!(content.items[0].as_ref().unwrap().count, 4);
                assert_eq!(content.carried.as_ref().unwrap().count, 3);

                // `setLastHurtByMob` refreshes the matching buyer before event 13 and the
                // damage packet. Another player gets anger but no offer; mobs and lethal
                // blows show no anger. Keep the victim's same-tick cooldown throughout.
                let gm = game
                    .guest_menus_mut(lp, 1)
                    .unwrap()
                    .merchant
                    .as_mut()
                    .unwrap();
                assert!(
                    gm.slots[2].is_some(),
                    "the buyer could still afford the old price"
                );
                assert_eq!(gm.slots[0].as_ref().unwrap().count, 4);
                gm.merchant.session.offers[0].price_multiplier = 0.2;
                let merchant_window = gm.window;
                game.lan_deliver_arrivals(lp);
                let hub = &mut game.server.lan.as_mut().unwrap().hub;
                assert!(hub.guests[0].tracker.is_tracking(77));
                rx.try_iter().for_each(drop);

                let at = [0.5, 4.0, 0.5];
                let console_body = Box::new(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    Vec3::new(at[0], at[1], at[2]),
                ));
                game.with_console_body(lp, console_body, |game, lp| {
                    bind_local_player(game, lp, 300, 3);
                    super::tests::first_mob(lp).ambient_timer = 0;
                    super::tests::first_mob(lp).random = LegacyRandom::new(42);
                    let mut random = LegacyRandom::new(42);
                    let pitch = (random.next_float() - random.next_float()) * 0.2 + 1.0;
                    if buyer_first {
                        // The yes/no voice consumes the first pitch pair, then hurt consumes the second.
                        random.next_float();
                        random.next_float();
                    }
                    let record = || {
                        let mut actual = Vec::new();
                        for out in rx.try_iter() {
                            let sunrise_sim::lan::Out::Packet(body) = out else {
                                continue;
                            };
                            let mut reader = sunrise_protocol::buf::Reader::new(&body);
                            let id = reader.varint().unwrap();
                            match Clientbound::decode(id, reader.rest()).unwrap() {
                                Clientbound::MerchantOffers(packet) => {
                                    let offer = &packet.offers[0];
                                    actual.push(format!(
                                        "offer:{}",
                                        offer.cost_a.count + offer.special_price
                                    ));
                                }
                                Clientbound::EntityEvent(packet)
                                    if packet.id == 77 && packet.event == 13 =>
                                {
                                    actual.push("entity:13".to_owned());
                                }
                                Clientbound::DamageEvent(packet) if packet.id == 77 => {
                                    actual.push("damage".to_owned());
                                }
                                Clientbound::Sound(packet)
                                    if packet.sound.1.as_ref().is_some_and(|(name, _)| {
                                        name == "minecraft:entity.villager.no"
                                    }) =>
                                {
                                    assert_eq!(packet.pitch.to_bits(), pitch.to_bits());
                                    actual.push("no".to_owned());
                                }
                                Clientbound::Sound(packet)
                                    if packet.sound.1.as_ref().is_some_and(|(name, _)| {
                                        name == "minecraft:entity.villager.hurt"
                                    }) =>
                                {
                                    actual.push("sound".to_owned());
                                }
                                Clientbound::ContainerSetSlot(packet)
                                    if packet.container == merchant_window =>
                                {
                                    assert_eq!(packet.slot, 2, "only the result slot changed");
                                    assert!(packet.item.is_none());
                                    actual.push("result:empty".to_owned());
                                }
                                Clientbound::ContainerSetContent(packet)
                                    if packet.container == merchant_window =>
                                {
                                    panic!("a price refresh must not send another player's inventory");
                                }
                                _ => {}
                            }
                        }
                        actual
                    };
                    let other_hit = |game: &mut crate::game::ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn, amount| {
                        let key = super::tests::first_mob_key(lp);
                        assert_eq!(
                            game.hurt_by_player(lp, key, amount, Damage::player(at)),
                            (true, false)
                        );
                    };
                    let buyer_hit = |game: &mut crate::game::ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn, amount| {
                        let key = super::tests::first_mob_key(lp);
                        assert_eq!(
                            game.as_player(lp, 1, |g, lp| g.hurt_by_player(lp, key, amount, Damage::player(at))),
                            Some((true, false))
                        );
                    };
                    if case.starts_with("sound-replaces-") {
                        let buyer = game.server_player(lp, 2).expect("buyer player handle");
                        let abort = case.ends_with("-abort");
                        let mods = vec![mod_api::ModEntry::new(
                            "replace_on_trade_voice",
                            Box::new(ReplaceOnTradeVoice { buyer, abort }),
                        )]
                        .into();
                        mod_platform::testing::with_mods(mods, || {
                            if case.starts_with("sound-replaces-suspended-menu") {
                                let mut inner = sunrise_gameplay_common::game::server_side::native_item_places::tests::guest(2);
                                inner.dimension = "minecraft:overworld".into();
                                inner.player = sunrise_sim::lan::PlayerSlab::allocate(
                                    &mut game.server.players,
                                    sunrise_sim::lan::ActorIdentity {
                                        conn: inner.conn,
                                        uuid: inner.uuid,
                                        entity_id: inner.entity_id,
                                        fake: inner.is_fake(),
                                        name: inner.name.as_str().into(),
                                    },
                                )
                                .unwrap();
                                let server = &mut game.server;
                                server
                                    .lan
                                    .as_mut()
                                    .unwrap()
                                    .hub
                                    .guests
                                    .push(inner, &mut server.players);
                                game.as_player(lp, 1, |game, lp| {
                                    game.as_player(lp, 2, |game, lp| {
                                        // A player-owned event (such as a cloud) can refresh prices
                                        // even when that player isn't the current actor.
                                        sunrise_sim::mobs::villager::ext_mut(super::tests::first_mob(lp))
                                            .gossips
                                            .add(
                                                [0, 0, 0, 2],
                                                sunrise_sim::gossip::GossipType::MinorNegative,
                                                sunrise_sim::gossip::REPUTATION_CHANGE_PER_EVENT,
                                            );
                                        game.lan_merchant_reputation(lp,
                                            77,
                                            Some([0, 0, 0, 2]),
                                            TradeFeedback::AtHurt(Some(1.0)),
                                        );
                                    })
                                    .unwrap();
                                })
                                .unwrap();
                            } else {
                                buyer_hit(game, lp, 1.0);
                            }
                        });
                        let host = game.server.lan.as_ref().unwrap();
                        let buyer = host.hub.guest(1).unwrap();
                        let buyer_items = &game.server.players.get(buyer.player).unwrap().common;
                        let emeralds = buyer_items
                            .inventory
                            .iter()
                            .flatten()
                            .filter(|item| item.item.as_ref() == "minecraft:emerald")
                            .map(|item| item.count)
                            .sum::<u32>();
                        let (offers, contents) = packets(&rx);
                        if abort {
                            assert!(
                                buyer.menu.is_none(),
                                "the aborted replacement did not remain open"
                            );
                            assert_eq!(
                                emeralds, 0,
                                "aborting did not duplicate the payment into inventory"
                            );
                            assert_eq!(
                                buyer_items.carried.as_ref().unwrap().count,
                                3,
                                "the old cursor was restored"
                            );
                            let gm = game.guest_menus(lp, 1).unwrap()
                                .merchant
                                .as_ref()
                                .expect("merchant restored on abort");
                            assert_eq!(gm.window, merchant_window);
                            assert_eq!(gm.slots[0].as_ref().unwrap().count, 4);
                            assert!(
                                gm.slots[2].is_none(),
                                "the hit's earlier reprice still applies"
                            );
                            assert!(
                                contents.is_empty(),
                                "no tentative replacement snapshot escaped"
                            );
                            assert_eq!(
                                offers.len(),
                                1,
                                "the restored merchant window still receives its reprice"
                            );
                            assert_eq!(offers[0].container, merchant_window);
                            return;
                        }
                        let replacement = buyer.menu.as_ref().expect("sound hook opened a new window");
                        assert_ne!(replacement.window, merchant_window);
                        assert!(
                            game.guest_menus(lp, 1).unwrap().merchant.is_none(),
                            "the old merchant window was retired"
                        );
                        assert_eq!(emeralds, 4, "the payment went back to the buyer");
                        assert!(offers.is_empty(), "no offer packet for the retired window");
                        let content = contents
                            .iter()
                            .find(|packet| packet.container == replacement.window)
                            .expect("replacement inventory snapshot");
                        let emerald = host
                            .hub
                            .registry_id("minecraft:item", "minecraft:emerald")
                            .unwrap();
                        assert_eq!(
                            content.items[9..]
                                .iter()
                                .flatten()
                                .filter(|item| item.item == emerald)
                                .map(|item| item.count)
                                .sum::<i32>(),
                            4
                        );
                        return;
                    }
                    // Use two accepted hits in one turn with no flush or tick between them.
                    if buyer_first {
                        buyer_hit(game, lp, 1.0);
                        other_hit(game, lp, 3.0);
                    } else {
                        other_hit(game, lp, 1.0);
                        buyer_hit(game, lp, 3.0);
                    }
                    assert_eq!(super::tests::first_mob(lp).ambient_timer, -80);
                    assert_eq!(
                        super::tests::first_mob(lp).random.clone().next_long(),
                        random.next_long()
                    );
                    let mut actual = record();
                    assert!(!actual.iter().any(|event| event == "result:empty"));
                    game.lan_flush_effects(lp);
                    assert!(
                        record().is_empty(),
                        "no hurt or slot packet waited for the effects flush"
                    );
                    game.lan_merchant_tick(lp);
                    let sync = record();
                    assert_eq!(
                        sync,
                        ["result:empty"],
                        "the result must reach the client at menu broadcast"
                    );
                    actual.extend(sync);
                    game.lan_merchant_tick(lp);
                    assert!(record().is_empty(), "an unchanged result is not resent");
                    let hub = &game.server.lan.as_ref().unwrap().hub;
                    let carried = &game
                        .server
                        .players
                        .get(hub.guests[0].player)
                        .unwrap()
                        .common
                        .carried;
                    assert_eq!(carried.as_ref().unwrap().count, 3);
                    let gm = game.guest_menus(lp, 1).unwrap()
                        .merchant
                        .as_ref()
                        .unwrap();
                    assert!(
                        gm.slots[2].is_none(),
                        "the buyer cannot afford the refreshed offer"
                    );
                    assert_eq!(
                        gm.slots[0].as_ref().unwrap().count,
                        4,
                        "payment stayed in the menu"
                    );
                    let kind = super::tests::first_mob(lp).kind.clone();
                    for (id, at) in [(78, Vec3::new(1.0, 4.0, 1.0)), (79, Vec3::new(1.5, 4.0, 1.0))] {
                        let mob = Mob::new(kind.clone(), 0.0);
                        super::tests::put_mob(
                            game,
                            lp,
                            id,
                            mod_api::__private::entity_types::VILLAGER,
                            at,
                            mob,
                        );
                    }
                    assert!(game.mob_hits_mob(lp, 77, 5.0, Damage::mob(78, at)));
                    assert!(!game.mob_hits_mob(lp, 77, 2.0, Damage::mob(79, at)));
                    assert!(game.mob_hits_mob(lp, 77, 7.0, Damage::mob(78, at)));
                    bind_local_player(game, lp, 300, 5);
                    let key = super::tests::first_mob_key(lp);
                    assert_eq!(
                        game.hurt_by_player(lp, key, 1000.0, Damage::player(at)),
                        (true, true)
                    );
                    game.lan_flush_effects(lp);
                    actual.extend(record());
                    let expected = match std::env::var_os("SUNRISE_REPUTATION_ORACLE") {
                        Some(oracle) => std::fs::read_to_string(oracle)
                            .unwrap()
                            .lines()
                            .find_map(|line| {
                                line.strip_prefix(if buyer_first {
                                    "hurt_order_buyer "
                                } else {
                                    "hurt_order "
                                })
                            })
                            .unwrap()
                            .to_owned(),
                        None if buyer_first => {
                            "no,offer:9,entity:13,damage,sound,entity:13,result:empty".to_owned()
                        }
                        None => "entity:13,damage,sound,offer:9,entity:13,result:empty".to_owned(),
                    };
                    assert_eq!(actual.join(","), expected);
                })
            });
        });
    }
}
