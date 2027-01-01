//! Items drawn through the resolved item model pipeline
//! (`sunrise_client::item_render`): GUI icons (`GuiGraphics.renderItem`),
//! dropped items (`ItemEntityRenderer`) and items posed in the world (hands,
//! frames, armour stands). This binds the resolver's host services
//! (`ItemEnv`) and the special renderers' registries to the game.
use super::{Dim, entity_culling::EntityCullDecision};
#[cfg(feature = "client")]
use crate::game::client_side::item_model_context;
use serde_json::Value;
use std::{cell::RefCell, collections::HashMap};
use sunrise_assets::item_model::{
    Components, ComponentsView, DisplayContext, FluidAppearance, GlobalPos, ItemEnv,
    LayerTransform, LevelState, ModelChoice, OwnerState, RegisteredItemModel,
    RegisteredRangeProperty, RegisteredSelectKey, RegisteredSelectProperty, RegisteredTintSource,
    StackView,
};
use sunrise_client::{
    block_entity_render::diffuse_lights,
    camera::joml,
    cit::{Hand as CitHand, Kind as CitKind},
    graphics::EntityCullingMode,
    hud::{HudBatch, Rect},
    item_render::{self, ItemRenderState, SpecialHost, WorldSink},
    mesher::Vertex,
    skins::HeadSkinJournal,
};
use sunrise_core::geometry::{Aabb, Vec3};
#[cfg(feature = "client")]
use sunrise_core::random::{ClientRandom, RandomSource};
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_items::items::ItemStack;
use sunrise_sim::store::key::EntityKey;

#[cfg(feature = "client")]
thread_local! {
    // The item-model `time` source's own cosmetic stream, `RandomSource.create()` as vanilla's is.
    static CLIENT_RANDOM: RefCell<ClientRandom> =
        RefCell::new(sunrise_level::random_source::fresh_client_random());
}

struct GuiModelDrawOpts<'a> {
    owner: Option<&'a OwnerState>,
    head_skins: Option<&'a HeadSkinJournal>,
    skip_cache_lookup: bool,
}

struct ItemEntityDraw<'a> {
    /// `None` for a pickup particle, whose taken entity has left the store.
    key: Option<EntityKey>,
    wire: u32,
    item: &'a sunrise_sim::entities::ItemEntity,
    /// The item's rest position: its store base when live, its snapshot when taken.
    position: Vec3,
    at: [f64; 3],
    partial: f32,
    /// Captured pickup render state for the current resource generation, or `None` for live drops.
    pickup: Option<&'a super::pickups::ItemPickupRender>,
}

/// The game's answers to what the resolver cannot read from the stack.
#[cfg(feature = "client")]
pub struct Env<'a, 'g> {
    game: &'a crate::game::ClientGame<'g>,
    pub lp: &'a crate::game::ClientTurn,
    at: crate::game::client_side::ClientAtRef<'a, 'g>,
    skip_tints: bool,
}
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// Before a frame is drawn: drop the model draws prepared for the last one.
    pub fn begin_frame_draws(&self) {
        self.client.prepared_model_draws.borrow_mut().clear();
    }
}

#[cfg(feature = "client")]
impl item_render::ItemDrawEnv for Env<'_, '_> {
    fn special_model_input(
        &self,
        stack: &StackView,
        context: &sunrise_assets::item_model::Context<'_>,
    ) -> Option<item_render::SpecialModelInput<'_>> {
        super::native_special_renderers::draw_input(&self.at, self.game, stack, context)
    }

    fn render_type(
        &self,
        handle: mod_api::RenderTypeRef,
    ) -> Result<
        sunrise_client_render::mod_pipelines::ResolvedRenderType<'static>,
        mod_api::RenderTypeError,
    > {
        self.game
            .client
            .client_pack
            .render
            .mod_pipelines
            .render_type_slot(handle)
    }

    fn special_model_stack(
        &self,
        stack: &mod_api::ItemStack,
        display: mod_api::ItemDisplayContext,
    ) -> Option<(StackView, DisplayContext)> {
        super::native_special_renderers::nested_stack(stack, display)
    }
}

#[cfg(feature = "client")]
fn item_model_context(ctx: &sunrise_assets::item_model::Context<'_>) -> mod_api::ItemModelContext {
    let Ok(display) = item_model_context::display_context(&ctx.display);
    mod_api::ItemModelContext::new(
        display,
        ctx.owner
            .and_then(|owner| item_model_context::owner_state(owner).ok()),
        ctx.level
            .and_then(|level| item_model_context::level_state(level).ok()),
        ctx.seed,
    )
}

#[cfg(feature = "client")]
impl ItemEnv for Env<'_, '_> {
    fn item_model_property(&self, property: &str, stack: &StackView) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::ItemModelProperty) {
            return false;
        }
        let Ok(snapshot) = stack.try_into_api() else {
            return false;
        };
        let mut value = false;
        self.game.native_item_model_property(
            self.lp,
            property,
            &snapshot,
            stack.bundle_selected,
            &mut value,
        );
        value
    }
    fn item_model_range_property(
        &self,
        property: &RegisteredRangeProperty,
        stack: &StackView,
        ctx: &sunrise_assets::item_model::Context<'_>,
    ) -> f32 {
        let Some(bound) = property.0.downcast_ref::<item_render::BoundRangeProperty>() else {
            return 0.0;
        };
        if !bound.eval.owner().is_enabled() {
            return 0.0;
        }
        let Ok(snapshot) = stack.try_into_api() else {
            return 0.0;
        };
        let context = item_model_context(ctx);
        let input =
            mod_api::ItemModelPropertyInput::new(&snapshot, stack.bundle_selected, &context);
        bound
            .eval
            .owner()
            .call(
                "item model range property",
                "item_model_range_property",
                || {
                    (bound.eval.value())(
                        &crate::game::client_side::ClientAtRef {
                            g: self.game,
                            lp: self.lp,
                        },
                        &input,
                    )
                },
            )
            .unwrap_or(0.0)
    }
    fn item_model_select_property(
        &self,
        property: &RegisteredSelectProperty,
        stack: &StackView,
        ctx: &sunrise_assets::item_model::Context<'_>,
        keys: &mut dyn Iterator<Item = (usize, &RegisteredSelectKey)>,
    ) -> Option<usize> {
        let bound = property
            .payload
            .downcast_ref::<item_render::BoundSelectProperty>()?;
        if !bound.eval.owner().is_enabled() {
            return None;
        }
        let Ok(snapshot) = stack.try_into_api() else {
            return None;
        };
        let context = item_model_context(ctx);
        let input =
            mod_api::ItemModelPropertyInput::new(&snapshot, stack.bundle_selected, &context);
        bound.select(
            &crate::game::client_side::ClientAtRef {
                g: self.game,
                lp: self.lp,
            },
            &input,
            keys,
        )
    }
    fn item_tint_source(&self, source: &RegisteredTintSource, stack: &StackView) -> i32 {
        if self.skip_tints {
            return -1;
        }
        let Some(bound) = source.0.downcast_ref::<item_render::BoundTintSource>() else {
            return -1;
        };
        if !bound.eval.owner().is_enabled() {
            return -1;
        }
        let Ok(snapshot) = stack.try_into_api() else {
            return -1;
        };
        let input = mod_api::ItemTintInput::new(&snapshot, stack.bundle_selected);
        bound
            .eval
            .owner()
            .call("item tint source", "item_tint_source", || {
                (bound.eval.value())(
                    &crate::game::client_side::ClientAtRef {
                        g: self.game,
                        lp: self.lp,
                    },
                    &input,
                )
            })
            .map_or(-1, |color| color as i32)
    }
    fn item_model_update(
        &self,
        model: &RegisteredItemModel,
        stack: &StackView,
        ctx: &sunrise_assets::item_model::Context<'_>,
        models: &mut Vec<ModelChoice>,
    ) {
        let Some(bound) = model.0.downcast_ref::<item_render::BoundItemModel>() else {
            return;
        };
        if !bound.eval.owner().is_enabled() {
            return;
        }
        let Ok(snapshot) = stack.try_into_api() else {
            return;
        };
        let context = item_model_context(ctx);
        let input = mod_api::ItemModelUpdateInput::new(&snapshot, stack.bundle_selected, &context);
        let mut layers = Vec::new();
        if bound
            .eval
            .owner()
            .call("item model", "item_model_update", || {
                (bound.eval.value())(
                    &crate::game::client_side::ClientAtRef {
                        g: self.game,
                        lp: self.lp,
                    },
                    &input,
                    &mut layers,
                );
            })
            .is_err()
        {
            return;
        }
        models.extend(layers.into_iter().map(|layer| ModelChoice {
            model: layer.model,
            transform: match layer.item_transform {
                mod_api::ItemTransformMode::None => LayerTransform::None,
                _ => LayerTransform::Model,
            },
        }));
    }
    fn stack_fluid(&self, stack: &StackView) -> Option<&str> {
        // Vanilla's items keep vanilla's closed set; only a mod's own item asks its parts.
        if stack.item.starts_with("minecraft:") {
            return sunrise_client::fluid_models::held_fluid(&stack.item);
        }
        if !mod_api::__private::item_listens(mod_api::HookId::ContainedFluid, &stack.item) {
            return None;
        }
        let Ok(snapshot) = stack.try_into_api() else {
            return None;
        };
        let mut fluid = None;
        self.game
            .native_contained_fluid(self.lp, &snapshot, &mut fluid);
        drawn_contained_fluid(&stack.item, fluid?)
    }
    fn fluid_appearance(&self, fluid: &str) -> Option<FluidAppearance> {
        sunrise_client::fluid_models::item_appearance(fluid)
    }
    fn enchantment_in_tag(&self, enchantment: &str, tag: &str) -> bool {
        self.game.stations().enchantments.in_tag(tag, enchantment)
    }
    fn potion_effect_color(&self, contents: &Value) -> Option<i32> {
        // `PotionContents.getColorOr`: the effect mix when any effect is visible.
        let id = contents["potion"].as_str();
        let effects = id
            .and_then(sunrise_level::brewing::potion)
            .is_some_and(|p| !p.effects.is_empty());
        effects.then(|| (0xFF00_0000 | sunrise_level::brewing::potion_color(id)) as i32)
    }
    fn grass_color(&self, temperature: f64, downfall: f64) -> i32 {
        self.game
            .client
            .client_pack
            .item_renderer
            .grass_color(temperature, downfall)
    }
    fn bundle_fullness(&self, _stack: &StackView, components: &Components) -> f32 {
        // `BundleContents.weight`: count / max stack size, summed.
        let Some(items) = components
            .get("minecraft:bundle_contents")
            .and_then(Value::as_array)
        else {
            return 0.0;
        };
        let prototypes = &self.game.pack.item_models.prototypes;
        let mut total = 0.0f64;
        for item in items {
            let id = item["id"].as_str().unwrap_or("");
            let count = item["count"].as_i64().unwrap_or(1) as f64;
            let max = prototypes
                .get(id)
                .and_then(|c| c.get("minecraft:max_stack_size"))
                .and_then(Value::as_i64)
                .unwrap_or(1) as f64;
            total += count / max;
        }
        total as f32
    }
    fn has_shift_down(&self) -> bool {
        self.game.has_shift_down()
    }
    fn local_time(&self, pattern: &str, _locale: &str, _time_zone: Option<&str>) -> String {
        local_time(pattern)
    }
    fn random_float(&self) -> f32 {
        if self.game.clock.still() {
            // The same draw for a frame of the same world tick.
            let mixed =
                (self.game.visual_ticks(self.lp) ^ 0x9e37_79b9).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            return (mixed >> 40) as f32 / (1u64 << 24) as f32;
        }
        CLIENT_RANDOM.with_borrow_mut(RandomSource::next_float)
    }
}
/// The fluid a mod's `contained_fluid` answer `key` draws in a stack of `item`: none (the stack
/// draws as holding none) for a key no fluid is registered under, logged the first time an item
/// answers so. A registered fluid with no look in an item is drawn, as the missing sprite.
fn drawn_contained_fluid(item: &str, key: mod_api::FluidKey) -> Option<&'static str> {
    let fluid = mod_api::__private::fluid_id(key);
    if fluid.is_none() && first_unregistered_answer(item) {
        log::warn!(
            "contained_fluid for {item} answered a fluid key no fluid is registered under: drawn as holding none"
        );
    }
    fluid
}
/// Whether `item` answers an unregistered fluid key for the first time: only that path reads the
/// list, so a stack that draws pays nothing for it.
fn first_unregistered_answer(item: &str) -> bool {
    static REPORTED: std::sync::Mutex<Vec<Box<str>>> = std::sync::Mutex::new(Vec::new());
    let mut reported = REPORTED.lock().unwrap_or_else(|poison| poison.into_inner());
    if reported.iter().any(|seen| &**seen == item) {
        return false;
    }
    reported.push(item.into());
    true
}
/// The days since 1970-01-01 as a civil (year, month, day) date.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}
/// `DateTimeFormatter.ofPattern(pattern).format(now)` for the month, day,
/// year and time letters item models use, in the system time zone
/// (`LocalTime` without a `time_zone`).
pub(in crate::game::client_side) fn local_time(pattern: &str) -> String {
    let now = chrono::Local::now();
    let secs = now.timestamp() + i64::from(now.offset().local_minus_utc());
    let (y, mo, d) = civil(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    let (h, mi, se) = (s / 3600, s / 60 % 60, s % 60);
    let mut out = String::new();
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let mut n = 1;
        while i + n < chars.len() && chars[i + n] == c {
            n += 1;
        }
        let num = |v: i64| format!("{v:0n$}");
        match c {
            'M' => out += &num(i64::from(mo)),
            'd' => out += &num(i64::from(d)),
            'y' | 'u' => out += &if n == 2 { num(y % 100) } else { num(y) },
            'H' => out += &num(h),
            'm' => out += &num(mi),
            's' => out += &num(se),
            '\'' => {
                // Quoted literal text.
                let end = chars[i + 1..].iter().position(|&x| x == '\'');
                if let Some(e) = end {
                    out.extend(&chars[i + 1..i + 1 + e]);
                    i += e + 2;
                    continue;
                }
                n = 1;
            }
            other => out.extend(std::iter::repeat_n(other, n)),
        }
        i += n;
    }
    out
}

/// Banner and shield pattern textures from the banner pattern registry.
pub struct Host<'a> {
    banners: &'a sunrise_sim::banner::Banners,
    sprites: &'a HashMap<String, Rect>,
    skins: &'a RefCell<sunrise_client::skins::Downloader>,
    profiles: &'a RefCell<sunrise_client::skins::Resolver>,
    head_skins: Option<&'a HeadSkinJournal>,
}
impl SpecialHost for Host<'_> {
    fn banner_texture(&self, pattern: &str) -> Option<String> {
        self.banners
            .pattern(pattern)
            .map(|_| self.banners.banner_texture(pattern))
    }
    fn shield_texture(&self, pattern: &str) -> Option<String> {
        self.banners
            .pattern(pattern)
            .map(|_| self.banners.shield_texture(pattern))
    }
    fn player_skin(&self, profile: &Value) -> Option<String> {
        // SkullBlockRenderer.getPlayerSkin: SkinManager.getInsecureSkinInformation
        // accepts a texture property without a signature, unlike the tab list.
        // A `Dynamic` profile (a name or id only) resolves through the
        // services (`PlayerSkinRenderCache.getOrDefault`).
        Some(sunrise_client::skins::head_skin_with_journal(
            profile,
            &mut self.profiles.borrow_mut(),
            &mut self.skins.borrow_mut(),
            |location| self.sprites.contains_key(location),
            self.head_skins,
        ))
    }
}

