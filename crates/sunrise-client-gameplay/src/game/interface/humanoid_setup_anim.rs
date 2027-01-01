use super::{stock_layer_mask::StockLayerMask, *};
use sunrise_client::mobs::render;
use sunrise_sim::mobs::{MobRides as _, MobSyncedRef, OldLiving, anim};
use sunrise_sim::store::base::EntityBase;

impl render::RenderDataSource for crate::game::client_side::ClientAtRef<'_, '_> {
    fn mob_tables(&self) -> sunrise_client::mobs_render::ClientMobRender<'_> {
        sunrise_client::mobs_render::ClientMobRender {
            models: self.g.client_res().client_mob_models(),
            data: self.g.client_res().client_mob_data(),
        }
    }

    fn riding(&self, id: u32) -> render::Riding {
        self.g.mob_riding(id)
    }

    fn render_offset(&self, m: &Mob, base: &EntityBase, alpha: f32) -> glam::DVec3 {
        self.g.mob_render_offset(m, base, alpha)
    }

    fn synced_flags(&self, id: u32) -> sunrise_client::mobs::cem_anim::SyncedFlags {
        sunrise_client::mobs::cem_anim::SyncedFlags {
            on_fire: self.g.tracked_entity_on_fire(id),
            glowing: self.g.remote_glowing(id),
        }
    }

    fn equipment_layers(&self, mob: &Mob, synced: MobSyncedRef<'_>) -> Vec<render::Layer> {
        self.g.mob_equipment_layers(
            self.lp,
            mob,
            synced,
            super::equipment_piece::EquipmentPass::Draw,
            StockLayerMask::EMPTY,
        )
    }

    fn equipment_inventory(&self, mob: &Mob, synced: MobSyncedRef<'_>) -> Vec<render::Layer> {
        self.g.mob_equipment_layers(
            self.lp,
            mob,
            synced,
            super::equipment_piece::EquipmentPass::TextureInventory,
            StockLayerMask::EMPTY,
        )
    }

    fn humanoid_setup(&self) -> Option<&dyn anim::HumanoidSetup> {
        mod_api::__private::listened(mod_api::HookId::HumanoidSetupAnim)
            .then_some(self as &dyn anim::HumanoidSetup)
    }

    fn variants(&self) -> Option<&sunrise_sim::mobs::variants::VariantTables> {
        Some(self.g.world_variants())
    }

    fn model_posed(&self) -> Option<&dyn render::ModelPosed> {
        mod_api::__private::listened(mod_api::HookId::LivingModelPosed)
            .then_some(self as &dyn render::ModelPosed)
    }

    fn piglin_loves(&self, item: &str) -> bool {
        const TAG: &str = "minecraft:piglin_loved";
        if let Some(remote) = self.g.client.remote.as_ref()
            && let Some(tags) = remote.registries.tags.get("minecraft:item")
            && let Some(ids) = remote.builtin.get("minecraft:item")
        {
            return tags
                .get(TAG)
                .is_some_and(|members| members.iter().any(|&id| ids.name(id) == Some(item)));
        }
        self.g
            .items()
            .item_tags
            .get(TAG)
            .is_some_and(|members| members.contains(item))
    }

    fn has_tool(&self, stack: &sunrise_items::items::ItemStack) -> bool {
        self.g.items().has_tool(stack)
    }
}

impl crate::game::ClientGame<'_> {
    /// What the mob with wire id `id` rides and whether it carries a rider, from the replica riding graph.
    pub(in crate::game) fn mob_riding(&self, id: u32) -> render::Riding {
        let rides = self.mob_rides();
        render::Riding {
            vehicle: rides.vehicle(id),
            ridden: rides.passenger_count(id) > 0,
        }
    }
}

pub(in crate::game) struct HiddenLayersData<'a, 'game> {
    pub(in crate::game) game: &'a crate::game::ClientGame<'game>,
    pub(in crate::game) hidden_layers: StockLayerMask,
    pub lp: &'a crate::game::ClientTurn,
    /// The draw's render offset, sampled once by its owner (the frame column, or a detached copy's own sample).
    pub(in crate::game) offset: glam::DVec3,
}

