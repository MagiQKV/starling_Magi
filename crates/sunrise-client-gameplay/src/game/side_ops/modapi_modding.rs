#[cfg(feature = "client")]
#[allow(unused_variables)]
impl SideOps for crate::game::client_side::ClientState {
    type Game<'g> = crate::game::ClientGame<'g>;

    fn side_visit_parked_dimensions(&self, visit: impl FnMut(Dim)) {}
    fn side_open_server_data_resource<'a>(
        &'a self,
        logical_server: bool,
        content: &'a ResourceSource,
        vanilla: Option<&'a ResourceSource>,
        id: &mod_api::Identifier,
    ) -> std::io::Result<Option<Box<dyn std::io::Read + 'a>>> {
        sunrise_level::datapack::open_resource(
            std::iter::empty(),
            std::iter::once(content).chain(vanilla),
            id,
        )
    }
    fn side_append_function_pack_sources<'a>(&'a self, to: &mut Vec<&'a ResourceSource>) {}
    fn side_function_registry(
        &self,
        registry: FunctionRegistry,
    ) -> Option<&BTreeMap<String, serde_json::Value>> {
        None
    }
    fn side_slot_source_tag_contains(&self, tag: &str, id: &str) -> bool {
        false
    }
    fn side_vanilla_data_disabled(&self) -> bool {
        false
    }
    fn side_allow_custom_components(&self) -> bool {
        self.remote
            .as_ref()
            .is_none_or(|remote| remote.registries.custom_components)
    }
    fn side_native_player_body<'a>(
        lp: &'a crate::game::ClientTurn,
        game: &'a Self::Game<'_>,
        target: Target,
    ) -> Option<&'a PlayerMotion> {
        match target {
            Target::Player => lp.common.pl.player.as_deref(),
            _ => None,
        }
    }
    fn side_entity_key(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<EntityKey> {
        game.client_entity_key(entity)
    }
    fn side_mint_entity(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        wire: u32,
    ) -> Option<EntityRef> {
        game.client_entity_ref_by_wire(wire)
    }
    fn side_entity_ref(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        key: EntityKey,
    ) -> Option<EntityRef> {
        game.client_entity_ref(key)
    }
    fn side_entity_base<'a>(
        lp: &'a crate::game::ClientTurn,
        game: &'a Self::Game<'_>,
        key: EntityKey,
    ) -> Option<&'a EntityBase> {
        game.client.replica_store.base(key)
    }
    fn side_mob_synced<'a>(
        _lp: &'a crate::game::ClientTurn,
        game: &'a Self::Game<'_>,
        key: EntityKey,
    ) -> Option<sunrise_sim::mobs::MobSyncedRef<'a>> {
        sunrise_sim::mobs::mob_synced_ref(&game.client.replica_store, key)
    }
    fn side_entity_key_of_wire(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<EntityKey> {
        game.client.replicas.key_by_wire_i32(id as i32)
    }
    fn side_entity_cold<'a>(
        lp: &'a crate::game::ClientTurn,
        game: &'a Self::Game<'_>,
        key: EntityKey,
    ) -> Option<&'a ColdBase> {
        game.client.replica_store.cold(key)
    }
    fn side_entity_key_by_uuid(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        uuid: u128,
    ) -> Option<EntityKey> {
        // The replica store keeps no UUID directory, so this walks its live bases.
        game.client
            .replica_store
            .iter_live_bases()
            .find(|(_, base)| uuid_to_u128(base.uuid) == uuid)
            .map(|(key, _)| key)
    }
    fn side_entity_projection<R>(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        target: Target,
        visit: impl FnOnce(&dyn EntityProjection) -> R,
    ) -> Option<R> {
        game.client_entity_projection(lp, target, visit)
    }
    fn side_obstruction_tail(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        obstructs: impl FnMut(Aabb) -> bool,
    ) -> bool {
        obstruction_tail(&game.client.replica_store, &lp.common.lv.bodies, obstructs)
    }
    fn side_player_body(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerBodyRef> {
        game.client_player_body(player)
    }
    fn side_native_client_tracked<'g>(
        game: &'g Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<(&'g str, [f64; 3])> {
        game.native_client_tracked(entity)
    }
    fn side_native_client_level(game: &Self::Game<'_>) -> Option<LevelRef> {
        game.client_level_handle()
    }
    fn side_native_level_key(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> DimensionKey {
        game.client
            .remote
            .as_ref()
            .map_or_else(|| lp.common.lv.dim().key(), |remote| remote.level_key)
    }
    fn side_client_tracked_player_fire_immunity(
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<bool> {
        game.client_tracked_player_fire_immunity(entity)
    }
    fn side_entity_body_fire_facts(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
        target: Target,
    ) -> Option<(i32, bool, Option<BuiltinKind>)> {
        game.client_entity_body_fire_facts(lp, entity, target)
    }
    fn side_client_entity_tick_count(game: &Self::Game<'_>, entity: EntityRef) -> Option<i32> {
        game.client_entity_tick_count(entity)
    }
    fn side_client_entity_custom_name(
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<Option<sunrise_game_data::text::Text>> {
        use crate::game::client_side::text_displays::Shows;

        let (remote, id) = game.native_client_entity_context(entity).ok()?;
        if game
            .client
            .tracked(id)
            .is_some_and(|(kind, _)| Shows::from_kind(kind).is_some())
            && let Some(display) = game.display(id)
        {
            return Some(display.custom_name());
        }
        remote
            .general
            .rows
            .get(&id)
            .map(|row| row.custom_name.clone())
    }

    fn side_native_client_entity_body_target(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Result<Target, EntityReadError> {
        game.native_client_entity_body_target(lp, entity)
    }

    fn side_native_client_general_type_slot(
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<usize> {
        game.native_client_general(entity).map(|row| row.type_slot)
    }
    fn side_client_entity_on_fire(&self, entity: EntityRef) -> Option<bool> {
        self.remote
            .is_some()
            .then(|| self.entity_on_fire(entity.wire_id()))
            .flatten()
    }
    fn side_remote_logged_in(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| remote.logged_in)
    }
    fn side_level_player_name(
        &self,
        entity: EntityRef,
    ) -> Option<std::result::Result<Option<&str>, std::num::TryFromIntError>> {
        let remote = self.remote.as_ref()?;
        Some(Ok(remote
            .level_player(entity.wire_id())
            .and_then(|(_, name)| name)))
    }
    fn side_remote_overworld_clock(&self) -> Option<i64> {
        self.remote.as_ref().map(|r| r.overworld_clock_time())
    }
    fn side_guest_player_effects(
        &self,
        conn: u32,
    ) -> Option<&sunrise_level::effects::PlayerEffects> {
        None
    }
    fn side_guest_used_hand(&self, conn: u32) -> Option<sunrise_sim::first_person_sim::Hand> {
        None
    }
    fn side_remote_registry_names(&self) -> Option<sunrise_protocol::registry::SyncedNames<'_>> {
        let remote = self.remote.as_ref()?;
        Some(sunrise_protocol::registry::SyncedNames {
            builtin: &remote.builtin,
            dynamic: &remote.registries,
        })
    }
    fn side_remote_fire_damage(&self) -> Option<&sunrise_sim::item_damage::ResolvedDamageType> {
        self.remote.as_ref()?.fire_damage.as_ref()
    }
    fn side_server_registry_protocol_id(
        &self,
        registry: &Identifier,
        name: &Identifier,
    ) -> Option<i32> {
        None
    }
    fn side_registry_sync(game: &Self::Game<'_>) -> Option<Arc<sunrise_sim::lan::data::SyncData>> {
        None
    }

    fn side_after_entity_constructing_fault(_game: &mut Self::Game<'_>, _id: u32) {}

    fn side_bind_constructed_entity_attachments(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        id: u32,
    ) {
        {
            game.client_bind_constructed_entity_attachments(id);
        }
    }
    fn side_collision_scan_world<'__side_g>(
        lp: &'__side_g crate::game::ClientTurn,
        game: &'__side_g Self::Game<'_>,
        level: LevelRef,
    ) -> Option<(&'__side_g World, bool)> {
        game.client_collision_scan_world(lp, level)
    }
    fn side_crafting_remainder_hook(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        stack: &ItemStack,
        remainder: &mut Option<ItemStack>,
    ) {
        {
            game.client_crafting_remainder_hook(stack, remainder);
        }
    }
    fn side_server_target_position(
        _lp: &crate::game::ClientTurn,
        _game: &Self::Game<'_>,
        _target: Target,
    ) -> Option<[f64; 3]> {
        None
    }
    fn side_entity_bounding_box(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<[[f64; 3]; 2]> {
        game.client_entity_bounding_box(lp, entity)
    }
    fn side_entity_eye_height(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<f64> {
        game.client_entity_eye_height(lp, entity)
    }
    fn side_entity_is_shift_key_down(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<bool> {
        game.client_entity_is_shift_key_down(lp, entity)
    }
    fn side_entity_kind(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<EntityTypeKey> {
        game.client_entity_kind(lp, entity)
    }
    fn side_entity_level(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<LevelRef> {
        game.client_entity_level(lp, entity)
    }
    fn side_entity_main_arm(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<MainHand> {
        game.client_entity_main_arm(lp, entity)
    }
    fn side_entity_residency(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> EntityResidency {
        game.client_entity_residency(lp, entity)
    }
    fn side_entity_delta_movement(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        game.client_entity_delta_movement(lp, entity)
    }
    fn side_item_combat_actor(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        actor: LivingRef,
    ) -> Option<(bool, bool, f64, bool)> {
        game.client_item_combat_actor(lp, actor)
    }
    fn side_item_entity(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<ItemEntityRef> {
        game.client_item_entity(entity)
    }
    fn side_level_block_face_sturdy(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
        pos: [i32; 3],
        face: BlockFace,
        support: SupportType,
    ) -> Option<bool> {
        game.client_level_block_face_sturdy(lp, level, pos, face, support)
    }
    fn side_level_datapack_set(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
    ) -> Option<Arc<DatapackRegistrySet>> {
        game.client_level_datapack_set(level)
    }
    fn side_received_registry_datapacks(&self) -> Option<Arc<DatapackRegistrySet>> {
        self.remote.as_ref()?.datapacks.received().cloned()
    }
    fn side_custom_tag_source(
        &self,
    ) -> sunrise_gameplay_common::game::native_tags::CustomTagSource<'_> {
        let Some(remote) = self.remote.as_ref() else {
            return sunrise_gameplay_common::game::native_tags::CustomTagSource::None;
        };
        sunrise_gameplay_common::game::native_tags::CustomTagSource::Client {
            tags_loaded: remote.tags.is_some(),
            dynamic: &remote.registries,
            custom_registries: &remote.custom_registries,
        }
    }
    fn side_level_handle_current(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
    ) -> bool {
        game.client_level_handle_current(level)
    }
    fn side_level_is_raining_at(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        game.client_level_is_raining_at(lp, level, pos)
    }
    fn side_client_view_world_result<'a>(
        lp: &'a crate::game::ClientTurn,
        game: &'a Self::Game<'_>,
        level: LevelRef,
    ) -> Result<&'a World, LevelReadError> {
        game.client_view_world_result(lp, level)
    }
    fn side_level_view_world<'__side_g>(
        lp: &'__side_g crate::game::ClientTurn,
        game: &'__side_g Self::Game<'_>,
        level: LevelRef,
    ) -> Option<&'__side_g World> {
        game.client_level_view_world(lp, level)
    }
    fn side_level_visit_entities_in(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
        min: [f64; 3],
        max: [f64; 3],
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> std::result::Result<ControlFlow<()>, LevelReadError> {
        game.client_level_visit_entities_in(lp, level, min, max, visit)
    }
    fn side_lid_openers<'__side_g>(
        lp: &'__side_g crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> Option<&'__side_g HashMap<(i32, i32, i32), i32>> {
        None
    }
    fn side_lifecycle_open_at(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        epoch: WorldEpoch,
    ) {
        game.client_lifecycle_open_at(lp, epoch);
    }
    fn side_lifecycle_world_closed(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) {
        {
            game.client_lifecycle_world_closed(lp);
        }
    }
    fn side_lifecycle_world_ready(lp: &mut crate::game::ClientTurn, game: &mut Self::Game<'_>) {
        {
            game.client_lifecycle_world_ready();
        }
    }
    fn side_list_native_mods(game: &mut Self::Game<'_>) {
        {
            game.list_native_mods();
        }
    }
    fn side_living_absorption(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<f32> {
        game.client_living_absorption(lp, living)
    }
    fn side_living_attribute_value(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        living: LivingRef,
        id: &str,
    ) -> Option<f64> {
        game.client_living_attribute_value(lp, living, id)
    }
    fn side_living_equipment_stack<'__side_g>(
        lp: &'__side_g crate::game::ClientTurn,
        game: &'__side_g Self::Game<'_>,
        living: LivingRef,
        slot: EquipmentSlot,
    ) -> Option<EquipmentRead<'__side_g>> {
        game.client_living_equipment_stack(lp, living, slot)
    }
    fn side_living_read_target(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<Target> {
        game.client_living_read_target(lp, living)
    }
    fn side_living_target_alive(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool {
        game.client_living_target_alive(id)
    }
    fn side_living_use_ticks(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<Option<u32>> {
        game.client_living_use_ticks(lp, living)
    }
    fn side_living_used_item_hand(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<Hand> {
        game.client_living_used_item_hand(lp, living)
    }
    fn side_menu_carried(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<Option<ItemStack>> {
        game.client_menu_carried(lp, menu)
    }
    fn side_menu_kind(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<Option<String>> {
        game.client_menu_kind(menu)
    }
    fn side_menu_slot(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        menu: MenuRef,
        slot: usize,
    ) -> Option<Option<ItemStack>> {
        game.client_menu_slot(lp, menu, slot)
    }
    fn side_menu_state_id(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<i32> {
        game.client_menu_state_id(menu)
    }
    fn side_menu_slot_count(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<usize> {
        game.client_menu_slot_count(menu)
    }
    fn side_pick_section_move(game: &mut Self::Game<'_>, id: u32, to: [f64; 3]) {
        {
            game.client_pick_section_move(id, to);
        }
    }
    fn side_pick_section_remove(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        id: u32,
    ) {
        {
            game.client_pick_section_remove(lp, id);
        }
    }
    fn side_pick_section_sync_moved_id(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        id: u32,
    ) {
        {
            game.client_pick_section_sync_moved_id(lp, id);
        }
    }
    fn side_player(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        uuid: u128,
    ) -> Option<PlayerRef> {
        game.client_player(uuid)
    }
    fn side_player_client_brand<'__side_g>(
        lp: &crate::game::ClientTurn,
        game: &'__side_g Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<&'__side_g str> {
        game.client_player_client_brand(player)
    }
    fn side_player_collision_flags(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> std::result::Result<Option<CollisionFlags>, LevelReadError> {
        game.client_player_collision_flags(lp, player)
    }
    fn side_player_container_menu(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<MenuRef> {
        game.client_player_container_menu(lp, player)
    }
    fn side_player_destroy_progress(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<f32> {
        game.client_player_destroy_progress(lp, player, level, pos, state)
    }
    fn side_player_dimension_key(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<DimensionKey> {
        game.client_player_dimension_key(lp, player)
    }
    fn side_player_has_correct_tool_for_drops(
        lp: &mut crate::game::ClientTurn,
        game: &mut Self::Game<'_>,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<bool> {
        game.client_player_has_correct_tool_for_drops(lp, player, level, pos, state)
    }
    fn side_player_read_both<'__side_g>(
        lp: &'__side_g crate::game::ClientTurn,
        game: &'__side_g Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerRead<'__side_g>> {
        game.client_player_read_both(lp, player)
    }
    fn side_retire_disabled_instance_groups(game: &Self::Game<'_>, effective: &BTreeSet<String>) {
        game.client_retire_disabled_instance_groups(effective);
        game.client
            .prepared_items
            .borrow_mut()
            .retire_disabled(effective);
        game.client
            .text_meshes
            .borrow_mut()
            .retire_disabled(effective);
        if let Some(renderer) = &game.client.renderer.0 {
            renderer.retire_disabled_mod_meshes(effective);
            renderer.retire_disabled_mod_uniforms(effective);
            renderer.retire_unloaded_mod_storage(effective);
            renderer.retire_unloaded_mod_readbacks(effective);
            renderer.retire_unloaded_mod_render_targets(effective);
        }
    }
    fn side_set_audio_loop_context(game: &mut Self::Game<'_>, audio: Option<LoopContext>) {
        {
            game.client_set_audio_loop_context(audio);
        }
    }
    fn side_signal_block_entity(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<BlockEntityRef> {
        game.client_signal_block_entity(lp, level, pos)
    }
    fn side_signal_block_entity_data(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        entity: BlockEntityRef,
    ) -> Option<Compound> {
        game.client_signal_block_entity_data(lp, entity)
    }
    fn side_read_level_capability_site(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        world: &World,
        level: LevelRef,
        at: BlockSide,
        entity_removed: bool,
    ) -> Option<BlockCapabilitySite> {
        (level.dimension() == Self::side_native_level_key(lp, game)).then_some(())?;
        let [x, y, z] = at.pos;
        game.client_level_containers(lp, world).capability_site(
            at,
            world.block(x, y, z),
            entity_removed,
        )
    }
    fn side_signal_capability_site(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        at: BlockSide,
    ) -> Option<BlockCapabilitySite> {
        game.client_signal_capability_site(at)
    }
    fn side_signal_container_size(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        world: &World,
        at: BlockSide,
    ) -> Option<usize> {
        game.client_signal_container_size(lp, world, at)
    }
    fn side_signal_lend_container_stack(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        world: &World,
        at: BlockSide,
        slot: usize,
        read: &mut dyn for<'a> FnMut(mod_api::ItemStackView<'a>),
    ) {
        game.client_signal_lend_container_stack(lp, world, at, slot, read)
    }
    fn side_tick_uses_server_sections(lp: &crate::game::ClientTurn, game: &Self::Game<'_>) -> bool {
        game.client_tick_uses_server_sections()
    }
    fn side_world_table_items<'__side_g>(
        game: &'__side_g Self::Game<'_>,
    ) -> Option<&'__side_g Arc<Items>> {
        game.client_world_table_items()
    }
    fn side_level_ref(game: &Self::Game<'_>, epoch: WorldEpoch, key: DimensionKey) -> LevelRef {
        LevelRef::new(epoch, key)
    }
    fn side_online_player_sender(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerSender> {
        None
    }
}
use core::ops::ControlFlow;
use mod_api::BlockCapabilitySite;
use mod_api::BlockEntityRef;
use mod_api::BlockFace;
use mod_api::BlockSide;
use mod_api::CollisionFlags;
use mod_api::Compound;
use mod_api::DatapackRegistrySet;
use mod_api::DimensionKey;
use mod_api::EntityReadError;
use mod_api::EntityRef;
use mod_api::EntityResidency;
use mod_api::EntityTypeKey;
use mod_api::EquipmentSlot;
use mod_api::Hand;
use mod_api::ItemEntityRef;
use mod_api::LevelReadError;
use mod_api::LevelRef;
use mod_api::LivingRef;
use mod_api::MainHand;
use mod_api::MenuRef;
use mod_api::PlayerBodyRef;
use mod_api::PlayerRef;
use mod_api::SupportType;
use mod_api::WorldEpoch;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::sync::Arc;
use sunrise_assets::resource_source::ResourceSource;
use sunrise_core::geometry::Aabb;
use sunrise_core::identifier::Identifier;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::entity::EntityProjection;
use sunrise_gameplay_common::game::native_datapack_values::obstruction_tail;
use sunrise_gameplay_common::game::native_server::PlayerRead;
use sunrise_gameplay_common::game::side_ops::modapi_modding::FunctionRegistry;
use sunrise_gameplay_common::game::side_ops::modapi_modding::SideOps;
use sunrise_items::items::ItemStack;
use sunrise_items::items::Items;
use sunrise_level::world::World;
use sunrise_sim::lan::PlayerSender;
use sunrise_sim::mobs::finalize::EquipmentRead;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::base::{EntityBase, uuid_to_u128};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;
use sunrise_world::native_load_context::LoopContext;
use sunrise_world::registry::BlockStateId;

use sunrise_gameplay_common::game::native_entity_base::BuiltinKind;