/// One item a block entity renderer hands to the item renderer
/// (`ItemStackRenderState.submit`): the stack it resolved, as
/// `ItemModelResolver.updateForTopItem` was asked for it, under `pose`
/// (camera-relative) at `light` (packed lightmap coordinates).
/// `stack`, `display` and `seed` are what the parity test compares with vanilla's renderers;
/// drawing reads only the resolved `state`.
pub struct BlockItemDraw<'a> {
    #[cfg(any(test, feature = "test-support"))]
    pub stack: &'a ItemStack,
    #[cfg(any(test, feature = "test-support"))]
    pub display: DisplayContext,
    #[cfg(any(test, feature = "test-support"))]
    pub seed: i32,
    pub(in crate::game) state: &'a ItemRenderState,
    pub pose: glam::Mat4,
    pub light: u32,
}

/// The pose `LevelRenderer` gives a block entity's renderer: a `PoseStack`
/// translated to the block from the camera (`translate(double...)`, narrowed).
pub(in crate::game) fn block_entity_pose(key: (i32, i32, i32), camera: glam::DVec3) -> joml::Mat4 {
    let mut pose = joml::Mat4::IDENTITY;
    pose.translate(
        (f64::from(key.0) - camera.x) as f32,
        (f64::from(key.1) - camera.y) as f32,
        (f64::from(key.2) - camera.z) as f32,
    );
    pose
}

/// `ItemOwner` of an entity holding or showing an item.
pub(in crate::game) fn owner_at(position: [f64; 3], yaw: f32, entity_type: &str) -> OwnerState {
    OwnerState {
        position,
        visual_rotation_y_degrees: yaw,
        entity_type: entity_type.to_owned(),
        ..Default::default()
    }
}
/// `UseDuration` of a stack (`Item.getUseDuration`): 72000 for drawn items
/// and for `blocks_attacks` items (shields), the consume time for food.
fn use_duration(components: ComponentsView<'_>) -> i32 {
    if let Some(c) = components.get("minecraft:consumable") {
        let seconds = c["consume_seconds"].as_f64().unwrap_or(1.6);
        return (seconds * 20.0) as i32;
    }
    if components.get("minecraft:blocks_attacks").is_some()
        || components.get("minecraft:kinetic_weapon").is_some()
    {
        return 72_000;
    }
    let item_model = components
        .get("minecraft:item_model")
        .and_then(Value::as_str)
        .unwrap_or("");
    match item_model {
        "minecraft:bow"
        | "minecraft:crossbow"
        | "minecraft:trident"
        | "minecraft:spyglass"
        | "minecraft:goat_horn" => 72_000,
        // BrushItem.USE_DURATION.
        "minecraft:brush" => 200,
        _ => 0,
    }
}

