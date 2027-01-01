use crate::game::client_side::replicas::OwnedPose;
use crate::game::{ClientGame, stock_layer_mask::StockLayerMask};
use std::sync::Arc;
use sunrise_assets::resource_source::ResourceSource;
use sunrise_client::fast_hash::FxHashMap;
use sunrise_client::trims::{TrimOverride, TrimRegistry};
use sunrise_client::{
    cit::{Hand, Kind, Rule},
    mesher::Vertex,
    mobs::{
        Part,
        render::{WornLayer, WornModel},
        skin::Paint,
    },
    trims::TrimTexture,
};
use sunrise_core::geometry::{
    Vec3,
    trig::{self, DEG_TO_RAD},
};
use sunrise_gameplay_common::game::armor_stands_common::{
    TYPE_ID, skull_kind, swap_with_equipment_slot,
};
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    entities::ArmorStand,
    mobs::{
        Mob,
        anim::Poses,
        finalize::{self, EquipmentRead},
    },
    store::key::EntityKey,
};

/// `EquipmentLayerRenderer.getColorForLayer`: a dyeable layer takes the stack's
/// `minecraft:dyed_color`, else its optional undyed colour, else zero to skip it.
/// Nondyeable layers stay white. The result uses the renderer's byte order (R and B swapped).
pub(in crate::game) fn layer_color(
    dyeable: bool,
    undyed: Option<u32>,
    stack: Option<&ItemStack>,
) -> u32 {
    let dyed = stack
        .and_then(|s| s.data())
        .and_then(|d| d.dyed_color)
        .map(|c| c as u32 & 0xFF_FFFF);
    if !dyeable {
        return 0xFFFF_FFFF;
    }
    let Some(c) = dyed.or(undyed) else {
        return 0;
    };
    0xFF00_0000 | (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16) & 0xFF
}