impl render::RenderDataSource for HiddenLayersData<'_, '_> {
    fn mob_tables(&self) -> sunrise_client::mobs_render::ClientMobRender<'_> {
        sunrise_client::mobs_render::ClientMobRender {
            models: self.game.client_res().client_mob_models(),
            data: self.game.client_res().client_mob_data(),
        }
    }

    fn riding(&self, id: u32) -> render::Riding {
        render::RenderDataSource::riding(&self.at(), id)
    }

    fn render_offset(&self, _m: &Mob, _base: &EntityBase, _alpha: f32) -> glam::DVec3 {
        self.offset
    }

    fn synced_flags(&self, id: u32) -> sunrise_client::mobs::cem_anim::SyncedFlags {
        render::RenderDataSource::synced_flags(&self.at(), id)
    }

    fn equipment_layers(&self, mob: &Mob, synced: MobSyncedRef<'_>) -> Vec<render::Layer> {
        self.game.mob_equipment_layers(
            self.lp,
            mob,
            synced,
            super::equipment_piece::EquipmentPass::Draw,
            self.hidden_layers,
        )
    }

    fn equipment_inventory(&self, mob: &Mob, synced: MobSyncedRef<'_>) -> Vec<render::Layer> {
        render::RenderDataSource::equipment_inventory(&self.at(), mob, synced)
    }

    fn humanoid_setup(&self) -> Option<&dyn anim::HumanoidSetup> {
        mod_api::__private::listened(mod_api::HookId::HumanoidSetupAnim)
            .then_some(self as &dyn anim::HumanoidSetup)
    }

    fn variants(&self) -> Option<&sunrise_sim::mobs::variants::VariantTables> {
        Some(self.game.world_variants())
    }

    fn model_posed(&self) -> Option<&dyn render::ModelPosed> {
        mod_api::__private::listened(mod_api::HookId::LivingModelPosed)
            .then_some(self as &dyn render::ModelPosed)
    }

    fn piglin_loves(&self, item: &str) -> bool {
        render::RenderDataSource::piglin_loves(&self.at(), item)
    }

    fn has_tool(&self, stack: &sunrise_items::items::ItemStack) -> bool {
        render::RenderDataSource::has_tool(&self.at(), stack)
    }
}

impl<'a, 'game> HiddenLayersData<'a, 'game> {
    fn at(&self) -> crate::game::client_side::ClientAtRef<'a, 'game> {
        crate::game::client_side::ClientAtRef {
            g: self.game,
            lp: self.lp,
        }
    }
}

impl anim::HumanoidSetup for HiddenLayersData<'_, '_> {
    fn before_arm_pose(
        &self,
        mob: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        state: &anim::State<'_>,
        poses: &mut anim::Poses,
    ) {
        anim::HumanoidSetup::before_arm_pose(&self.at(), mob, base, synced, state, poses);
    }
}

impl render::ModelPosed for HiddenLayersData<'_, '_> {
    fn posed(
        &self,
        mob: &Mob,
        base: &EntityBase,
        old: OldLiving,
        synced: MobSyncedRef<'_>,
        partial: f32,
        camera: Option<glam::DVec3>,
        layer: &str,
        model: &mut dyn mod_api::FrameModelPoseEdit,
    ) {
        render::ModelPosed::posed(
            &self.at(),
            mob,
            base,
            old,
            synced,
            partial,
            camera,
            layer,
            model,
        );
    }
}

#[cfg(test)]
#[path = "tests/hidden_layers_variants_tests.rs"]
mod hidden_layers_variants_tests;