#[cfg(feature = "client")]
impl<'g> crate::game::ClientGame<'g> {
    pub fn item_env<'a>(&'a self, lp: &'a crate::game::ClientTurn) -> Env<'a, 'g> {
        Env {
            game: self,
            lp,
            at: crate::game::client_side::ClientAtRef { g: self, lp },
            skip_tints: false,
        }
    }
    /// Ownerless, levelless GUI model resolution skipping tint callbacks (for `item_sprites`).
    pub(in crate::game) fn resolve_item_for_sprites(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
    ) -> ItemRenderState {
        self.resolve_item_with_env(
            stack,
            DisplayContext::Gui,
            None,
            None,
            0,
            CitHand::Main,
            Env {
                game: self,
                lp,
                at: crate::game::client_side::ClientAtRef { g: self, lp },
                skip_tints: true,
            },
        )
    }
    pub(in crate::game::client_side) fn item_host(&self) -> Host<'_> {
        Host {
            banners: &self.stations().banners,
            sprites: &self.client.gui.atlas.sprites,
            skins: &self.client.skin_downloads.0,
            profiles: &self.client.skin_profiles,
            head_skins: None,
        }
    }
    /// The client level as item models read it: worked out once a frame (a
    /// screen of items read the same level, its sky sampled once).
    pub(in crate::game::client_side) fn item_level(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> std::cell::Ref<'_, LevelState> {
        let dimension = lp.common.lv.dim().id();
        let key = (
            self.client.frames,
            self.level_data.game_time,
            self.common.day_time(&lp.common.lv),
            dimension,
        );
        let cache = &self.client.item_level_cache;
        let fresh = matches!(&*cache.borrow(), Some((at, _)) if *at == key);
        if !fresh {
            let level = self.level_state_now(lp, dimension);
            *cache.borrow_mut() = Some((key, level));
        }
        std::cell::Ref::map(cache.borrow(), |cached| {
            &cached.as_ref().expect("item_level just filled its cache").1
        })
    }
    pub fn level_state_now(
        &self,
        lp: &crate::game::ClientTurn,
        dimension: &'static str,
    ) -> LevelState {
        let sky = self
            .dim_environment(lp)
            .sample(&sunrise_level::environment::Sample {
                day_time: self.common.day_time(&lp.common.lv),
                ..Default::default()
            });
        LevelState {
            dimension: dimension.to_owned(),
            game_time: self.level_data.game_time,
            sun_angle: sky.sun_angle,
            moon_phase: (self.common.day_time(&lp.common.lv).div_euclid(24_000)).rem_euclid(8)
                as i32,
            respawn: lp.common.pl.spawn.map(|s| GlobalPos {
                dimension: self
                    .common
                    .level
                    .world_spawn_dimension
                    .clone()
                    .unwrap_or_else(|| "minecraft:overworld".to_owned()),
                pos: [s.x.floor() as i32, s.y.floor() as i32, s.z.floor() as i32],
            }),
            runs_normally: true,
        }
    }
    /// The local player as `ItemOwner`; `stack` is the stack drawn, to tell
    /// whether it is the one in use.
    pub(in crate::game::client_side) fn player_owner(
        &self,
        lp: &crate::game::ClientTurn,
        stack: Option<&ItemStack>,
    ) -> OwnerState {
        let position = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or([0.0; 3], |p| [p.position.x, p.position.y, p.position.z]);
        let mut owner = owner_at(position, lp.common.pl.yaw, "minecraft:player");
        owner.main_arm_left = self.client.settings.main_hand_left;
        owner.is_local_player = true;
        owner.is_view_entity = true;
        owner.last_death_location = self
            .common
            .level
            .last_death
            .clone()
            .map(|(dimension, pos)| GlobalPos { dimension, pos });
        if let (Some((slot, ticks)), Some(stack)) = (lp.common.pl.using, stack)
            && self.common.stack_in(&lp.common, slot) == Some(stack)
        {
            let view = sunrise_sim::item_models::stack_view(stack);
            let mut duration = use_duration(self.common.pack.item_models.components_view(&view));
            self.native_use_duration(lp, stack, &mut duration);
            owner.using_this_item = true;
            owner.use_duration = duration;
            // getUseItemRemainingTicks: the duration the use started with,
            // as LivingEntityUseItemEvent.Start and .Tick left it (`game/items/item_use.rs`).
            owner.use_item_remaining_ticks = lp.common.pl.use_duration - ticks as i32;
            owner.crossbow_charge_duration =
                sunrise_gameplay_common::game::CommonGame::charge_ticks(stack).max(1) as i32;
        }
        owner.fishing_cast_with_this_item = stack
            .zip(self.cast_rod(lp))
            .is_some_and(|(s, rod)| std::ptr::eq(s, rod));
        owner.is_selected = stack.is_some()
            && lp
                .common
                .pl
                .inventory
                .get(lp.common.pl.selected)
                .and_then(Option::as_ref)
                == stack;
        owner.is_carried = owner.is_selected;
        owner
    }
    /// `ItemModelResolver.updateForTopItem`.
    pub fn resolve_item(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
        display: DisplayContext,
        owner: Option<&OwnerState>,
        seed: i32,
    ) -> ItemRenderState {
        self.resolve_item_in_hand(lp, stack, display, owner, seed, CitHand::Main)
    }
    /// `ItemStack.hasFoil`, with the item's default glint.
    fn has_foil(&self, stack: &ItemStack) -> bool {
        let item_glint = self
            .common
            .res
            .items()
            .enchantments
            .props
            .get(&*stack.item)
            .and_then(|p| p.glint);
        stack.has_foil(item_glint)
    }
    /// [`Self::resolve_item`] of a stack held in `hand`, which OptiFine CIT rules can test
    /// (GUI items count as the main hand).
    pub(in crate::game::client_side) fn resolve_item_in_hand(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
        display: DisplayContext,
        owner: Option<&OwnerState>,
        seed: i32,
        hand: CitHand,
    ) -> ItemRenderState {
        self.resolve_item_in_level(
            lp,
            stack,
            display,
            owner,
            Some(&*self.item_level(lp)),
            seed,
            hand,
        )
    }
    /// Tint only the resolved draw, never the model shared by other holders or contexts.
    pub(in crate::game::client_side) fn tint_held_item(
        &self,
        lp: &crate::game::ClientTurn,
        state: &mut ItemRenderState,
        stack: &ItemStack,
        entity_id: u32,
        hand: mod_api::Hand,
        partial_tick: f32,
    ) {
        if let Some(rgb) = self.held_item_tint(lp, state, stack, entity_id, hand, partial_tick) {
            state.set_held_tint(rgb);
        }
    }
    /// A mod's held-item tint, applied at draw time so a memoized state stays untinted.
    pub(in crate::game::client_side) fn held_item_tint(
        &self,
        lp: &crate::game::ClientTurn,
        state: &ItemRenderState,
        stack: &ItemStack,
        entity_id: u32,
        hand: mod_api::Hand,
        partial_tick: f32,
    ) -> Option<u32> {
        // Resolving an empty stack produces no layers.
        if state.is_empty()
            || !mod_api::__private::item_listens(mod_api::HookId::HeldItemTint, &stack.item)
        {
            return None;
        }
        let mut tint = None;
        self.native_held_item_tint(lp, entity_id, hand, stack, partial_tick, &mut tint);
        tint
    }
    /// [`Self::resolve_item_in_hand`] with the level the model reads given: `None` for a
    /// resolution that has no level, whose `context_dimension` selects take their fallback.
    pub(in crate::game) fn resolve_item_in_level(
        &self,
        lp: &crate::game::ClientTurn,
        stack: &ItemStack,
        display: DisplayContext,
        owner: Option<&OwnerState>,
        level: Option<&LevelState>,
        seed: i32,
        hand: CitHand,
    ) -> ItemRenderState {
        self.resolve_item_with_env(stack, display, owner, level, seed, hand, self.item_env(lp))
    }
    #[allow(clippy::too_many_arguments)]
    fn resolve_item_with_env(
        &self,
        stack: &ItemStack,
        display: DisplayContext,
        owner: Option<&OwnerState>,
        level: Option<&LevelState>,
        seed: i32,
        hand: CitHand,
        env: Env<'_, '_>,
    ) -> ItemRenderState {
        let renderer = &self.client.client_pack.item_renderer;
        let (rule, glint) = renderer.cit.as_ref().map_or((None, None), |cit| {
            let item_max = self
                .common
                .res
                .items()
                .get(&stack.item)
                .map_or(0, |i| i.max_damage);
            let max_damage = item_render::cit::stack_max_damage(stack, item_max);
            (
                cit.rules.select(CitKind::Item, stack, hand, max_damage),
                cit.rules
                    .glint(stack, hand, max_damage, self.has_foil(stack)),
            )
        });
        let mut state = renderer.resolve_with_rule(
            &sunrise_sim::item_models::stack_view(stack),
            display,
            owner,
            level,
            seed,
            &env,
            rule,
        );
        if let Some(glint) = glint {
            // The pack's enchantment rules replace vanilla's glint unless one keeps it, so far
            // only in the GUI, where their own layers draw: held, dropped and framed items keep
            // vanilla's until theirs do. The pack's `useGlint=false` removes it everywhere.
            let gui = display == DisplayContext::Gui;
            let pack_keeps = renderer
                .cit
                .as_ref()
                .is_none_or(|c| c.rules.global.use_glint);
            if !glint.vanilla && (gui || !pack_keeps) {
                for layer in &mut state.layers {
                    layer.foil = sunrise_assets::item_model::FoilType::None;
                }
            }
            if gui && !glint.is_empty() {
                state.cit_glint = Some(glint);
            }
        }
        state.hdr_tier = self.luminance().hdr_tier(&stack.item);
        if state.hdr_tier > 0 && self.client.renderer.0.as_ref().is_some_and(|r| r.hdr_on()) {
            state.hdr_light = self.luminance().of(&stack.item);
        }
        state
    }
    /// `GuiGraphics.renderItem(player, level, stack, x, y, seed)`.
    #[sunrise_mod_api_macros::replaceable]
    pub fn draw_item_model(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        stack: &ItemStack,
        x: f32,
        y: f32,
        seed: i32,
    ) {
        self.draw_item_model_with_skins(lp, batch, stack, [x, y], seed, None);
    }

    /// The seeded GUI item draw, with optional deferral for a transactional canvas.
    pub(in crate::game) fn draw_item_model_with_skins(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        stack: &ItemStack,
        [x, y]: [f32; 2],
        seed: i32,
        head_skins: Option<&HeadSkinJournal>,
    ) {
        // E3: on a memo hit, avoid constructing `OwnerState`/`LevelState` unless this stack
        // is actively in use (where `player_owner` must run to dispatch `native_use_duration`).
        let stack_in_use = lp
            .common
            .pl
            .using
            .is_some_and(|(slot, _)| self.common.stack_in(&lp.common, slot) == Some(stack));
        let checked_cache = if !stack_in_use {
            if self.try_draw_cached_gui_item_model(batch, stack, [x, y], seed, head_skins) {
                return;
            }
            true
        } else {
            false
        };
        let owner = self.player_owner(lp, Some(stack));
        self.draw_item_model_with_owner_and_skins_inner(
            lp,
            batch,
            stack,
            [x, y],
            seed,
            GuiModelDrawOpts {
                owner: Some(&owner),
                head_skins,
                skip_cache_lookup: checked_cache,
            },
        );
    }
    /// `GuiGraphicsExtractor.item`: `fakeItem` uses the same model draw with no owner.
    pub(in crate::game::client_side) fn draw_item_model_with_owner(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        stack: &ItemStack,
        x: f32,
        y: f32,
        owner: Option<&OwnerState>,
    ) {
        self.draw_item_model_with_owner_and_skins_inner(
            lp,
            batch,
            stack,
            [x, y],
            0,
            GuiModelDrawOpts {
                owner,
                head_skins: None,
                skip_cache_lookup: false,
            },
        );
    }
    fn gui_resolve_key<'a>(
        &self,
        batch: &HudBatch,
        stack: &'a ItemStack,
        seed: i32,
    ) -> item_render::gui::GuiResolveKey<'a> {
        item_render::gui::GuiResolveKey {
            stack,
            display: DisplayContext::Gui,
            seed,
            hdr_on: self.client.renderer.0.as_ref().is_some_and(|r| r.hdr_on()),
            gui_scale: batch.scale.max(1.0),
        }
    }
    fn is_memo_eligible(&self, stack: &ItemStack) -> bool {
        // Match `sunrise_sim::item_models::stack_view`'s `i32` count conversion so
        // nonpositive signed counts (e.g. `u32::MAX`) never hit the static cache.
        (stack.count as i32) > 0
            && &*stack.item != "minecraft:air"
            && self.client.client_pack.item_renderer.cit.is_none()
    }
    fn is_memo_recordable(&self, stack: &ItemStack) -> bool {
        !self.has_foil(stack) && self.client.client_pack.item_renderer.is_static_stack(stack)
    }
    /// The world memo key for `stack` in `display`, gated as the GUI memo; `None`: not memoized.
    pub(in crate::game::client_side) fn world_item_key<'a>(
        &self,
        stack: &'a ItemStack,
        display: DisplayContext,
    ) -> Option<item_render::WorldResolveKey<'a>> {
        self.is_memo_eligible(stack)
            .then(|| item_render::WorldResolveKey {
                stack,
                display,
                hdr_on: self.client.renderer.0.as_ref().is_some_and(|r| r.hdr_on()),
            })
    }
    /// The memoized resolved state of a static world-drawn stack, skipping owner and level.
    pub(in crate::game::client_side) fn cached_world_item(
        &self,
        key: Option<item_render::WorldResolveKey<'_>>,
    ) -> Option<std::sync::Arc<ItemRenderState>> {
        self.client
            .client_pack
            .item_renderer
            .cached_world_resolved_state(key?)
    }
    /// Keeps a world-drawn stack's freshly resolved state when its stack and model are static.
    pub(in crate::game::client_side) fn record_world_item(
        &self,
        key: Option<item_render::WorldResolveKey<'_>>,
        state: &ItemRenderState,
    ) {
        if let Some(key) = key
            && self.is_memo_recordable(key.stack)
        {
            self.client
                .client_pack
                .item_renderer
                .record_world_resolved_state(key, state);
        }
    }
    fn try_draw_cached_gui_item_model(
        &self,
        batch: &mut HudBatch,
        stack: &ItemStack,
        [x, y]: [f32; 2],
        seed: i32,
        head_skins: Option<&HeadSkinJournal>,
    ) -> bool {
        if !self.is_memo_eligible(stack) {
            return false;
        }
        let renderer = &self.client.client_pack.item_renderer;
        let key = self.gui_resolve_key(batch, stack, seed);
        let Some(cached) = renderer.cached_gui_resolved_state(key) else {
            return false;
        };
        let host = Host {
            head_skins,
            ..self.item_host()
        };
        item_render::gui::draw_with_frame_and_slot(
            &cached.state,
            &item_render::gui::GuiItemEnv {
                renderer,
                sprites: &self.client.gui.atlas.sprites,
                host: &host,
            },
            batch,
            [x, y],
            self.client.glint_frame,
            Some(cached.preallocated_slot),
        );
        true
    }
    fn draw_item_model_with_owner_and_skins_inner(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        stack: &ItemStack,
        [x, y]: [f32; 2],
        seed: i32,
        opts: GuiModelDrawOpts<'_>,
    ) {
        let renderer = &self.client.client_pack.item_renderer;
        let host = Host {
            head_skins: opts.head_skins,
            ..self.item_host()
        };
        let env = item_render::gui::GuiItemEnv {
            renderer,
            sprites: &self.client.gui.atlas.sprites,
            host: &host,
        };
        if self.is_memo_eligible(stack) {
            let key = self.gui_resolve_key(batch, stack, seed);
            let cached = if !opts.skip_cache_lookup {
                renderer.cached_gui_resolved_state(key)
            } else {
                None
            };
            if let Some(cached) = cached {
                item_render::gui::draw_with_frame_and_slot(
                    &cached.state,
                    &env,
                    batch,
                    [x, y],
                    self.client.glint_frame,
                    Some(cached.preallocated_slot),
                );
                return;
            }
            let state = self.resolve_item(lp, stack, DisplayContext::Gui, opts.owner, seed);
            if self.is_memo_recordable(stack) {
                let cached = renderer.record_gui_resolved_state(key, state);
                item_render::gui::draw_with_frame_and_slot(
                    &cached.state,
                    &env,
                    batch,
                    [x, y],
                    self.client.glint_frame,
                    Some(cached.preallocated_slot),
                );
                return;
            }
            item_render::gui::draw_with_frame_and_slot(
                &state,
                &env,
                batch,
                [x, y],
                self.client.glint_frame,
                None,
            );
            return;
        }
        let state = self.resolve_item(lp, stack, DisplayContext::Gui, opts.owner, seed);
        item_render::gui::draw_with_frame_and_slot(
            &state,
            &env,
            batch,
            [x, y],
            self.client.glint_frame,
            None,
        );
    }
    /// An item under `pose` (GUI pixels), cut by no slot and with a depth of its own: what
    /// `DrawContext::model_3d` draws a turned item with.
    pub(in crate::game::client_side) fn draw_item_model_posed(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &mut HudBatch,
        stack: &ItemStack,
        pose: glam::Mat4,
    ) -> bool {
        let owner = self.player_owner(lp, Some(stack));
        let state = self.resolve_item(lp, stack, DisplayContext::Gui, Some(&owner), 0);
        let host = self.item_host();
        item_render::gui::draw_posed(
            &state,
            &item_render::gui::GuiItemEnv {
                renderer: &self.client.client_pack.item_renderer,
                sprites: &self.client.gui.atlas.sprites,
                host: &host,
            },
            batch,
            pose,
            self.client.glint_frame,
        )
    }
    /// The glint clock, options and sprite for this frame: read once per
    /// frame, not per item (`GameRenderer.extractOptions`).
    pub(in crate::game::client_side) fn capture_glint_frame(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> item_render::GlintFrame {
        item_render::GlintFrame {
            millis: self.visual_millis(lp),
            speed: self.client.settings.file.double("glintSpeed"),
            alpha: self.client.settings.file.double("glintStrength") as f32,
            sprite: self
                .client
                .gui
                .atlas
                .sprites
                .contains_key("misc/enchanted_glint_item"),
        }
    }
    /// The `GLINT_TEXTURING` inputs of this frame (`WorldSink` picks `ENTITY_SCALE` per quad).
    pub(in crate::game::client_side) fn glint(&self) -> Option<item_render::Glint> {
        self.client
            .glint_frame
            .glint(item_render::Glint::ITEM_SCALE)
    }
    /// Submit a resolved item under `pose` (camera-relative) at `light`
    /// (packed lightmap coordinates).
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game) fn submit_item_world(
        &self,
        lp: &crate::game::ClientTurn,
        state: &ItemRenderState,
        pose: glam::Mat4,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        self.submit_item_world_poses(lp, state, &[pose], light, out);
    }
    /// [`Self::submit_item_world`] across one or more camera-relative poses, resolving
    /// special-model state once across all poses.
    pub(in crate::game) fn submit_item_world_poses(
        &self,
        lp: &crate::game::ClientTurn,
        state: &ItemRenderState,
        poses: &[glam::Mat4],
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        let lights = diffuse_lights(self.nether_lighting(lp));
        self.submit_item_lit_poses(state, poses, light, lights, out);
    }
    /// [`Self::submit_item_world`] preserving JOML `Matrix4f` rounding through baked quads.
    pub(in crate::game::client_side) fn submit_item_world_joml(
        &self,
        lp: &crate::game::ClientTurn,
        state: &ItemRenderState,
        pose: sunrise_client::camera::joml::Mat4,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        let lights = diffuse_lights(self.nether_lighting(lp));
        let mut sink = WorldSink {
            out,
            light: item_hdr_light(state, light),
            lights: (state.hdr_light == 0).then_some(lights),
            glint: self.glint(),
            tier: state.hdr_tier,
        };
        state.submit_joml(
            &self.client.client_pack.item_renderer,
            &self.client.gui.atlas.sprites,
            &self.item_host(),
            pose,
            &mut sink,
        );
    }
    /// [`Self::submit_item_world`] shaded by other diffuse lights (a
    /// `Lighting.Entry` other than the level's), in the pose's output space.
    pub(in crate::game::client_side) fn submit_item_lit(
        &self,
        state: &ItemRenderState,
        pose: glam::Mat4,
        light: u32,
        lights: (glam::Vec3, glam::Vec3),
        out: &mut Vec<Vertex>,
    ) {
        self.submit_item_lit_poses(state, &[pose], light, lights, out);
    }
    /// [`Self::submit_item_lit`] across one or more poses, resolving special-model state once.
    pub(in crate::game::client_side) fn submit_item_lit_poses(
        &self,
        state: &ItemRenderState,
        poses: &[glam::Mat4],
        light: u32,
        lights: (glam::Vec3, glam::Vec3),
        out: &mut Vec<Vertex>,
    ) {
        let mut sink = WorldSink {
            out,
            light: item_hdr_light(state, light),
            lights: (state.hdr_light == 0).then_some(lights),
            glint: self.glint(),
            tier: state.hdr_tier,
        };
        state.submit_poses(
            &self.client.client_pack.item_renderer,
            &self.client.gui.atlas.sprites,
            &self.item_host(),
            poses,
            &mut sink,
        );
    }
    /// [`Self::submit_item_world`] without the level's diffuse shading.
    pub fn submit_item_unlit(
        &self,
        state: &ItemRenderState,
        pose: glam::Mat4,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        self.submit_item_unlit_poses(state, &[pose], light, out);
    }
    /// [`Self::submit_item_unlit`] across one or more poses, resolving special-model state once.
    pub fn submit_item_unlit_poses(
        &self,
        state: &ItemRenderState,
        poses: &[glam::Mat4],
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        let mut sink = WorldSink {
            out,
            light: item_hdr_light(state, light),
            lights: None,
            glint: self.glint(),
            tier: state.hdr_tier,
        };
        state.submit_poses(
            &self.client.client_pack.item_renderer,
            &self.client.gui.atlas.sprites,
            &self.item_host(),
            poses,
            &mut sink,
        );
    }
    /// [`Self::submit_item_lit`] of `state` under each of `poses` on the GPU path: the mark
    /// before its draws and their bounds, or `None` (nothing drawn) when the state cannot
    /// take it.
    pub(in crate::game::client_side) fn submit_item_skinned(
        &self,
        state: &ItemRenderState,
        poses: &[glam::Mat4],
        light: u32,
        lights: (glam::Vec3, glam::Vec3),
    ) -> Option<((usize, usize, u32), Option<(glam::Vec3, glam::Vec3)>)> {
        let mut models = self.client.skin_models.0.borrow_mut();
        let mut frame = self.client.skin_frame.borrow_mut();
        let mark = frame.mark();
        let mut skin = sunrise_client::mobs::skin::Skin::new(&mut models, &mut frame);
        for &pose in poses {
            if !self.skin_item(state, pose, light, lights, &mut skin) {
                // Decided before any draw, the same for every pose.
                return None;
            }
        }
        Some((mark, skin.bounds))
    }
    /// Number of vertices `state` would emit on the GPU skinning path, or `None` when it must
    /// stay on the CPU path. Registers eligible item models in `skin_models` once.
    pub(in crate::game::client_side) fn skinned_item_vertex_count(
        &self,
        state: &ItemRenderState,
    ) -> Option<u32> {
        let mut models = self.client.skin_models.0.borrow_mut();
        let mut frame = self.client.skin_frame.borrow_mut();
        let mut skin = sunrise_client::mobs::skin::Skin::new(&mut models, &mut frame);
        state.skinned_vertex_count(&self.client.client_pack.item_renderer, &mut skin)
    }
    /// One pose of [`Self::submit_item_skinned`] into an entity's open
    /// `skin` (its bounds grow by the item's): false, with nothing drawn,
    /// when the item cannot take the GPU path.
    pub(in crate::game::client_side) fn skin_item(
        &self,
        state: &ItemRenderState,
        pose: glam::Mat4,
        light: u32,
        lights: (glam::Vec3, glam::Vec3),
        skin: &mut sunrise_client::mobs::skin::Skin,
    ) -> bool {
        self.skin_item_lit(state, pose, light, Some(lights), skin)
    }
    /// [`Self::skin_item`] with optional diffuse shading (`None` for unlit draws).
    pub(in crate::game::client_side) fn skin_item_lit(
        &self,
        state: &ItemRenderState,
        pose: glam::Mat4,
        light: u32,
        lights: Option<(glam::Vec3, glam::Vec3)>,
        skin: &mut sunrise_client::mobs::skin::Skin,
    ) -> bool {
        let sink = (
            item_hdr_light(state, light),
            lights.filter(|_| state.hdr_light == 0),
            state.hdr_tier,
        );
        let renderer = &self.client.client_pack.item_renderer;
        state.submit_skinned(renderer, &self.client.gui.atlas.sprites, pose, sink, skin)
    }
    /// [`Self::submit_item_world_poses`] of `state` under `poses` on the GPU path, its draws
    /// counted with an entity's (`skinned`: its mark and bounds, `cull_skinned`'s); false, with
    /// nothing drawn, when the state cannot take it.
    pub(in crate::game::client_side) fn skin_item_into(
        &self,
        lp: &crate::game::ClientTurn,
        state: &ItemRenderState,
        poses: &[glam::Mat4],
        light: u32,
        skinned: &mut super::creatures::Skinned,
    ) -> bool {
        let lights = diffuse_lights(self.nether_lighting(lp));
        let Some((mark, bounds)) = self.submit_item_skinned(state, poses, light, lights) else {
            return false;
        };
        *skinned = Some(match skinned.take() {
            Some((first, before)) => (
                first,
                match (before, bounds) {
                    (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
                    (one, other) => one.or(other),
                },
            ),
            None => (mark, bounds),
        });
        true
    }
    /// `Entity.isOnFire` for a client dropped item: burning (`fire_ticks > 0`) or synced on
    /// fire on a remote server, unless the stack is fire immune (`ItemEntity.fireImmune`;
    /// `minecraft:item`'s entity type has `fire_immune = false`). Short-circuits cold items
    /// before resolving stack damage resistance.
    pub(in crate::game::client_side) fn dropped_item_is_on_fire(
        &self,
        key: EntityKey,
        item: &sunrise_sim::entities::ItemEntity,
    ) -> bool {
        let burning = self
            .client
            .replica_store
            .base(key)
            .is_some_and(|base| base.fire_ticks > 0);
        let synced = self
            .client
            .replicas
            .wire_of_key(key)
            .and_then(|wire| {
                self.client
                    .remote
                    .is_some()
                    .then(|| self.client.entity_on_fire(wire.wire()))
                    .flatten()
            })
            .unwrap_or(false);
        (burning || synced)
            && sunrise_gameplay_common::game::entity_common::item_can_burn(self, item)
    }

    /// World light sampled at a dropped item's eye probe (`ItemEntity::EYE_HEIGHT`), shared by
    /// the item model and its flames (`EntityRenderer.getPackedLightCoords`).
    pub(in crate::game::client_side) fn dropped_item_eye_light(
        &self,
        lp: &crate::game::ClientTurn,
        at: [f64; 3],
    ) -> u8 {
        lp.common.lv.world.light(
            at[0].floor() as i32,
            (at[1] + sunrise_sim::entities::ItemEntity::EYE_HEIGHT).floor() as i32,
            at[2].floor() as i32,
        )
    }

    /// Squared draw distance for a live dropped item (`Entity.shouldRenderAtSqrDistance` for its
    /// `0.25` box, 16 blocks times the view scale).
    pub(in crate::game::client_side) fn dropped_item_range_sq(&self) -> f64 {
        let range =
            super::entity_culling::default_range(glam::DVec3::splat(0.25), self.view_scale());
        range * range
    }

    /// Live dropped-item section, range, and frustum decision (`LevelExtractor.isEntityVisible` /
    /// `EntityRenderer.shouldRender`), shared by the item model and live flame passes.
    pub(in crate::game::client_side) fn dropped_item_visible(
        &self,
        lp: &crate::game::ClientTurn,
        position: Vec3,
        at: [f64; 3],
        camera: glam::DVec3,
        range_sq: f64,
        now: std::time::Instant,
    ) -> bool {
        let q = glam::DVec3::new(position.x, position.y, position.z);
        if !self.entity_section_visible(lp, q, now) {
            return false;
        }
        if (q - camera).length_squared() >= range_sq {
            return false;
        }
        if let Some(view) = &self.client.view_frustum {
            let (lo, hi) = dropped_item_cull_box(glam::DVec3::from_array(at), camera);
            if !view.intersects(lo, hi) {
                return false;
            }
        }
        true
    }

    /// `ItemEntityRenderer.submit` for every dropped item.
    pub fn dropped_item_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
        run: &[EntityKey],
    ) {
        self.dropped_item_geometry_at(lp, camera, alpha, std::time::Instant::now(), out, run);
    }

    pub(in crate::game::client_side) fn dropped_item_geometry_at(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        now: std::time::Instant,
        out: &mut Vec<Vertex>,
        run: &[EntityKey],
    ) {
        let live = run.iter().filter_map(|&key| {
            let item = lp.common.lv.bodies.items.get(key)?;
            let base = self.client.replica_store.base(key)?;
            let pose = self.client.replicas.live_pose(key)?;
            let wire = self.client.replicas.wire_of_key(key)?.get();
            if self.hides_as_camera(lp, wire) {
                return None;
            }
            let (p, q) = (pose.old_pos, base.position());
            let at = [
                p.x + (q.x - p.x) * alpha,
                p.y + (q.y - p.y) * alpha,
                p.z + (q.z - p.z) * alpha,
            ];
            Some(ItemEntityDraw {
                key: Some(key),
                wire,
                item,
                position: q,
                at,
                partial: alpha as f32,
                pickup: None,
            })
        });
        self.item_entity_geometry(
            lp,
            camera,
            Some((self.dropped_item_range_sq(), now)),
            live,
            out,
        );
    }

    pub(in crate::game::client_side) fn pickup_item_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        // ItemPickupParticle: the render state extracted at partial tick 1.
        let taken = self.client.pickups.0.live.iter().filter_map(|p| {
            let super::pickups::Taken::Item(item) = &p.taken else {
                return None;
            };
            Some(ItemEntityDraw {
                key: None,
                wire: p.wire,
                item,
                position: p.pose.pos,
                at: super::pickups::position(p, alpha),
                partial: 1.0,
                pickup: Some(p.item_render.as_ref()?),
            })
        });
        self.item_entity_geometry(lp, camera, None, taken, out);
    }

    fn item_entity_geometry<'a>(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        live_visibility: Option<(f64, std::time::Instant)>,
        items: impl Iterator<Item = ItemEntityDraw<'a>>,
        out: &mut Vec<Vertex>,
    ) {
        // `ItemPickupParticleGroup` submits every live pickup without a distance cutoff.
        let skinning = self.skinning();
        let lights = diffuse_lights(lp.common.lv.dim() == Dim::Nether);
        // A glowing item's silhouette vertices, reused across the items drawn.
        let mut silhouette = Vec::new();
        for ItemEntityDraw {
            key,
            wire,
            item,
            position,
            at,
            partial,
            pickup,
        } in items
        {
            let entity = pickup.is_none();
            let entity_start = out.len();
            self.mark_motion(entity_start, (2 << 32) | u64::from(wire));
            let pos = glam::DVec3::from_array(at) - camera;
            if let Some((range_sq, now)) = live_visibility
                && !self.dropped_item_visible(lp, position, at, camera, range_sq, now)
            {
                continue;
            }
            if entity {
                self.run_stock_render_state_modifiers(lp, "minecraft:item", wire, || {
                    super::native_render_state_modifiers::basic_entity_render_state(
                        wire,
                        partial,
                        item.age as f32 + partial,
                        0.0,
                        0.0,
                        at,
                        [0.25, 0.25],
                        0.125,
                        camera,
                    )
                });
            }
            // Pickups replay their captured model for the current resource generation; live drops resolve each frame.
            let memo_key = entity
                .then(|| self.world_item_key(&item.stack, DisplayContext::Ground))
                .flatten();
            let cached = self.cached_world_item(memo_key);
            let live_state = match (pickup, &cached) {
                (None, None) => {
                    let mut owner =
                        owner_at([position.x, position.y, position.z], 0.0, "minecraft:item");
                    owner.entity_id = Some(wire);
                    let state = self.resolve_item(
                        lp,
                        &item.stack,
                        DisplayContext::Ground,
                        Some(&owner),
                        wire as i32,
                    );
                    self.record_world_item(memo_key, &state);
                    Some(state)
                }
                _ => None,
            };
            let state = match (pickup, &cached) {
                (Some(captured), _) => &captured.model,
                (None, Some(cached)) => &**cached,
                (None, None) => live_state.as_ref().expect("a live item resolved its model"),
            };
            if !state.is_empty() {
                let age = item.age as f32 + partial;
                let (lo, hi) = state.bounding_box();
                let min_offset_y = -lo.y + 0.0625;
                let motion = self.dropped_stack_motion(lp, &item.stack);
                let bob = item_render::item_bob(age, item.bob_offset, motion.bob);
                let spin = item_render::item_spin(age, item.bob_offset);
                let pose = glam::Mat4::from_translation(pos.as_vec3())
                    * glam::Mat4::from_translation(glam::Vec3::new(0.0, bob + min_offset_y, 0.0))
                    * glam::Mat4::from_rotation_y(spin);
                // `EntityRenderer.getPackedLightCoords`: an item entity is lit from
                // the block its light probe (its eye, 0.2125 up) is in, at 15 block
                // light while it burns. A pickup particle keeps the light extracted
                // when it was taken (`ItemPickupParticle`).
                let packed = match (pickup, key) {
                    (Some(captured), _) => sunrise_sim::entities::ItemEntity::render_light(
                        captured.scene_light,
                        captured.on_fire,
                    ),
                    (None, Some(key)) => sunrise_sim::entities::ItemEntity::render_light(
                        self.dropped_item_eye_light(lp, at),
                        self.dropped_item_is_on_fire(key, item),
                    ),
                    (None, None) => unreachable!("a live dropped item is a replica"),
                };
                let seed = i64::from(self.common.item_number(&item.stack.item).unwrap_or(0))
                    + i64::from(item.stack.damage);
                let copies = item_render::dropped_copy_poses(
                    pose,
                    item_render::rendered_amount(item.stack.count),
                    seed,
                    hi.z - lo.z,
                    motion.spread,
                );
                // Use the same animated, spun, clustered transforms as the draw.
                // The 0.25-block item box can't prove the larger model is occluded, so cull by the posed envelope (`Bypass` with culling off).
                let culling = key.map(|key| {
                    let decision =
                        if self.client.settings.sunrise.entity_culling == EntityCullingMode::Off {
                            EntityCullDecision::Bypass
                        } else {
                            state
                                .posed_bounds(&copies)
                                .map(|(lo, hi)| {
                                    self.entity_cull_decision_in_bounds(
                                        lp,
                                        key,
                                        Aabb::new(
                                            Vec3::new(
                                                camera.x + f64::from(lo.x),
                                                camera.y + f64::from(lo.y),
                                                camera.z + f64::from(lo.z),
                                            ),
                                            Vec3::new(
                                                camera.x + f64::from(hi.x),
                                                camera.y + f64::from(hi.y),
                                                camera.z + f64::from(hi.z),
                                            ),
                                        ),
                                    )
                                })
                                .unwrap_or_else(|| {
                                    self.entity_cull_decision(lp, key, f64::from(partial))
                                })
                        };
                    (key, decision)
                });
                if culling.is_some_and(|(_, decision)| decision.hides_entity()) {
                    continue;
                }
                // Vanilla `ItemPickupParticle` clears `outlineColor` on the captured state.
                let outline = entity
                    .then(|| self.thing_outline(lp, wire, "minecraft:item"))
                    .flatten();
                // Posed on the GPU when every layer can be, its silhouette too when it glows.
                let skinned = skinning
                    .then(|| self.submit_item_skinned(state, &copies, packed, lights))
                    .flatten();
                if skinned.is_none() {
                    for &copy in &copies {
                        self.submit_item_world(lp, state, copy, packed, out);
                    }
                }
                if let Some(rgb) = outline {
                    match state.outline_layers() {
                        None => self.mark_outline(&out[entity_start..], rgb),
                        Some(outlined) => {
                            silhouette.clear();
                            for &copy in &copies {
                                self.submit_item_world(
                                    lp,
                                    &outlined,
                                    copy,
                                    packed,
                                    &mut silhouette,
                                );
                            }
                            self.mark_outline(&silhouette, rgb);
                        }
                    }
                    if let Some(((first, _, _), _)) = skinned {
                        let color = sunrise_client::mobs::render::abgr(rgb);
                        self.client
                            .skin_frame
                            .borrow_mut()
                            .outline_since(first, color);
                    }
                } else if let Some((key, culling)) = culling {
                    self.finish_entity_occlusion(lp, culling, key, out, entity_start);
                } else {
                    self.cull_skinned(lp, out, entity_start, skinned);
                }
            }
            // Emit captured pickup flames in the same particle pass and rollback boundary as
            // the pickup model (`EntityRenderDispatcher.submit` draws fire even when
            // `ItemEntityRenderer.submit` returns early for an empty model).
            if let Some(captured) = pickup
                && captured.on_fire
            {
                let fire_yaw = self
                    .client
                    .posed_rotation
                    .map_or(self.client.view.y_rot, |(y, _, _)| y);
                self.mark_entity(out.len(), "minecraft:entity_flame");
                sunrise_client::fire_render::flames(
                    at,
                    0.25,
                    0.25,
                    camera,
                    fire_yaw,
                    &self.client.gui.atlas.sprites,
                    captured.scene_light,
                    out,
                );
                self.mark_entity(out.len(), "minecraft:item");
            }
        }
    }
}

