#[allow(unused_variables)]
impl SideOps for crate::game::server_side::ServerState {
    type Game<'g> = crate::game::ServerGame<'g>;

    fn side_visit_parked_dimensions(&self, visit: impl FnMut(Dim)) {
        self.levels.0.iter_home().map(|(d, _)| d).for_each(visit);
    }
    fn side_open_server_data_resource<'a>(
        &'a self,
        logical_server: bool,
        content: &'a ResourceSource,
        vanilla: Option<&'a ResourceSource>,
        id: &mod_api::Identifier,
    ) -> std::io::Result<Option<Box<dyn std::io::Read + 'a>>> {
        let selected = logical_server
            .then(|| self.fns.0.enabled_packs_highest_first())
            .into_iter()
            .flatten();
        sunrise_level::datapack::open_resource(
            selected,
            std::iter::once(content).chain(vanilla),
            id,
        )
    }
    fn side_append_function_pack_sources<'a>(&'a self, to: &mut Vec<&'a ResourceSource>) {
        to.extend(
            self.fns
                .0
                .enabled_packs()
                .map(sunrise_level::datapack::DataPack::source),
        );
    }
    fn side_function_registry(
        &self,
        registry: FunctionRegistry,
    ) -> Option<&BTreeMap<String, serde_json::Value>> {
        Some(match registry {
            FunctionRegistry::Predicate => &self.fns.0.store.predicates,
            FunctionRegistry::ItemModifier => &self.fns.0.store.item_modifiers,
            FunctionRegistry::SlotSource => &self.fns.0.store.slot_sources,
        })
    }
    fn side_slot_source_tag_contains(&self, tag: &str, id: &str) -> bool {
        self.fns
            .0
            .store
            .slot_source_tag(tag)
            .is_ok_and(|members| members.iter().any(|member| member == id))
    }
    fn side_allow_custom_components(&self) -> bool {
        true
    }
    fn side_vanilla_data_disabled(&self) -> bool {
        self.cmds.0.vanilla_disabled
    }
    fn side_native_player_body<'a>(
        lp: &'a crate::game::server_side::ServerTurn,
        game: &'a Self::Game<'_>,
        target: Target,
    ) -> Option<&'a PlayerMotion> {
        game.native_player_body(lp, target)
    }
    fn side_entity_key(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<EntityKey> {
        game.server_entity_key(lp, entity)
    }
    fn side_mint_entity(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        wire: u32,
    ) -> Option<EntityRef> {
        game.server_mint_entity(lp, wire)
    }
    fn side_entity_ref(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        key: EntityKey,
    ) -> Option<EntityRef> {
        game.server_entity_ref(lp, key)
    }
    fn side_entity_base<'a>(
        lp: &'a crate::game::server_side::ServerTurn,
        game: &'a Self::Game<'_>,
        key: EntityKey,
    ) -> Option<&'a EntityBase> {
        lp.common.lv.store.base(key)
    }
    fn side_mob_synced<'a>(
        lp: &'a crate::game::server_side::ServerTurn,
        _game: &'a Self::Game<'_>,
        key: EntityKey,
    ) -> Option<sunrise_sim::mobs::MobSyncedRef<'a>> {
        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
    }
    fn side_entity_key_of_wire(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<EntityKey> {
        entity_key_of(&lp.common.lv.store, id)
    }
    fn side_entity_cold<'a>(
        lp: &'a crate::game::server_side::ServerTurn,
        game: &'a Self::Game<'_>,
        key: EntityKey,
    ) -> Option<&'a ColdBase> {
        lp.common.lv.store.cold(key)
    }
    fn side_entity_key_by_uuid(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        uuid: u128,
    ) -> Option<EntityKey> {
        lp.common.lv.store.by_uuid(uuid)?.entity_key()
    }
    fn side_entity_projection<R>(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        target: Target,
        visit: impl FnOnce(&dyn EntityProjection) -> R,
    ) -> Option<R> {
        with_server_entity_projection(lp, game, target, visit)
    }
    fn side_obstruction_tail(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        obstructs: impl FnMut(Aabb) -> bool,
    ) -> bool {
        obstruction_tail(&lp.common.lv.store, &lp.common.lv.bodies, obstructs)
    }
    fn side_player_body(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerBodyRef> {
        game.server_player_body(lp, player)
    }
    fn side_native_client_tracked<'g>(
        game: &'g Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<(&'g str, [f64; 3])> {
        None
    }
    fn side_native_client_level(game: &Self::Game<'_>) -> Option<LevelRef> {
        None
    }
    fn side_native_level_key(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> DimensionKey {
        lp.common.lv.dim().key()
    }
    fn side_client_tracked_player_fire_immunity(
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<bool> {
        None
    }
    fn side_entity_body_fire_facts(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        _entity: EntityRef,
        target: Target,
    ) -> Option<(i32, bool, Option<BuiltinKind>)> {
        let view = game.read_entity_base(lp, target)?;
        Some((view.base.fire_ticks, view.fire_immune, view.kind))
    }
    fn side_client_entity_tick_count(game: &Self::Game<'_>, entity: EntityRef) -> Option<i32> {
        None
    }
    fn side_client_entity_custom_name(
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<Option<sunrise_game_data::text::Text>> {
        None
    }

    fn side_native_client_entity_body_target(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Result<Target, EntityReadError> {
        Err(EntityReadError::Unavailable)
    }

    fn side_native_client_general_type_slot(
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<usize> {
        None
    }
    fn side_client_entity_on_fire(&self, entity: EntityRef) -> Option<bool> {
        None
    }
    fn side_remote_logged_in(&self) -> bool {
        false
    }
    fn side_level_player_name(
        &self,
        entity: EntityRef,
    ) -> Option<std::result::Result<Option<&str>, std::num::TryFromIntError>> {
        None
    }
    fn side_remote_overworld_clock(&self) -> Option<i64> {
        None
    }
    fn side_guest_player_effects(
        &self,
        conn: u32,
    ) -> Option<&sunrise_level::effects::PlayerEffects> {
        Some(
            &self
                .players
                .by_conn(self.lan.as_ref()?, conn)?
                .common
                .potion_effects,
        )
    }
    fn side_guest_used_hand(&self, conn: u32) -> Option<sunrise_sim::first_person_sim::Hand> {
        self.players.by_conn(self.lan.as_ref()?, conn)?.used_hand()
    }
    fn side_remote_registry_names(&self) -> Option<sunrise_protocol::registry::SyncedNames<'_>> {
        None
    }
    fn side_remote_fire_damage(&self) -> Option<&sunrise_sim::item_damage::ResolvedDamageType> {
        None
    }
    fn side_server_registry_protocol_id(
        &self,
        registry: &Identifier,
        name: &Identifier,
    ) -> Option<i32> {
        self.lan.as_ref()?.hub.synced_id(registry, name)
    }
    fn side_registry_sync(game: &Self::Game<'_>) -> Option<Arc<sunrise_sim::lan::data::SyncData>> {
        game.server_registry_sync()
    }

    fn side_after_entity_constructing_fault(_game: &mut Self::Game<'_>, id: u32) {
        #[cfg(any(test, feature = "test-support"))]
        {
            use crate::game::pending_births::escaping_fault::{At, reach};
            reach(At::Constructed, id);
        }
    }

    fn side_bind_constructed_entity_attachments(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        id: u32,
    ) {
        {
            game.server_bind_constructed_entity_attachments(lp, id);
        }
    }
    fn side_collision_scan_world<'__side_g>(
        lp: &'__side_g crate::game::server_side::ServerTurn,
        game: &'__side_g Self::Game<'_>,
        level: LevelRef,
    ) -> Option<(&'__side_g World, bool)> {
        game.server_collision_scan_world(lp, level)
    }
    fn side_crafting_remainder_hook(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        stack: &ItemStack,
        remainder: &mut Option<ItemStack>,
    ) {
        {
            game.server_crafting_remainder_hook(lp, stack, remainder);
        }
    }
    fn side_server_target_position(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        target: Target,
    ) -> Option<[f64; 3]> {
        game.target_position(lp, target)
    }
    fn side_entity_bounding_box(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<[[f64; 3]; 2]> {
        game.server_entity_bounding_box(lp, entity)
    }
    fn side_entity_eye_height(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<f64> {
        game.server_entity_eye_height(lp, entity)
    }
    fn side_entity_is_shift_key_down(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<bool> {
        game.server_entity_is_shift_key_down(lp, entity)
    }
    fn side_entity_kind(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<EntityTypeKey> {
        game.server_entity_kind(lp, entity)
    }
    fn side_entity_level(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<LevelRef> {
        game.server_entity_level(lp, entity)
    }
    fn side_entity_main_arm(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<MainHand> {
        game.server_entity_main_arm(lp, entity)
    }
    fn side_entity_residency(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> EntityResidency {
        game.server_entity_residency(lp, entity)
    }
    fn side_entity_delta_movement(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        game.server_entity_delta_movement(lp, entity)
    }
    fn side_item_combat_actor(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        actor: LivingRef,
    ) -> Option<(bool, bool, f64, bool)> {
        game.server_item_combat_actor(lp, actor)
    }
    fn side_item_entity(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<ItemEntityRef> {
        game.server_item_entity(lp, entity)
    }
    fn side_level_block_face_sturdy(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
        pos: [i32; 3],
        face: BlockFace,
        support: SupportType,
    ) -> Option<bool> {
        game.server_level_block_face_sturdy(lp, level, pos, face, support)
    }
    fn side_level_datapack_set(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
    ) -> Option<Arc<DatapackRegistrySet>> {
        game.server_level_datapack_set(lp, level)
    }
    fn side_custom_tag_source(
        &self,
    ) -> sunrise_gameplay_common::game::native_tags::CustomTagSource<'_> {
        self.world_tables.0.as_ref().map_or(
            sunrise_gameplay_common::game::native_tags::CustomTagSource::None,
            |tables| {
                sunrise_gameplay_common::game::native_tags::CustomTagSource::Server(
                    &tables.pack_tags,
                )
            },
        )
    }
    fn side_level_handle_current(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
    ) -> bool {
        game.server_level_handle_current(lp, level)
    }
    fn side_level_is_raining_at(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        game.server_level_is_raining_at(lp, level, pos)
    }
    fn side_client_view_world_result<'a>(
        lp: &'a crate::game::server_side::ServerTurn,
        game: &'a Self::Game<'_>,
        level: LevelRef,
    ) -> Result<&'a World, LevelReadError> {
        Err(LevelReadError::Unavailable)
    }
    fn side_level_view_world<'__side_g>(
        lp: &'__side_g crate::game::server_side::ServerTurn,
        game: &'__side_g Self::Game<'_>,
        level: LevelRef,
    ) -> Option<&'__side_g World> {
        game.server_level_view_world(lp, level)
    }
    fn side_level_visit_entities_in(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
        min: [f64; 3],
        max: [f64; 3],
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> std::result::Result<ControlFlow<()>, LevelReadError> {
        game.server_level_visit_entities_in(lp, level, min, max, visit)
    }
    fn side_lid_openers<'__side_g>(
        lp: &'__side_g crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> Option<&'__side_g HashMap<(i32, i32, i32), i32>> {
        game.server_lid_openers(lp)
    }
    fn side_lifecycle_open_at(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        epoch: WorldEpoch,
    ) {
        game.server_lifecycle_open_at(lp, epoch);
    }
    fn side_lifecycle_world_closed(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        {
            game.server_lifecycle_world_closed(lp);
        }
    }
    fn side_lifecycle_world_ready(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        {
            game.server_lifecycle_world_ready(lp);
        }
    }
    fn side_list_native_mods(game: &mut Self::Game<'_>) {
        {}
    }
    fn side_living_absorption(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<f32> {
        game.server_living_absorption(lp, living)
    }
    fn side_living_attribute_value(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        living: LivingRef,
        id: &str,
    ) -> Option<f64> {
        game.server_living_attribute_value(lp, living, id)
    }
    fn side_living_equipment_stack<'__side_g>(
        lp: &'__side_g crate::game::server_side::ServerTurn,
        game: &'__side_g Self::Game<'_>,
        living: LivingRef,
        slot: EquipmentSlot,
    ) -> Option<EquipmentRead<'__side_g>> {
        game.server_living_equipment_stack(lp, living, slot)
    }
    fn side_living_read_target(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<Target> {
        game.server_living_read_target(lp, living)
    }
    fn side_living_target_alive(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool {
        game.server_living_target_alive(lp, id)
    }
    fn side_living_use_ticks(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<Option<u32>> {
        game.server_living_use_ticks(lp, living)
    }
    fn side_living_used_item_hand(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<Hand> {
        game.server_living_used_item_hand(lp, living)
    }
    fn side_menu_carried(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<Option<ItemStack>> {
        game.server_menu_carried(lp, menu)
    }
    fn side_menu_kind(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<Option<String>> {
        game.server_menu_kind(lp, menu)
    }
    fn side_menu_slot(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        menu: MenuRef,
        slot: usize,
    ) -> Option<Option<ItemStack>> {
        game.server_menu_slot(lp, menu, slot)
    }
    fn side_menu_state_id(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<i32> {
        game.menu_state_id(lp, menu)
    }
    fn side_menu_slot_count(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<usize> {
        game.server_menu_slot_count(lp, menu)
    }
    fn side_pick_section_move(game: &mut Self::Game<'_>, id: u32, to: [f64; 3]) {
        {
            game.server_pick_section_move(id, to);
        }
    }
    fn side_pick_section_remove(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        id: u32,
    ) {
        {
            game.server_pick_section_remove(id);
        }
    }
    fn side_pick_section_sync_moved_id(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        id: u32,
    ) {
        {
            game.server_pick_section_sync_moved_id(id);
        }
    }
    fn side_player(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        uuid: u128,
    ) -> Option<PlayerRef> {
        game.server_player(lp, uuid)
    }
    fn side_player_client_brand<'__side_g>(
        lp: &crate::game::server_side::ServerTurn,
        game: &'__side_g Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<&'__side_g str> {
        game.server_player_client_brand(lp, player)
    }
    fn side_player_collision_flags(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> std::result::Result<Option<CollisionFlags>, LevelReadError> {
        game.server_player_collision_flags(lp, player)
    }
    fn side_player_container_menu(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<MenuRef> {
        game.server_player_container_menu(lp, player)
    }
    fn side_player_destroy_progress(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<f32> {
        game.server_player_destroy_progress(lp, player, level, pos, state)
    }
    fn side_player_dimension_key(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<DimensionKey> {
        game.server_player_dimension_key(lp, player)
    }
    fn side_player_has_correct_tool_for_drops(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<bool> {
        game.server_player_has_correct_tool_for_drops(lp, player, level, pos, state)
    }
    fn side_player_read_both<'__side_g>(
        lp: &'__side_g crate::game::server_side::ServerTurn,
        game: &'__side_g Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerRead<'__side_g>> {
        game.server_player_read_both(lp, player)
    }
    fn side_retire_disabled_instance_groups(game: &Self::Game<'_>, effective: &BTreeSet<String>) {
        {
            game.server_retire_disabled_instance_groups(effective);
        }
    }
    fn side_set_audio_loop_context(game: &mut Self::Game<'_>, audio: Option<LoopContext>) {
        {
            game.server_set_audio_loop_context(audio);
        }
    }
    fn side_signal_block_entity(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<BlockEntityRef> {
        game.server_signal_block_entity(lp, level, pos)
    }
    fn side_signal_block_entity_data(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        entity: BlockEntityRef,
    ) -> Option<Compound> {
        game.server_signal_block_entity_data(lp, entity)
    }
    fn side_read_level_capability_site(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        world: &World,
        level: LevelRef,
        at: BlockSide,
        entity_removed: bool,
    ) -> Option<BlockCapabilitySite> {
        let parts = game.handle_parts(lp, level).ok()?;
        let [x, y, z] = at.pos;
        game.level_containers(world, &parts.common.store, &parts.common.bodies)
            .capability_site(at, world.block(x, y, z), entity_removed)
    }
    fn side_signal_capability_site(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        at: BlockSide,
    ) -> Option<BlockCapabilitySite> {
        game.server_signal_capability_site(lp, at)
    }
    fn side_signal_container_size(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        world: &World,
        at: BlockSide,
    ) -> Option<usize> {
        game.server_signal_container_size(lp, world, at)
    }
    fn side_signal_lend_container_stack(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        world: &World,
        at: BlockSide,
        slot: usize,
        read: &mut dyn for<'a> FnMut(mod_api::ItemStackView<'a>),
    ) {
        game.server_signal_lend_container_stack(lp, world, at, slot, read)
    }
    fn side_tick_uses_server_sections(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> bool {
        game.server_tick_uses_server_sections(lp)
    }
    fn side_world_table_items<'__side_g>(
        game: &'__side_g Self::Game<'_>,
    ) -> Option<&'__side_g Arc<Items>> {
        game.server_world_table_items()
    }
    fn side_level_ref(game: &Self::Game<'_>, epoch: WorldEpoch, key: DimensionKey) -> LevelRef {
        game.level_ref(epoch, key)
    }
    fn side_online_player_sender(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerSender> {
        game.online_player_record(lp, player)
            .map(|g| g.sender.clone())
    }
}
use crate::game::server_side::commands_server::targets::with_server_entity_projection;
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
use sunrise_gameplay_common::game::commands_common::{Target, entity_key_of};
use sunrise_gameplay_common::game::entity::EntityProjection;
use sunrise_gameplay_common::game::native_datapack_values::obstruction_tail;
use sunrise_gameplay_common::game::native_server::PlayerRead;
use sunrise_gameplay_common::game::side_ops::modapi_modding::{FunctionRegistry, SideOps};
use sunrise_items::items::ItemStack;
use sunrise_items::items::Items;
use sunrise_level::world::World;
use sunrise_sim::lan::PlayerSender;
use sunrise_sim::mobs::finalize::EquipmentRead;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::base::EntityBase;
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;
use sunrise_world::native_load_context::LoopContext;
use sunrise_world::registry::BlockStateId;

use sunrise_gameplay_common::game::native_entity_base::BuiltinKind;
