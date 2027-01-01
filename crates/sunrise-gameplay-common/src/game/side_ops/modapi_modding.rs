//! Role-dispatched side operations for the `modapi-modding` lane.
use crate::game::Dim;
use crate::game::entity::EntityProjection;
use crate::game::{commands_common::Target, native_server::PlayerRead};
use core::ops::ControlFlow;
use mod_api::{
    BlockCapabilitySite, BlockEntityRef, BlockFace, BlockSide, CollisionFlags, Compound,
    DatapackRegistrySet, DimensionKey, EntityReadError, EntityRef, EntityResidency, EntityTypeKey,
    EquipmentSlot, Hand, ItemEntityRef, LevelReadError, LevelRef, LivingRef, MainHand, MenuRef,
    PlayerBodyRef, PlayerRef, SupportType, WorldEpoch,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use sunrise_assets::resource_source::ResourceSource;
use sunrise_core::geometry::Aabb;
use sunrise_core::identifier::Identifier;
use sunrise_items::items::{ItemStack, Items};
use sunrise_level::world::World;
use sunrise_sim::store::{base::EntityBase, cold::ColdBase, key::EntityKey};
use sunrise_sim::{lan::PlayerSender, mobs::finalize::EquipmentRead, motion::PlayerMotion};
use sunrise_world::{native_load_context::LoopContext, registry::BlockStateId};

pub enum FunctionRegistry {
    Predicate,
    ItemModifier,
    SlotSource,
}

pub trait ModapiModdingSideGameExt<'__sg>: crate::game::SideGame<'__sg> {
    #[inline(always)]
    fn side_vanilla_data_disabled(&self) -> bool {
        <Self::State as SideOps>::side_vanilla_data_disabled(self.side_state())
    }

    #[inline(always)]
    fn side_allow_custom_components(&self) -> bool {
        <Self::State as SideOps>::side_allow_custom_components(self.side_state())
    }

    #[inline(always)]
    fn side_native_player_body<'__side_g>(
        &'__side_g self,
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        target: Target,
    ) -> Option<&'__side_g PlayerMotion> {
        <Self::State as SideOps>::side_native_player_body(lp, self, target)
    }

    #[inline(always)]
    fn side_entity_key(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<EntityKey> {
        <Self::State as SideOps>::side_entity_key(lp, self, entity)
    }

    #[inline(always)]
    fn side_mint_entity(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        wire: u32,
    ) -> Option<EntityRef> {
        <Self::State as SideOps>::side_mint_entity(lp, self, wire)
    }

    #[inline(always)]
    fn side_entity_ref(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        key: EntityKey,
    ) -> Option<EntityRef> {
        <Self::State as SideOps>::side_entity_ref(lp, self, key)
    }

    #[inline(always)]
    fn side_entity_base<'__side_g>(
        &'__side_g self,
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        key: EntityKey,
    ) -> Option<&'__side_g EntityBase> {
        <Self::State as SideOps>::side_entity_base(lp, self, key)
    }

    #[inline(always)]
    fn side_mob_synced<'__side_g>(
        &'__side_g self,
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        key: EntityKey,
    ) -> Option<sunrise_sim::mobs::MobSyncedRef<'__side_g>> {
        <Self::State as SideOps>::side_mob_synced(lp, self, key)
    }

    #[inline(always)]
    fn side_entity_key_of_wire(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        id: u32,
    ) -> Option<EntityKey> {
        <Self::State as SideOps>::side_entity_key_of_wire(lp, self, id)
    }

    #[inline(always)]
    fn side_entity_cold<'__side_g>(
        &'__side_g self,
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        key: EntityKey,
    ) -> Option<&'__side_g ColdBase> {
        <Self::State as SideOps>::side_entity_cold(lp, self, key)
    }

    #[inline(always)]
    fn side_entity_key_by_uuid(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        uuid: u128,
    ) -> Option<EntityKey> {
        <Self::State as SideOps>::side_entity_key_by_uuid(lp, self, uuid)
    }

    #[inline(always)]
    fn side_entity_projection<R>(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        target: Target,
        visit: impl FnOnce(&dyn EntityProjection) -> R,
    ) -> Option<R> {
        <Self::State as SideOps>::side_entity_projection(lp, self, target, visit)
    }

    #[inline(always)]
    fn side_obstruction_tail(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        obstructs: impl FnMut(Aabb) -> bool,
    ) -> bool {
        <Self::State as SideOps>::side_obstruction_tail(lp, self, obstructs)
    }

    #[inline(always)]
    fn side_player_body(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<PlayerBodyRef> {
        <Self::State as SideOps>::side_player_body(lp, self, player)
    }

    #[inline(always)]
    fn side_native_client_tracked(&self, entity: EntityRef) -> Option<(&str, [f64; 3])> {
        <Self::State as SideOps>::side_native_client_tracked(self, entity)
    }

    #[inline(always)]
    fn side_native_client_level(&self) -> Option<LevelRef> {
        <Self::State as SideOps>::side_native_client_level(self)
    }

    #[inline(always)]
    fn side_native_level_key(&self, lp: &crate::game::Turn<Self::TurnSide>) -> DimensionKey {
        <Self::State as SideOps>::side_native_level_key(lp, self)
    }

    #[inline(always)]
    fn side_client_tracked_player_fire_immunity(&self, entity: EntityRef) -> Option<bool> {
        <Self::State as SideOps>::side_client_tracked_player_fire_immunity(self, entity)
    }

    #[inline(always)]
    fn side_entity_body_fire_facts(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
        target: Target,
    ) -> Option<(i32, bool, Option<BuiltinKind>)> {
        <Self::State as SideOps>::side_entity_body_fire_facts(lp, self, entity, target)
    }

    #[inline(always)]
    fn side_client_entity_tick_count(&self, entity: EntityRef) -> Option<i32> {
        <Self::State as SideOps>::side_client_entity_tick_count(self, entity)
    }

    #[inline(always)]
    fn side_client_entity_custom_name(
        &self,
        entity: EntityRef,
    ) -> Option<Option<sunrise_game_data::text::Text>> {
        <Self::State as SideOps>::side_client_entity_custom_name(self, entity)
    }

    #[inline(always)]
    fn side_native_client_entity_body_target(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Result<Target, EntityReadError> {
        <Self::State as SideOps>::side_native_client_entity_body_target(lp, self, entity)
    }

    #[inline(always)]
    fn side_native_client_general_type_slot(&self, entity: EntityRef) -> Option<usize> {
        <Self::State as SideOps>::side_native_client_general_type_slot(self, entity)
    }

    #[inline(always)]
    fn side_client_entity_on_fire(&self, entity: EntityRef) -> Option<bool> {
        <Self::State as SideOps>::side_client_entity_on_fire(self.side_state(), entity)
    }

    #[inline(always)]
    fn side_remote_logged_in(&self) -> bool {
        <Self::State as SideOps>::side_remote_logged_in(self.side_state())
    }

    #[inline(always)]
    fn side_level_player_name<'s>(
        &'s self,
        entity: EntityRef,
    ) -> Option<std::result::Result<Option<&'s str>, std::num::TryFromIntError>>
    where
        '__sg: 's,
    {
        <Self::State as SideOps>::side_level_player_name(self.side_state(), entity)
    }

    #[inline(always)]
    fn side_remote_overworld_clock(&self) -> Option<i64> {
        <Self::State as SideOps>::side_remote_overworld_clock(self.side_state())
    }

    #[inline(always)]
    fn side_guest_player_effects<'s>(
        &'s self,
        conn: u32,
    ) -> Option<&'s sunrise_level::effects::PlayerEffects>
    where
        '__sg: 's,
    {
        <Self::State as SideOps>::side_guest_player_effects(self.side_state(), conn)
    }

    #[inline(always)]
    fn side_guest_used_hand(&self, conn: u32) -> Option<sunrise_sim::first_person_sim::Hand> {
        <Self::State as SideOps>::side_guest_used_hand(self.side_state(), conn)
    }

    #[inline(always)]
    fn side_remote_registry_names<'s>(
        &'s self,
    ) -> Option<sunrise_protocol::registry::SyncedNames<'s>>
    where
        '__sg: 's,
    {
        <Self::State as SideOps>::side_remote_registry_names(self.side_state())
    }

    #[inline(always)]
    fn side_remote_fire_damage<'s>(
        &'s self,
    ) -> Option<&'s sunrise_sim::item_damage::ResolvedDamageType>
    where
        '__sg: 's,
    {
        <Self::State as SideOps>::side_remote_fire_damage(self.side_state())
    }

    #[inline(always)]
    fn side_server_registry_protocol_id(
        &self,
        registry: &Identifier,
        name: &Identifier,
    ) -> Option<i32> {
        <Self::State as SideOps>::side_server_registry_protocol_id(
            self.side_state(),
            registry,
            name,
        )
    }

    #[inline(always)]
    fn side_registry_sync(&self) -> Option<Arc<sunrise_sim::lan::data::SyncData>> {
        <Self::State as SideOps>::side_registry_sync(self)
    }

    fn side_after_entity_constructing_fault(&mut self, id: u32) {
        <Self::State as SideOps>::side_after_entity_constructing_fault(self, id)
    }

    fn side_bind_constructed_entity_attachments(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        id: u32,
    ) {
        <Self::State as SideOps>::side_bind_constructed_entity_attachments(lp, self, id)
    }

    fn side_collision_scan_world<'__side_g>(
        &'__side_g self,
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> Option<(&'__side_g World, bool)> {
        <Self::State as SideOps>::side_collision_scan_world(lp, self, level)
    }

    fn side_crafting_remainder_hook(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        stack: &ItemStack,
        remainder: &mut Option<ItemStack>,
    ) {
        <Self::State as SideOps>::side_crafting_remainder_hook(lp, self, stack, remainder)
    }

    fn side_server_target_position(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        target: Target,
    ) -> Option<[f64; 3]> {
        <Self::State as SideOps>::side_server_target_position(lp, self, target)
    }

    fn side_entity_bounding_box(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<[[f64; 3]; 2]> {
        <Self::State as SideOps>::side_entity_bounding_box(lp, self, entity)
    }

    fn side_entity_eye_height(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<f64> {
        <Self::State as SideOps>::side_entity_eye_height(lp, self, entity)
    }

    fn side_entity_is_shift_key_down(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<bool> {
        <Self::State as SideOps>::side_entity_is_shift_key_down(lp, self, entity)
    }

    fn side_entity_kind(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<EntityTypeKey> {
        <Self::State as SideOps>::side_entity_kind(lp, self, entity)
    }

    fn side_entity_level(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<LevelRef> {
        <Self::State as SideOps>::side_entity_level(lp, self, entity)
    }

    fn side_entity_main_arm(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<MainHand> {
        <Self::State as SideOps>::side_entity_main_arm(lp, self, entity)
    }

    fn side_entity_residency(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> EntityResidency {
        <Self::State as SideOps>::side_entity_residency(lp, self, entity)
    }

    fn side_entity_delta_movement(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        <Self::State as SideOps>::side_entity_delta_movement(lp, self, entity)
    }

    fn side_item_combat_actor(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        actor: LivingRef,
    ) -> Option<(bool, bool, f64, bool)> {
        <Self::State as SideOps>::side_item_combat_actor(lp, self, actor)
    }

    fn side_item_entity(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: EntityRef,
    ) -> Option<ItemEntityRef> {
        <Self::State as SideOps>::side_item_entity(lp, self, entity)
    }

    fn side_level_block_face_sturdy(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        pos: [i32; 3],
        face: BlockFace,
        support: SupportType,
    ) -> Option<bool> {
        <Self::State as SideOps>::side_level_block_face_sturdy(lp, self, level, pos, face, support)
    }

    fn side_level_datapack_set(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> Option<Arc<DatapackRegistrySet>> {
        <Self::State as SideOps>::side_level_datapack_set(lp, self, level)
    }

    fn side_received_registry_datapacks(&self) -> Option<Arc<DatapackRegistrySet>> {
        <Self::State as SideOps>::side_received_registry_datapacks(self.side_state())
    }

    #[inline(always)]
    fn side_custom_tag_source<'s>(&'s self) -> crate::game::native_tags::CustomTagSource<'s>
    where
        '__sg: 's,
    {
        <Self::State as SideOps>::side_custom_tag_source(self.side_state())
    }

    fn side_level_handle_current(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> bool {
        <Self::State as SideOps>::side_level_handle_current(lp, self, level)
    }

    fn side_level_is_raining_at(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        <Self::State as SideOps>::side_level_is_raining_at(lp, self, level, pos)
    }

    fn side_client_view_world_result<'a>(
        &'a self,
        lp: &'a crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> Result<&'a World, LevelReadError> {
        <Self::State as SideOps>::side_client_view_world_result(lp, self, level)
    }

    fn side_level_view_world<'__side_g>(
        &'__side_g self,
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
    ) -> Option<&'__side_g World> {
        <Self::State as SideOps>::side_level_view_world(lp, self, level)
    }

    fn side_level_visit_entities_in(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        min: [f64; 3],
        max: [f64; 3],
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> std::result::Result<ControlFlow<()>, LevelReadError> {
        <Self::State as SideOps>::side_level_visit_entities_in(lp, self, level, min, max, visit)
    }

    fn side_lid_openers<'__side_g>(
        &self,
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
    ) -> Option<&'__side_g HashMap<(i32, i32, i32), i32>> {
        <Self::State as SideOps>::side_lid_openers(lp, self)
    }

    fn side_lifecycle_open_at(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        epoch: WorldEpoch,
    ) {
        <Self::State as SideOps>::side_lifecycle_open_at(lp, self, epoch)
    }

    fn side_lifecycle_world_closed(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        <Self::State as SideOps>::side_lifecycle_world_closed(lp, self)
    }

    fn side_lifecycle_world_ready(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>) {
        <Self::State as SideOps>::side_lifecycle_world_ready(lp, self)
    }

    fn side_list_native_mods(&mut self) {
        <Self::State as SideOps>::side_list_native_mods(self)
    }

    fn side_living_absorption(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        living: LivingRef,
    ) -> Option<f32> {
        <Self::State as SideOps>::side_living_absorption(lp, self, living)
    }

    fn side_living_attribute_value(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        living: LivingRef,
        id: &str,
    ) -> Option<f64> {
        <Self::State as SideOps>::side_living_attribute_value(lp, self, living, id)
    }

    fn side_living_equipment_stack<'__side_g>(
        &'__side_g self,
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        living: LivingRef,
        slot: EquipmentSlot,
    ) -> Option<EquipmentRead<'__side_g>> {
        <Self::State as SideOps>::side_living_equipment_stack(lp, self, living, slot)
    }

    fn side_living_read_target(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        living: LivingRef,
    ) -> Option<Target> {
        <Self::State as SideOps>::side_living_read_target(lp, self, living)
    }

    fn side_living_target_alive(&self, lp: &crate::game::Turn<Self::TurnSide>, id: u32) -> bool {
        <Self::State as SideOps>::side_living_target_alive(lp, self, id)
    }

    fn side_living_use_ticks(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        living: LivingRef,
    ) -> Option<Option<u32>> {
        <Self::State as SideOps>::side_living_use_ticks(lp, self, living)
    }

    fn side_living_used_item_hand(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        living: LivingRef,
    ) -> Option<Hand> {
        <Self::State as SideOps>::side_living_used_item_hand(lp, self, living)
    }

    fn side_menu_carried(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        menu: MenuRef,
    ) -> Option<Option<ItemStack>> {
        <Self::State as SideOps>::side_menu_carried(lp, self, menu)
    }

    fn side_menu_kind(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        menu: MenuRef,
    ) -> Option<Option<String>> {
        <Self::State as SideOps>::side_menu_kind(lp, self, menu)
    }

    fn side_menu_slot(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        menu: MenuRef,
        slot: usize,
    ) -> Option<Option<ItemStack>> {
        <Self::State as SideOps>::side_menu_slot(lp, self, menu, slot)
    }

    fn side_menu_state_id(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        menu: MenuRef,
    ) -> Option<i32> {
        <Self::State as SideOps>::side_menu_state_id(lp, self, menu)
    }

    fn side_menu_slot_count(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        menu: MenuRef,
    ) -> Option<usize> {
        <Self::State as SideOps>::side_menu_slot_count(lp, self, menu)
    }

    fn side_pick_section_move(&mut self, id: u32, to: [f64; 3]) {
        <Self::State as SideOps>::side_pick_section_move(self, id, to)
    }

    fn side_pick_section_remove(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, id: u32) {
        <Self::State as SideOps>::side_pick_section_remove(lp, self, id)
    }

    fn side_pick_section_sync_moved_id(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        id: u32,
    ) {
        <Self::State as SideOps>::side_pick_section_sync_moved_id(lp, self, id)
    }

    fn side_player(&self, lp: &crate::game::Turn<Self::TurnSide>, uuid: u128) -> Option<PlayerRef> {
        <Self::State as SideOps>::side_player(lp, self, uuid)
    }

    fn side_player_client_brand(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<&str> {
        <Self::State as SideOps>::side_player_client_brand(lp, self, player)
    }

    fn side_player_collision_flags(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> std::result::Result<Option<CollisionFlags>, LevelReadError> {
        <Self::State as SideOps>::side_player_collision_flags(lp, self, player)
    }

    fn side_player_container_menu(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<MenuRef> {
        <Self::State as SideOps>::side_player_container_menu(lp, self, player)
    }

    fn side_player_destroy_progress(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<f32> {
        <Self::State as SideOps>::side_player_destroy_progress(lp, self, player, level, pos, state)
    }

    fn side_player_dimension_key(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<DimensionKey> {
        <Self::State as SideOps>::side_player_dimension_key(lp, self, player)
    }

    fn side_player_has_correct_tool_for_drops(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<bool> {
        <Self::State as SideOps>::side_player_has_correct_tool_for_drops(
            lp, self, player, level, pos, state,
        )
    }

    fn side_player_read_both<'__side_g>(
        &'__side_g self,
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<PlayerRead<'__side_g>> {
        <Self::State as SideOps>::side_player_read_both(lp, self, player)
    }

    fn side_retire_disabled_instance_groups(&self, effective: &BTreeSet<String>) {
        <Self::State as SideOps>::side_retire_disabled_instance_groups(self, effective)
    }

    fn side_set_audio_loop_context(&mut self, audio: Option<LoopContext>) {
        <Self::State as SideOps>::side_set_audio_loop_context(self, audio)
    }

    fn side_signal_block_entity(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<BlockEntityRef> {
        <Self::State as SideOps>::side_signal_block_entity(lp, self, level, pos)
    }

    fn side_signal_block_entity_data(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        entity: BlockEntityRef,
    ) -> Option<Compound> {
        <Self::State as SideOps>::side_signal_block_entity_data(lp, self, entity)
    }

    fn side_read_level_capability_site(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        world: &World,
        level: LevelRef,
        at: BlockSide,
        entity_removed: bool,
    ) -> Option<BlockCapabilitySite> {
        <Self::State as SideOps>::side_read_level_capability_site(
            lp,
            self,
            world,
            level,
            at,
            entity_removed,
        )
    }

    fn side_signal_capability_site(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        at: BlockSide,
    ) -> Option<BlockCapabilitySite> {
        <Self::State as SideOps>::side_signal_capability_site(lp, self, at)
    }

    fn side_signal_container_size(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        world: &World,
        at: BlockSide,
    ) -> Option<usize> {
        <Self::State as SideOps>::side_signal_container_size(lp, self, world, at)
    }

    fn side_signal_lend_container_stack(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        world: &World,
        at: BlockSide,
        slot: usize,
        read: &mut dyn for<'a> FnMut(mod_api::ItemStackView<'a>),
    ) {
        <Self::State as SideOps>::side_signal_lend_container_stack(lp, self, world, at, slot, read)
    }

    fn side_tick_uses_server_sections(&self, lp: &crate::game::Turn<Self::TurnSide>) -> bool {
        <Self::State as SideOps>::side_tick_uses_server_sections(lp, self)
    }

    fn side_world_table_items(&self) -> Option<&Arc<Items>> {
        <Self::State as SideOps>::side_world_table_items(self)
    }

    fn side_level_ref(&self, epoch: WorldEpoch, key: DimensionKey) -> LevelRef {
        <Self::State as SideOps>::side_level_ref(self, epoch, key)
    }

    fn side_online_player_sender(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
    ) -> Option<PlayerSender> {
        <Self::State as SideOps>::side_online_player_sender(lp, self, player)
    }
}
impl<'__sg, T: crate::game::SideGame<'__sg>> ModapiModdingSideGameExt<'__sg> for T {}

// Generated by Shape G codemod from side_* role dispatchers.
pub trait SideOps: Sized + crate::game::HasTurn {
    type Game<'g>;

    fn side_visit_parked_dimensions(&self, visit: impl FnMut(Dim));
    fn side_open_server_data_resource<'a>(
        &'a self,
        logical_server: bool,
        content: &'a ResourceSource,
        vanilla: Option<&'a ResourceSource>,
        id: &mod_api::Identifier,
    ) -> std::io::Result<Option<Box<dyn std::io::Read + 'a>>>;
    fn side_append_function_pack_sources<'a>(&'a self, to: &mut Vec<&'a ResourceSource>);
    fn side_function_registry(
        &self,
        registry: FunctionRegistry,
    ) -> Option<&BTreeMap<String, serde_json::Value>>;
    fn side_slot_source_tag_contains(&self, tag: &str, id: &str) -> bool;
    fn side_vanilla_data_disabled(&self) -> bool;
    fn side_allow_custom_components(&self) -> bool;
    fn side_native_player_body<'a>(
        lp: &'a crate::game::Turn<Self::TurnSide>,
        game: &'a Self::Game<'_>,
        target: Target,
    ) -> Option<&'a PlayerMotion>;
    /// Exact resolve: `None` for another epoch or a replaced incarnation.
    fn side_entity_key(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<EntityKey>;
    /// Mints the exact handle of whatever holds wire id `wire` now (minting only, never a resolve).
    fn side_mint_entity(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        wire: u32,
    ) -> Option<EntityRef>;
    /// Mints the exact handle of the live entity at `key` in the acting level.
    fn side_entity_ref(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        key: EntityKey,
    ) -> Option<EntityRef>;
    /// The K4 base of `key` in this side's store (server `lv.store`, client replica store).
    fn side_entity_base<'a>(
        lp: &'a crate::game::Turn<Self::TurnSide>,
        game: &'a Self::Game<'_>,
        key: EntityKey,
    ) -> Option<&'a EntityBase>;
    /// The synced mob slots of `key` in this side's store (server `lv.store`, client replica store).
    fn side_mob_synced<'a>(
        lp: &'a crate::game::Turn<Self::TurnSide>,
        game: &'a Self::Game<'_>,
        key: EntityKey,
    ) -> Option<sunrise_sim::mobs::MobSyncedRef<'a>>;
    /// The store key wire id `id` names in this side's store: none for a server player body or a dragon part; a client's player replicas have one.
    fn side_entity_key_of_wire(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<EntityKey>;
    /// The K4 cold base of `key` in this side's store (server `lv.store`, client replica store).
    fn side_entity_cold<'a>(
        lp: &'a crate::game::Turn<Self::TurnSide>,
        game: &'a Self::Game<'_>,
        key: EntityKey,
    ) -> Option<&'a ColdBase>;
    /// The store key of the live entity with this UUID in this side's store: none for a server player body; a client's player replicas have one.
    fn side_entity_key_by_uuid(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        uuid: u128,
    ) -> Option<EntityKey>;
    /// Visits `target`'s row-local projection on this side: server level bodies, or the client's replica bodies.
    fn side_entity_projection<R>(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        target: Target,
        visit: impl FnOnce(&dyn EntityProjection) -> R,
    ) -> Option<R>;
    /// Whether `obstructs` hits the dragon body or a non-mob `blocksBuilding` entity of this side's store, in that order.
    fn side_obstruction_tail(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        obstructs: impl FnMut(Aabb) -> bool,
    ) -> bool;
    /// `EntitiesBackend::player_body`: the record's current exact body, `None` when stale or bodyless.
    fn side_player_body(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerBodyRef>;
    fn side_native_client_tracked<'g>(
        game: &'g Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<(&'g str, [f64; 3])>;
    fn side_native_client_level(game: &Self::Game<'_>) -> Option<LevelRef>;
    fn side_native_level_key(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> DimensionKey;
    fn side_client_tracked_player_fire_immunity(
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<bool>;
    fn side_entity_body_fire_facts(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
        target: Target,
    ) -> Option<(i32, bool, Option<BuiltinKind>)>;
    fn side_client_entity_tick_count(game: &Self::Game<'_>, entity: EntityRef) -> Option<i32>;
    fn side_client_entity_custom_name(
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<Option<sunrise_game_data::text::Text>>;
    fn side_native_client_entity_body_target(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Result<Target, EntityReadError>;
    fn side_native_client_general_type_slot(
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<usize>;
    fn side_client_entity_on_fire(&self, entity: EntityRef) -> Option<bool>;
    fn side_remote_logged_in(&self) -> bool;
    fn side_level_player_name(
        &self,
        entity: EntityRef,
    ) -> Option<std::result::Result<Option<&str>, std::num::TryFromIntError>>;
    fn side_remote_overworld_clock(&self) -> Option<i64>;
    fn side_guest_player_effects(
        &self,
        conn: u32,
    ) -> Option<&sunrise_level::effects::PlayerEffects>;
    fn side_guest_used_hand(&self, conn: u32) -> Option<sunrise_sim::first_person_sim::Hand>;
    fn side_remote_registry_names(&self) -> Option<sunrise_protocol::registry::SyncedNames<'_>>;
    fn side_remote_fire_damage(&self) -> Option<&sunrise_sim::item_damage::ResolvedDamageType>;
    fn side_server_registry_protocol_id(
        &self,
        registry: &Identifier,
        name: &Identifier,
    ) -> Option<i32>;
    fn side_registry_sync(game: &Self::Game<'_>) -> Option<Arc<sunrise_sim::lan::data::SyncData>>;

    fn side_after_entity_constructing_fault(game: &mut Self::Game<'_>, id: u32);
    fn side_bind_constructed_entity_attachments(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        id: u32,
    );
    fn side_collision_scan_world<'__side_g>(
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        game: &'__side_g Self::Game<'_>,
        level: LevelRef,
    ) -> Option<(&'__side_g World, bool)>;
    fn side_crafting_remainder_hook(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        stack: &ItemStack,
        remainder: &mut Option<ItemStack>,
    );
    fn side_server_target_position(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        target: Target,
    ) -> Option<[f64; 3]>;
    fn side_entity_bounding_box(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<[[f64; 3]; 2]>;
    fn side_entity_eye_height(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<f64>;
    fn side_entity_is_shift_key_down(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<bool>;
    fn side_entity_kind(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<EntityTypeKey>;
    fn side_entity_level(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<LevelRef>;
    fn side_entity_main_arm(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<MainHand>;
    fn side_entity_residency(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> EntityResidency;
    fn side_entity_delta_movement(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<[f64; 3]>;
    fn side_item_combat_actor(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        actor: LivingRef,
    ) -> Option<(bool, bool, f64, bool)>;
    fn side_item_entity(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: EntityRef,
    ) -> Option<ItemEntityRef>;
    fn side_level_block_face_sturdy(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        level: LevelRef,
        pos: [i32; 3],
        face: BlockFace,
        support: SupportType,
    ) -> Option<bool>;
    fn side_level_datapack_set(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        level: LevelRef,
    ) -> Option<Arc<DatapackRegistrySet>>;
    fn side_received_registry_datapacks(&self) -> Option<Arc<DatapackRegistrySet>> {
        None
    }
    fn side_custom_tag_source(&self) -> crate::game::native_tags::CustomTagSource<'_> {
        crate::game::native_tags::CustomTagSource::None
    }
    fn side_level_handle_current(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        level: LevelRef,
    ) -> bool;
    fn side_level_is_raining_at(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool>;
    fn side_client_view_world_result<'a>(
        lp: &'a crate::game::Turn<Self::TurnSide>,
        game: &'a Self::Game<'_>,
        level: LevelRef,
    ) -> Result<&'a World, LevelReadError>;
    fn side_level_view_world<'__side_g>(
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        game: &'__side_g Self::Game<'_>,
        level: LevelRef,
    ) -> Option<&'__side_g World>;
    fn side_level_visit_entities_in(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        level: LevelRef,
        min: [f64; 3],
        max: [f64; 3],
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> std::result::Result<ControlFlow<()>, LevelReadError>;
    fn side_lid_openers<'__side_g>(
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> Option<&'__side_g HashMap<(i32, i32, i32), i32>>;
    fn side_lifecycle_open_at(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        epoch: WorldEpoch,
    );
    fn side_lifecycle_world_closed(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
    );
    fn side_lifecycle_world_ready(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
    );
    fn side_list_native_mods(game: &mut Self::Game<'_>);
    fn side_living_absorption(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<f32>;
    fn side_living_attribute_value(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        living: LivingRef,
        id: &str,
    ) -> Option<f64>;
    fn side_living_equipment_stack<'__side_g>(
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        game: &'__side_g Self::Game<'_>,
        living: LivingRef,
        slot: EquipmentSlot,
    ) -> Option<EquipmentRead<'__side_g>>;
    fn side_living_read_target(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<Target>;
    fn side_living_target_alive(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        id: u32,
    ) -> bool;
    fn side_living_use_ticks(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<Option<u32>>;
    fn side_living_used_item_hand(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        living: LivingRef,
    ) -> Option<Hand>;
    fn side_menu_carried(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<Option<ItemStack>>;
    fn side_menu_kind(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<Option<String>>;
    fn side_menu_slot(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        menu: MenuRef,
        slot: usize,
    ) -> Option<Option<ItemStack>>;
    fn side_menu_state_id(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<i32>;
    fn side_menu_slot_count(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        menu: MenuRef,
    ) -> Option<usize>;
    fn side_pick_section_move(game: &mut Self::Game<'_>, id: u32, to: [f64; 3]);
    fn side_pick_section_remove(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        id: u32,
    );
    fn side_pick_section_sync_moved_id(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        id: u32,
    );
    fn side_player(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        uuid: u128,
    ) -> Option<PlayerRef>;
    fn side_player_client_brand<'__side_g>(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &'__side_g Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<&'__side_g str>;
    fn side_player_collision_flags(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> std::result::Result<Option<CollisionFlags>, LevelReadError>;
    fn side_player_container_menu(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<MenuRef>;
    fn side_player_destroy_progress(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<f32>;
    fn side_player_dimension_key(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<DimensionKey>;
    fn side_player_has_correct_tool_for_drops(
        lp: &mut crate::game::Turn<Self::TurnSide>,
        game: &mut Self::Game<'_>,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<bool>;
    fn side_player_read_both<'__side_g>(
        lp: &'__side_g crate::game::Turn<Self::TurnSide>,
        game: &'__side_g Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerRead<'__side_g>>;
    fn side_retire_disabled_instance_groups(game: &Self::Game<'_>, effective: &BTreeSet<String>);
    fn side_set_audio_loop_context(game: &mut Self::Game<'_>, audio: Option<LoopContext>);
    fn side_signal_block_entity(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<BlockEntityRef>;
    fn side_signal_block_entity_data(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        entity: BlockEntityRef,
    ) -> Option<Compound>;
    fn side_read_level_capability_site(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        world: &World,
        level: LevelRef,
        at: BlockSide,
        entity_removed: bool,
    ) -> Option<BlockCapabilitySite>;
    fn side_signal_capability_site(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        at: BlockSide,
    ) -> Option<BlockCapabilitySite>;
    fn side_signal_container_size(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        world: &World,
        at: BlockSide,
    ) -> Option<usize>;
    fn side_signal_lend_container_stack(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        world: &World,
        at: BlockSide,
        slot: usize,
        read: &mut dyn for<'a> FnMut(mod_api::ItemStackView<'a>),
    );
    fn side_tick_uses_server_sections(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
    ) -> bool;
    fn side_world_table_items<'__side_g>(
        game: &'__side_g Self::Game<'_>,
    ) -> Option<&'__side_g Arc<Items>>;
    fn side_level_ref(game: &Self::Game<'_>, epoch: WorldEpoch, key: DimensionKey) -> LevelRef;
    fn side_online_player_sender(
        lp: &crate::game::Turn<Self::TurnSide>,
        game: &Self::Game<'_>,
        player: PlayerRef,
    ) -> Option<PlayerSender>;
}

use crate::game::native_entity_base::BuiltinKind;
