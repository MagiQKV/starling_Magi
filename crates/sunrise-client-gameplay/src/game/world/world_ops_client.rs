//! Client-side implementations of `side_ops::world` and client-only world/harness helpers.
use super::*;
use sunrise_core::geometry::trig::Mth as _;
use sunrise_gameplay_common::game::LevelEntities;
use sunrise_gameplay_common::game::end_common::EndGameExt as _;
use sunrise_gameplay_common::game::entity_initialization_common::EntityInitializationCommonGameExt1 as _;
use sunrise_gameplay_common::game::native_surface::{ActorAttachments, SideMeta};
use sunrise_gameplay_common::game::piston_carry_common::PositionChange;
use sunrise_gameplay_common::game::residency_tick::ResidencyTickGameExt as _;

impl crate::game::ClientGame<'_> {
    /// The exact incarnation of the local player's replica, `None` before login or while unbound.
    pub(in crate::game) fn local_player_incarnation(&self) -> Option<mod_api::Incarnation> {
        let remote = self.client.remote.as_ref().filter(|r| r.logged_in)?;
        let wire = mod_api::EntityId::from_wire(remote.entity_id)?;
        let replica = self.client.replicas.mint_by_wire(wire)?;
        mod_api::Incarnation::new(replica.serial.get())
    }

    #[inline(always)]
    /// The client's meta, borrowing only its own player so the common boxes stay free beside it.
    pub fn client_side_meta<'a>(
        &self,
        common: &sunrise_gameplay_common::game::CommonTurn,
        pl: &'a crate::game::ClientPlayer,
    ) -> SideMeta<'a> {
        let level = self.common.native_lifecycle.epoch().and_then(|epoch| {
            let key = common.lv.dim().key();
            mod_api::__private::dimension_id(key)?;
            Some(mod_api::LevelRef::with_generation(epoch, key, 0))
        });
        SideMeta {
            player_uuid: None,
            level,
            session_lock: false,
            actor_attachments: ActorAttachments(Some(&pl.attachments)),
            player_incarnation: self.local_player_incarnation(),
        }
    }

    pub(in crate::game) fn client_with_level_access<R>(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        placement_preview: bool,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        let darken = self.sky_darken(lp);
        let (rain, thunder) = self.weather_levels(lp, 1.0);
        let (
            player_box,
            player_collision,
            cart_boxes,
            arrow_boxes,
            fire_players,
            trigger_hooks,
            trigger_extras,
            open_containers,
            golem_chests,
        ) = if placement_preview {
            Default::default()
        } else {
            let spectator = self.common.spectator(&lp.common);
            let player_box = lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|_| !spectator)
                .map(|p| {
                    let w = f64::from(p.dimensions.width) / 2.0;
                    (
                        [p.position.x - w, p.position.y, p.position.z - w],
                        [
                            p.position.x + w,
                            p.position.y + f64::from(p.dimensions.height),
                            p.position.z + w,
                        ],
                    )
                });
            let player_collision = lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|_| !spectator)
                .map(|p| {
                    let main_hand = lp
                        .common
                        .pl
                        .inventory
                        .get(lp.common.pl.selected)
                        .and_then(Option::as_ref);
                    PlayerCollision {
                        y: p.position.y,
                        descending: p.velocity.y < 0.0,
                        fall_distance: p.fall_distance,
                        main_hand_item: main_hand.map_or_else(
                            || Arc::clone(&sunrise_gameplay_common::game::AIR_ITEM),
                            |stack| Arc::clone(&stack.item),
                        ),
                        main_hand_count: main_hand.map_or(0, |stack| stack.count as i32),
                        leather_boots: worn_boots::leather_boots(&lp.common.pl.armor),
                    }
                });
            let view = self.client.replica_store.view();
            let position = |key| view.base(key).map(|base| base.position());
            let cart_boxes: Vec<([f64; 3], [f64; 3])> = lp
                .common
                .lv
                .bodies
                .carts
                .iter()
                .filter_map(|(key, _)| position(key))
                .map(|p| {
                    (
                        [p.x - 0.49, p.y, p.z - 0.49],
                        [p.x + 0.49, p.y + 0.7, p.z + 0.49],
                    )
                })
                .collect();
            let arrow_boxes: Vec<([f64; 3], [f64; 3])> = lp
                .common
                .lv
                .bodies
                .projectiles
                .iter()
                .filter(|(_, p)| p.arrow.is_some())
                .filter_map(|(key, _)| position(key))
                .chain(
                    lp.common
                        .lv
                        .bodies
                        .tridents
                        .iter()
                        .filter_map(|(key, _)| position(key)),
                )
                .map(|at| {
                    let b = sunrise_sim::entities::arrows::arrow_bounds(at);
                    (b.min_position().components(), b.max_position().components())
                })
                .collect();
            let fire_players: Vec<[f64; 3]> = lp
                .common
                .pl
                .player
                .iter()
                .filter(|_| !spectator)
                .map(|p| [p.position.x, p.position.y, p.position.z])
                .collect();
            let trigger_hooks: Vec<(Aabb, bool)> = self
                .client_own_profile_uuid()
                .and_then(|owner| self.common.own_hook(&lp.common, owner))
                .and_then(|(key, h)| {
                    let at = position(key)?;
                    let bounds = sunrise_gameplay_common::game::fishing_common::bounds(at);
                    Some((bounds, h.applies_block_effects()))
                })
                .into_iter()
                .collect();
            let trigger_extras: Vec<Aabb> = lp
                .common
                .lv
                .bodies
                .bolts
                .iter()
                .filter_map(|(key, _)| position(key))
                .map(|at| Aabb::new(at, at))
                .collect();
            let mut open_containers: Vec<(i32, i32, i32)> = Vec::new();
            for key in lp.common.pl.container.into_iter().filter(|_| !spectator) {
                open_containers.push(key);
                if let Some(other) = self.common.chest_other_half(&lp.common, key) {
                    open_containers.push(other);
                }
            }
            let mut golem_chests: Vec<(i32, i32, i32)> = Vec::new();
            for &key in lp.common.lv.world.chest_openers.keys() {
                golem_chests.push(key);
                golem_chests.extend(self.common.chest_other_half(&lp.common, key));
            }
            (
                player_box,
                player_collision,
                cart_boxes,
                arrow_boxes,
                fire_players,
                trigger_hooks,
                trigger_extras,
                open_containers,
                golem_chests,
            )
        };
        let dimension = lp.common.lv.dim().level();
        let rules = self.common.level_rules();
        let api_level = self.native_client_level();
        let liquid_transaction_open = self.has_open_transaction();
        let environment = Self::level_environment(
            self.client
                .remote
                .as_ref()
                .and_then(|r| r.level_environment.as_deref()),
            &self.common.res,
            lp.common.lv.dim().id(),
            &self.dimension_type(lp).id,
        );
        let side = client_game_side!(lp; self, self.client_side_meta(&lp.common, &lp.pl));

        let mut scratch_gateways = Default::default();
        let mut scratch_hoppers = HashMap::new();
        let mut scratch_rand_sequences =
            sunrise_items::random_sequences::RandomSequences::default();
        let mut client_spill = sunrise_gameplay_common::game::spill_common::Spill::default();
        let mut scratch_random_tick_sections =
            sunrise_sim::random_tick_sections::RandomTickSections::default();
        let mut scratch_lid_openers = HashMap::new();
        let mut scratch_native_sounds = Vec::new();
        let mut scratch_native_particles = Vec::new();

        let items = self
            .common
            .server_items
            .as_deref()
            .unwrap_or_else(|| self.common.res.items());
        let recipes = self
            .common
            .recipe_tables
            .synced
            .as_ref()
            .unwrap_or_else(|| self.common.res.recipes());
        let (enabled_features, redstone_experiments) = match &self.client.remote {
            Some(remote) => (
                &remote.features,
                sunrise_sim::save::FeatureFlagIds::has_redstone_experiments(&remote.features),
            ),
            None => (
                sunrise_gameplay_common::game::tables::default_client_features(),
                false,
            ),
        };
        let tag_items = self
            .client
            .remote
            .as_ref()
            .and_then(|remote| remote.tags.as_ref());

        let dim = lp.common.lv.dim();
        let day_time = self.common.day_time(&lp.common.lv);
        let attachment_decode_context = self.side_attachment_codec_context(lp);
        let mut level = GameLevel {
            cake_probe: false,
            cake_requested: std::cell::Cell::new(false),
            cake_answer: None,
            api_level,
            level_key: sunrise_gameplay_common::game::transactions::LevelKey::of(&lp.common.lv),
            part_state_index: self.common.attachment_indexes.get(&dim),
            transactions: &mut self.common.transactions,
            attachment_decode_context,
            command_block_transition: None,
            positions: sunrise_gameplay_common::game::piston_carry_common::PositionState {
                gateways: &mut scratch_gateways,
                hoppers: &mut scratch_hoppers,
            },
            border: lp.common.lv.border.geometry(),
            redstone_experiments,
            cart_boxes: &cart_boxes,
            store: LevelEntities::Client(&self.client.replica_store),
            bodies: &mut lp.common.lv.bodies,
            arrow_boxes: &arrow_boxes,
            trigger_hooks: &trigger_hooks,
            trigger_extras: &trigger_extras,
            world: &mut lp.common.lv.world,
            facts: self.common.res.facts(),
            // The client's state holds no world tables: its level's suffocation rules are the
            // game's own.
            tables: native_block_tables::BlockTables::new(&self.common.res, &self.common.pack)
                .with_side_tables(
                    sunrise_gameplay_common::game::level_suffocation_of(None, &self.common.res),
                    items,
                )
                .with_tag_items(tag_items),
            collision: self.common.collision,
            events: &mut lp.common.lv.level_events,
            dimension,
            darken,
            environment,
            raining: rain > 0.2,
            thundering: thunder > 0.9,
            game_time: self.common.level_data.game_time,
            day_time,
            sculk_watched: &self.common.level_data.sculk_watched,
            enabled_features,
            player_box,
            guest_boxes: sunrise_gameplay_common::game::BoxSlice(&[]),
            building_player_boxes: None,
            player_collision,
            biomes: world_biomes!(self.common),
            biome_keys: None,
            biome_zoom: self.client.streaming.biome_zoom,
            seed: self.common.level.seed,
            behaviours: self.common.res.behaviours(),
            items,
            recipes,
            loot: None,
            loot_storage: self.common.score.storage.snapshot(),
            clocks: &self.common.ui.clocks,
            tag_generation: self
                .client
                .remote
                .as_ref()
                .and_then(|r| r.tag_generation())
                .map(|t| &**t),
            registry: self.common.pack.assets.registry,
            block_registries: &self.common.pack.block_registries,
            rules,
            difficulty: i32::from(self.common.ui.difficulty),
            fire_players: &fire_players,
            rand_sequences: &mut scratch_rand_sequences,
            pending: &mut self.common.pending,
            spill: &mut client_spill,
            tickets: sunrise_sim::ticket_levels::ChunkTickets::default().levels(),
            random_tick_sections: &mut scratch_random_tick_sections,
            lid_openers: &mut scratch_lid_openers,
            open_containers: &open_containers,
            golem_chests: &golem_chests,
            client_side: true,
            native_authoritative: false,
            native_player: None,
            native_player_entity: None,
            native_player_incarnation: None,
            liquid_transaction_open,
            debug: false,
            native_sounds: &mut scratch_native_sounds,
            loop_context: &self.common.loop_context,
            side,
            native_particles: &mut scratch_native_particles,
            sound_seeds: None,
            drop_tool: None,
            drop_entity: None,
            interacting: None,
            interacting_tool: None,
            location: location_world::LocationRefs {
                dimension: dim.id(),
                end: &lp.common.lv.end,
                tags: sunrise_gameplay_common::game::advancements_common::TagSources {
                    pack_tags: None,
                    items,
                    mob_data: self.common.res.mob_data(),
                    damage: &self.common.health_resources.damage,
                    resources: &self.common.options.resources,
                },
            },
            drop_breaker_at: None,
            drop_into: None,
        };
        let result = f(
            self.common.res.behaviours(),
            &mut level,
            &mut lp.common.lv.block_ticks,
        );
        drop(level);
        if !placement_preview
            && (!client_spill.piston_positions.is_empty() || !client_spill.removed.is_empty())
        {
            self.client_finish_spill(lp, client_spill);
        }
        result
    }

    /// Client-visible spill cleanup (moving-piston animation/container state and removed block
    /// entity container reset); omits server drops, hopper caches, guest menus, and LAN broadcasts.
    fn client_finish_spill(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        spill: sunrise_gameplay_common::game::spill_common::Spill,
    ) {
        for change in spill.piston_positions {
            match change {
                PositionChange::Carry { from, to, partner } => {
                    for at in [from, to] {
                        let p = [at.0, at.1, at.2];
                        self.client.be_anims.remove_position(p);
                        lp.common.lv.world.shulkers.remove(&p);
                        lp.common.lv.world.chest_openers.remove(&at);
                    }
                    if lp
                        .common
                        .pl
                        .container
                        .is_some_and(|at| at == from || Some(at) == partner)
                    {
                        self.side_close_container(lp);
                    }
                }
                PositionChange::Land { at } => {
                    if lp.common.lv.world.block_entities.get(&at).is_none() {
                        lp.common
                            .lv
                            .world
                            .set_block_entity_extras(at, Default::default());
                        lp.common.lv.world.block_names.remove(&at);
                    }
                }
            }
        }
        for (pos, _) in spill.removed {
            if lp.common.pl.container == Some((pos[0], pos[1], pos[2])) {
                lp.common.pl.container = None;
            }
        }
    }

    pub(in crate::game) fn client_after_with_level(&mut self) {}

    pub(in crate::game) fn client_set_block_live(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
        create_entity: bool,
    ) -> bool {
        let [x, y, z] = pos;
        let at = BlockPos::new(x, y, z);
        let previous = lp.common.lv.world.block(x, y, z);
        self.with_level(lp, |b, level, ticks| {
            let changed = b.set_block(level, ticks, at, state, flags);
            if create_entity {
                level.finish_native_block(pos, previous, state, changed);
            }
            changed
        })
    }

    pub(in crate::game) fn client_update_chunk_tickets(&mut self) {}

    pub(in crate::game) fn client_section_mesh_pending_in(
        &self,
        lp: &crate::game::ClientTurn,
        section: (i32, i32, i32),
    ) -> bool {
        self.section_mesh_pending_in(lp, section)
    }

    pub(in crate::game) fn client_landing_change_cancelled(
        &mut self,
        _player: Option<u128>,
        _position: BlockPos,
        _from: BlockStateId,
        _to: BlockStateId,
    ) -> bool {
        false
    }

    pub(in crate::game) fn client_tick(&mut self, lp: &mut crate::game::ClientTurn) -> Result<()> {
        let client_level = self.client.remote.is_some();
        // Held through the carry too: a carried body's move asks the parts as its own does.
        let _parts = client_level
            .then(|| self.common.collision_parts(&lp.common))
            .flatten();
        // A client's tick of the level it shows holds the colliders as it began, then carries
        // its own player with the one it stands on.
        let _scope = client_level.then(|| {
            sunrise_world::moving_colliders::Scope::enter_level(
                self.client_collider_level(),
                self.client_placed_moving_colliders(lp),
            )
        });
        if self.client.agent.hold_server {
            return Ok(());
        }
        self.abort_open_transactions(lp);
        self.common.update_interaction_ranges(&mut lp.common);
        self.tick_client_lead(lp)?;
        if client_level {
            self.with_residency_tick(lp, Self::tick_remote)
        } else {
            Ok(())
        }
    }

    pub(in crate::game) fn client_drop_stack_from_eyes(
        &mut self,
        _stack: ItemStack,
        _thrown_from_hand: bool,
    ) -> Option<u32> {
        None
    }

    pub(in crate::game) fn client_give_experience_points(&mut self, _points: i32) {}

    #[allow(dead_code)]
    pub(in crate::game) fn client_journal_entity(&mut self, _id: u32) {
        self.common.transactions.writes = self.common.transactions.writes.wrapping_add(1);
    }

    pub(in crate::game) fn client_active_level_ref(
        &self,
        _epoch: mod_api::WorldEpoch,
    ) -> Option<mod_api::LevelRef> {
        self.native_client_level()
    }

    /// Forget client-side records for a removed remote entity (omitting server hurt tracking).
    pub(in crate::game) fn client_forget_entity(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        self.forget_entity_initialization(lp, mod_api::Holder::Entity(id));
        self.common.entity_attachments.remove(&id);
        self.common.entity_attachments.remove_collider(id);
        if let Some(key) = mod_api::EntityId::new(id)
            .and_then(|eid| lp.common.lv.store.by_id(eid))
            .and_then(|occ| occ.entity_key())
        {
            lp.common.lv.bodies.remove_piston_movement(key);
        }
        if let Some(key) = self.client.replicas.key_by_wire_i32(id as i32) {
            let mut edit = self.client.replica_store.edit();
            edit.replace_raw(key, None);
            edit.commit();
        }
    }

    /// The reach of the block entity a block state holds (see [`Self::block_entity_reach_entry`]).
    pub fn block_entity_reach(&self, state: u32) -> Reach {
        self.block_entity_reach_entry(state).0
    }

    pub(in crate::game) fn orb_geometry<'a>(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        frame: &OrbFrame,
        orbs: impl Iterator<
            Item = (
                &'a sunrise_sim::entities::ExperienceOrb,
                OrbPlace,
                [f64; 3],
                f32,
            ),
        >,
        orb_view: Option<&sunrise_client::gfx::JoinedFrusta>,
        out: &mut Vec<Vertex>,
    ) {
        let OrbFrame {
            sprite,
            forward,
            right,
            up,
        } = *frame;
        for (o, place, at, partial) in orbs {
            let OrbPlace { id, pos, rotation } = place;
            let p = glam::DVec3::new(at[0], at[1] + 0.1, at[2]) - camera;
            let c = p.as_vec3();
            if orb_view
                .is_some_and(|view| forward.dot(c) < 0.0 && !entity_culling::orb_in_view(view, c))
            {
                continue;
            }
            let resolved = native_entity_renderers::experience_orb_renderer();
            if resolved.is_some()
                || super::native_render_state_modifiers::has_render_state_modifiers(
                    "minecraft:experience_orb",
                )
            {
                let [width, height, eye_height] = mod_api::EntityId::new(id)
                    .and_then(|wire| self.client.replicas.key_by_wire(wire))
                    .and_then(|key| self.client.replicas.live_pose(key))
                    .and_then(|p| p.size_answer)
                    .filter(|s| s.vanilla == sunrise_sim::entities::ExperienceOrb::DIMENSIONS)
                    .and_then(|s| s.size)
                    .unwrap_or(sunrise_sim::entities::ExperienceOrb::DIMENSIONS);
                let mut entity: mod_api::EntityRenderState =
                    mod_api::__private::built::EntityRenderState {
                        id,
                        partial,
                        age: o.age as f32 + partial,
                        yaw: rotation[0],
                        pitch: rotation[1],
                        position: at,
                        size: [width, height],
                        eye_height,
                        distance_to_camera_sq: (glam::DVec3::from_array(at) - camera)
                            .length_squared(),
                        living: None,
                        tnt_fuse: None,
                        orb_value: Some(o.value),
                        painting: None,
                        item_frame: None,
                        attachments: None,
                        equipment: None,
                    }
                    .into();
                self.apply_render_state_modifiers(
                    lp,
                    "minecraft:experience_orb",
                    None,
                    (id != 0).then_some(id),
                    &mut entity,
                );
                if let Some(resolved) = resolved {
                    let light = lp.common.lv.world.light(
                        pos.x.floor() as i32,
                        o.light_probe_y(pos).floor() as i32,
                        pos.z.floor() as i32,
                    );
                    let packed = o.render_light(i32::from(light));
                    let block = [
                        pos.x.floor() as i32,
                        o.light_probe_y(pos).floor() as i32,
                        pos.z.floor() as i32,
                    ];
                    if self.mod_entity_renderer_geometry_prepared(
                        lp,
                        &resolved,
                        &entity,
                        "minecraft:experience_orb",
                        glam::DVec3::from_array(at) - camera,
                        Some(glam::DVec3::from_array(at)),
                        camera,
                        None,
                        block,
                        packed,
                        out,
                    ) {
                        continue;
                    }
                }
            }
            let Some(r) = sprite else {
                continue;
            };
            let icon = o.icon();
            let (du, dv) = ((r.u1 - r.u0) / 4.0, (r.v1 - r.v0) / 4.0);
            let (u0, v0) = (r.u0 + (icon % 4) as f32 * du, r.v0 + (icon / 4) as f32 * dv);
            let t = (o.age as f32 + partial) / 2.0;
            let red = ((t.msin() + 1.0) * 0.5 * 255.0) as u32;
            let blue = (((t + 4.188_79).msin() + 1.0) * 0.1 * 255.0) as u32;
            let color = 0x8000_0000 | blue << 16 | 255 << 8 | red;
            let light = lp.common.lv.world.light(
                pos.x.floor() as i32,
                o.light_probe_y(pos).floor() as i32,
                pos.z.floor() as i32,
            );
            let packed = o.render_light(i32::from(light));
            let s = sunrise_sim::entities::ORB_QUAD_SCALE;
            for (k, uv) in sunrise_sim::entities::ORB_QUAD.iter().zip([
                [u0, v0 + dv],
                [u0 + du, v0 + dv],
                [u0 + du, v0],
                [u0, v0],
            ]) {
                let v = c + right * (k[0] * s) + up * (k[1] * s);
                out.push(Vertex {
                    normal: [0; 4],
                    pos: v.to_array(),
                    uv,
                    layer: sunrise_client::gfx::OIT_ENTITY
                        | u32::from(sunrise_client::mesher::VERY_BRIGHT) << 16,
                    color,
                    light: packed,
                    glint_uv: [0.0, 0.0],
                });
            }
        }
    }

    pub(in crate::game) fn run_component_harness(
        &self,
        fixture: sunrise_gameplay_common::game::integrated_link::ComponentHarness,
    ) -> Result<()> {
        (self.client.run_component_harness)(
            self.common.res.clone(),
            self.common.pack.clone(),
            self.common.options.clone(),
            self.client.settings.sim_settings(),
            fixture,
            self.client.profile_resolver,
        )
    }

    /// The server thread has already delivered its report: written to disk, or printed
    /// when it couldn't be written. Join through the normal halt path and exit.
    pub(in crate::game) fn exit_after_server_crash(&mut self) {
        if !sunrise_level::crash::server_crashed() {
            return;
        }
        let starting = self
            .client
            .integrated_starting
            .take()
            .map(|starting| starting.handle);
        for mut server in self.client.integrated.take().into_iter().chain(starting) {
            if let Err(error) = server.halt() {
                log::error!("Sunrise: crashed integrated server: {error}");
            }
        }
        std::process::exit(101);
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

/// Where an orb draws from: its wire id, current position and rotation, which its body no longer holds.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct OrbPlace {
    pub(in crate::game) id: u32,
    pub(in crate::game) pos: Vec3,
    pub(in crate::game) rotation: [f32; 2],
}