/// Armor stand models and the humanoid layers of every equipment asset.
#[derive(Default)]
pub struct ArmorStandAssets {
    /// Shared (`Arc`) so the GPU path (`mobs::skin`) keeps one stored copy of each.
    pub main: Option<Arc<Part>>,
    pub small: Option<Arc<Part>>,
    /// Pre-baked frame layouts for mod entity layers so `armor_stand_mod_layers` never bakes per frame.
    pub main_frame_layout: Option<Arc<sunrise_client::mobs::render::BakedFrameModel>>,
    pub small_frame_layout: Option<Arc<sunrise_client::mobs::render::BakedFrameModel>>,
    /// (slot model suffix, small) -> model.
    pub layers: FxHashMap<(&'static str, bool), Arc<Part>>, // LOOKUP
    /// The player's armour models by slot (helmet, chestplate, leggings, boots).
    pub player: FxHashMap<&'static str, Arc<Part>>, // LOOKUP
    /// Asset id -> layer kind -> ordered textures with dyeability and optional undyed colour.
    pub(in crate::game) equipment: super::equipment_piece::EquipmentAssets,
    pub extensions: super::client_item_extensions::ArmorExtensions,
    /// asset id -> `trim_overrides`.
    pub trim_overrides: FxHashMap<String, Vec<TrimOverride>>, // LOOKUP
    pub trims: TrimRegistry,
    /// The resources the trim textures are made from.
    pub root: ResourceSource,
}
#[cfg(test)]
impl ArmorStandAssets {
    pub(in crate::game) fn clone_for_tests(&self) -> Self {
        Self {
            main: self.main.clone(),
            small: self.small.clone(),
            main_frame_layout: self.main_frame_layout.clone(),
            small_frame_layout: self.small_frame_layout.clone(),
            layers: self.layers.clone(),
            player: self.player.clone(),
            equipment: self.equipment.clone(),
            extensions: Default::default(),
            trim_overrides: self.trim_overrides.clone(),
            trims: self.trims.clone(),
            root: self.root.clone(),
        }
    }
}
impl ArmorStandAssets {
    pub fn load(
        root: &ResourceSource,
        document: Option<&sunrise_client::mobs::EntityModelDocument>,
    ) -> Self {
        let load = |key: &str| document.and_then(|document| document.model(key));
        let mut layers = FxHashMap::default(); // LOOKUP
        let mut player = FxHashMap::default(); // LOOKUP
        for slot in ["helmet", "chestplate", "leggings", "boots"] {
            if let Some(part) = load(&format!("minecraft:player#{slot}")) {
                player.insert(slot, Arc::new(part));
            }
            for (small, model) in [(false, "armor_stand"), (true, "armor_stand_small")] {
                if let Some(part) = load(&format!("minecraft:{model}#{slot}")) {
                    layers.insert((slot, small), Arc::new(part));
                }
            }
        }
        for (key, name) in [
            ("minecraft:elytra#main", "elytra"),
            ("minecraft:elytra_baby#main", "elytra_baby"),
        ] {
            if let Some(part) = load(key) {
                player.insert(name, Arc::new(part));
            }
        }
        let mut equipment = super::equipment_piece::EquipmentAssets::default();
        let mut trim_overrides = FxHashMap::default(); // LOOKUP
        // EquipmentAssetManager reads resolved resources in every namespace.
        for namespace in root.namespaces("assets") {
            let prefix = format!("assets/{namespace}/equipment/");
            for path in root.list(&prefix) {
                let Some(name) = path
                    .strip_prefix(&prefix)
                    .and_then(|path| path.strip_suffix(".json"))
                else {
                    continue;
                };
                let id = format!("{namespace}:{name}");
                let Ok(bytes) = root.read(&path) else {
                    continue;
                };
                let v = match serde_json::from_slice::<serde_json::Value>(&bytes) {
                    Ok(v) => v,
                    Err(error) => {
                        log::warn!("equipment asset {id} is not JSON: {error}");
                        continue;
                    }
                };
                let decoded = match sunrise_client_render::equipment_layer::decode(&v) {
                    Ok(decoded) => decoded,
                    Err(error) => {
                        log::warn!("equipment asset {id} refused: {error}");
                        continue;
                    }
                };
                let kinds = decoded
                    .layers
                    .iter()
                    .map(|(kind, layers)| {
                        (
                            kind.name().to_owned(),
                            layers
                                .iter()
                                .map(super::equipment_piece::EquipmentAssetLayer::from)
                                .collect(),
                        )
                    })
                    .collect();
                trim_overrides.insert(id.clone(), TrimOverride::list(&v));
                equipment.insert(id, kinds);
            }
        }
        let main = load("minecraft:armor_stand#main").map(Arc::new);
        let small = load("minecraft:armor_stand_small#main").map(Arc::new);
        let main_frame_layout = main
            .as_deref()
            .map(|p| Arc::new(sunrise_client::mobs::render::BakedFrameModel::bake(p)));
        let small_frame_layout = small
            .as_deref()
            .map(|p| Arc::new(sunrise_client::mobs::render::BakedFrameModel::bake(p)));
        Self {
            main,
            small,
            main_frame_layout,
            small_frame_layout,
            layers,
            player,
            equipment,
            extensions: Default::default(),
            trim_overrides,
            trims: TrimRegistry::load(root),
            root: root.to_owned(),
        }
    }
}
/// The stand's slot (`ArmorStand::SLOTS` order) for an item whose
/// `equippable` slot is `equip` (`SmithingScreen.updateArmorStandPreview`):
/// worn in a head, chest, legs or feet slot, else (no `equippable`, or any
/// other slot: main hand, off hand, body, saddle) held in the left hand.
pub(in crate::game) fn preview_slot(equip: Option<&str>) -> usize {
    match equip {
        Some("feet") => 2,
        Some("legs") => 3,
        Some("chest") => 4,
        Some("head") => 5,
        _ => 1,
    }
}
/// The `Pose` rotations on the parts of an armor stand model or its armor
/// (`ArmorStandArmorModel.setupAnim`); the body also turns the sticks.
pub(in crate::game) fn apply_pose(poses: &mut Poses, pose: &[[f32; 3]; 6]) {
    let parts: [&[&str]; 6] = [
        &["head"],
        &[
            "body",
            "right_body_stick",
            "left_body_stick",
            "shoulder_stick",
        ],
        &["left_arm"],
        &["right_arm"],
        &["left_leg"],
        &["right_leg"],
    ];
    for (names, rotation) in parts.into_iter().zip(pose) {
        for name in names {
            if poses.has(name) {
                let part = poses.get(name);
                part[3] = DEG_TO_RAD * rotation[0];
                part[4] = DEG_TO_RAD * rotation[1];
                part[5] = DEG_TO_RAD * rotation[2];
            }
        }
    }
}

impl ArmorStandAssets {
    /// Trim data of reloaded resources (the models stay).
    pub fn apply_resources(&mut self, fresh: Self) {
        self.equipment = fresh.equipment;
        self.extensions = fresh.extensions;
        self.trim_overrides = fresh.trim_overrides;
        self.trims.reloaded(fresh.trims);
        self.root = fresh.root;
    }
    /// `TrimTextureKey`: the trim texture of `stack` on its humanoid
    /// layer (`humanoid` or `humanoid_leggings`), if it has a trim.
    pub(in crate::game::client_side) fn trim_texture(
        &self,
        asset: &str,
        kind: &str,
        trim: &sunrise_items::item_data::Trim,
    ) -> Option<TrimTexture> {
        let (material, pattern) = sunrise_items::item_data::trim::named(trim)?;
        let overrides = self
            .trim_overrides
            .get(asset)
            .map_or(&[][..], Vec::as_slice);
        TrimTexture::resolve(&self.trims, overrides, material, pattern, kind)
    }
}

impl ClientGame<'_> {
    /// The layers of the armour items `worn` (with their stacks when known,
    /// for trims and CIT armour rules), head to feet.
    fn armor_layers(
        &self,
        lp: &crate::game::ClientTurn,
        worn: [Option<EquipmentRead<'_>>; 4],
        hidden_layers: StockLayerMask,
    ) -> Vec<WornLayer<'_>> {
        let assets = &self.client.armor_stand_assets.0;
        let mut out = Vec::new();
        for (item, (layer, slot)) in worn.into_iter().zip([
            ("helmet", "head"),
            ("chestplate", "chest"),
            ("leggings", "legs"),
            ("boots", "feet"),
        ]) {
            let Some(stack) = item else {
                continue;
            };
            let Some(piece) = self.equipment_piece(&stack, slot, layer == "leggings", false) else {
                continue;
            };
            let Some(part) = assets.player.get(layer) else {
                continue;
            };
            for material in self.equipment_materials(
                lp,
                &piece,
                &stack,
                super::equipment_piece::EquipmentPass::Draw,
            ) {
                let Some(overlay) = material.visible_overlay(piece.slot, hidden_layers) else {
                    continue;
                };
                out.push((
                    material.model.map_or(WornModel::Vanilla(part), |model| {
                        WornModel::Override(model, piece.slot)
                    }),
                    material.binding.uv,
                    material.color,
                    overlay,
                    material.glows,
                ));
            }
        }
        out
    }
    /// `ArmorStand.handleEntityEvent(32)`: the hit sound, heard here only, and the start of the wobble.
    pub(in crate::game::client_side) fn remote_armor_stand_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        event: i8,
    ) {
        if event != 32 {
            return;
        }
        let Some(key) = self.client.replicas.key_by_wire_i32(id) else {
            return;
        };
        let Some(at) = self
            .client
            .replica_store
            .view()
            .base(key)
            .map(|base| base.position())
        else {
            return;
        };
        let game_time = self.level_data.game_time;
        let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
            return;
        };
        stand.last_hit = game_time;
        self.play_audio_unshared(
            lp,
            "minecraft:entity.armor_stand.hit",
            Some([at.x, at.y, at.z]),
            0.3,
            1.0,
        );
    }
    /// ArmorStandRenderer: the stand with its default pose, then armor layers.
    pub(in crate::game::client_side) fn armor_stand_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
        keys: &[EntityKey],
    ) {
        // The stands' models posed on the GPU path (`mobs::skin`), when it runs this frame.
        let skinning = self.skinning();
        let view = self.client.replica_store.view();
        for &key in keys {
            let Some(a) = lp.common.lv.bodies.armor_stands.get(key) else {
                continue;
            };
            let Some(id) = self
                .client
                .replicas
                .wire_of_key(key)
                .map(mod_api::EntityId::get)
            else {
                continue;
            };
            let (Some(base), Some(live)) = (view.base(key), self.client.replicas.live_pose(key))
            else {
                continue;
            };
            if self.hides_as_camera(lp, id) {
                continue;
            }
            let Some(pose) = self.replica_snapshot_pose(lp, key) else {
                continue;
            };
            let at_now = base.position();
            let fire_ticks = base.fire_ticks;
            // ArmorStand.shouldRenderAtSqrDistance: 256 times the box's mean
            // edge (4 for a marker's empty box), whatever the entity distance.
            // LivingEntityRenderer grows the culling box by 0.5 for a dragon head.
            let (width, height) = match (a.marker, a.small) {
                (true, _) => (0.0, 0.0),
                (false, true) => (0.25, 0.9875),
                (false, false) => (0.5, 1.975),
            };
            let edge = (width + height + width) / 3.0 * 4.0;
            // 26.3 compares the size with RenderSystem.DEFAULT_DEPTH_CLEAR_VALUE,
            // which is 0.0 (reverse Z; the bytecode is `dconst_0`): an empty
            // marker box falls back to 4, so a visible marker stand draws.
            // Holograms stay hidden through the invisible flag instead.
            let range = if edge == 0.0 { 4.0 } else { edge } * 64.0;
            let dragon = a.equipment[5]
                .as_ref()
                .is_some_and(|i| &*i.item == "minecraft:dragon_head");
            if !self.standing_entity_in_view(
                camera,
                super::entity_culling::at(live.old_pos),
                super::entity_culling::at(at_now),
                alpha,
                width,
                height,
                range,
                if dragon { 0.5 } else { 0.0 },
            ) {
                continue;
            }
            let culling = self.entity_cull_decision(lp, key, alpha);
            if culling.hides_entity() {
                continue;
            }
            let entity_start = out.len();
            self.mark_motion(
                entity_start,
                sunrise_gameplay_common::game::MOTION_OBJECT | u64::from(id),
            );
            // EntityRenderer: drawn between last tick's position and this one's.
            let at = live.old_pos.lerp(at_now, alpha);
            let p = super::entity_culling::at(at) - camera;
            self.run_stock_render_state_modifiers(lp, TYPE_ID, id, || {
                let partial = alpha as f32;
                let eye_height = if a.marker {
                    0.0
                } else if a.small {
                    0.9875 * 0.5
                } else {
                    1.975 * 0.9
                };
                super::native_render_state_modifiers::basic_entity_render_state(
                    id,
                    partial,
                    live.tick_count as f32 + partial,
                    a.render_yaw(partial),
                    live.old_pitch + (base.pitch - live.old_pitch) * partial,
                    [at.x, at.y, at.z],
                    [width as f32, height as f32],
                    eye_height,
                    camera,
                )
            });
            // setupRotations: 180 - body yaw, plus the wobble for 5 ticks after a hit.
            let wiggle = (self.level_data.game_time - a.last_hit) as f32 + alpha as f32;
            let wobble = if wiggle < 5.0 {
                trig::sin(f64::from(wiggle / 1.5 * std::f32::consts::PI)) * 3.0
            } else {
                0.0
            };
            let base = glam::Mat4::from_translation(p.as_vec3())
                * glam::Mat4::from_rotation_y(
                    (180.0 - a.render_yaw(alpha as f32) + wobble) * DEG_TO_RAD,
                )
                * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
            // `EntityRenderer.getPackedLightCoords`: the block
            // `ArmorStand.getLightProbePosition` gives - the brightest cell of a
            // marker's own box, else the stand's eye - at 15 block light while
            // it burns.
            let probe = a.light_probe(at_now, alpha, |x, y, z| lp.common.lv.world.light(x, y, z));
            let light = lp.common.lv.world.light(probe[0], probe[1], probe[2]);
            let packed = a.render_light(fire_ticks, light, self.tracked_entity_on_fire(id));
            let (skinned, pending_layers) = if skinning {
                let mut models = self.client.skin_models.0.borrow_mut();
                let mut frame = self.client.skin_frame.borrow_mut();
                let mark = frame.mark();
                let mut skin = sunrise_client::mobs::skin::Skin::new(&mut models, &mut frame);
                let pending = self.armor_stand_vertices_base(
                    lp,
                    a,
                    id,
                    &pose,
                    Some(alpha as f32),
                    base,
                    packed,
                    Some(&mut skin),
                    out,
                );
                (Some((mark, skin.bounds)), pending)
            } else {
                let pending = self.armor_stand_vertices_base(
                    lp,
                    a,
                    id,
                    &pose,
                    Some(alpha as f32),
                    base,
                    packed,
                    None,
                    out,
                );
                (None, pending)
            };
            // Run mod entity layers after `skin_frame.borrow_mut()` is released, because
            // `entity_batch_reserved_quads()` borrows `skin_frame` immutably.
            if let Some((model, posed, resolved)) = pending_layers {
                self.armor_stand_mod_layers(
                    lp,
                    ArmorStandModLayersArgs {
                        a,
                        wire: id,
                        pose: &pose,
                        model: &model,
                        posed: &posed,
                        world_partial: Some(alpha as f32),
                        base,
                        packed,
                        camera,
                        resolved: &resolved,
                    },
                    out,
                );
            }
            if !self.tracked_entity_glowing(id) {
                self.cull_skinned(lp, out, entity_start, skinned);
            }
        }
    }
    /// `ItemInHandLayer` and `CustomHeadLayer` of an armour stand: the hand
    /// items in the third-person contexts, and a non-armour head item on the
    /// head (`translateToHead`: down a quarter, turned, 0.625 scale). With
    /// `skin`, items that can are posed on the GPU with the stand.
    pub(in crate::game::client_side) fn armor_stand_items(
        &self,
        lp: &crate::game::ClientTurn,
        args: ArmorStandItemsArgs<'_>,
        mut skin: Option<&mut sunrise_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) {
        let ArmorStandItemsArgs {
            a,
            wire,
            pose,
            model,
            base,
            poses,
            world_partial,
            light,
            hidden,
        } = args;
        let lights = sunrise_client::block_entity_render::diffuse_lights(self.nether_lighting(lp));
        let mut submit = |state: &sunrise_client::item_render::ItemRenderState,
                          pose: glam::Mat4,
                          out: &mut Vec<Vertex>| {
            let on_gpu = skin
                .as_deref_mut()
                .is_some_and(|skin| self.skin_item(state, pose, light, lights, skin));
            if !on_gpu {
                self.submit_item_world(lp, state, pose, light, out);
            }
        };
        use sunrise_assets::item_model::DisplayContext;
        use sunrise_client::mobs::render::part_matrix;
        let mut owner = super::item_draw::owner_at(
            [pose.pos.x, pose.pos.y, pose.pos.z],
            pose.yaw,
            "minecraft:armor_stand",
        );
        // GUI preview stands use id 0 (which is the local player's id in world), so only attach
        // an entity holder id for live world stands.
        owner.entity_id = (world_partial.is_some() && wire != 0).then_some(wire);
        // `useBabyOffset`: small stands use the baby hand offsets.
        let (ox, oy, oz) = if a.small {
            (0.0, 1.0, -4.5)
        } else {
            (1.0, 2.0, -10.0)
        };
        for (slot, left, context) in [
            (0usize, false, DisplayContext::ThirdPersonRightHand),
            (1, true, DisplayContext::ThirdPersonLeftHand),
        ] {
            let api_hand = if left {
                mod_api::Hand::Off
            } else {
                mod_api::Hand::Main
            };
            if hidden.contains(mod_api::StockLayer::HeldItem(api_hand)) {
                continue;
            }
            let Some(stack) = &a.equipment[slot] else {
                continue;
            };
            let arm = if left { "left_arm" } else { "right_arm" };
            let Some(hand) = part_matrix(model, base, poses, arm, 0.0) else {
                continue;
            };
            let pose = hand
                * glam::Mat4::from_rotation_x(-90.0f32 * DEG_TO_RAD)
                * glam::Mat4::from_rotation_y(std::f32::consts::PI)
                * glam::Mat4::from_translation(glam::Vec3::new(
                    if left { -ox } else { ox } / 16.0,
                    oy / 16.0,
                    oz / 16.0,
                ));
            let seed = wire as i32 + if left { 1 } else { 2 };
            // OptiFine CIT `hand=off` rules: slot 1 is the off hand.
            let mut state = if left {
                self.resolve_item_in_hand(lp, stack, context, Some(&owner), seed, Hand::Off)
            } else {
                self.resolve_item(lp, stack, context, Some(&owner), seed)
            };
            if let Some(partial_tick) = world_partial {
                let hand = if left {
                    mod_api::Hand::Off
                } else {
                    mod_api::Hand::Main
                };
                self.tint_held_item(lp, &mut state, stack, wire, hand, partial_tick);
            }
            submit(&state, pose, out);
        }
        if hidden.contains(mod_api::StockLayer::CustomHead) {
            return;
        }
        // `CustomHeadLayer`: a worn skull draws the skull model.
        if let Some(stack) = &a.equipment[5]
            && let Some(kind) =
                skull_kind(&self.client.client_pack.item_renderer.models, &stack.item)
            && let Some(head) = part_matrix(model, base, poses, "head", 0.0)
        {
            let pose = head * glam::Mat4::from_scale(glam::Vec3::splat(1.1875));
            let special = sunrise_assets::item_model::SpecialModel {
                kind: if kind == "player" {
                    sunrise_assets::item_model::SpecialKind::PlayerHead
                } else {
                    sunrise_assets::item_model::SpecialKind::Head {
                        kind: kind.to_owned(),
                        texture: None,
                        animation: 0.0,
                    }
                },
            };
            let mut sink = sunrise_client::item_render::WorldSink {
                out,
                light,
                lights: Some(sunrise_client::block_entity_render::diffuse_lights(
                    self.nether_lighting(lp),
                )),
                glint: self.glint(),
                tier: 0,
            };
            let profile = stack
                .extra
                .as_deref()
                .and_then(|d| {
                    d.preserved_components()
                        .iter()
                        .find(|(k, _)| k == "minecraft:profile")
                })
                .map(|(_, t)| self.client.skin_profiles.borrow_mut().head_profile_nbt(t))
                .unwrap_or_else(|| std::sync::Arc::new(serde_json::Value::Null));
            self.client.client_pack.item_renderer.submit_special(
                &special,
                &profile,
                false,
                pose,
                &self.client.gui.atlas.sprites,
                &self.item_host(),
                &mut sink,
            );
            return;
        }
        // A head item that is not worn armour.
        if let Some(stack) = &a.equipment[5]
            && !sunrise_sim::item_sync::equippable(stack, self.common.res.items())
                .is_some_and(|e| e.asset_id.is_some() && e.slot == "head")
            && let Some(head) = part_matrix(model, base, poses, "head", 0.0)
        {
            let pose = head
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.25, 0.0))
                * glam::Mat4::from_rotation_y(std::f32::consts::PI)
                * glam::Mat4::from_scale(glam::Vec3::new(0.625, -0.625, -0.625));
            // `updateForLiving`: seeded by the entity id plus HEAD's ordinal.
            let state = self.resolve_item(
                lp,
                stack,
                DisplayContext::Head,
                Some(&owner),
                wire as i32 + 5,
            );
            submit(&state, pose, out);
        }
    }
    /// `ArmorStandRenderer.submit` for stand `a` under `base` (its
    /// `setupRotations`): the body, the hand and head items, the armour,
    /// the wings, and any mod entity layers, at packed light `packed`.
    /// `world_partial` is absent in the GUI preview.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game::client_side) fn armor_stand_vertices(
        &self,
        lp: &crate::game::ClientTurn,
        a: &ArmorStand,
        wire: u32,
        pose: &OwnedPose,
        world_partial: Option<f32>,
        base: glam::Mat4,
        packed: u32,
        skin: Option<&mut sunrise_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) {
        self.armor_stand_vertices_with_camera(
            lp,
            a,
            wire,
            pose,
            world_partial.map(|p| (p, glam::DVec3::ZERO)),
            base,
            packed,
            skin,
            out,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::game::client_side) fn armor_stand_vertices_with_camera(
        &self,
        lp: &crate::game::ClientTurn,
        a: &ArmorStand,
        wire: u32,
        pose: &OwnedPose,
        world: Option<(f32, glam::DVec3)>,
        base: glam::Mat4,
        packed: u32,
        skin: Option<&mut sunrise_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) {
        let world_partial = world.map(|(p, _)| p);
        let camera = world.map_or(glam::DVec3::ZERO, |(_, c)| c);
        if let Some((model, posed, resolved)) = self.armor_stand_vertices_base(
            lp,
            a,
            wire,
            pose,
            world_partial,
            base,
            packed,
            skin,
            out,
        ) {
            self.armor_stand_mod_layers(
                lp,
                ArmorStandModLayersArgs {
                    a,
                    wire,
                    pose,
                    model: &model,
                    posed: &posed,
                    world_partial,
                    base,
                    packed,
                    camera,
                    resolved: &resolved,
                },
                out,
            );
        }
    }
    /// Base pass of [`Self::armor_stand_vertices`] that may borrow GPU `skin` while
    /// drawing the wood body, items, armour, and wings; returns the posed model and
    /// resolved mod layers so the caller can release `skin_frame` before running
    /// [`Self::armor_stand_mod_layers`].
    #[allow(clippy::too_many_arguments)]
    fn armor_stand_vertices_base(
        &self,
        lp: &crate::game::ClientTurn,
        a: &ArmorStand,
        wire: u32,
        pose: &OwnedPose,
        world_partial: Option<f32>,
        base: glam::Mat4,
        packed: u32,
        mut skin: Option<&mut sunrise_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) -> Option<(
        Arc<Part>,
        Poses,
        super::native_entity_layers::ResolvedEntityLayers,
    )> {
        use sunrise_client::mobs::render::put;
        let assets = &self.client.armor_stand_assets.0;
        let sprites = &self.client.gui.atlas.sprites;
        let uv_of = |name: &str| sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        // A texture's OptiFine emissive overlay. The lock is read per lookup and let go:
        // `wings_geometry` below reads it too.
        let glow_of = |texture: &str| {
            let emissive = self
                .client_res()
                .client_mob_data()
                .emissive
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            emissive.overlay(texture).and_then(uv_of)
        };
        let wood = uv_of("entity/armorstand/armorstand")?;
        let model = if a.small { &assets.small } else { &assets.main }.as_ref()?;
        let mut poses = Poses::new(model);
        let partial = world_partial.unwrap_or(0.0);
        self.setup_armor_stand_pose(lp, a, wire, pose, partial, &mut poses);
        // Item layers pose from the hidden arms too (`visible` only skips drawing).
        let posed = poses.clone();
        let mut hide = |name: &str| {
            if poses.has(name) {
                let pose = poses.get(name);
                pose[6] = 0.0;
                pose[7] = 0.0;
                pose[8] = 0.0;
            }
        };
        if !a.show_arms {
            hide("left_arm");
            hide("right_arm");
        }
        if a.no_base_plate {
            hide("base_plate");
        }
        // LivingEntityRenderer.submit: an invisible stand has no body render type, but its
        // layers (held items, custom head, armour) are submitted all the same.
        if !a.invisible {
            put(
                &mut skin,
                model,
                base,
                &poses,
                wood,
                0.0,
                0xFFFF_FFFF,
                packed,
                0,
                out,
            );
            if let Some(glow) = glow_of("entity/armorstand/armorstand") {
                let full = sunrise_client::mobs::render::FULL_BRIGHT;
                put(
                    &mut skin,
                    model,
                    base,
                    &poses,
                    glow,
                    0.0,
                    0xFFFF_FFFF,
                    full,
                    0,
                    out,
                );
            }
        }
        let resolved = self.armor_stand_layers();
        self.armor_stand_items(
            lp,
            ArmorStandItemsArgs {
                a,
                wire,
                pose,
                model,
                base,
                poses: &posed,
                world_partial,
                light: packed,
                hidden: resolved.hidden,
            },
            skin.as_deref_mut(),
            out,
        );
        self.armor_stand_armor_geometry(
            lp,
            a,
            wire,
            pose,
            base,
            partial,
            packed,
            resolved.hidden,
            skin,
            out,
        );
        // WingsLayer: ArmorStandRenderer adds it after the armour layers. A stand
        // never crouches or glides, so its wings rest folded.
        if !resolved.hidden.contains(mod_api::StockLayer::Wings) {
            self.wings_geometry(
                a.equipment[4].as_ref().map(|s| &*s.item),
                a.equipment[4].as_ref(),
                None,
                a.small,
                base,
                sunrise_sim::mobs::ElytraAnimation::RESTING,
                false,
                packed,
                self.wings_overlay(a.equipment[4].as_ref()),
                out,
            );
        }
        resolved
            .layers
            .is_some()
            .then(|| (Arc::clone(model), posed, resolved))
    }
    fn armor_stand_mod_layers(
        &self,
        lp: &crate::game::ClientTurn,
        args: ArmorStandModLayersArgs<'_>,
        out: &mut Vec<Vertex>,
    ) {
        let ArmorStandModLayersArgs {
            a,
            wire,
            pose,
            model,
            posed,
            world_partial,
            base,
            packed,
            camera,
            resolved,
        } = args;
        let partial = world_partial.unwrap_or(0.0);
        if let Some(layers) = resolved.layers.as_ref() {
            let assets = &self.client.armor_stand_assets.0;
            let prebaked = if a.small {
                assets.small_frame_layout.as_deref()
            } else {
                assets.main_frame_layout.as_deref()
            };
            let fallback_layout;
            let baked_layout = match prebaked {
                Some(layout) => layout,
                None => {
                    fallback_layout = sunrise_client::mobs::render::BakedFrameModel::bake(model);
                    &fallback_layout
                }
            };
            let frame_model =
                sunrise_client::mobs::render::BorrowedFrameModel::new(baked_layout, posed);
            let pos = a.render_position(pose.pos, f64::from(partial));
            let at = [pos.x, pos.y, pos.z];
            let body_rot = a.render_yaw(partial);
            let mut entity_state = armor_stand_render_state(
                a,
                wire,
                pose,
                at,
                body_rot,
                partial,
                self.level_data.game_time,
                camera,
            );
            self.apply_render_state_modifiers(
                lp,
                TYPE_ID,
                None,
                (world_partial.is_some() && wire != 0).then_some(wire),
                &mut entity_state,
            );
            let block = [
                at[0].floor() as i32,
                at[1].floor() as i32,
                at[2].floor() as i32,
            ];
            // `base` is `T(p) * Ry(180 - yaw + wobble) * S(-1, -1, 1) * T(0, -1.501, 0)`.
            // Undo the model-space flip and 1.501 drop, then turn by 180 deg so the layer frame
            // is `T(p) * Ry(-yaw + wobble)` — matching `mob_pose` (`T(p) * Ry(-body_rot)`).
            let layer_pose = base
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, 1.501, 0.0))
                * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
                * glam::Mat4::from_rotation_y(std::f32::consts::PI);
            self.run_armor_stand_layers(
                lp,
                super::native_entity_layers::ArmorStandLayerCall {
                    entity: &entity_state,
                    block,
                    pose: layer_pose,
                    partial,
                    light: packed,
                    camera,
                    layers,
                    model: Some(&frame_model),
                },
                |stock_layer, stock_out| {
                    if !resolved.supported.contains(stock_layer) {
                        return Err(format!(
                            "stock layer {stock_layer:?} is not supported by {TYPE_ID}'s renderer"
                        ));
                    }
                    if !resolved.hidden.contains(stock_layer) {
                        return Err(format!(
                            "stock layer {stock_layer:?} is not hidden on {TYPE_ID}'s renderer"
                        ));
                    }
                    match stock_layer {
                        mod_api::StockLayer::Armor(_, _) => {
                            let only_this = super::stock_layer_mask::StockLayerMask::ALL_ARMOR
                                .without(stock_layer);
                            self.armor_stand_armor_geometry(
                                lp, a, wire, pose, base, partial, packed, only_this, None,
                                stock_out,
                            );
                        }
                        mod_api::StockLayer::HeldItem(hand) => {
                            let mut only_hand = super::stock_layer_mask::StockLayerMask::EMPTY;
                            only_hand.insert(mod_api::StockLayer::CustomHead);
                            only_hand.insert(match hand {
                                mod_api::Hand::Main => {
                                    mod_api::StockLayer::HeldItem(mod_api::Hand::Off)
                                }
                                mod_api::Hand::Off => {
                                    mod_api::StockLayer::HeldItem(mod_api::Hand::Main)
                                }
                            });
                            self.armor_stand_items(
                                lp,
                                ArmorStandItemsArgs {
                                    a,
                                    wire,
                                    pose,
                                    model,
                                    base,
                                    poses: posed,
                                    world_partial,
                                    light: packed,
                                    hidden: only_hand,
                                },
                                None,
                                stock_out,
                            );
                        }
                        mod_api::StockLayer::CustomHead => {
                            let mut only_head = super::stock_layer_mask::StockLayerMask::EMPTY;
                            only_head.insert(mod_api::StockLayer::HeldItem(mod_api::Hand::Main));
                            only_head.insert(mod_api::StockLayer::HeldItem(mod_api::Hand::Off));
                            self.armor_stand_items(
                                lp,
                                ArmorStandItemsArgs {
                                    a,
                                    wire,
                                    pose,
                                    model,
                                    base,
                                    poses: posed,
                                    world_partial,
                                    light: packed,
                                    hidden: only_head,
                                },
                                None,
                                stock_out,
                            );
                        }
                        mod_api::StockLayer::Wings => {
                            self.wings_geometry(
                                a.equipment[4].as_ref().map(|s| &*s.item),
                                a.equipment[4].as_ref(),
                                None,
                                a.small,
                                base,
                                sunrise_sim::mobs::ElytraAnimation::RESTING,
                                false,
                                packed,
                                self.wings_overlay(a.equipment[4].as_ref()),
                                stock_out,
                            );
                        }
                        _ => {}
                    }
                    Ok(())
                },
                out,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn armor_stand_armor_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        a: &ArmorStand,
        wire: u32,
        pose: &OwnedPose,
        base: glam::Mat4,
        partial: f32,
        packed: u32,
        hidden: super::stock_layer_mask::StockLayerMask,
        mut skin: Option<&mut sunrise_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) {
        let assets = &self.client.armor_stand_assets.0;
        // HumanoidArmorLayer: head, chest, legs, feet. One pose map for every layer
        // (`reset` keeps its capacity).
        let mut layer_poses = Poses::default();
        for (slot, layer, worn) in [
            (5usize, "helmet", "head"),
            (4, "chestplate", "chest"),
            (3, "leggings", "legs"),
            (2, "boots", "feet"),
        ] {
            let Some(stack) = &a.equipment[slot] else {
                continue;
            };
            let stack = EquipmentRead::resident(stack);
            let Some(piece) = self.equipment_piece(&stack, worn, layer == "leggings", false) else {
                continue;
            };
            let Some(part) = assets.layers.get(&(layer, a.small)) else {
                continue;
            };
            // ArmorStandArmorModel.setupAnim runs humanoid setup independently.
            layer_poses.reset(part);
            self.setup_armor_stand_pose(lp, a, wire, pose, partial, &mut layer_poses);
            for material in self.equipment_materials(
                lp,
                &piece,
                &stack,
                super::equipment_piece::EquipmentPass::Draw,
            ) {
                let Some(overlay) = material.visible_overlay(piece.slot, hidden) else {
                    continue;
                };
                let model = material.model.map_or(WornModel::Vanilla(part), |model| {
                    WornModel::Override(model, piece.slot)
                });
                model.submit(
                    &mut skin,
                    base,
                    &layer_poses,
                    Paint {
                        uv: material.binding.uv,
                        scroll: 0.0,
                        color: material.color,
                        light: if material.glows {
                            sunrise_client::mobs::render::FULL_BRIGHT
                        } else {
                            packed
                        },
                        overlay,
                    },
                    out,
                );
            }
        }
    }
    /// `ArmorStandArmorModel.setupAnim`: humanoid preparation and posing first, then saved rotations.
    pub(in crate::game) fn setup_armor_stand_pose(
        &self,
        lp: &crate::game::ClientTurn,
        a: &ArmorStand,
        wire: u32,
        pose: &OwnedPose,
        partial: f32,
        poses: &mut Poses,
    ) {
        use sunrise_sim::mobs::MobRides as _;
        use sunrise_sim::mobs::anim::{self, ArmPose};
        let rides = self.mob_rides();
        let state = anim::State {
            pos: 0.0,
            speed: 0.0,
            age: self.level_data.game_time as f32 + partial,
            y_rot: 0.0,
            x_rot: pose.pitch,
            swing: 0.0,
            baby: a.small,
            partial,
            observer: None,
            data: None,
            vehicle: rides.vehicle(wire),
            ridden: rides.passenger_count(wire) > 0,
            old: sunrise_sim::mobs::OldLiving {
                pos: pose.old_pos,
                yaw: pose.old_yaw,
                pitch: pose.old_pitch,
                head_yaw: pose.old_head_yaw,
                body_yaw: pose.old_yaw,
            },
        };
        let mut humanoid = anim::Hum::new(ArmPose::Empty, ArmPose::Empty);
        humanoid.passenger = rides.vehicle(wire).is_some();
        anim::humanoid_with_setup(poses, &state, &humanoid, |poses| {
            if !mod_api::__private::listened(mod_api::HookId::HumanoidSetupAnim) {
                return;
            }
            use sunrise_gameplay_common::game::api_values::TryIntoApi;
            let stacks = [0, 1].map(|slot| {
                a.equipment[slot]
                    .as_ref()
                    .and_then(|stack| stack.try_into_api().ok())
            });
            let view = mod_api::HumanoidRenderState {
                main_hand: stacks[0].as_ref(),
                off_hand: stacks[1].as_ref(),
                main_arm_left: false,
                is_using_item: false,
                use_hand: None,
                ticks_using_item: 0,
                use_animation: mod_api::UseAnimation::None,
                is_swinging: false,
                main_arm_pose: mod_api::ArmPose::Empty,
                off_arm_pose: mod_api::ArmPose::Empty,
            };
            self.setup_humanoid_parts(lp, wire, TYPE_ID, &view, partial, poses);
        });
        apply_pose(poses, &a.pose);
    }
    /// Client prediction twin of `equip_from_hand`: swaps armor slot without server stats/drops.
    pub(in crate::game) fn client_equip_from_hand(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        stack: &ItemStack,
    ) -> bool {
        let Some(info) = self.items().get(&stack.item) else {
            return false;
        };
        let components = self
            .common
            .pack
            .item_models
            .components(&sunrise_sim::item_models::stack_view(stack));
        let Some(equippable) = components.get("minecraft:equippable") else {
            return false;
        };
        let actual = stack
            .data()
            .and_then(|data| data.other("minecraft:equippable"));
        let supported = actual.is_none_or(|tag| {
            matches!(tag, sunrise_core::nbt::Tag::Compound(map)
                if map.keys().all(|key| matches!(key.to_string_lossy().as_str(), "slot" | "swappable")))
                && matches!(tag.get("slot"), Some(sunrise_core::nbt::Tag::String(_)))
                && tag.get("swappable").is_none_or(|flag| {
                    sunrise_items::item_data::component_bool(flag).is_some()
                })
        });
        let slot = if supported {
            equippable.get("slot").and_then(serde_json::Value::as_str)
        } else {
            info.equip_slot.as_deref()
        };
        let (index, slot) = match slot {
            Some("head") => (0, "head"),
            Some("chest") => (1, "chest"),
            Some("legs") => (2, "legs"),
            Some("feet") => (3, "feet"),
            _ => return false,
        };
        let swappable = if !supported {
            info.swappable
        } else if let Some(actual) = actual {
            actual
                .get("swappable")
                .and_then(sunrise_items::item_data::component_bool)
                .unwrap_or(true)
        } else {
            equippable
                .get("swappable")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true)
        };
        if !swappable {
            return false;
        }
        let current = lp.common.pl.armor[index].clone();
        if current.as_ref().is_some_and(|c| {
            (self.stations().enchantments.prevents_armor_change(c) && !lp.common.pl.creative)
                || c.same_item_same_components(stack)
        }) {
            return true;
        }
        let swap = swap_with_equipment_slot(stack, current, lp.common.pl.creative);
        lp.common.pl.armor[index] = Some(swap.worn.clone());
        self.player_equipped(lp, slot, Some(&swap.worn));
        *self.common.held_mut(&mut lp.common) = swap.hand;
        if let Some(old) = swap.to_inventory {
            let _ = self.add_stack_to_inventory(lp, old);
        }
        self.swing_arm(lp);
        true
    }
    /// OptiFine CIT: the winning armour or elytra rule (`kind`) of the worn `stack`. No lookup
    /// without CIT rules.
    pub(in crate::game::client_side) fn cit_worn_rule(
        &self,
        kind: Kind,
        stack: &ItemStack,
    ) -> Option<&Rule> {
        let rules = &self.client.client_pack.item_renderer.cit.as_ref()?.rules;
        let item_max = self.items().get(&stack.item).map_or(0, |i| i.max_damage);
        sunrise_client::item_render::cit::worn_rule(rules, kind, stack, item_max)
            .and_then(|i| rules.rules.get(i))
    }
    /// `SmithingScreen`'s armour stand: `updateArmorStandPreview` puts the
    /// result on a stand without its base plate and with its arms, turned to
    /// 210 degrees, and `extractEntityInInventory` draws it at scale 25 in
    /// the box (x0, y0) to (x1, y1), moved up 1 and tilted by `ARMOR_STAND_ANGLE`.
    pub(in crate::game::client_side) fn draw_smithing_armor_stand(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut sunrise_client::hud::HudBatch,
        result: Option<&ItemStack>,
        [x0, y0, x1, y1]: [f32; 4],
    ) {
        let mut stand = ArmorStand::new(Vec3::ZERO, 210.0);
        let pose = OwnedPose {
            pos: Vec3::ZERO,
            old_pos: Vec3::ZERO,
            yaw: 210.0,
            old_yaw: 210.0,
            pitch: 25.0,
            old_pitch: 25.0,
            head_yaw: 210.0,
            old_head_yaw: 210.0,
            eye_height: 1.775,
            kind: mod_api::__private::entity_types::ARMOR_STAND,
        };
        stand.no_base_plate = true;
        stand.show_arms = true;
        if let Some(stack) = result {
            let equip = self
                .common
                .res
                .items()
                .get(&stack.item)
                .and_then(|i| i.equip_slot.clone());
            stand.equipment[preview_slot(equip.as_deref())] = Some(stack.clone());
        }
        // LivingEntityRenderer: setupRotations (180 - body yaw), the flip and
        // the 1.501 drop, at full light.
        let base = glam::Mat4::from_rotation_y((180.0 - pose.yaw) * DEG_TO_RAD)
            * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
        let mut verts = Vec::new();
        self.armor_stand_vertices(
            lp,
            &stand,
            0,
            &pose,
            None,
            base,
            240 | 240 << 8,
            None,
            &mut verts,
        );
        // ARMOR_STAND_ANGLE: rotationXYZ(0.43633232, 0, PI).
        let gui =
            glam::Mat4::from_translation(glam::Vec3::new((x0 + x1) / 2.0, (y0 + y1) / 2.0, 0.0))
                * glam::Mat4::from_scale(glam::Vec3::new(25.0, 25.0, -25.0))
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, 1.0, 0.0))
                * glam::Mat4::from_rotation_x(0.436_332_32)
                * glam::Mat4::from_rotation_z(std::f32::consts::PI);
        let glints =
            super::perspective::preview_glint_quads(&verts, gui, 0..0, self.client.glint_frame);
        let quads = super::perspective::player_preview_quads(
            verts,
            gui,
            None,
            &self.client.gui.atlas.sprites,
        );
        super::perspective::emit_preview(batch, quads, glints, [x0, y0, x1, y1]);
    }
    /// `HumanoidArmorLayer` for the player: (model, texture rect, colour,
    /// overlay) of each worn piece, head to feet.
    pub(in crate::game::client_side) fn player_armor_layers(
        &self,
        lp: &crate::game::ClientTurn,
        hidden_layers: StockLayerMask,
    ) -> Vec<WornLayer<'_>> {
        self.stack_armor_layers(lp, &lp.common.pl.armor, hidden_layers)
    }
    /// `PalettedTextureManager.getOrPrepare` for the trims drawn this frame
    /// (the player's armour and the armour stands'): each generated texture
    /// goes into an atlas trim slot, a free one, else the least recently
    /// drawn. Reuse the completed preparation while the requests and atlas stay the same.
    pub(in crate::game::client_side) fn prepare_trims(&mut self, lp: &mut crate::game::ClientTurn) {
        let assets = &self.client.armor_stand_assets.0;
        let items = self.items();
        let mut wanted: Vec<TrimTexture> = Vec::new();
        use sunrise_core::equipment_slot::EquipmentSlot::{Chest, Feet, Head, Legs};
        let slot_names = ["helmet", "chestplate", "leggings", "boots"];
        let stacks = lp
            .common
            .pl
            .armor
            .iter()
            .map(|s| s.as_ref().map(EquipmentRead::resident))
            .zip(slot_names.into_iter().cycle())
            .chain(lp.common.lv.bodies.mobs.iter().flat_map(|(_, m)| {
                [Head, Chest, Legs, Feet]
                    .map(|slot| finalize::equipment_slot(m, slot))
                    .into_iter()
                    .zip(slot_names)
            }))
            .chain(lp.common.lv.bodies.armor_stands.iter().flat_map(|(_, a)| {
                [5usize, 4, 3, 2]
                    .map(|slot| a.equipment[slot].as_ref().map(EquipmentRead::resident))
                    .into_iter()
                    .zip(slot_names)
            }));
        // The smithing screen's preview stand wears the result slot's item.
        let preview = lp
            .common
            .pl
            .station
            .as_ref()
            .filter(|s| s.kind == super::stations::Kind::Smithing)
            .and_then(|s| s.result.as_ref())
            .map(|stack| {
                let equip = items.get(&stack.item).and_then(|i| i.equip_slot.as_deref());
                let layer = match preview_slot(equip) {
                    2 => "boots",
                    3 => "leggings",
                    4 => "chestplate",
                    5 => "helmet",
                    _ => "",
                };
                (Some(EquipmentRead::resident(stack)), layer)
            });
        for (stack, layer) in stacks.chain(preview) {
            let Some(stack) = stack else {
                continue;
            };
            let Some(trim) = stack.trim() else {
                continue;
            };
            let Some(asset) =
                sunrise_sim::item_sync::equippable(stack.base(), items).and_then(|e| e.asset_id)
            else {
                continue;
            };
            let kind = if layer == "leggings" {
                "humanoid_leggings"
            } else {
                "humanoid"
            };
            if let Some(t) = assets.trim_texture(&asset, kind, trim)
                && !wanted.contains(&t)
            {
                wanted.push(t);
            }
        }
        self.client.trim_slots.prepare(
            wanted,
            &assets.root,
            &mut self.client.gui.atlas,
            &mut self.client.map_patches,
        );
    }
    /// `HumanoidArmorLayer` for worn stacks (head to feet), trims included.
    pub(in crate::game::client_side) fn stack_armor_layers(
        &self,
        lp: &crate::game::ClientTurn,
        armor: &[Option<ItemStack>; 4],
        hidden_layers: StockLayerMask,
    ) -> Vec<WornLayer<'_>> {
        self.armor_layers(
            lp,
            armor
                .each_ref()
                .map(|s| s.as_ref().map(EquipmentRead::resident)),
            hidden_layers,
        )
    }
    /// `HumanoidArmorLayer` for another player's model: the armour it wears
    /// (`extra.equipment`, head to feet).
    pub(in crate::game::client_side) fn worn_armor_layers(
        &self,
        lp: &crate::game::ClientTurn,
        m: &Mob,
        hidden_layers: StockLayerMask,
    ) -> Vec<WornLayer<'_>> {
        use sunrise_core::equipment_slot::EquipmentSlot::{Chest, Feet, Head, Legs};
        self.armor_layers(
            lp,
            [Head, Chest, Legs, Feet].map(|slot| finalize::equipment_slot(m, slot)),
            hidden_layers,
        )
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::player_equip::PlayerEquipGameExt2 as _;