/// `EntityRenderer.shouldRender`'s box for a dropped item, in camera space:
/// `EntityRenderer.getBoundingBoxForCulling(entity, partialTick)` is
/// `Entity.getInterpolatedBoundingBox(partialTick)` - the item's 0.25 box at
/// the position the frame draws, `ItemEntity` overriding neither - grown by 0.5
/// all round before the frustum test. `position` is the already-extracted f64
/// frame position, shared with drawing and lighting.
fn dropped_item_cull_box(position: glam::DVec3, camera: glam::DVec3) -> (glam::Vec3, glam::Vec3) {
    let feet = (position - camera).as_vec3();
    let half = glam::Vec3::new(0.125 + 0.5, 0.5, 0.125 + 0.5);
    (
        feet - half,
        feet + glam::Vec3::new(half.x, 0.25 + 0.5, half.z),
    )
}

/// The packed light of an item (sky low, block above it: `vertex_light`, entity.wgsl), its block
/// light raised to what it glows with in HDR output.
fn item_hdr_light(state: &ItemRenderState, light: u32) -> u32 {
    let block = ((light >> 8) & 0xff).max(u32::from(state.hdr_light) * 16);
    (light & !0xff00) | block << 8
}

use sunrise_gameplay_common::game::end_common::EndGameExt as _;

use sunrise_gameplay_common::game::native_hooks::base::GameHooks as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

#[cfg(feature = "client")]
#[cfg(any(test, feature = "parity-fixtures"))]
pub(in crate::game) mod tests {
    use super::*;
    #[cfg(test)]
    use mod_api::ClientHost;
    #[cfg(test)]
    use serde_json::json;