impl anim::HumanoidSetup for crate::game::client_side::ClientAtRef<'_, '_> {
    fn before_arm_pose(
        &self,
        mob: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        state: &anim::State<'_>,
        poses: &mut anim::Poses,
    ) {
        use sunrise_gameplay_common::game::api_values::TryIntoApi;
        let stacks = [false, true].map(|off| {
            render::held_item_stack(&mob.extra, off).and_then(|stack| stack.try_into_api().ok())
        });
        let [main, off] =
            anim::humanoid_arm_poses(mob, synced, mob.extra.held_arm_pose, state.swing);
        let humanoid = mod_api::HumanoidRenderState {
            main_hand: stacks[0].as_ref(),
            off_hand: stacks[1].as_ref(),
            main_arm_left: synced.main_arm_left(),
            is_using_item: mob.extra.using_item > 0,
            use_hand: (mob.extra.using_item > 0).then_some(if synced.using_off_hand() {
                Hand::Off
            } else {
                Hand::Main
            }),
            ticks_using_item: mob.extra.using_item,
            use_animation: mob.extra.use_animation,
            is_swinging: mob.is_swinging(),
            main_arm_pose: main.try_into_api().unwrap(),
            off_arm_pose: off.try_into_api().unwrap(),
        };
        self.g.setup_humanoid_parts(
            self.lp,
            base.id.get(),
            &mob.kind.id,
            &humanoid,
            state.partial,
            poses,
        );
    }
}

impl crate::game::ClientGame<'_> {
    pub(in crate::game) fn world_variants(&self) -> &sunrise_sim::mobs::variants::VariantTables {
        self.client
            .remote
            .as_ref()
            .filter(|remote| !remote.variants.is_empty())
            .map_or_else(
                || self.common.res.variants(),
                |remote| remote.variants.as_ref(),
            )
    }

    /// Lends the live pose to listeners at the shared humanoid seam.
    pub(in crate::game) fn setup_humanoid_parts(
        &self,
        lp: &crate::game::ClientTurn,
        entity_id: u32,
        entity_type: &str,
        humanoid: &mod_api::HumanoidRenderState<'_>,
        partial_tick: f32,
        poses: &mut anim::Poses,
    ) {
        self.native_humanoid_setup_anim(
            lp,
            mod_api::__private::HumanoidSetupAnimCall {
                entity_id,
                entity_type,
                humanoid,
                partial_tick,
                game_time: self
                    .client
                    .title
                    .0
                    .is_none()
                    .then_some(self.level_data.game_time),
                parts: poses,
            },
        );
    }
}

#[cfg(test)]
mod piglin_loved_tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use std::sync::Arc;
    use sunrise_client::mobs::render::RenderDataSource;
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_protocol::packets::configuration::{RegistryTags, TagEntry, UpdateTags};

    /// A client reads `#minecraft:piglin_loved` from the server's tags (#5132): a server whose
    /// tag holds only a stick loves the stick and not gold. With no server, the game's own
    /// tags answer, vanilla's gold, so nothing of the server's outlives its connection.
    #[test]
    #[ignore = "daily"]
    fn a_client_reads_piglin_loved_from_the_servers_tags() {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, pipe, "PiglinLoved").unwrap();
                let stick = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:item")
                    .unwrap()
                    .id("minecraft:stick")
                    .unwrap();
                let registries = &mut game.client.remote.as_mut().unwrap().registries;
                Arc::make_mut(registries).add_tags(&UpdateTags {
                    registries: vec![RegistryTags {
                        registry: "minecraft:item".into(),
                        tags: vec![TagEntry {
                            name: "minecraft:piglin_loved".into(),
                            ids: vec![stick],
                        }],
                    }],
                });
                assert!(game.at_ref(lp).piglin_loves("minecraft:stick"));
                assert!(!game.at_ref(lp).piglin_loves("minecraft:gold_ingot"));
                game.client.remote = None;
                assert!(game.at_ref(lp).piglin_loves("minecraft:gold_ingot"));
                assert!(!game.at_ref(lp).piglin_loves("minecraft:stick"));
            })
        });
    }
}