/// Arguments for [`ClientGame::armor_stand_items`].
pub(in crate::game::client_side) struct ArmorStandItemsArgs<'a> {
    pub a: &'a ArmorStand,
    pub wire: u32,
    pub pose: &'a OwnedPose,
    pub model: &'a Part,
    pub base: glam::Mat4,
    pub poses: &'a Poses,
    pub world_partial: Option<f32>,
    pub light: u32,
    pub hidden: super::stock_layer_mask::StockLayerMask,
}

struct ArmorStandModLayersArgs<'a> {
    a: &'a ArmorStand,
    wire: u32,
    pose: &'a OwnedPose,
    model: &'a Part,
    posed: &'a Poses,
    world_partial: Option<f32>,
    base: glam::Mat4,
    packed: u32,
    camera: glam::DVec3,
    resolved: &'a super::native_entity_layers::ResolvedEntityLayers,
}

#[allow(clippy::too_many_arguments)]
fn armor_stand_render_state(
    a: &ArmorStand,
    wire: u32,
    pose: &OwnedPose,
    at: [f64; 3],
    body_rot: f32,
    partial: f32,
    game_time: i64,
    camera: glam::DVec3,
) -> mod_api::EntityRenderState {
    let living = mod_api::__private::built::LivingRenderState {
        body_rot,
        y_rot: 0.0,
        x_rot: pose.pitch,
        death_time: 0.0,
        walk_animation_pos: 0.0,
        walk_animation_speed: 0.0,
        scale: 1.0,
        age_scale: if a.small { 0.5 } else { 1.0 },
        is_upside_down: false,
        is_baby: a.small,
        is_in_water: false,
        has_red_overlay: false,
        pose: mod_api::Pose::Standing,
        bed_orientation: None,
    };
    mod_api::__private::built::EntityRenderState {
        id: wire,
        partial,
        age: game_time as f32 + partial,
        yaw: body_rot,
        pitch: pose.pitch,
        position: at,
        size: if a.small {
            [0.25, 0.9875]
        } else {
            [0.5, 1.975]
        },
        eye_height: if a.small { 0.8875 } else { 1.775 },
        distance_to_camera_sq: (glam::DVec3::from_array(at) - camera).length_squared(),
        living: Some(living.into()),
        tnt_fuse: None,
        orb_value: None,
        painting: None,
        item_frame: None,
        attachments: None,
        equipment: super::native_mob_draw::extract_worn_equipment([
            a.equipment[5].as_ref(),
            a.equipment[4].as_ref(),
            a.equipment[3].as_ref(),
            a.equipment[2].as_ref(),
        ]),
    }
    .into()
}