    /// The resolver skips a mod that leaves `item_model_property` at its default;
    /// a mod that implements it is asked on every resolve.
    #[test]
    #[ignore = "daily"]
    fn item_model_property_is_asked_only_while_a_mod_answers() {
        use mod_api::{self, HookId, Hooks, ItemModelPropertyEvent, ModEntry};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        struct Quiet;
        #[mod_api::__subscriptions]
        impl Hooks for Quiet {}
        struct Charged(Arc<AtomicUsize>);
        #[mod_api::__subscriptions]
        impl Hooks for Charged {
            fn item_model_property(
                &self,
                _: &dyn ClientHost,
                event: &mut ItemModelPropertyEvent<'_>,
            ) {
                self.0.fetch_add(1, Ordering::Relaxed);
                event.value = event.property == "example:charged";
            }
        }
        let stack = StackView::new("minecraft:stick", 1);

        let mods: mod_api::Mods = vec![ModEntry::new("quiet", Box::new(Quiet))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let env = game.item_env(lp);
                    assert!(!mod_api::__private::listened(HookId::ItemModelProperty));
                    assert!(!env.item_model_property("example:charged", &stack));
                    assert!(!mod_api::__private::listened(HookId::ItemModelProperty));
                    assert!(!env.item_model_property("example:charged", &stack));
                })
            });
        });

        let calls = Arc::new(AtomicUsize::new(0));
        let mods: mod_api::Mods =
            vec![ModEntry::new("charged", Box::new(Charged(calls.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let env = game.item_env(lp);
                    for _ in 0..3 {
                        assert!(env.item_model_property("example:charged", &stack));
                    }
                    assert!(mod_api::__private::listened(HookId::ItemModelProperty));
                })
            });
        });
        assert_eq!(calls.load(Ordering::Relaxed), 3);
    }

    #[cfg(test)]
    struct Fill;
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Fill {
        fn register_range_select_item_model_property(
            &self,
            _: &mod_api::RegistrationContext,
            event: &mut mod_api::RegisterRangeSelectItemModelPropertyEvent<'_>,
        ) {
            event.register(mod_api::Identifier::parse("example:fill").unwrap(), |_| {
                Ok(
                    |_: &dyn ClientHost, input: &mod_api::ItemModelPropertyInput<'_>| {
                        input.stack.count() as f32 / 64.0
                    },
                )
            });
        }
    }

    /// A mod registers its numeric property once at start.
    #[test]
    fn a_mod_registers_its_range_select_item_model_property() {
        use mod_api::__private::game::*;
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("fill", Box::new(Fill))].into();
        mod_platform::testing::with_mods(mods, || {
            let mut properties = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_range_select_item_model_property(
                &mod_api::RegistrationContext::new(),
                &mut properties,
            );
            let (_, kept) = item_render::bind_range_property_factories(properties);
            assert_eq!(kept, ["example:fill"]);
        });
    }

    /// The resolver reads a mod's number for its property, 0 for another's or with no mod.
    #[test]
    #[ignore = "daily"]
    fn item_model_range_property_reads_the_mods_number() {
        use mod_api::__private::game::*;
        use sunrise_assets::item_model::Context;
        let stack = StackView::new("minecraft:stick", 16);
        let ctx = Context {
            display: DisplayContext::Gui,
            owner: None,
            level: None,
            seed: 0,
        };
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("fill", Box::new(Fill))].into();
        mod_platform::testing::with_mods(mods, || {
            let mut properties = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_range_select_item_model_property(
                &mod_api::RegistrationContext::new(),
                &mut properties,
            );
            let (factories, _) = item_render::bind_range_property_factories(properties);
            let bound = item_render::decode_range_property(
                Some(&factories),
                "example:fill",
                &serde_json::Map::new(),
            )
            .unwrap()
            .expect("registered range property");
            assert!(
                item_render::decode_range_property(
                    Some(&factories),
                    "other:fill",
                    &serde_json::Map::new(),
                )
                .unwrap()
                .is_none()
            );
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let env = game.item_env(lp);
                    assert_eq!(env.item_model_range_property(&bound, &stack, &ctx), 0.25);
                })
            });
        });
        mod_platform::testing::with_mods(Vec::new().into(), || {
            let mut properties = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_range_select_item_model_property(
                &mod_api::RegistrationContext::new(),
                &mut properties,
            );
            let (factories, _) = item_render::bind_range_property_factories(properties);
            assert!(
                item_render::decode_range_property(
                    Some(&factories),
                    "example:fill",
                    &serde_json::Map::new(),
                )
                .unwrap()
                .is_none()
            );
        });
    }

    #[cfg(test)]
    struct Mode;
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Mode {
        fn register_select_item_model_property(
            &self,
            _: &mod_api::RegistrationContext,
            event: &mut mod_api::RegisterSelectItemModelPropertyEvent<'_>,
        ) {
            event.register(mod_api::Identifier::parse("example:mode").unwrap(), |_| {
                Ok((
                    |when: &sunrise_core::nbt::Tag| match when {
                        sunrise_core::nbt::Tag::String(s) => Ok(s.clone()),
                        _ => Err("expected string case".into()),
                    },
                    |_: &dyn mod_api::ClientHost, input: &mod_api::ItemModelPropertyInput<'_>| {
                        Some(
                            if input.stack.count() > 1 {
                                "build"
                            } else {
                                "dig"
                            }
                            .into(),
                        )
                    },
                ))
            });
        }
    }

    /// A mod registers its categorical property once at start.
    #[test]
    fn a_mod_registers_its_select_item_model_property() {
        use mod_api::__private::game::*;
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("mode", Box::new(Mode))].into();
        mod_platform::testing::with_mods(mods, || {
            let mut properties = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_select_item_model_property(
                &mod_api::RegistrationContext::new(),
                &mut properties,
            );
            let (_, kept) = item_render::bind_select_property_factories(properties);
            assert_eq!(kept, ["example:mode"]);
        });
    }

    /// The resolver reads a mod's value for its property, none for another's or with no mod.
    #[test]
    #[ignore = "daily"]
    fn item_model_select_property_reads_the_mods_value() {
        use mod_api::__private::game::*;
        use sunrise_assets::item_model::Context;
        let ctx = Context {
            display: DisplayContext::Gui,
            owner: None,
            level: None,
            seed: 0,
        };
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("mode", Box::new(Mode))].into();
        mod_platform::testing::with_mods(mods, || {
            let mut properties = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_select_item_model_property(
                &mod_api::RegistrationContext::new(),
                &mut properties,
            );
            let (factories, _) = item_render::bind_select_property_factories(properties);
            let bound = item_render::decode_select_property(
                Some(&factories),
                "example:mode",
                &serde_json::Map::new(),
            )
            .unwrap()
            .expect("registered select property");
            assert!(
                item_render::decode_select_property(
                    Some(&factories),
                    "other:mode",
                    &serde_json::Map::new(),
                )
                .unwrap()
                .is_none()
            );
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let env = game.item_env(lp);
                    let one = StackView::new("minecraft:stick", 1);
                    let two = StackView::new("minecraft:stick", 2);
                    let dig = bound.decode_case(&serde_json::json!("dig")).unwrap();
                    let build = bound.decode_case(&serde_json::json!("build")).unwrap();
                    let keys = [(0, &dig), (1, &build)];
                    assert_eq!(
                        env.item_model_select_property(&bound, &one, &ctx, &mut keys.into_iter()),
                        Some(0)
                    );
                    assert_eq!(
                        env.item_model_select_property(&bound, &two, &ctx, &mut keys.into_iter()),
                        Some(1)
                    );
                })
            });
        });
        mod_platform::testing::with_mods(Vec::new().into(), || {
            let mut properties = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_select_item_model_property(
                &mod_api::RegistrationContext::new(),
                &mut properties,
            );
            let (factories, _) = item_render::bind_select_property_factories(properties);
            assert!(
                item_render::decode_select_property(
                    Some(&factories),
                    "example:mode",
                    &serde_json::Map::new(),
                )
                .unwrap()
                .is_none()
            );
        });
    }

    /// `EntityRenderer.shouldRender` culls with `getBoundingBoxForCulling(entity,
    /// partialTick)`, which is `Entity.getInterpolatedBoundingBox(partialTick)`:
    /// an item's 0.25 box at the position the frame draws, grown by 0.5. The box
    /// was built from the tick's own position, so an item crossing the frustum
    /// edge mid-tick disappeared for the frames before it got there.
    #[test]
    fn a_dropped_item_is_culled_at_the_frame_s_position() {
        let camera = glam::DVec3::ZERO;
        let previous = glam::DVec3::new(0.0, 64.0, 0.0);
        let position = glam::DVec3::new(1.0, 64.0, 0.0);
        let bounds = |alpha: f64| {
            let (lo, hi) = dropped_item_cull_box(previous.lerp(position, alpha), camera);
            (lo.to_array(), hi.to_array())
        };
        // The frame's start: the box stands at the item's previous position.
        assert_eq!(bounds(0.0), ([-0.625, 63.5, -0.625], [0.625, 64.75, 0.625]));
        // Halfway through the tick the box has travelled half the block.
        assert_eq!(bounds(0.5), ([-0.125, 63.5, -0.625], [1.125, 64.75, 0.625]));
        // And at its end it is where the old code put it on every frame.
        assert_eq!(bounds(1.0), ([0.375, 63.5, -0.625], [1.625, 64.75, 0.625]));
        // A falling item moves in y the same way: halfway down a 66 -> 65 drop
        // the box's floor is at 65.0, where the old code had the tick's 64.5.
        let (lo, hi) = dropped_item_cull_box(
            glam::DVec3::new(0.0, 66.0, 0.0).lerp(glam::DVec3::new(0.0, 65.0, 0.0), 0.5),
            camera,
        );
        assert!((lo.y - 65.0).abs() < 1e-6);
        assert!((hi.y - 66.25).abs() < 1e-6);
    }

    #[cfg(test)]
    struct Charge;
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Charge {
        fn register_item_tint_sources(
            &self,
            _: &mod_api::RegistrationContext,
            event: &mut mod_api::RegisterItemTintSourcesEvent<'_>,
        ) {
            event.register(
                mod_api::Identifier::parse("example:charge").unwrap(),
                |config| {
                    let low = match config.get("low") {
                        Some(sunrise_core::nbt::Tag::Long(v)) => *v as u32,
                        _ => 0,
                    };
                    Ok(
                        move |_: &dyn ClientHost, input: &mod_api::ItemTintInput<'_>| match input
                            .stack
                            .count()
                        {
                            1 => low,
                            _ => 0xFF11_2233,
                        },
                    )
                },
            );
        }
    }

    /// A mod's item model type: a cell that draws `gui` in a screen and `ground` elsewhere, `full`
    /// or `empty` by the stack, and reports the seed, the owner's type and the level it was told,
    /// as names the test reads back.
    #[cfg(test)]
    struct Cell;
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Cell {
        fn register_item_models(
            &self,
            _: &mod_api::RegistrationContext,
            event: &mut mod_api::RegisterItemModelsEvent<'_>,
        ) {
            event.register(
                mod_api::Identifier::parse("cellmod:cell").unwrap(),
                |_, children| {
                    children.add_named_models()?;
                    Ok(
                        |_: &dyn ClientHost,
                         input: &mod_api::ItemModelUpdateInput<'_>,
                         layers: &mut Vec<mod_api::ItemModelLayer>| {
                            let place = match input.context.display {
                                mod_api::ItemDisplayContext::Gui => "gui",
                                _ => "ground",
                            };
                            let fill = if input.stack.count() > 1 {
                                "full"
                            } else {
                                "empty"
                            };
                            layers.push(mod_api::ItemModelLayer::new(format!("{place}/{fill}")));
                            layers.push(
                                mod_api::ItemModelLayer::new(format!(
                                    "seed {}",
                                    input.context.seed
                                ))
                                .with_item_transform(mod_api::ItemTransformMode::None),
                            );
                            if let Some(owner) = &input.context.owner {
                                layers.push(mod_api::ItemModelLayer::new(format!(
                                    "owner {}",
                                    owner.entity_type
                                )));
                            }
                            if let Some(level) = &input.context.level {
                                layers.push(mod_api::ItemModelLayer::new(format!(
                                    "level {}",
                                    level.dimension
                                )));
                            }
                        },
                    )
                },
            );
        }
    }

    /// A mod registers its item model type once at start, and the game's resolver gives it what
    /// `ItemModel.update` reads: the stack, where the item is drawn, its owner and level when it
    /// has them, and the seed. Another type, or no mod, draws nothing.
    #[test]
    #[ignore = "daily"]
    fn a_mods_item_model_type_answers_with_the_draws_context() {
        use mod_api::__private::game::*;
        use sunrise_assets::item_model::{Context, DisplayContext, LevelState, OwnerState};
        let fields = serde_json::json!({"type": "cellmod:cell"})
            .as_object()
            .cloned()
            .unwrap();
        let owner = OwnerState {
            entity_type: "minecraft:zombie".into(),
            ..OwnerState::default()
        };
        let level = LevelState {
            dimension: "minecraft:the_nether".into(),
            ..LevelState::default()
        };
        let in_screen = Context {
            display: DisplayContext::Gui,
            owner: None,
            level: None,
            seed: 7,
        };
        let on_ground = Context {
            display: DisplayContext::Ground,
            owner: Some(&owner),
            level: Some(&level),
            seed: 42,
        };
        let drawn =
            |env: &Env<'_, '_>, model: &RegisteredItemModel, count: i32, ctx: &Context<'_>| {
                let mut models = Vec::new();
                env.item_model_update(
                    model,
                    &StackView::new("minecraft:stick", count),
                    ctx,
                    &mut models,
                );
                models
                    .into_iter()
                    .map(|choice| (choice.model, choice.transform == LayerTransform::None))
                    .collect::<Vec<_>>()
            };
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("cellmod", Box::new(Cell))].into();
        mod_platform::testing::with_mods(mods, || {
            let mut types = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_item_models(
                &mod_api::RegistrationContext::new(),
                &mut types,
            );
            let (factories, kept) = item_render::bind_item_model_factories(types);
            assert_eq!(kept, ["cellmod:cell"]);
            let bound = item_render::decode_item_model(
                Some(&factories),
                "cellmod:cell",
                &fields,
                &sunrise_assets::item_model::ItemModelNode::decode,
            )
            .unwrap()
            .expect("registered item model")
            .model;
            assert!(
                item_render::decode_item_model(
                    Some(&factories),
                    "othermod:cell",
                    &fields,
                    &sunrise_assets::item_model::ItemModelNode::decode,
                )
                .unwrap()
                .is_none()
            );
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let env = game.item_env(lp);
                    assert_eq!(
                        drawn(&env, &bound, 1, &in_screen),
                        [("gui/empty".to_owned(), false), ("seed 7".to_owned(), true)]
                    );
                    assert_eq!(
                        drawn(&env, &bound, 2, &on_ground),
                        [
                            ("ground/full".to_owned(), false),
                            ("seed 42".to_owned(), true),
                            ("owner minecraft:zombie".to_owned(), false),
                            ("level minecraft:the_nether".to_owned(), false)
                        ]
                    );
                })
            });
        });
        mod_platform::testing::with_mods(Vec::new().into(), || {
            let mut types = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_item_models(
                &mod_api::RegistrationContext::new(),
                &mut types,
            );
            let (factories, _) = item_render::bind_item_model_factories(types);
            assert!(
                item_render::decode_item_model(
                    Some(&factories),
                    "cellmod:cell",
                    &fields,
                    &sunrise_assets::item_model::ItemModelNode::decode,
                )
                .unwrap()
                .is_none()
            );
        });
    }

    /// A mod registers its item tint source once at start.
    #[test]
    fn a_mod_registers_its_item_tint_source() {
        use mod_api::__private::game::*;
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("charge", Box::new(Charge))].into();
        mod_platform::testing::with_mods(mods, || {
            let mut sources = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_item_tint_sources(
                &mod_api::RegistrationContext::new(),
                &mut sources,
            );
            let (_, kept) = item_render::bind_item_tint_factories(sources);
            assert_eq!(kept, ["example:charge"]);
        });
    }

    /// The resolver reads a mod's colour per stack, white for another's or with no mod.
    #[test]
    #[ignore = "daily"]
    fn item_tint_source_reads_the_mods_colour() {
        use mod_api::__private::game::*;
        let fields = serde_json::json!({"type": "example:charge", "low": 0xFFAA_BBCC_u32})
            .as_object()
            .cloned()
            .unwrap();
        let one = StackView::new("minecraft:stick", 1);
        let two = StackView::new("minecraft:stick", 2);
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("charge", Box::new(Charge))].into();
        mod_platform::testing::with_mods(mods, || {
            let mut sources = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_item_tint_sources(
                &mod_api::RegistrationContext::new(),
                &mut sources,
            );
            let (factories, _) = item_render::bind_item_tint_factories(sources);
            let bound =
                item_render::decode_tint_source(Some(&factories), "example:charge", &fields)
                    .unwrap()
                    .expect("registered tint source");
            assert!(
                item_render::decode_tint_source(Some(&factories), "other:charge", &fields)
                    .unwrap()
                    .is_none()
            );
            super::super::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let env = game.item_env(lp);
                    let color = |stack| env.item_tint_source(&bound, stack) as u32;
                    assert_eq!(color(&one), 0xFFAA_BBCC);
                    assert_eq!(color(&two), 0xFF11_2233);
                })
            });
        });
        mod_platform::testing::with_mods(Vec::new().into(), || {
            let mut sources = Vec::new();
            sunrise_gameplay_common::game::native_hooks::native_register_item_tint_sources(
                &mod_api::RegistrationContext::new(),
                &mut sources,
            );
            let (factories, _) = item_render::bind_item_tint_factories(sources);
            assert!(
                item_render::decode_tint_source(Some(&factories), "example:charge", &fields)
                    .unwrap()
                    .is_none()
            );
        });
    }

    #[test]
    fn civil_dates_follow_the_gregorian_calendar() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(19_716), (2023, 12, 25));
        assert_eq!(civil(11_016), (2000, 2, 29));
    }

    #[test]
    fn a_shield_is_used_for_the_vanilla_s_time() {
        // Item.getUseDuration: an item with `blocks_attacks` (a shield) is
        // used for 72000 ticks, so its use animation (the arm held up)
        // runs instead of ending at once (#2289).
        let mut shield = Components::new();
        shield.insert("minecraft:blocks_attacks".into(), json!({}));
        assert_eq!(use_duration(ComponentsView::of(&shield)), 72_000);
        // Food is used for as long as it takes to eat it.
        let mut food = Components::new();
        food.insert(
            "minecraft:consumable".into(),
            json!({"consume_seconds": 1.6}),
        );
        assert_eq!(use_duration(ComponentsView::of(&food)), 32);
        // The bow keeps its own use time.
        let mut bow = Components::new();
        bow.insert("minecraft:item_model".into(), json!("minecraft:bow"));
        assert_eq!(use_duration(ComponentsView::of(&bow)), 72_000);
        // Anything else is not used at all.
        assert_eq!(use_duration(ComponentsView::of(&Components::new())), 0);
    }

    /// 26.3 parity: `Game::submit_item_world`, `Game::submit_item_unlit`, and
    /// `Game::draw_item_model` emit bit-exact vanilla glint UVs for genpvp EID 83245
    /// (`minecraft:end_crystal`, `DisplayContext::Gui` & `Ground`, `GLINT_TEXTURING` 8.0 +
    /// `items` atlas UV) and for an enchanted shield (`ENTITY_GLINT_TEXTURING` 0.5 +
    /// `shield_patterns` atlas UV).
    #[test]
    #[ignore = "daily"]
    fn item_display_end_crystal_world_submit_uses_vanilla_glint_scale_and_atlas_uv_26_3() {
        run_item_display_end_crystal_world_submit_uses_vanilla_glint_scale_and_atlas_uv_26_3();
    }

    pub(in crate::game::client_side) fn run_item_display_end_crystal_world_submit_uses_vanilla_glint_scale_and_atlas_uv_26_3()
     {
        sunrise_gameplay_common::game::in_own_process(
            "game::client_side::item_draw::tests::item_display_end_crystal_world_submit_uses_vanilla_glint_scale_and_atlas_uv_26_3",
            || {
                let witness_path = std::env::var_os("SUNRISE_ITEM_GLINT_WITNESS")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| {
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../../.local/witness/26.3/glint/witness.json")
                    });
                let witness_text = std::fs::read_to_string(&witness_path).unwrap_or_else(|e| {
                    panic!(
                        "failed to read item glint witness {} (generate with tools/test_glint_parity.py --record-only): {e}",
                        witness_path.display()
                    )
                });
                let witness: Value =
                    serde_json::from_str(&witness_text).expect("valid 26.3 item_glint witness");
                let root = std::env::var_os("SUNRISE_TEST_RESOURCES")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| {
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../../.local/sunrise-client/26.3")
                    });
                fn parse_pos(v: &Value) -> [[u32; 3]; 4] {
                    let arr = v.as_array().unwrap();
                    std::array::from_fn(|i| {
                        let p = arr[i].as_array().unwrap();
                        [
                            p[0].as_u64().unwrap() as u32,
                            p[1].as_u64().unwrap() as u32,
                            p[2].as_u64().unwrap() as u32,
                        ]
                    })
                }
                fn parse_quad(v: &Value) -> [[u32; 2]; 4] {
                    let arr = v.as_array().unwrap();
                    std::array::from_fn(|i| {
                        let p = arr[i].as_array().unwrap();
                        [p[0].as_u64().unwrap() as u32, p[1].as_u64().unwrap() as u32]
                    })
                }
                fn assert_extruded_match(
                    verts: &[Vertex],
                    quads: &[item_render::ItemQuad],
                    expected: &[Value],
                    label: &str,
                ) {
                    assert_eq!(verts.len(), expected.len() * 4, "{label} vertex count");
                    assert_eq!(quads.len(), expected.len(), "{label} quad count");
                    let extract = |idx: usize| {
                        let vq = &verts[idx * 4..(idx + 1) * 4];
                        let q = &quads[idx];
                        let pos: [[u32; 3]; 4] = std::array::from_fn(|i| {
                            let bits = vq[i].pos.map(f32::to_bits);
                            assert_eq!(q.pos[i].to_array().map(f32::to_bits), bits);
                            assert_eq!(q.uv[i].map(f32::to_bits), vq[i].uv.map(f32::to_bits));
                            bits
                        });
                        let uv0 = q.gui_glint_uv.unwrap().map(|p| p.map(f32::to_bits));
                        let glint_uv: [[u32; 2]; 4] =
                            std::array::from_fn(|i| vq[i].glint_uv.map(f32::to_bits));
                        (pos, uv0, glint_uv)
                    };
                    // Front/back faces `[0..2]` match by index.
                    for i in 0..2 {
                        let (pos, uv0, glint_uv) = extract(i);
                        assert_eq!(
                            pos,
                            parse_pos(&expected[i]["pos_bits"]),
                            "{label} q[{i}] pos"
                        );
                        assert_eq!(
                            uv0,
                            parse_quad(&expected[i]["uv0_bits"]),
                            "{label} q[{i}] uv0"
                        );
                        assert_eq!(
                            glint_uv,
                            parse_quad(&expected[i]["glint_uv_t123456_bits"]),
                            "{label} q[{i}] glint_uv"
                        );
                    }
                    // Side faces `[2..]` match 1-to-1 by `(pos_bits, uv0_bits)`; fail on dup/unmatched.
                    let mut witness_sides: sunrise_core::fast_hash::FxHashMap<([[u32; 3]; 4], [[u32; 2]; 4]), &Value> = // LOOKUP
                        sunrise_core::fast_hash::FxHashMap::with_capacity_and_hasher(expected.len() - 2, Default::default());
                    for w in &expected[2..] {
                        let key = (parse_pos(&w["pos_bits"]), parse_quad(&w["uv0_bits"]));
                        assert!(
                            witness_sides.insert(key, w).is_none(),
                            "{label} duplicate witness side key"
                        );
                    }
                    let mut seen: sunrise_core::fast_hash::FxHashSet<([[u32; 3]; 4], [[u32; 2]; 4])> = // LOOKUP
                        sunrise_core::fast_hash::FxHashSet::with_capacity_and_hasher(quads.len() - 2, Default::default());
                    for i in 2..quads.len() {
                        let (pos, uv0, glint_uv) = extract(i);
                        let key = (pos, uv0);
                        assert!(seen.insert(key), "{label} duplicate Sunrise side key");
                        let w = witness_sides
                            .remove(&key)
                            .unwrap_or_else(|| panic!("{label} unmatched Sunrise side key"));
                        assert_eq!(pos, parse_pos(&w["pos_bits"]), "{label} side pos");
                        assert_eq!(uv0, parse_quad(&w["uv0_bits"]), "{label} side uv0");
                        assert_eq!(
                            glint_uv,
                            parse_quad(&w["glint_uv_t123456_bits"]),
                            "{label} side glint_uv"
                        );
                    }
                    assert!(
                        witness_sides.is_empty(),
                        "{label} {} unmatched witness side faces",
                        witness_sides.len()
                    );
                }
                super::super::native_entity_refs::tests::with_game_role_client(
                    root,
                    super::super::execution_role::ExecutionRole::Client,
                    |game| {
                        game.with_here(|game, lp| {
                        game.client
                            .client_pack
                            .item_renderer
                            .prepare_glint_atlas(16384, (0, 2))
                            .unwrap();
                        game.client.glint_frame = item_render::GlintFrame {
                            millis: 123_456,
                            speed: 0.5,
                            alpha: 0.75,
                            sprite: true,
                        };
                        let crystal = ItemStack::new("minecraft:end_crystal", 1);
                        // Exact `DisplayRenderer.ItemDisplayRenderer` pose for EID 83245 (`CENTER` billboard).
                        let mut eid_p = joml::Mat4::IDENTITY;
                        eid_p.rotate(joml::Quat::rotation_yxz(
                            (-std::f64::consts::PI / 180.0) as f32 * -180.0,
                            0.0,
                            0.0,
                        ));
                        eid_p.translate(-0.945, 0.3885, -4.2);
                        eid_p.rotate(joml::Quat {
                            x: 0.0,
                            y: 1.0,
                            z: 0.0,
                            w: 0.0,
                        });
                        eid_p.scale(0.525, 0.525, 0.525);
                        eid_p.rotate_y(std::f32::consts::PI);
                        let eid_pose = eid_p.to_glam();
                        let eid_quads = witness["end_crystal_item_display"]["quads"]
                            .as_array()
                            .unwrap();

                        let state_gui =
                            game.resolve_item(lp, &crystal, DisplayContext::Gui, None, 83245);
                        let mut world_out = Vec::new();
                        game.submit_item_world(lp, &state_gui, eid_pose, 0xF0F0, &mut world_out);
                        assert!(world_out.iter().all(|v| (v.layer & 0xFFFF) == 7));
                        let mut world_quads = Vec::new();
                        state_gui.submit(
                            &game.client.client_pack.item_renderer,
                            &game.client.gui.atlas.sprites,
                            &game.item_host(),
                            eid_pose,
                            &mut world_quads,
                        );
                        assert_extruded_match(
                            &world_out,
                            &world_quads,
                            eid_quads,
                            "26.3 Game::submit_item_world end_crystal EID 83245",
                        );

                        let ground_quads_want =
                            witness["contexts"]["ground"]["quads"].as_array().unwrap();
                        let state_ground =
                            game.resolve_item(lp, &crystal, DisplayContext::Ground, None, 83245);
                        let mut unlit_out = Vec::new();
                        game.submit_item_unlit(
                            &state_ground,
                            glam::Mat4::IDENTITY,
                            0xF0F0,
                            &mut unlit_out,
                        );
                        let mut unlit_quads = Vec::new();
                        state_ground.submit(
                            &game.client.client_pack.item_renderer,
                            &game.client.gui.atlas.sprites,
                            &game.item_host(),
                            glam::Mat4::IDENTITY,
                            &mut unlit_quads,
                        );
                        assert_extruded_match(
                            &unlit_out,
                            &unlit_quads,
                            ground_quads_want,
                            "26.3 Game::submit_item_unlit end_crystal ground",
                        );

                        // GUI draw_item_model must not lose millis precision via `/ 1000.0 * 1000.0`.
                        let mut batch = HudBatch::scratch([64, 64]);
                        game.draw_item_model(lp, &mut batch, &crystal, 0.0, 0.0, 0);
                        let want_front = parse_quad(&eid_quads[0]["glint_uv_t123456_bits"]);
                        let mut seen = [false; 4];
                        for v in batch.vertices.iter().filter(|v| v.uv[0] >= 2.0) {
                            let corner = match v.pos {
                                [0.0, 0.0] => 0,
                                [0.0, 16.0] => 1,
                                [16.0, 16.0] => 2,
                                [16.0, 0.0] => 3,
                                p => panic!("unexpected end_crystal GUI corner {p:?}"),
                            };
                            assert_eq!(
                                v.glint_uv.map(f32::to_bits),
                                want_front[corner],
                                "26.3 Game::draw_item_model end_crystal GUI corner[{corner}]"
                            );
                            seen[corner] = true;
                        }
                        assert!(seen.into_iter().all(|ok| ok)); // ORDER-FREE: all over a [bool; 4] array, not the set

                        // Enchanted shield in world submit must keep ENTITY_GLINT_TEXTURING (0.5).
                        let mut shield = ItemStack::new("minecraft:shield", 1);
                        shield.data_mut().set_other(
                            "minecraft:enchantment_glint_override",
                            Some(sunrise_core::nbt::Tag::Byte(1)),
                        );
                        let state_shield =
                            game.resolve_item(lp, &shield, DisplayContext::Ground, None, 0);
                        let mut shield_out = Vec::new();
                        game.submit_item_world(
                            lp,
                            &state_shield,
                            glam::Mat4::IDENTITY,
                            0xF0F0,
                            &mut shield_out,
                        );
                        let mut want_shield: Vec<[[u32; 2]; 4]> = witness["special_models"]["shield_plain"]
                    ["ground"]["models"][0]["quads"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|q| parse_quad(&q["glint_uv_t123456_bits"]))
                    .collect();
                        want_shield.sort();
                        let mut got_shield: Vec<[[u32; 2]; 4]> = shield_out
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|quad| std::array::from_fn(|i| quad[i].glint_uv.map(f32::to_bits)))
                            .collect();
                        got_shield.sort();
                        assert_eq!(
                            got_shield, want_shield,
                            "26.3 Game::submit_item_world enchanted shield"
                        );
                    })
                    },
                );
            },
        );
    }

    /// Issue #6827: end-to-end client parity for dropped-item fire immunity, synced
    /// `FLAG_ONFIRE`, remote damage-type tags, eye-probe flame sky light, pickup-particle
    /// light/flames, and high-bit wire entity ids.
    #[test]
    #[ignore = "daily"]
    fn dropped_item_fire_lighting_flames_tags_pickup_and_high_bit_id() {
        if crate::game::native_entity_refs::tests::run_fresh_cases(
            concat!(
                module_path!(),
                "::dropped_item_fire_lighting_flames_tags_pickup_and_high_bit_id"
            )
            .split_once("::")
            .unwrap()
            .1,
            "SUNRISE_DROPPED_ITEM_FIRE_LIGHT_CHILD",
            &["fire-light"],
        ) {
            return;
        }
        use crate::game::ClientGame;
        use sunrise_client::dynamic_light::BURNING;
        use sunrise_core::vanilla_bytes::Writer;
        use sunrise_gameplay_common::game::{
            execution_role::ExecutionRole,
            native_entity_state_common::NativeEntityStateCommonGameExt1 as _,
        };
        use sunrise_level::chunk::{Chunk, Light};
        use sunrise_protocol::{
            buf::{Codec as _, Reader},
            entity_data::{ITEM_ENTITY_ITEM, Value, serializer},
            item::Slot,
            packets::{
                configuration::{RegistryTags, TagEntry, UpdateTags},
                play::{self, Clientbound as C},
            },
        };

        let root = crate::prepared_test_root::prepared_root(&[
            sunrise_core::prepared_test_support::STREAMING_INPUTS,
            sunrise_core::prepared_test_support::SERVER_INPUTS,
            &["entity-models.json", "gameplay-facts.json"],
        ]);
        crate::game::native_entity_refs::tests::with_game_role_client(
            root,
            ExecutionRole::Client,
            |game| {
                game.with_here(|game, lp| {
                let _server =
                    crate::game::client_side::native_client_session::tests::logged_client(game, lp);
                game.client.settings.extras.dynamic_lights = true;
                lp.common.pl.player.set_live(sunrise_sim::motion::PlayerMotion::new(
                    game.common.motion,
                    Vec3::new(4.5, 64.0, 4.5),
                ));

                // Put feet (y=63, section 7) in sky=0/block=3 and eye (y=64, section 8) in
                // sky=11/block=3 so model and flame sky-light probes visibly diverge if misaligned.
                let mut chunk = Chunk::empty(0, 0);
                std::sync::Arc::make_mut(&mut chunk.sections[7]).light = Light::Uniform(0x03);
                std::sync::Arc::make_mut(&mut chunk.sections[8]).light = Light::Uniform(0xB3);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(chunk));

                let camera = glam::DVec3::new(4.5, 65.0, 7.5);
                let ambient_block = 3 * 16_u32;
                let eye_sky = 11 * 16_u32;
                let expected_flame_light = 0xf000 | eye_sky;

                let encode_wire = |game: &ClientGame<'_>, snbt: &str| {
                    let stack = sunrise_sim::item_data::parse_stack(snbt).unwrap().unwrap();
                    let r = game.client.remote.as_ref().unwrap();
                    let wire = sunrise_sim::item_sync::net_stack::stack_to_network(
                        |name| {
                            r.builtin
                                .get("minecraft:item")
                                .and_then(|ids| ids.id(name))
                                .unwrap_or(0)
                        },
                        |registry, name| {
                            r.builtin
                                .get(registry)
                                .and_then(|ids| ids.id(name))
                                .or_else(|| r.registries.id(registry, name))
                        },
                        &Some(stack),
                    );
                    let mut writer = Writer::new();
                    Slot::write(&wire, &mut writer);
                    let mut reader = Reader::new(&writer.data);
                    let decoded = Slot::read(&mut reader).unwrap();
                    assert_eq!(reader.remaining(), 0);
                    decoded
                };

                let item_kind = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:entity_type")
                    .unwrap()
                    .id("minecraft:item")
                    .unwrap();

                let spawn_item = |game: &mut ClientGame<'_>, lp: &mut crate::game::ClientTurn, id: i32, uuid: u128, snbt: &str| {
                    let wire = encode_wire(game, snbt);
                    game.handle_packet(lp, C::AddEntity(play::AddEntity {
                        id,
                        uuid,
                        kind: item_kind,
                        position: [4.5, 63.9, 4.5],
                        velocity: [0.0; 3],
                        pitch: 0,
                        yaw: 0,
                        head_yaw: 0,
                        data: 0,
                    }))
                    .unwrap();
                    game.handle_packet(lp, C::SetEntityData(play::SetEntityData {
                        id,
                        values: vec![(ITEM_ENTITY_ITEM, serializer::ITEM_STACK, Value::Item(wire))],
                    }))
                    .unwrap();
                };

                let set_stack = |game: &mut ClientGame<'_>, lp: &mut crate::game::ClientTurn, id: i32, snbt: &str| {
                    let wire = encode_wire(game, snbt);
                    game.handle_packet(lp, C::SetEntityData(play::SetEntityData {
                        id,
                        values: vec![(ITEM_ENTITY_ITEM, serializer::ITEM_STACK, Value::Item(wire))],
                    }))
                    .unwrap();
                };

                let lit_levels = |game: &ClientGame<'_>, lp: &crate::game::ClientTurn| {
                    game.dynamic_light_sources(lp, 0.0)
                        .filter(|(s, _)| s.level > 0)
                        .map(|(s, _)| s.level)
                        .collect::<Vec<u8>>()
                };
                let dropped_key = |game: &ClientGame<'_>, id: i32| {
                    game.client
                        .replicas
                        .key_by_wire_i32(id)
                        .expect("dropped item replica")
                };
                let dropped_run = |game: &ClientGame<'_>| [dropped_key(game, 510)];
                let on_fire = |game: &ClientGame<'_>, lp: &crate::game::ClientTurn, id: i32| {
                    let key = dropped_key(game, id);
                    game.dropped_item_is_on_fire(key, lp.common.lv.bodies.items.get(key).unwrap())
                };
                let set_fire_ticks = |game: &mut ClientGame<'_>, id: i32, ticks: i32| {
                    let key = dropped_key(game, id);
                    let mut edit = game.client.replica_store.edit();
                    {
                        let (mut live, _) = edit.turn_view(key).unwrap();
                        live.set_fire_ticks(ticks);
                    }
                    edit.commit();
                };
                // `fire_render::flames` for a 0.25 x 0.25 dropped item emits 2 quads (8 vertices).
                const ITEM_FLAME_VERTICES: usize = 8;

                // 1. Fire-resistant netherite sword: cold baseline, synced FLAG_ONFIRE, and
                //    residual fire_ticks > 0 must stay at ambient light with 0 flames.
                let mut additive = Vec::new();
                let (empty_scene, _, _, _) =
                    game.entity_geometry(lp, camera, 0.0, None, Vec::new(), &mut additive);
                spawn_item(game, lp,
                    510,
                    0x6827_0001,
                    r#"{id:"minecraft:netherite_sword",count:1}"#,
                );
                assert_eq!(lp.common.lv.bodies.items.len(), 1);
                additive.clear();
                let (cold_scene, _, _, _) =
                    game.entity_geometry(lp, camera, 0.0, None, Vec::new(), &mut additive);

                game.handle_packet(lp, C::SetEntityData(play::SetEntityData {
                    id: 510,
                    values: vec![(0, serializer::BYTE, Value::Byte(0x01))],
                }))
                .unwrap();
                assert!(!on_fire(game, lp, 510));
                assert!(lit_levels(game, lp).is_empty());
                let mut item_verts = Vec::new();
                game.dropped_item_geometry(lp, camera, 0.0, &mut item_verts, &dropped_run(game));
                assert!(!item_verts.is_empty());
                assert!(item_verts.iter().all(
                    |v| (v.light & 0xFF) == eye_sky && ((v.light >> 8) & 0xFF) == ambient_block
                ));

                set_fire_ticks(game, 510, 80);
                assert!(!on_fire(game, lp, 510));
                assert!(lit_levels(game, lp).is_empty());
                item_verts.clear();
                game.dropped_item_geometry(lp, camera, 0.0, &mut item_verts, &dropped_run(game));
                assert!(!item_verts.is_empty());
                assert!(
                    item_verts
                        .iter()
                        .all(|v| ((v.light >> 8) & 0xFF) == ambient_block)
                );
                additive.clear();
                let (hot_resistant_scene, _, _, _) =
                    game.entity_geometry(lp, camera, 0.0, None, Vec::new(), &mut additive);
                assert_eq!(hot_resistant_scene.len(), cold_scene.len());

                // 2. Replace stack on entity 510 with netherite_sword lacking damage_resistant:
                //    synced FLAG_ONFIRE alone now lights at 15, emits BURNING, and draws 2 flame quads.
                set_fire_ticks(game, 510, 0);
                set_stack(game, lp,
                    510,
                    r#"{id:"minecraft:netherite_sword",count:1,components:{"!minecraft:damage_resistant":{}}}"#,
                );
                assert!(on_fire(game, lp, 510));
                assert_eq!(lit_levels(game, lp), [BURNING]);
                item_verts.clear();
                game.dropped_item_geometry(lp, camera, 0.0, &mut item_verts, &dropped_run(game));
                assert!(!item_verts.is_empty());
                assert!(
                    item_verts
                        .iter()
                        .all(|v| (v.light & 0xFF) == eye_sky && ((v.light >> 8) & 0xFF) == 15 * 16)
                );
                let assert_flame_quads =
                    |game: &ClientGame<'_>, verts: &[Vertex], expected_light: u32| {
                        let fire_0 = game.client.gui.atlas.sprites.get("block/fire_0").unwrap();
                        let fire_1 = game.client.gui.atlas.sprites.get("block/fire_1").unwrap();
                        assert_eq!(verts.len(), ITEM_FLAME_VERTICES);
                        for (quad, sprite) in [(0..4, fire_0), (4..8, fire_1)] {
                            let expected_uvs = [
                                [sprite.u0, sprite.v1],
                                [sprite.u1, sprite.v1],
                                [sprite.u1, sprite.v0],
                                [sprite.u0, sprite.v0],
                            ];
                            for (v, expected_uv) in verts[quad].iter().zip(expected_uvs) {
                                assert_eq!(
                                    v.light, expected_light,
                                    "flame quad must use the eye-probe sky light"
                                );
                                assert_eq!(
                                    v.uv, expected_uv,
                                    "flame quad must copy exact fire sprite UV endpoints"
                                );
                            }
                        }
                    };
                additive.clear();
                let (vulnerable_sword_scene, _, _, _) =
                    game.entity_geometry(lp, camera, 0.0, None, Vec::new(), &mut additive);
                assert_eq!(
                    vulnerable_sword_scene.len(),
                    cold_scene.len() + ITEM_FLAME_VERTICES
                );
                // `entity_geometry` emits entity flames before item models; inspect the actual
                // leading flame quads rather than the trailing sword vertices.
                assert_flame_quads(
                    game,
                    &vulnerable_sword_scene[..ITEM_FLAME_VERTICES],
                    expected_flame_light,
                );

                // 3. Remote server installs dynamic `minecraft:damage_type` registry + tags via
                //    `set_registries` (initial and replacement) and updates play-state tags via
                //    `remote_update_tags` (with zero mods): a stick carrying
                //    `damage_resistant={types:"#example:heat"}` follows the cached `in_fire`
                //    membership across both registry replacement and `UpdateTags`.
                let mut dyn_with_heat = game
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .registries
                    .as_ref()
                    .clone();
                let in_fire_id = {
                    let built_in = sunrise_sim::mobs::DamageKind::built_in_type_ids();
                    let entries = dyn_with_heat
                        .registries
                        .entry("minecraft:damage_type".into())
                        .or_default();
                    for name in built_in {
                        if !entries.iter().any(|(known, _)| known == name) {
                            entries.push((name.into(), None));
                        }
                    }
                    entries
                        .iter()
                        .position(|(name, _)| name == "minecraft:in_fire")
                        .expect("in_fire is a built-in damage type") as i32
                };
                dyn_with_heat
                    .tags
                    .entry("minecraft:damage_type".into())
                    .or_default()
                    .insert("example:heat".into(), vec![in_fire_id]);
                let mut dyn_without_heat = dyn_with_heat.clone();
                dyn_without_heat
                    .tags
                    .entry("minecraft:damage_type".into())
                    .or_default()
                    .insert("example:heat".into(), Vec::new());

                game.set_registries(lp, std::sync::Arc::new(dyn_with_heat))
                    .unwrap();
                assert!(
                    game.client.remote.as_ref().unwrap().fire_damage.is_some(),
                    "set_registries must populate cached fire_damage immediately"
                );
                set_stack(game, lp,
                    510,
                    r##"{id:"minecraft:stick",count:1,components:{"minecraft:damage_resistant":{types:"#example:heat"}}}"##,
                );
                assert!(!on_fire(game, lp, 510));
                assert!(lit_levels(game, lp).is_empty());
                item_verts.clear();
                game.dropped_item_geometry(lp, camera, 0.0, &mut item_verts, &dropped_run(game));
                assert!(!item_verts.is_empty());
                assert!(
                    item_verts
                        .iter()
                        .all(|v| ((v.light >> 8) & 0xFF) == ambient_block)
                );
                additive.clear();
                let (tagged_stick_scene, _, _, _) =
                    game.entity_geometry(lp, camera, 0.0, None, Vec::new(), &mut additive);
                assert_eq!(
                    tagged_stick_scene.len(),
                    empty_scene.len() + item_verts.len()
                );

                // Replacing the synced registry through `set_registries` (without any UpdateTags
                // packet) must rebuild `fire_damage` immediately.
                game.set_registries(lp, std::sync::Arc::new(dyn_without_heat))
                    .unwrap();
                assert!(
                    on_fire(game, lp, 510),
                    "set_registries replacement must rebuild cached fire_damage immediately"
                );

                // Play-state `UpdateTags` (even with zero mods) also refreshes `fire_damage` both
                // when adding `in_fire` to `#example:heat` and when removing it.
                game.remote_update_tags(lp, &UpdateTags {
                    registries: vec![RegistryTags {
                        registry: "minecraft:damage_type".into(),
                        tags: vec![TagEntry {
                            name: "example:heat".into(),
                            ids: vec![in_fire_id],
                        }],
                    }],
                });
                assert!(!on_fire(game, lp, 510));
                game.remote_update_tags(lp, &UpdateTags {
                    registries: vec![RegistryTags {
                        registry: "minecraft:damage_type".into(),
                        tags: vec![TagEntry {
                            name: "example:heat".into(),
                            ids: Vec::new(),
                        }],
                    }],
                });
                assert!(on_fire(game, lp, 510));

                // 4. Plain combustible stick on entity 510: lights at 15, emits BURNING, and draws
                //    2 flame quads at eye-probe sky light, both for synced FLAG_ONFIRE (`fire_ticks=0`)
                //    and for local `fire_ticks=80` with wire bit 0 clear.
                set_stack(game, lp, 510, r#"{id:"minecraft:stick",count:1}"#);
                assert!(on_fire(game, lp, 510));
                assert_eq!(lit_levels(game, lp), [BURNING]);
                item_verts.clear();
                game.dropped_item_geometry(lp, camera, 0.0, &mut item_verts, &dropped_run(game));
                assert!(!item_verts.is_empty());
                assert!(
                    item_verts
                        .iter()
                        .all(|v| ((v.light >> 8) & 0xFF) == 15 * 16)
                );
                additive.clear();
                let (burning_stick_scene, _, _, _) =
                    game.entity_geometry(lp, camera, 0.0, None, Vec::new(), &mut additive);
                assert_eq!(
                    burning_stick_scene.len(),
                    tagged_stick_scene.len() + ITEM_FLAME_VERTICES
                );
                assert_flame_quads(
                    game,
                    &burning_stick_scene[..ITEM_FLAME_VERTICES],
                    expected_flame_light,
                );

                // Local `fire_ticks=80` with wire bit 0 clear: must also light at 15, emit BURNING,
                // and draw 2 flame quads at eye-probe sky light (`0xf0b0`, not feet sky `0xf000`).
                game.handle_packet(lp, C::SetEntityData(play::SetEntityData {
                    id: 510,
                    values: vec![(0, serializer::BYTE, Value::Byte(0x00))],
                }))
                .unwrap();
                set_fire_ticks(game, 510, 80);
                assert!(on_fire(game, lp, 510));
                assert_eq!(lit_levels(game, lp), [BURNING]);
                let mut local_stick_verts = Vec::new();
                game.dropped_item_geometry(lp, camera, 0.0, &mut local_stick_verts, &dropped_run(game));
                assert_eq!(local_stick_verts.len(), item_verts.len());
                assert!(
                    local_stick_verts
                        .iter()
                        .all(|v| (v.light & 0xFF) == eye_sky && ((v.light >> 8) & 0xFF) == 15 * 16)
                );
                additive.clear();
                let (local_burning_stick_scene, _, _, _) =
                    game.entity_geometry(lp, camera, 0.0, None, Vec::new(), &mut additive);
                assert_eq!(
                    local_burning_stick_scene.len(),
                    tagged_stick_scene.len() + ITEM_FLAME_VERTICES
                );
                assert_flame_quads(
                    game,
                    &local_burning_stick_scene[..ITEM_FLAME_VERTICES],
                    expected_flame_light,
                );
                set_fire_ticks(game, 510, 0);
                game.handle_packet(lp, C::SetEntityData(play::SetEntityData {
                    id: 510,
                    values: vec![(0, serializer::BYTE, Value::Byte(0x01))],
                }))
                .unwrap();

                // Live dropped-item range boundary (`Entity.shouldRenderAtSqrDistance` /
                // `LevelExtractor`): at effective render distance 16 and entity distance 1.0
                // (view scale 2.0), a 0.25-box item's draw range is 32 blocks (`< 32` renders
                // both model and flames; `== 32` and `> 32` render neither).
                game.client.settings.render_distance = 16;
                game.client.settings.entity_distance = 1.0;
                game.client.remote.as_mut().unwrap().view_distance = 16;
                let item_pos = game.client.replica_store.base(dropped_key(game, 510)).unwrap().position();
                let cam_inside = glam::DVec3::new(item_pos.x, item_pos.y, item_pos.z + 31.0);
                let mut range_verts = Vec::new();
                game.dropped_item_geometry(lp, cam_inside, 0.0, &mut range_verts, &dropped_run(game));
                assert_eq!(range_verts.len(), item_verts.len());
                additive.clear();
                let (inside_scene, _, _, _) =
                    game.entity_geometry(lp, cam_inside, 0.0, None, Vec::new(), &mut additive);
                assert_flame_quads(
                    game,
                    &inside_scene[..ITEM_FLAME_VERTICES],
                    expected_flame_light,
                );

                for far_distance in [32.0, 33.0] {
                    let cam_far =
                        glam::DVec3::new(item_pos.x, item_pos.y, item_pos.z + far_distance);
                    range_verts.clear();
                    game.dropped_item_geometry(lp, cam_far, 0.0, &mut range_verts, &dropped_run(game));
                    assert!(
                        range_verts.is_empty(),
                        "live item model must cull at distance {far_distance}"
                    );
                    additive.clear();
                    let (far_scene, _, _, _) =
                        game.entity_geometry(lp, cam_far, 0.0, None, Vec::new(), &mut additive);
                    assert_eq!(
                        far_scene.len(),
                        empty_scene.len(),
                        "live item flames must cull at distance {far_distance}"
                    );
                }

                // 5. Pickup preserves extracted packed light (block 15, eye sky) and flames
                //    in the particle pass even after RemoveEntities removes the live item and the
                //    source cell's light changes, clears any glowing outline (`ItemPickupParticle`),
                //    submits past 64 blocks (`ItemPickupParticleGroup`), and still draws flames
                //    for an empty model installed before pickup.
                let local_player = game.client.remote.as_ref().unwrap().entity_id;
                set_stack(game, lp, 510, r#"{id:"minecraft:stick",count:2}"#);
                game.handle_packet(lp, C::SetEntityData(play::SetEntityData {
                    id: 510,
                    values: vec![(0, serializer::BYTE, Value::Byte(0x41))],
                }))
                .unwrap();
                game.client.glowing_vertices.borrow_mut().clear();
                let mut glowing_live = Vec::new();
                game.dropped_item_geometry(lp, camera, 0.0, &mut glowing_live, &dropped_run(game));
                let stick_model_len = glowing_live.len();
                assert!(
                    !game.client.glowing_vertices.borrow().is_empty(),
                    "live glowing dropped item must emit outline vertices"
                );
                game.client.glowing_vertices.borrow_mut().clear();
                // Pick up one item from the glowing stack of two while entity 510 still survives
                // and remains in `remote.glowing`: drawing the pickup particle before
                // `RemoveEntities` would still emit outline vertices if it looked up live glow.
                game.handle_packet(lp, C::TakeItemEntity(play::TakeItemEntity {
                    item: 510,
                    player: local_player,
                    amount: 1,
                }))
                .unwrap();
                set_stack(game, lp, 510, r#"{id:"minecraft:stick",count:1}"#);
                game.tick_pickups(lp);
                assert!(
                    game.client.remote.as_ref().unwrap().glowing.contains(&510),
                    "surviving stack must remain glowing before RemoveEntities"
                );
                let mut survivor_live = Vec::new();
                game.dropped_item_geometry(lp, camera, 0.0, &mut survivor_live, &dropped_run(game));
                assert!(
                    !game.client.glowing_vertices.borrow().is_empty(),
                    "surviving live glowing dropped item must still emit outline vertices"
                );
                game.client.glowing_vertices.borrow_mut().clear();
                let mut pre_remove_pickup = Vec::new();
                game.client_particle_geometry(lp, camera, 0.0, 70.0, None, &mut pre_remove_pickup);
                assert!(
                    game.client.glowing_vertices.borrow().is_empty(),
                    "pickup particle must clear outlineColor even while source entity still glows"
                );
                assert_eq!(
                    pre_remove_pickup.len(),
                    stick_model_len + ITEM_FLAME_VERTICES
                );

                game.handle_packet(lp, C::RemoveEntities(play::RemoveEntities { ids: vec![510] }))
                    .unwrap();
                assert!(lp.common.lv.bodies.items.is_empty());

                // Entity pass no longer emits stray pickup flames.
                additive.clear();
                let (pickup_entity_scene, _, _, _) =
                    game.entity_geometry(lp, camera, 0.0, None, Vec::new(), &mut additive);
                assert_eq!(pickup_entity_scene.len(), empty_scene.len());

                // Darken the source cell after capture so re-sampling world light would fail.
                if let Some(chunk) = lp.common.lv.world.chunks.get_mut(&(0, 0)) {
                    std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(chunk).sections[8])
                        .light = Light::Uniform(0x00);
                }
                let mut pickup_verts = Vec::new();
                game.client_particle_geometry(lp, camera, 0.0, 70.0, None, &mut pickup_verts);
                assert!(
                    game.client.glowing_vertices.borrow().is_empty(),
                    "pickup particle must clear outlineColor like vanilla ItemPickupParticle"
                );
                assert_eq!(pickup_verts.len(), stick_model_len + ITEM_FLAME_VERTICES);
                assert!(
                    pickup_verts[..stick_model_len]
                        .iter()
                        .all(|v| (v.light & 0xFF) == eye_sky && ((v.light >> 8) & 0xFF) == 15 * 16),
                    "pickup particle must preserve extracted burning packed light"
                );
                assert_flame_quads(game, &pickup_verts[stick_model_len..], expected_flame_light);

                // Beyond 64 blocks, `ItemPickupParticleGroup` still submits both the pickup model
                // and its flames together (no pickup-only 64-block cutoff).
                let mut far_pickup_verts = Vec::new();
                game.client_particle_geometry(lp, camera + glam::DVec3::new(0.0, 0.0, 80.0),
                    0.0,
                    70.0,
                    None,
                    &mut far_pickup_verts,
                );
                assert_eq!(
                    far_pickup_verts.len(),
                    stick_model_len + ITEM_FLAME_VERTICES
                );
                assert!(
                    far_pickup_verts[..stick_model_len]
                        .iter()
                        .all(|v| (v.light & 0xFF) == eye_sky && ((v.light >> 8) & 0xFF) == 15 * 16),
                );
                assert_flame_quads(
                    game,
                    &far_pickup_verts[stick_model_len..],
                    expected_flame_light,
                );
                game.client.pickups.0.live.clear();

                // An empty item model installed BEFORE pickup (`TakeItemEntity`) still submits
                // 0 model vertices and 2 flame quads (`EntityRenderDispatcher.submit` draws fire
                // independently of `ItemEntityRenderer.submit`).
                if let Some(chunk) = lp.common.lv.world.chunks.get_mut(&(0, 0)) {
                    std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(chunk).sections[8])
                        .light = Light::Uniform(0xB3);
                }
                let renderer =
                    std::sync::Arc::get_mut(&mut game.client.client_pack.item_renderer).unwrap();
                let original_stick = std::sync::Arc::make_mut(&mut renderer.models)
                    .definitions
                    .insert(
                        "minecraft:stick".into(),
                        sunrise_assets::item_model::ClientItem::from_json(
                            r#"{"model":{"type":"minecraft:empty"}}"#,
                        )
                        .unwrap(),
                    );
                game.common.pack.item_models = std::sync::Arc::clone(&renderer.models);
                spawn_item(game, lp, 511, 0x6827_0011, r#"{id:"minecraft:stick",count:1}"#);
                game.handle_packet(lp, C::SetEntityData(play::SetEntityData {
                    id: 511,
                    values: vec![(0, serializer::BYTE, Value::Byte(0x01))],
                }))
                .unwrap();
                game.handle_packet(lp, C::TakeItemEntity(play::TakeItemEntity {
                    item: 511,
                    player: local_player,
                    amount: 1,
                }))
                .unwrap();
                game.tick_pickups(lp);
                game.handle_packet(lp, C::RemoveEntities(play::RemoveEntities { ids: vec![511] }))
                    .unwrap();
                let mut empty_model_pickup = Vec::new();
                game.client_particle_geometry(lp, camera, 0.0, 70.0, None, &mut empty_model_pickup);
                assert_eq!(empty_model_pickup.len(), ITEM_FLAME_VERTICES);
                assert_flame_quads(game, &empty_model_pickup, expected_flame_light);
                game.client.pickups.0.live.clear();

                if let Some(original) = original_stick {
                    let renderer =
                        std::sync::Arc::get_mut(&mut game.client.client_pack.item_renderer)
                            .unwrap();
                    std::sync::Arc::make_mut(&mut renderer.models)
                        .definitions
                        .insert("minecraft:stick".into(), original);
                    game.common.pack.item_models = std::sync::Arc::clone(&renderer.models);
                }

                // 6. High-bit negative wire entity id: renderer, body-target lookup, and client
                //    mod API agree for both burnable and fire-immune stacks.
                let neg_id = i32::MIN + 7;
                let neg_uuid = 0x6827_0002_u128;
                spawn_item(game, lp, neg_id, neg_uuid, r#"{id:"minecraft:stick",count:1}"#);
                game.handle_packet(lp, C::SetEntityData(play::SetEntityData {
                    id: neg_id,
                    values: vec![(0, serializer::BYTE, Value::Byte(0x01))],
                }))
                .unwrap();
                assert!(on_fire(game, lp, neg_id));
                let entity_ref = game.client_entity_ref_by_wire(neg_id as u32).unwrap();
                assert_eq!(
                    game.native_client_entity_target(lp, entity_ref),
                    Some(
                        sunrise_gameplay_common::game::commands_common::Target::Item(neg_id as u32)
                    )
                );
                assert_eq!(game.entity_is_on_fire(lp, entity_ref), Some(true));
                set_stack(game, lp,
                    neg_id,
                    r#"{id:"minecraft:stick",count:1,components:{"minecraft:damage_resistant":{types:"minecraft:in_fire"}}}"#,
                );
                assert!(!on_fire(game, lp, neg_id));
                assert_eq!(game.entity_is_on_fire(lp, entity_ref), Some(false));
            })
            },
        );
    }

    /// Spawns a dropped item through the packets a server sends and returns its replica key.
    fn spawn_dropped_item(
        game: &mut crate::game::ClientGame<'_>,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        at: Vec3,
        snbt: &str,
    ) -> sunrise_sim::store::key::EntityKey {
        use sunrise_core::vanilla_bytes::Writer;
        use sunrise_protocol::{
            buf::{Codec as _, Reader},
            entity_data::{ITEM_ENTITY_ITEM, Value, serializer},
            item::Slot,
            packets::play::{self, Clientbound as C},
        };

        let stack = sunrise_sim::item_data::parse_stack(snbt).unwrap().unwrap();
        let remote = game.client.remote.as_ref().unwrap();
        let wire = sunrise_sim::item_sync::net_stack::stack_to_network(
            |name| {
                remote
                    .builtin
                    .get("minecraft:item")
                    .and_then(|ids| ids.id(name))
                    .unwrap_or(0)
            },
            |registry, name| {
                remote
                    .builtin
                    .get(registry)
                    .and_then(|ids| ids.id(name))
                    .or_else(|| remote.registries.id(registry, name))
            },
            &Some(stack),
        );
        let mut writer = Writer::new();
        Slot::write(&wire, &mut writer);
        let mut reader = Reader::new(&writer.data);
        let wire = Slot::read(&mut reader).unwrap();
        assert_eq!(reader.remaining(), 0);
        let kind = remote
            .builtin
            .get("minecraft:entity_type")
            .unwrap()
            .id("minecraft:item")
            .unwrap();
        game.handle_packet(
            lp,
            C::AddEntity(play::AddEntity {
                id,
                uuid: 0x6827_1000 + u128::from(id as u32),
                kind,
                position: [at.x, at.y, at.z],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            }),
        )
        .unwrap();
        game.handle_packet(
            lp,
            C::SetEntityData(play::SetEntityData {
                id,
                values: vec![(ITEM_ENTITY_ITEM, serializer::ITEM_STACK, Value::Item(wire))],
            }),
        )
        .unwrap();
        game.client
            .replicas
            .key_by_wire_i32(id)
            .expect("dropped item replica")
    }

    /// #7227: pickups replay their captured model within a resource generation and clear on pack reload.
    #[test]
    #[ignore = "daily"]
    fn pickup_particle_keeps_the_item_model_resolved_when_it_was_taken() {
        use crate::game::ClientGame;
        use sunrise_gameplay_common::game::execution_role::ExecutionRole;
        use sunrise_protocol::packets::play::{self, Clientbound as C};

        let root = crate::prepared_test_root::prepared_root(&[
            sunrise_core::prepared_test_support::STREAMING_INPUTS,
            sunrise_core::prepared_test_support::SERVER_INPUTS,
            &["entity-models.json", "gameplay-facts.json"],
        ]);
        crate::game::native_entity_refs::tests::with_game_role_client(
            root,
            ExecutionRole::Client,
            |game| {
                game.with_here(|game, lp| {
                    let _server =
                        crate::game::client_side::native_client_session::tests::logged_client(
                            game, lp,
                        );
                    lp.common
                        .pl
                        .player
                        .set_live(sunrise_sim::motion::PlayerMotion::new(
                            game.common.motion,
                            Vec3::new(4.5, 64.0, 4.5),
                        ));
                    let local_player = game.client.remote.as_ref().unwrap().entity_id;
                    let at = Vec3::new(4.5, 63.9, 4.5);
                    let camera = glam::DVec3::new(4.5, 65.0, 7.5);
                    let stick = r#"{id:"minecraft:stick",count:1}"#;

                    let install_stick_model = |game: &mut ClientGame<'_>, json: &str| {
                        let renderer =
                            std::sync::Arc::get_mut(&mut game.client.client_pack.item_renderer)
                                .unwrap();
                        std::sync::Arc::make_mut(&mut renderer.models)
                            .definitions
                            .insert(
                                "minecraft:stick".into(),
                                sunrise_assets::item_model::ClientItem::from_json(json).unwrap(),
                            );
                        game.common.pack.item_models = std::sync::Arc::clone(&renderer.models);
                    };

                    install_stick_model(
                        game,
                        r#"{"model":{"type":"minecraft:model","model":"minecraft:item/stick"}}"#,
                    );
                    let first = spawn_dropped_item(game, lp, 620, at, stick);
                    let mut captured = Vec::new();
                    game.dropped_item_geometry(lp, camera, 0.0, &mut captured, &[first]);
                    assert!(!captured.is_empty(), "the stick model must draw");

                    // `handleTakeItemEntity` extracts the render state here, before the stack shrinks.
                    game.handle_packet(
                        lp,
                        C::TakeItemEntity(play::TakeItemEntity {
                            item: 620,
                            player: local_player,
                            amount: 1,
                        }),
                    )
                    .unwrap();
                    game.tick_pickups(lp);
                    game.handle_packet(
                        lp,
                        C::RemoveEntities(play::RemoveEntities { ids: vec![620] }),
                    )
                    .unwrap();

                    // The same stack now resolves the empty model: a live item proves the pack changed.
                    install_stick_model(game, r#"{"model":{"type":"minecraft:empty"}}"#);
                    let second = spawn_dropped_item(game, lp, 621, at, stick);
                    let mut live_later = Vec::new();
                    game.dropped_item_geometry(lp, camera, 0.0, &mut live_later, &[second]);
                    assert!(
                        live_later.is_empty(),
                        "a live item must resolve the pack's current model"
                    );

                    let mut pickup = Vec::new();
                    game.pickup_item_geometry(lp, camera, 0.0, &mut pickup);
                    assert_eq!(
                        pickup.len(),
                        captured.len(),
                        "the pickup submits the model captured at TakeItemEntity"
                    );
                    assert!(!pickup.is_empty());

                    // Queue a second pending pickup alongside the live one, then reload packs.
                    spawn_dropped_item(game, lp, 622, at, stick);
                    game.handle_packet(
                        lp,
                        C::TakeItemEntity(play::TakeItemEntity {
                            item: 622,
                            player: local_player,
                            amount: 1,
                        }),
                    )
                    .unwrap();
                    let listeners = game.register_client_reload_listeners(
                        lp,
                        &game
                            .capture_candidate_settings(&game.options.resources)
                            .unwrap(),
                    );
                    let staged = crate::game::client_side::packs::stage_pack(
                        &game.options.resources,
                        &[],
                        &[],
                        &game.mods,
                        listeners,
                        &[],
                        &game.pack.assets,
                        &game.res,
                        game.client_res(),
                        &game.client.client_pack.context,
                        false,
                        false,
                        &sunrise_gameplay_common::game::Progress::new(),
                    )
                    .unwrap();
                    game.apply_staged_pack(lp, staged).unwrap();
                    let mut after_reload = Vec::new();
                    game.pickup_item_geometry(lp, camera, 0.0, &mut after_reload);
                    assert!(
                        after_reload.is_empty(),
                        "active pickup clears on pack reload"
                    );
                    game.tick_pickups(lp);
                    game.pickup_item_geometry(lp, camera, 0.0, &mut after_reload);
                    assert!(
                        after_reload.is_empty(),
                        "pending pickup clears on pack reload"
                    );
                });
            },
        );
    }
}