#[cfg(test)]
pub(in crate::game) mod setup_anim_tests {
    use super::*;
    use crate::game::server_side::armor_stands::setup_anim_tests::HEARD;
    use crate::game::server_side::armor_stands::setup_anim_tests::Listener;
    use std::sync::atomic::Ordering;

    fn stand_pose(yaw: f32, pitch: f32) -> OwnedPose {
        OwnedPose {
            pos: Vec3::ZERO,
            old_pos: Vec3::ZERO,
            yaw,
            old_yaw: yaw,
            pitch,
            old_pitch: pitch,
            head_yaw: yaw,
            old_head_yaw: yaw,
            eye_height: 1.775,
            kind: mod_api::__private::entity_types::ARMOR_STAND,
        }
    }

    /// The real stand adapter exposes humanoid riding/head preparation, then
    /// preserves position edits while saved rotations replace listener rotations.
    #[test]
    #[ignore = "daily"]
    fn armor_stand_prepares_humanoid_then_overrides_only_rotations() {
        let mods = vec![mod_api::ModEntry::new("pose", Box::new(Listener))].into();
        mod_platform::testing::with_mods(mods, || {
            assert!(mod_api::__private::listened(
                mod_api::HookId::HumanoidSetupAnim
            ));
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    game.spawn_entity(lp, 9, "minecraft:oak_boat", [0.0; 3], [0.0; 3]);
                    game.spawn_entity(lp, 73, "minecraft:armor_stand", [0.0; 3], [0.0; 3]);
                    game.remote_set_passengers(lp, 9, vec![73]);
                    let mut stand = ArmorStand::new(Vec3::ZERO, 0.0);
                    stand.show_arms = true;
                    stand.pose = [[10.0, 20.0, 30.0]; 6];
                    let pose = stand_pose(0.0, 30.0);
                    let model = game.client.armor_stand_assets.0.main.as_ref().unwrap();
                    let mut poses = Poses::new(model);
                    game.setup_armor_stand_pose(lp, &stand, 73, &pose, 0.5, &mut poses);
                    for name in [
                        "head",
                        "body",
                        "left_arm",
                        "right_arm",
                        "left_leg",
                        "right_leg",
                    ] {
                        let pose = poses.pose_of(name).unwrap();
                        assert_eq!(&pose[..3], &[7.0, 8.0, 9.0]);
                        assert_eq!(
                            &pose[3..6],
                            &[
                                10.0_f32.to_radians(),
                                20.0_f32.to_radians(),
                                30.0_f32.to_radians()
                            ]
                        );
                    }
                    let mut verts = Vec::new();
                    game.armor_stand_vertices(
                        lp,
                        &stand,
                        73,
                        &pose,
                        Some(0.5),
                        glam::Mat4::IDENTITY,
                        0xf0f0,
                        None,
                        &mut verts,
                    );
                    assert!(!verts.is_empty());
                });
            });
        });
        assert_eq!(HEARD.load(Ordering::Relaxed), 2);
    }

    #[test]
    #[ignore = "daily"]
    fn armor_stand_entity_layer_replaces_hidden_armor_slot_once_while_ordinary_armor_draws_once() {
        use mod_api::{
            ArmorLayerPass, ArmorLayerSlot, BlockEntityDrawContext, CubeFace, EntityRenderLayer,
            EntityRenderState, FrameModel, Hooks, LayerTarget, ModEntry, RegisterEntityLayersEvent,
            RegistrationContext, StockLayer, StockLayerDraw,
        };
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let layer_calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&layer_calls);
        let test_camera = glam::DVec3::new(3.0, 4.0, 5.0);

        struct CustomChestLayer {
            calls: Arc<AtomicUsize>,
            redraw_ordinary: bool,
            expected_camera: [f64; 3],
        }
        impl EntityRenderLayer for CustomChestLayer {
            fn submit(
                &self,
                entity: &EntityRenderState,
                model: Option<&dyn FrameModel>,
                draw: &mut dyn BlockEntityDrawContext,
                stock: &mut dyn StockLayerDraw,
            ) -> Result<(), String> {
                assert!(
                    model.and_then(|m| m.part("body")).is_some(),
                    "armor stand layer must receive the posed body FrameModel"
                );
                assert_eq!(
                    entity
                        .head_equipment()
                        .and_then(|s| mod_api::__private::item_key_id(s.item())),
                    Some("minecraft:iron_helmet")
                );
                assert_eq!(
                    entity
                        .worn_equipment(ArmorLayerSlot::Chest)
                        .and_then(|s| mod_api::__private::item_key_id(s.item())),
                    Some("minecraft:iron_chestplate")
                );
                assert!(entity.legs_equipment().is_none());
                assert!(entity.feet_equipment().is_none());
                assert_eq!(
                    draw.view().camera.position,
                    self.expected_camera,
                    "armor stand layer must receive the real view camera, not the stand's position"
                );
                let expected_dist_sq = (glam::DVec3::from_array(entity.position)
                    - glam::DVec3::from_array(self.expected_camera))
                .length_squared();
                assert!(
                    (entity.distance_to_camera_sq - expected_dist_sq).abs() < 1e-6,
                    "entity.distance_to_camera_sq must reflect real camera distance"
                );
                self.calls.fetch_add(1, Ordering::Relaxed);
                if self.redraw_ordinary {
                    stock.draw_stock_layer(StockLayer::Armor(
                        ArmorLayerSlot::Chest,
                        ArmorLayerPass::Base,
                    ))?;
                } else {
                    // Emit a marker cube at +Z (z in [14, 16] px = [0.875, 1.0] blocks) so yaw=90 deg
                    // rotation under `T(p) * Ry(-yaw)` places it at -X (matching `mob_pose`).
                    let face = Some(CubeFace::new("entity/armorstand/armorstand"));
                    draw.cube([-1.0, 8.0, 14.0], [1.0, 24.0, 16.0], [face; 6], 0xFFFF_FFFF);
                }
                Ok(())
            }
        }

        struct ArmorLayerMod {
            layer: Arc<dyn EntityRenderLayer>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for ArmorLayerMod {
            fn register_entity_layers(
                &self,
                _: &RegistrationContext,
                event: &mut RegisterEntityLayersEvent<'_>,
            ) {
                let target = LayerTarget::Entity("minecraft:armor_stand".into());
                assert!(
                    event
                        .layers
                        .stock_layers(&target)
                        .contains(&StockLayer::Armor(
                            ArmorLayerSlot::Chest,
                            ArmorLayerPass::Base
                        )),
                    "armor_stand must advertise its stock armor layers"
                );
                event
                    .layers
                    .hide(
                        target.clone(),
                        StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Base),
                    )
                    .unwrap();
                event.layers.add(target, self.layer.clone()).unwrap();
            }
        }

        let run_case = |redraw_ordinary: bool| -> (usize, Vec<Vertex>) {
            calls_ref.store(0, Ordering::Relaxed);
            let layer: Arc<dyn EntityRenderLayer> = Arc::new(CustomChestLayer {
                calls: Arc::clone(&calls_ref),
                redraw_ordinary,
                expected_camera: test_camera.to_array(),
            });
            let mut plain_verts = 0usize;
            let mut layered_verts = Vec::new();
            let mut stand = ArmorStand::new(Vec3::ZERO, 90.0);
            stand.invisible = true;
            stand.equipment[5] = Some(ItemStack::new("minecraft:iron_helmet", 1));
            stand.equipment[4] = Some(ItemStack::new("minecraft:iron_chestplate", 1));
            let pose = stand_pose(90.0, 0.0);
            let base = glam::Mat4::from_rotation_y((180.0 - pose.yaw).to_radians())
                * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));

            let rows = sunrise_gameplay_common::game::entity_type_rows::EntityTypeRows::parse(
                br#"{"minecraft:armor_stand":{"attributes":{}}}"#,
            );
            let mut game_holder = None;
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    // Baseline: scoped empty layer table (helmet + chestplate both draw once).
                    game.with_resolved_entity_layers(
                        lp,
                        &rows,
                        &std::collections::BTreeMap::new(),
                        || {
                            let mut baseline = Vec::new();
                            game.armor_stand_vertices_with_camera(
                                lp,
                                &stand,
                                42,
                                &pose,
                                Some((0.0, test_camera)),
                                base,
                                0xf0f0,
                                None,
                                &mut baseline,
                            );
                            plain_verts = baseline.len();
                        },
                    );

                    // Scoped layer table with our layer hiding Chest/Base (restores TABLE/ANY on exit).
                    mod_platform::testing::with_mods(
                        vec![ModEntry::new(
                            "gecko_test",
                            Box::new(ArmorLayerMod { layer }),
                        )]
                        .into(),
                        || {
                            game.with_resolved_entity_layers(
                                lp,
                                &rows,
                                &std::collections::BTreeMap::new(),
                                || {
                                    game.armor_stand_vertices_with_camera(
                                        lp,
                                        &stand,
                                        42,
                                        &pose,
                                        Some((0.0, test_camera)),
                                        base,
                                        0xf0f0,
                                        None,
                                        &mut layered_verts,
                                    );
                                },
                            );
                        },
                    );
                    game_holder = Some(());
                });
            });
            assert!(game_holder.is_some());
            (plain_verts, layered_verts)
        };

        // 1. Replacement mode: custom chest layer runs exactly once; ordinary helmet still draws once,
        //    and the marker cube at +Z rotates under Ry(-90 deg) to -X (facing west, matching mob_pose).
        let (baseline, replaced) = run_case(false);
        assert_eq!(layer_calls.load(Ordering::Relaxed), 1);
        assert_ne!(
            replaced.len(),
            baseline,
            "replacing chestplate pass must change geometry"
        );
        // The custom cube is appended last (24 verts = 6 faces * 4 quad verts); under Ry(-90 deg),
        // local +Z in [0.875, 1.0] blocks maps to world X in [-1.0, -0.875].
        let custom_verts = &replaced[replaced.len() - 24..];
        let avg_x: f32 =
            custom_verts.iter().map(|v| v.pos[0]).sum::<f32>() / custom_verts.len() as f32;
        assert!(
            (avg_x - (-0.9375)).abs() < 1e-3,
            "yaw=90 deg under Ry(-yaw) must rotate local +Z to -X (-0.9375), got avg_x={avg_x}"
        );

        // 2. Conditional ordinary redraw: layer redraws hidden Chest/Base once, matching baseline exactly.
        let (baseline2, redrawn) = run_case(true);
        assert_eq!(layer_calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            redrawn.len(),
            baseline2,
            "redrawing hidden ordinary armor pass once must match baseline vertex count"
        );
    }
}
